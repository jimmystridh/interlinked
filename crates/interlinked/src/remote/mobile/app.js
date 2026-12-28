import { Connection, applyUpdates, mergePage, http, pair } from "./sync.js";
const $ = (id) => document.getElementById(id);
const main = document.querySelector("main"),
  dialog = document.querySelector("dialog"),
  panel = $("panel"),
  feed = $("feed"),
  draft = $("draft");
const uuid = () => crypto.randomUUID();
const node = (tag, text, cls = "") => {
  const el = document.createElement(tag);
  el.className = cls;
  el.textContent = text ?? "";
  return el;
};
let toastTimer;
function report(e) {
  (dialog.open ? dialog : document.body).append($("toast"));
  $("toast").textContent = e.message || String(e);
  $("toast").hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => ($("toast").hidden = true), 5500);
}
const action = (fn) => async (e) => {
  try {
    await fn(e);
  } catch (error) {
    report(error);
  }
};
function button(label, fn, cls = "") {
  const el = node("button", label, cls);
  el.onclick = action(fn);
  return el;
}
function show(title, ...children) {
  $("heading").textContent = title;
  panel.replaceChildren(...children);
  if (!dialog.open) dialog.showModal();
}
let clean;
function close() {
  clean?.();
  clean = null;
  dialog.close();
}
$("close").onclick = close;
dialog.oncancel = (e) => {
  e.preventDefault();
  close();
};
const catalog = { sessions: new Map(), projects: new Map() };
let current,
  unsubscribe,
  scope = [],
  providers = [],
  activeFilter = "Recent",
  archive = [],
  selection,
  revision = 0,
  items = [],
  cursor,
  latest = [],
  connected = false,
  namespace = "",
  visiting = false;
const project = (t) => catalog.projects.get(t.projectId);
const selected = () => catalog.sessions.get(current);
const key = (type, id = current) => namespace + ":" + type + ":" + id;
const dispatch = (payload) =>
  link.call("orchestration.dispatchCommand", payload);
const command = (type, extra = {}, threadId = current) =>
  dispatch({ type, threadId, commandId: uuid(), ...extra });
const control = (text) =>
  command("message.dispatch", { messageId: uuid(), text });
function state(value) {
  connected = value === "Live";
  $("connection").textContent = value + " · " + location.hostname;
  $("status").textContent = connected ? selected()?.status || "Live" : value;
  $("send").disabled = !connected;
  if (value === "Pair") {
    main.hidden = true;
    $("pair").hidden = false;
    close();
  } else if (localStorage.access) {
    main.hidden = false;
    $("pair").hidden = true;
  }
}
const link = new Connection(
  state,
  (grant) => {
    scope = grant.scopes;
    if (namespace !== grant.sessionId) {
      namespace = grant.sessionId;
      current = localStorage[key("last", "")] || null;
      catalog.sessions.clear();
      catalog.projects.clear();
      archive = [];
      feed.replaceChildren();
    }
    link.subscribe(
      "orchestration.subscribeShell",
      {},
      (events) => {
        const fresh = events.some((e) => e.kind === "snapshot");
        for (const e of events) {
          const t = e.thread,
            old = catalog.sessions.get(t?.id);
          if (
            t &&
            old &&
            t.status !== old.status &&
            ["waiting", "failed", "idle"].includes(t.status) &&
            document.hidden &&
            localStorage.notify === "yes"
          ) {
            navigator.serviceWorker.ready
              .then((w) =>
                w.showNotification("Interlinked · " + t.status, {
                  body: t.title,
                  data: t.id,
                  tag: t.id,
                }),
              )
              .catch(report);
          }
        }
        applyUpdates(catalog, events);
        state("Live");
        list();
        if (fresh) {
          const requested = new URLSearchParams(location.hash.slice(1)).get(
            "session",
          );
          if (requested) history.replaceState(null, "", "/");
          openSession(requested || current);
          if (activeFilter === "Archived") loadArchive().catch(report);
        } else if (current && !selected()) openSession(null);
        else updateHeader();
      },
      (error) => {
        report(error);
        link.retry();
      },
    );
    link.subscribe("subscribeServerConfig", {}, (events) => {
      providers = events[0].config.providers;
      models($("models"), selection || selected()?.modelSelection);
    });
  },
  report,
);
function reconnect() {
  if (!localStorage.access) return state("Pair");
  if (clean || !panel.querySelector("textarea")) close();
  link.connect();
}
$("host").textContent = location.hostname;
$("code").value =
  new URLSearchParams(location.hash.slice(1)).get("token") || "";
if ($("code").value) history.replaceState(null, "", "/");
$("join").onclick = action(async () => {
  $("join").disabled = true;
  try {
    await pair($("code").value);
    $("code").value = "";
    reconnect();
  } finally {
    $("join").disabled = false;
  }
});
$("connection").onclick = $("status").onclick = reconnect;
window.addEventListener("online", reconnect);
window.addEventListener("pageshow", (e) => {
  if (e.persisted) reconnect();
});
document.addEventListener("visibilitychange", () => {
  if (!document.hidden) reconnect();
});
$("settings").onclick = () => {
  show(
    "This device",
    node("p", location.host),
    node("p", scope.join(" · ")),
    button("Reconnect", reconnect),
  );
  if ("Notification" in window && navigator.serviceWorker)
    panel.append(
      button(
        localStorage.notify === "yes" ? "Mute alerts" : "Enable live alerts",
        async () => {
          localStorage.notify =
            localStorage.notify === "yes"
              ? "no"
              : (await Notification.requestPermission()) === "granted"
                ? "yes"
                : "no";
          close();
        },
      ),
    );
  panel.append(
    button(
      "Remove local pairing and drafts",
      () => {
        if (
          confirm("Clear local data? Revoke the grant separately on the host.")
        ) {
          link.disconnect();
          localStorage.clear();
          location.replace("/");
        }
      },
      "danger",
    ),
  );
};
async function loadArchive() {
  const snapshot = await link.call("orchestration.getArchivedShellSnapshot");
  archive = snapshot.threads;
  list();
}
function list() {
  const q = $("search").value.toLowerCase();
  const all = [...catalog.sessions.values()];
  const waiting = all.filter((t) => t.status === "waiting").length;
  $("filters").replaceChildren(
    ...["Recent", "Inbox", "Active", "Starred", "Snoozed", "Archived"].map(
      (name) =>
        button(
          name + (name === "Inbox" && waiting ? " " + waiting : ""),
          async () => {
            activeFilter = name;
            list();
            if (name === "Archived") await loadArchive();
          },
          activeFilter === name ? "active" : "",
        ),
    ),
  );
  const rows = (activeFilter === "Archived" ? archive : all)
    .filter((t) => {
      const sleep = Date.parse(t.snoozedUntil) > Date.now();
      const match = {
        Recent: !sleep,
        Inbox: t.status === "waiting" || t.status === "failed",
        Active: ["waiting", "running"].includes(t.status),
        Starred: t.pinnedAt,
        Snoozed: sleep,
        Archived: true,
      };
      return (
        match[activeFilter] &&
        [t.title, t.providerInstanceId, project(t)?.workspaceRoot]
          .join(" ")
          .toLowerCase()
          .includes(q)
      );
    })
    .sort((a, b) => Date.parse(b.updatedAt) - Date.parse(a.updatedAt));
  $("list").replaceChildren(
    ...rows.map((t) => {
      const archived = activeFilter === "Archived";
      const row = button(
        "",
        async () => {
          if (!archived) return openSession(t.id);
          if (confirm("Restore " + t.title + "?")) {
            await command("thread.unarchive", {}, t.id);
            await loadArchive();
          }
        },
        "session " + (current === t.id ? "chosen " : "") + t.status,
      );
      row.append(
        node(
          "small",
          (t.pinnedAt ? "★ " : "") +
            (project(t)?.title || t.providerInstanceId) +
            " · " +
            t.status,
        ),
        node(
          "strong",
          (t.lastVisitedAt < t.updatedAt || !t.lastVisitedAt ? "• " : "") +
            t.title,
        ),
        node(
          "small",
          archived
            ? "Tap to restore"
            : t.providerInstanceId +
                " · " +
                new Date(t.updatedAt).toLocaleString(),
        ),
      );
      if (!archived) {
        let start;
        row.ontouchstart = (e) => (start = e.touches[0]);
        row.ontouchend = action(async (e) => {
          const end = e.changedTouches[0];
          if (!start || Math.abs(start.clientY - end.clientY) > 28) return;
          const distance = end.clientX - start.clientX;
          if (Math.abs(distance) < 95) return;
          e.preventDefault();
          if (distance > 0)
            await command(t.pinnedAt ? "thread.unpin" : "thread.pin", {}, t.id);
          else await command("thread.mark-unread", {}, t.id);
        });
      }
      return row;
    }),
  );
  if (!rows.length)
    $("list").append(
      node("p", connected ? "No matching Sessions" : "Waiting for host…"),
    );
}
$("search").oninput = list;
function models(select, chosen) {
  const options = providers.flatMap((p) =>
    p.models.map(
      (m) =>
        new Option(
          p.displayName + " · " + m.name,
          JSON.stringify({ instanceId: p.instanceId, model: m.slug }),
        ),
    ),
  );
  select.replaceChildren(...options);
  if (chosen) {
    const value = JSON.stringify({
      instanceId: chosen.instanceId,
      model: chosen.model,
    });
    if (!options.some((o) => o.value === value))
      select.add(new Option(chosen.model, value));
    select.value = value;
  }
}
$("models").onchange = () => (selection = JSON.parse($("models").value));
function updateHeader() {
  const t = selected();
  $("title").textContent = t?.title || "Select a Session";
  $("more").hidden = !t;
  $("compose").hidden = !t;
  if (!t) return;
  $("plan").classList.toggle("active", t.interactionMode === "plan");
  $("steer").hidden = $("stop").hidden = !t.activeRunId;
  $("send").textContent = t.activeRunId ? "Queue ↑" : "Send ↑";
  if (!selection) models($("models"), t.modelSelection);
}
function openSession(id) {
  if (id && !connected) return report("Waiting for the host.");
  unsubscribe?.();
  revision++;
  const changed = current !== id;
  current = catalog.sessions.has(id) ? id : null;
  if (changed || !current) {
    close();
    selection = null;
    $("files").value = "";
    $("attachments").textContent = "";
    items = [];
    latest = [];
    cursor = null;
    feed.replaceChildren();
    $("pending").replaceChildren();
    $("queue").replaceChildren();
    $("bottom").hidden = true;
  }
  localStorage[key("last", "")] = current || "";
  main.classList.toggle("reading", !!current);
  list();
  updateHeader();
  if (!current) return;
  draft.value = localStorage[key("draft")] || "";
  recover();
  let first = true;
  unsubscribe = link.subscribe(
    "orchestration.subscribeThread",
    { threadId: current },
    (events) => {
      const snapshot = events.find((e) => e.kind === "snapshot");
      if (!snapshot) return;
      const p = snapshot.projection;
      revision++;
      latest = p.turnItems;
      if (
        first ||
        !items.length ||
        !latest.length ||
        latest[0].ordinal > items.at(-1).ordinal + 1
      ) {
        cursor = snapshot.historyCursor;
        items = latest;
      } else items = mergePage(items, latest);
      render(first && feed.children.length === 0);
      queue(p);
      if (first) {
        first = false;
        visit();
      }
    },
    report,
  );
}
function visit() {
  if (!current || visiting || !connected || document.hidden) return;
  visiting = true;
  command("thread.visit", { opened: true })
    .catch(report)
    .finally(() => (visiting = false));
}
$("back").onclick = () => openSession(null);
$("plan").onclick = action(() =>
  command("thread.interaction-mode.set", {
    interactionMode: selected().interactionMode === "plan" ? "default" : "plan",
  }),
);
$("stop").onclick = action(() =>
  command("run.interrupt", { runId: selected().activeRunId }),
);
$("bottom").onclick = () => {
  feed.scrollTop = feed.scrollHeight;
  visit();
};
function atEnd() {
  return feed.scrollHeight - feed.scrollTop - feed.clientHeight < 48;
}
function anchor() {
  return [...feed.children].find(
    (el) => el.dataset.id && el.offsetTop + el.offsetHeight > feed.scrollTop,
  );
}
feed.onscroll = () => {
  $("bottom").hidden = atEnd();
  if (current)
    localStorage[key("anchor")] = atEnd() ? "" : anchor()?.dataset.id || "";
};
async function earlier() {
  const version = revision;
  const page = await http(
    "/api/orchestration/threads/" +
      encodeURIComponent(current) +
      "/history?cursor=" +
      cursor,
  );
  if (version !== revision) return;
  items = mergePage(
    page.items.map((row) => row.item),
    items,
  );
  cursor = page.nextCursor;
  render(false, true);
}
function render(first, prepend = false) {
  const follow = atEnd() && !prepend;
  const top = anchor(),
    offset = top?.offsetTop - feed.scrollTop;
  const byId = new Map([...feed.children].map((el) => [el.dataset.id, el]));
  const rows = cursor ? [button("Load earlier messages", earlier)] : [];
  for (const i of items) {
    const previous = byId.get(i.id);
    const signature = JSON.stringify(
      i.status === "pending"
        ? [i.requestId, i.questions, i.options, i.prompt]
        : i,
    );
    const row = previous?.signature === signature ? previous : turn(i);
    row.dataset.id = i.id;
    row.signature = signature;
    rows.push(row);
  }
  if (!rows.length) rows.push(node("p", "Start a conversation below."));
  for (let i = 0; i < rows.length; i++)
    if (feed.children[i] !== rows[i])
      feed.insertBefore(rows[i], feed.children[i] || null);
  while (feed.children.length > rows.length) feed.lastChild.remove();
  const target = rows.find(
    (el) =>
      el.dataset.id === (first ? localStorage[key("anchor")] : top?.dataset.id),
  );
  if (first && target) feed.scrollTop = target.offsetTop;
  else if (first || follow) feed.scrollTop = feed.scrollHeight;
  else if (target) feed.scrollTop = target.offsetTop - offset;
  $("bottom").hidden = atEnd();
}
function turn(i) {
  const el = node("article", "", i.type);
  if (i.type.endsWith("_message")) {
    el.append(
      node(
        "small",
        i.type === "user_message"
          ? "You"
          : i.streaming
            ? "Agent · writing"
            : "Agent",
      ),
    );
    for (const [index, part] of i.text.split("```").entries())
      if (part) el.append(node(index % 2 ? "pre" : "div", part));
    const reading = i.text.match(
      /\[Continue reading\]\(http:\/\/[\d.]+:\d+\/read#([a-f0-9]{64})\)/,
    );
    if (reading) {
      const link = node("a", "Open shared reading position");
      link.href = "/read#" + reading[1];
      link.target = "_blank";
      link.rel = "noopener noreferrer";
      el.append(link);
    }
    for (const a of i.attachments || [])
      el.append(
        button(a.name, async () => {
          const { relativeUrl } = await link.call("assets.createUrl", {
            resource: { _tag: "attachment", attachmentId: a.id },
          });
          const download = node("a", a.name);
          download.href = relativeUrl;
          download.download = a.name;
          download.click();
        }),
      );
  } else if (i.type === "system_notice" || i.type === "proposed_plan")
    el.textContent = i.message || i.markdown;
  else if (i.type === "approval_request" || i.type === "user_input_request") {
    el.append(
      node("strong", i.reason || i.title || "Question"),
      node("p", i.prompt || i.questions?.[0]?.question),
    );
    const reply = (extra) =>
      command(
        "runtime-request.respond",
        { requestId: i.requestId, ...extra },
        i.threadId,
      );
    if (i.status === "pending") {
      for (const o of i.options || [])
        el.append(button(o.label, () => reply({ decision: o.decision })));
      for (const q of i.questions || []) {
        const inputs = q.options.map((o) => {
          const input = node("input");
          input.type = q.multiSelect ? "checkbox" : "radio";
          input.name = i.id;
          const label = node("label", o.label);
          label.prepend(input);
          el.append(label);
          if (o.description !== o.label)
            el.append(node("small", o.description));
          return input;
        });
        const answer = node("textarea");
        answer.placeholder = "Your answer";
        if (q.allowCustomAnswer) el.append(answer);
        el.append(
          button(
            "Submit",
            () => {
              const values = q.options
                .filter((_, j) => inputs[j].checked)
                .map((o) => o.label);
              if (answer.value.trim()) {
                if (!q.multiSelect) values.length = 0;
                values.push(answer.value);
              }
              if (values.length) return reply({ answers: { [q.id]: values } });
            },
            "primary",
          ),
          button("Decline", () => reply({ decision: "decline" })),
        );
      }
    } else
      el.append(node("div", JSON.stringify(i.questionAnswer?.answers || {})));
  } else {
    const details = node("details");
    details.append(
      node(
        "summary",
        (i.toolName || i.type.replaceAll("_", " ")) +
          " · " +
          (i.fileName || i.description || i.pattern || i.status),
      ),
    );
    const output = node("pre", formatTool(i));
    details.append(output);
    if (i.outputOmitted || i.resultOmitted)
      details.append(
        button("Load full output", async () => {
          const { item } = await link.call("orchestration.getTurnItem", {
            threadId: i.threadId,
            itemId: i.id,
          });
          if (item) output.textContent = formatTool(item);
        }),
      );
    el.append(details);
  }
  return el;
}
function formatTool(i) {
  const fields = [
    i.input,
    i.output,
    i.prompt,
    i.result,
    i.diffStr,
    i.patch,
    i.steps,
  ].filter((v) => v != null);
  return fields.length
    ? fields
        .map((v) => (typeof v === "string" ? v : JSON.stringify(v, null, 2)))
        .join("\n")
    : JSON.stringify(i, null, 2);
}
function queue(p) {
  const rows = p.runs
    .filter((r) => r.status === "queued")
    .map((r) => {
      const text =
        p.messages.find((m) => m.id === r.userMessageId)?.text || "Attachment";
      const row = node("div", "", "row");
      row.append(
        node("span", text),
        button("Edit", () => {
          const input = node("textarea");
          input.value = text;
          const t = current;
          show(
            "Queued message",
            input,
            button("Save", async () => {
              await command(
                "queued-run.edit",
                { runId: r.id, text: input.value },
                t,
              );
              close();
            }),
          );
        }),
        button("Cancel", () => command("queued-run.cancel", { runId: r.id })),
      );
      if (selected()?.activeRunId)
        row.append(
          button("Steer", () =>
            command("queued-message.promote-to-steer", {
              queuedRunId: r.id,
              targetRunId: selected().activeRunId,
            }),
          ),
        );
      if (r.queueHeld)
        row.append(button("Resume", () => command("queue.resume")));
      return row;
    });
  $("queue").replaceChildren(...rows);
}
draft.oninput = () => (localStorage[key("draft")] = draft.value);
draft.onkeydown = (e) => {
  if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) $("send").click();
};
$("attach").onclick = () => $("files").click();
const Recognition = window.SpeechRecognition || window.webkitSpeechRecognition;
if (Recognition) {
  let listening;
  const voice = button("Dictate", () => {
    if (listening) {
      listening.stop();
      return;
    }
    if (
      !confirm(
        "Start dictation? Your browser may send audio to its speech service. Review the text before sending.",
      )
    )
      return;
    const target = key("draft");
    const recognition = new Recognition();
    recognition.lang = navigator.language;
    recognition.onresult = (e) => {
      if (target !== key("draft")) return;
      draft.value = [draft.value, e.results[0][0].transcript]
        .filter(Boolean)
        .join(" ");
      draft.oninput();
    };
    recognition.onerror = (e) => report("Dictation stopped · " + e.error);
    recognition.onend = () => {
      listening = null;
      voice.textContent = "Dictate";
    };
    recognition.start();
    listening = recognition;
    voice.textContent = "Finish";
  });
  $("steer").before(voice);
}
$("files").onchange = () => {
  const files = [...$("files").files];
  $("attachments").replaceChildren();
  if (files.length)
    $("attachments").append(
      button(files.map((f) => f.name).join(", ") + " ×", () => {
        $("files").value = "";
        $("files").onchange();
      }),
    );
};
async function upload(file) {
  const meta = {
    name: file.name,
    sizeBytes: file.size,
    mimeType: file.type || "application/octet-stream",
    type: /^image\/(png|jpeg|gif|webp)$/.test(file.type) ? "image" : "file",
  };
  const ticket = await link.call("attachments.createUploadUrl", meta);
  const response = await fetch(ticket.relativeUrl, {
    method: "POST",
    body: file,
    redirect: "error",
  });
  if (!response.ok) throw Error("Upload failed for " + file.name);
  return { ...meta, id: ticket.attachmentId };
}
const sending = new Set();
function recover() {
  const id = current;
  const receipt = key("pending", id);
  const saved = localStorage[receipt];
  $("pending").replaceChildren();
  if (!saved) return;
  if (sending.has(id)) {
    $("pending").textContent = "Sending…";
    return;
  }
  $("pending").append(
    node("span", "Delivery unconfirmed. Check history."),
    button("Retry", () => deliver(JSON.parse(saved))),
    button("Dismiss", () => {
      delete localStorage[receipt];
      recover();
    }),
  );
}
async function deliver(payload) {
  const id = payload.threadId;
  if (sending.has(id)) return;
  const receipt = key("pending", id),
    savedDraft = key("draft", id);
  localStorage[receipt] = JSON.stringify(payload);
  sending.add(id);
  if (id === current) recover();
  try {
    await dispatch(payload);
    delete localStorage[receipt];
    if (localStorage[savedDraft] === payload.text)
      delete localStorage[savedDraft];
    if (current === id) {
      if (draft.value === payload.text) draft.value = "";
      $("files").value = "";
      $("files").onchange();
      selection = null;
      feed.scrollTop = feed.scrollHeight;
    }
  } catch (e) {
    if (e.rejected) delete localStorage[receipt];
    throw e;
  } finally {
    sending.delete(id);
    if (current === id) recover();
  }
}
let preparing = false;
async function send(steer) {
  if (preparing || localStorage[key("pending")]) return;
  const t = selected(),
    text = draft.value,
    files = [...$("files").files],
    modelSelection = selection;
  if (!text.trim() && !files.length) return;
  if (files.length > 16) throw Error("Choose up to 16 files.");
  preparing = true;
  try {
    const attachments = [];
    for (const file of files) attachments.push(await upload(file));
    if (current !== t.id) throw Error("Session changed. Message not sent.");
    await deliver({
      type: "message.dispatch",
      commandId: uuid(),
      messageId: uuid(),
      threadId: t.id,
      text,
      attachments,
      modelSelection,
      dispatchMode: steer
        ? { type: "steer_active", targetRunId: t.activeRunId }
        : { type: t.activeRunId ? "queue_after_active" : "start_immediately" },
    });
  } finally {
    preparing = false;
  }
}
$("send").onclick = action(() => send(false));
$("steer").onclick = action(() => send(true));
$("new").onclick = () => {
  const folder = node("select"),
    model = node("select"),
    prompt = node("textarea"),
    plan = node("input");
  plan.type = "checkbox";
  const label = node("label", "Plan first");
  label.prepend(plan);
  for (const p of catalog.projects.values())
    folder.add(new Option(p.workspaceRoot, p.id));
  if (selected()) folder.value = selected().projectId;
  models(model, selected()?.modelSelection);
  prompt.placeholder = "First message";
  const start = button(
    "Start Session",
    async () => {
      if (!folder.value || !model.value || !prompt.value.trim())
        throw Error("Select a Project, model and first message.");
      const pending = key("launch", "");
      const payload = JSON.parse(localStorage[pending] || "null") || {
        type: "thread.create",
        commandId: uuid(),
        threadId: uuid(),
        projectId: folder.value,
        modelSelection: JSON.parse(model.value),
        interactionMode: plan.checked ? "plan" : "default",
        runtimeMode: "approval-required",
        initialMessage: { messageId: uuid(), text: prompt.value },
      };
      localStorage[pending] = JSON.stringify(payload);
      start.disabled = true;
      try {
        await dispatch(payload);
        delete localStorage[pending];
        close();
        openSession(null);
        localStorage[key("last", "")] = payload.threadId;
        current = payload.threadId;
        reconnect();
      } catch (e) {
        if (e.rejected) delete localStorage[pending];
        else close();
        throw e;
      } finally {
        start.disabled = false;
      }
    },
    "primary",
  );
  const pending = key("launch", "");
  if (localStorage[pending]) {
    const p = JSON.parse(localStorage[pending]);
    folder.value = p.projectId;
    model.value = JSON.stringify(p.modelSelection);
    prompt.value = p.initialMessage.text;
    plan.checked = p.interactionMode === "plan";
    folder.disabled = model.disabled = prompt.disabled = plan.disabled = true;
    start.textContent = "Retry unconfirmed Session";
  }
  show(
    "New Session",
    node("small", "Project"),
    folder,
    node("small", "Model"),
    model,
    prompt,
    label,
    start,
  );
  if (localStorage[pending])
    panel.append(
      button("Discard local request", () => {
        delete localStorage[pending];
        close();
      }),
    );
};
$("more").onclick = () => {
  const t = selected();
  function option(name, fn) {
    panel.append(
      button(name, async () => {
        close();
        await fn();
      }),
    );
  }
  show(t.title, node("small", t.worktreePath || project(t)?.workspaceRoot));
  option(t.pinnedAt ? "Remove Star" : "Star", () =>
    command(t.pinnedAt ? "thread.unpin" : "thread.pin"),
  );
  option("Mark unread", async () => {
    await command("thread.mark-unread");
    openSession(null);
  });
  option(t.snoozedUntil ? "Wake" : "Snooze for one hour", () =>
    command(t.snoozedUntil ? "thread.unsnooze" : "thread.snooze", {
      snoozedUntil: new Date(Date.now() + 3600000).toISOString(),
    }),
  );
  option("Show shared draft", () => control("!draft"));
  option("Share current draft", () => {
    if (draft.value.trim() && confirm("Replace the shared draft?"))
      return control("!draft " + draft.value);
  });
  for (const [name, text] of [
    ["Fork Session", "!fork"],
    ["More commands", "!help"],
    ["Reading link", "!read"],
  ])
    option(name, () => control(text));
  option("Related Sessions", async () => {
    const { threads } = await link.call("orchestration.getThreadFamily", {
      threadId: t.id,
    });
    if (current !== t.id) return;
    const related = threads.filter((row) => row.id !== t.id);
    show(
      "Related Sessions",
      node(
        "small",
        related.length ? "Choose a Session" : "No related Sessions",
      ),
    );
    for (const row of related)
      panel.append(
        button(row.title + " · " + row.status, async () => {
          if (catalog.sessions.has(row.id)) {
            close();
            openSession(row.id);
            return;
          }
          const p = await link.call("orchestration.getThreadProjection", {
            threadId: row.id,
          });
          if (current === t.id)
            show(
              row.title,
              ...p.turnItems
                .filter((item) => item.status !== "pending")
                .map(turn),
            );
        }),
      );
  });
  if (scope.includes("settings:write"))
    option("Permissions · " + t.runtimeMode, () =>
      show(
        "Permissions",
        ...[
          "approval-required",
          "auto-accept-edits",
          "auto",
          "full-access",
        ].map((runtimeMode) =>
          button(runtimeMode, async () => {
            if (confirm("Change this Session to " + runtimeMode + "?")) {
              await command("thread.runtime-mode.set", { runtimeMode });
              close();
            }
          }),
        ),
      ),
    );
  if (scope.includes("filesystem:read")) {
    option("Browse files", () => files());
    option("Git and changes", git);
  }
  if (scope.includes("terminal:operate")) {
    option("Terminal", terminal);
    option("Shared previews", previews);
  }
  option("Archive", () => {
    if (confirm("Archive this Session?")) return command("thread.archive");
  });
};
function source(method, extra = {}) {
  const t = selected();
  return link.call(method, {
    projectId: t.projectId,
    cwd: t.worktreePath || project(t)?.workspaceRoot,
    ...extra,
  });
}
async function files(directoryPath = "") {
  const { entries, truncated } = await source("projects.listEntries", {
    directoryPath,
  });
  show(directoryPath || "Files");
  if (directoryPath)
    panel.append(
      button("↑ Parent", () =>
        files(directoryPath.split("/").slice(0, -1).join("/")),
      ),
    );
  for (const { path, kind } of entries)
    panel.append(
      button((kind === "directory" ? "▸ " : "") + path.split("/").at(-1), () =>
        kind === "directory" ? files(path) : edit(path),
      ),
    );
  if (truncated) panel.append(node("p", "Listing truncated"));
}
async function edit(relativePath) {
  const { contents } = await source("projects.readFile", { relativePath });
  const editor = node("textarea", "", "editor");
  editor.value = contents;
  editor.spellcheck = false;
  const hash = await crypto.subtle.digest(
    "SHA-256",
    new TextEncoder().encode(contents),
  );
  const revision =
    contents.length +
    ":" +
    Array.from(new Uint8Array(hash), (v) =>
      v.toString(16).padStart(2, "0"),
    ).join("");
  show(
    relativePath,
    editor,
    button(
      "Save changes",
      async () => {
        if (confirm("Write changes to " + relativePath + "?")) {
          await source("projects.writeFile", {
            relativePath,
            contents: editor.value,
            ifRevisions: [revision],
          });
          close();
          report("Saved");
        }
      },
      "primary",
    ),
  );
}
async function git() {
  const status = await source("vcs.refreshStatus");
  const tree = status.workingTree;
  show(
    status.refName || "Detached HEAD",
    node(
      "small",
      status.aheadCount +
        " ahead · " +
        status.behindCount +
        " behind · +" +
        tree.insertions +
        " −" +
        tree.deletions,
    ),
  );
  panel.append(
    button("Review diff", async () => {
      const { sources } = await source("review.getDiffPreview", {
        sourceKind: "working-tree",
      });
      show("Working tree", node("pre", sources[0]?.diff || "No changes"));
    }),
  );
  const chosen = [];
  for (const file of tree.files) {
    const entry = node("div", "", "row"),
      check = node("input");
    check.type = "checkbox";
    check.setAttribute("aria-label", "Include " + file.path);
    chosen.push({ check, file });
    entry.append(
      check,
      button(file.path + "  +" + file.insertions + " −" + file.deletions, () =>
        edit(file.path),
      ),
    );
    panel.append(entry);
  }
  const message = node("textarea");
  message.placeholder = "Commit message";
  if (chosen.length)
    panel.append(
      message,
      button("Commit selected", async () => {
        const filePaths = chosen
          .filter((x) => x.check.checked)
          .map((x) => x.file.path);
        if (!filePaths.length || !message.value.trim())
          throw Error("Choose files and enter a commit message.");
        if (
          confirm(
            "Commit current contents on " +
              status.refName +
              "?\n" +
              filePaths.join("\n"),
          )
        ) {
          await source("git.runStackedAction", {
            actionId: uuid(),
            action: "commit",
            expectedBranch: status.refName,
            commitMessage: message.value,
            filePaths,
          });
          await git();
        }
      }),
    );
  if (status.hasUpstream)
    panel.append(
      button("Push", async () => {
        if (confirm("Push " + status.refName + " to its upstream?")) {
          await source("git.runStackedAction", {
            action: "push",
            actionId: uuid(),
            expectedBranch: status.refName,
          });
          await git();
        }
      }),
    );
}
function terminal() {
  const p = {
    threadId: current,
    terminalId: "mobile",
    cwd: project(selected())?.workspaceRoot || ".",
    cols: 80,
    rows: 24,
  };
  const output = node("pre", "", "terminal"),
    input = node("input");
  input.placeholder = "Shell command";
  input.autocapitalize = "off";
  input.spellcheck = false;
  const write = (data) => link.call("terminal.write", { ...p, data });
  const run = button("Run", async () => {
    const line = input.value;
    await write(line + "\r");
    if (input.value === line) input.value = "";
  });
  input.onkeydown = (e) => {
    if (e.key === "Enter") run.click();
  };
  show(
    "Terminal",
    output,
    input,
    run,
    button("Ctrl C", () => write("\x03")),
    button("End shell", async () => {
      await link.call("terminal.close", p);
      close();
    }),
  );
  clean = link.subscribe("terminal.attach", p, (events) => {
    for (const e of events) {
      const text =
        e.type === "snapshot"
          ? e.snapshot.history
          : output.textContent + (e.data || "\n[Exited]");
      output.textContent = text
        .slice(-100000)
        .replace(/\x1b\[[0-9;?]*[a-zA-Z]/g, "");
    }
    output.scrollTop = output.scrollHeight;
  });
}
async function previews() {
  const threadId = current;
  const { sessions } = await link.call("preview.list", { threadId });
  show(
    "Shared previews",
    node(
      "small",
      sessions.length
        ? "Select a live view"
        : "No tabs shared from this Session",
    ),
  );
  for (const tab of sessions)
    panel.append(
      button(tab.navStatus.url, async () => {
        const { ticket } = await http("/api/auth/websocket-ticket/media", {
          method: "POST",
        });
        const image = node("img");
        image.alt = "Waiting for preview…";
        show("Live view", image);
        const socket = new WebSocket(
          "/api/preview-stream/ws?" +
            new URLSearchParams({
              wsTicket: ticket,
              threadId,
              tabId: tab.tabId,
            }),
        );
        let url;
        socket.onmessage = (e) => {
          if (typeof e.data === "string") return;
          if (url) URL.revokeObjectURL(url);
          url = URL.createObjectURL(new Blob([e.data], { type: "image/jpeg" }));
          image.src = url;
          socket.send('{"type":"ack"}');
        };
        socket.onclose = () => {
          if (image.isConnected) report("Preview closed. Reopen to refresh.");
        };
        clean = () => {
          socket.close();
          if (url) URL.revokeObjectURL(url);
        };
      }),
    );
}
if ("serviceWorker" in navigator)
  navigator.serviceWorker.register("/worker.js").catch(report);
reconnect();
