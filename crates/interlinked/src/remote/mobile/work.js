import {
  el,
  icon,
  button,
  iconButton,
  item,
  sheet,
  ask,
  toast,
} from "./dom.js";
import { diff } from "./markdown.js";
import { http } from "./sync.js";

const stat = (added, removed) =>
  el(
    "small",
    { class: "stat" },
    el("ins", {}, "+" + added),
    " ",
    el("del", {}, "−" + removed),
  );
const name = (path) => path.split("/").at(-1);
const parent = (path) => path.split("/").slice(0, -1).join("/");

/** Files, Git and shared browser tabs of one Session's folder. */
export class Work {
  constructor(link, session, project) {
    this.link = link;
    this.session = session;
    this.project = project;
  }

  call(method, extra = {}) {
    return this.link.call(method, {
      projectId: this.project.id,
      cwd: this.project.workspaceRoot,
      ...extra,
    });
  }

  async files(folder = "", box = sheet("Files", { class: "tall" })) {
    const search = el("input", {
      type: "search",
      placeholder: "Search files",
      "aria-label": "Search files",
    });
    const list = el(
      "div",
      { class: "rows" },
      el("p", { class: "empty" }, "Loading…"),
    );
    box.title(folder ? name(folder) : "Files");
    box.show(el("div", { class: "sticky" }, search), list);
    const show = ({ entries, truncated }, found) =>
      list.replaceChildren(
        ...(folder && !found
          ? [
              item(
                "back",
                parent(folder) || this.project.title,
                "Parent folder",
                () => this.files(parent(folder), box),
              ),
            ]
          : []),
        ...entries
          .sort(
            (a, b) =>
              a.kind.localeCompare(b.kind) || a.path.localeCompare(b.path),
          )
          .map(({ path, kind }) =>
            item(
              kind === "directory" ? "folder" : "file",
              name(path),
              found ? parent(path) : null,
              () =>
                kind === "directory" ? this.files(path, box) : this.edit(path),
            ),
          ),
        ...(entries.length
          ? []
          : [
              el(
                "p",
                { class: "empty" },
                found ? "No matching files" : "Empty folder",
              ),
            ]),
        ...(truncated
          ? [
              el(
                "p",
                { class: "empty" },
                "More files match. Search to narrow the list.",
              ),
            ]
          : []),
      );
    const listing = await this.call("projects.listEntries", {
      directoryPath: folder,
    });
    show(listing);
    let timer;
    search.oninput = () => {
      clearTimeout(timer);
      timer = setTimeout(async () => {
        const query = search.value.trim();
        if (!query) return show(listing);
        try {
          const found = await this.call("projects.searchEntries", {
            query,
            kind: "file",
            limit: 100,
          });
          if (search.value.trim() === query) show(found, true);
        } catch (error) {
          toast(error);
        }
      }, 200);
    };
  }

  async edit(path) {
    const { contents, _revision } = await this.call("projects.readFile", {
      relativePath: path,
    });
    const editor = el("textarea", {
      class: "editor",
      value: contents,
      spellcheck: false,
      autocapitalize: "off",
      autocorrect: "off",
      wrap: "off",
      "aria-label": path,
    });
    const save = button(
      "Save",
      async () => {
        await this.call("projects.writeFile", {
          relativePath: path,
          contents: editor.value,
          ifRevisions: [_revision],
        });
        box.close();
        toast("Saved " + name(path));
      },
      { class: "primary", hidden: true },
    );
    editor.oninput = () => (save.hidden = editor.value === contents);
    const box = sheet(
      name(path),
      { class: "tall flush", actions: [save] },
      parent(path) && el("small", { class: "path" }, path),
      editor,
    );
  }

  async changes(box = sheet("Changes", { class: "tall" })) {
    if (!box.body.childNodes.length)
      box.show(el("p", { class: "empty" }, "Loading…"));
    const status = await this.call("vcs.refreshStatus");
    const { files, insertions, deletions } = status.workingTree;
    const branch = status.refName;
    const git = (action, extra = {}) =>
      this.call("git.runStackedAction", {
        action,
        expectedBranch: branch,
        ...extra,
      });
    const included = new Set(files.map((file) => file.path));
    const message = el("textarea", {
      rows: 2,
      placeholder: "Commit message",
      "aria-label": "Commit message",
    });
    const commit = button(
      "",
      async () => {
        if (!message.value.trim()) throw Error("Write a commit message first.");
        await git("commit", {
          commitMessage: message.value,
          filePaths: [...included],
        });
        toast("Committed");
        await this.changes(box);
      },
      { class: "primary" },
    );
    const count = () => {
      commit.textContent = `Commit ${included.size} file${included.size === 1 ? "" : "s"}`;
      commit.disabled = !included.size;
    };
    count();
    const rows = files.map((file) => {
      const check = el("input", {
        type: "checkbox",
        checked: true,
        "aria-label": "Include " + file.path,
      });
      check.onchange = () => {
        if (check.checked) included.add(file.path);
        else included.delete(file.path);
        count();
      };
      return el(
        "div",
        { class: "file-row" },
        el("label", {}, check),
        item(
          null,
          name(file.path),
          parent(file.path),
          () => this.review(file.path),
          stat(file.insertions, file.deletions),
        ),
      );
    });
    const distance = [
      status.aheadCount && status.aheadCount + " to push",
      status.behindCount && status.behindCount + " to pull",
    ].filter(Boolean);
    box.show(
      el(
        "div",
        { class: "branch" },
        icon("branch"),
        el("strong", {}, branch || "Detached HEAD"),
        distance.length ? el("small", {}, distance.join(" · ")) : null,
        stat(insertions, deletions),
      ),
      el(
        "div",
        { class: "buttons start" },
        files.length ? button("Review all", () => this.review()) : null,
        status.behindCount
          ? button("Pull", async () => {
              await this.call("vcs.pull");
              await this.changes(box);
            })
          : null,
        branch && status.hasRemote && (status.aheadCount || !status.hasUpstream)
          ? button("Push", async () => {
              if (
                !(await ask(
                  "Push " + branch + "?",
                  "This publishes its commits.",
                  "Push",
                ))
              )
                return;
              await git("push");
              toast("Pushed");
              await this.changes(box);
            })
          : null,
        branch && status.github && status.hasUpstream
          ? button("Pull request", async () => {
              if (
                !(await ask(
                  "Open a pull request?",
                  "Creates one for " + branch + ", or finds the existing one.",
                  "Continue",
                ))
              )
                return;
              const { url } = await git("create_pr");
              sheet(
                "Pull request",
                {},
                el(
                  "a",
                  {
                    class: "item",
                    href: url,
                    target: "_blank",
                    rel: "noopener noreferrer",
                  },
                  icon("globe"),
                  url,
                ),
              );
            })
          : null,
      ),
      files.length
        ? el("div", { class: "rows" }, rows)
        : el("p", { class: "empty" }, "No uncommitted changes"),
      files.length ? el("div", { class: "commit" }, message, commit) : null,
    );
  }

  async review(path) {
    const box = sheet(path ? name(path) : "All changes", {
      class: "tall",
      actions: path
        ? [iconButton("edit", "Edit file", () => this.edit(path))]
        : [],
    });
    box.show(el("p", { class: "empty" }, "Loading…"));
    const { diff: patch } = await this.call(
      "review.getDiffPreview",
      path ? { path } : {},
    );
    const parts = patch.split(/^(?=diff --git )/m).filter(Boolean);
    box.show(
      ...parts.map((part) => {
        const file = part.match(/^diff --git a\/.* b\/(.*)$/m)?.[1] ?? "Change";
        return el(
          "details",
          { class: "patch", open: parts.length < 6 },
          el("summary", {}, icon("chevron", "chevron"), file),
          el("pre", { class: "diff" }, diff(part)),
        );
      }),
      parts.length ? null : el("p", { class: "empty" }, "No changes to show"),
    );
  }

  async tabs() {
    const { tabs } = await this.link.call("preview.list", {
      threadId: this.session,
    });
    sheet(
      "Shared browser tabs",
      {},
      tabs.length
        ? tabs.map((tab) => item("globe", tab.url, null, () => this.watch(tab)))
        : el(
            "p",
            { class: "empty" },
            "Share a browser tab with phones from this Session on the computer first.",
          ),
    );
  }

  async watch(tab) {
    const { ticket } = await http("/api/ticket/preview", { method: "POST" });
    const image = el("img", { alt: "Waiting for the browser tab…" });
    const query = new URLSearchParams({
      ticket,
      threadId: this.session,
      tabId: tab.tabId,
    });
    const socket = new WebSocket("/api/preview/ws?" + query);
    let shown;
    socket.onmessage = ({ data }) => {
      if (typeof data === "string") return;
      if (shown) URL.revokeObjectURL(shown);
      shown = URL.createObjectURL(new Blob([data], { type: "image/jpeg" }));
      image.src = shown;
      socket.send('{"type":"ack"}');
    };
    const box = sheet(
      tab.url,
      {
        class: "tall flush preview",
        onclose: () => {
          socket.onclose = null;
          socket.close();
          if (shown) URL.revokeObjectURL(shown);
        },
      },
      image,
    );
    socket.onclose = () => {
      if (box.open) toast("The live view ended. Open it again to continue.");
    };
  }
}
