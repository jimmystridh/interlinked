import { el, icon, button, copy } from "./dom.js";
import { render as markdown, diff } from "./markdown.js";

const verbs = {
  command_execution: ["terminal", "Ran", "command"],
  file_change: ["edit", "Edited", "file"],
  file_search: ["search", "Searched", "time"],
  subagent: ["task", "Delegated", "task"],
  dynamic_tool: ["settings", "Used", "tool"],
};
const isRead = (item) =>
  item.type === "dynamic_tool" && item.toolName === "Read";
const isMessage = (item) => item.type.endsWith("_message");
export const isTool = (item) => item.type in verbs;
export const isRequest = (item) =>
  item.status === "pending" &&
  ["approval_request", "user_input_request"].includes(item.type);

const text = (value) =>
  typeof value === "string"
    ? value
    : value == null
      ? ""
      : JSON.stringify(value, null, 2);

function describe(item) {
  if (isRead(item)) return ["file", "Read", item.input?.file_path ?? ""];
  const [symbol, verb] = verbs[item.type];
  const target =
    item.fileName ??
    item.pattern ??
    (item.type === "subagent" ? item.prompt : null) ??
    (item.type === "dynamic_tool"
      ? [item.toolName, text(item.input)].filter(Boolean).join(" ")
      : text(item.input));
  return [symbol, item.type === "dynamic_tool" ? "" : verb, target];
}

export function summarize(items) {
  const counts = new Map();
  for (const item of items) {
    const kind = isRead(item) ? "read" : item.type;
    counts.set(kind, (counts.get(kind) ?? 0) + 1);
  }
  const parts = [...counts].map(([kind, count]) => {
    const [verb, noun] =
      kind === "read" ? ["Read", "file"] : verbs[kind].slice(1);
    return `${verb} ${count} ${noun}${count === 1 ? "" : "s"}`;
  });
  const line = parts.join(", ");
  return line.replace(/, ([A-Z])/g, (_, letter) => ", " + letter.toLowerCase());
}

/** Consecutive Tool calls become one collapsed group, as on the Mac. */
export function blocks(items) {
  const result = [];
  for (const item of items) {
    if (isRequest(item)) continue;
    const last = result.at(-1);
    if (!isTool(item)) result.push({ id: item.id, kind: "item", item });
    else if (last?.kind === "steps") last.items.push(item);
    else result.push({ id: "steps-" + item.id, kind: "steps", items: [item] });
  }
  return result;
}

function detail(item) {
  const output = item.output ?? item.result;
  return [
    ["command_execution", "subagent"].includes(item.type) &&
      el(
        "pre",
        { class: "input" },
        item.type === "subagent" ? item.prompt : text(item.input),
      ),
    item.type === "dynamic_tool" &&
      !isRead(item) &&
      item.input &&
      el("pre", { class: "input" }, text(item.input)),
    item.diffStr && el("pre", { class: "diff" }, diff(item.diffStr)),
    output && el("pre", {}, text(output)),
    item.exitCode
      ? el("small", { class: "failed" }, "Exit code " + item.exitCode)
      : null,
  ];
}

function step(item, actions) {
  const [symbol, verb, target] = describe(item);
  const body = el("div", { class: "step-body" });
  const omitted = item.outputOmitted || item.resultOmitted;
  const fill = async () => {
    body.replaceChildren(...detail(item).filter(Boolean));
    if (item.childThreadId)
      body.append(
        button("Open subagent", () => actions.child(item), {
          symbol: "chevron",
        }),
      );
    if (omitted) {
      const loading = el("small", {}, "Loading output…");
      body.append(loading);
      const full = await actions.load(item);
      if (full) body.replaceChildren(...detail(full).filter(Boolean));
      else loading.textContent = "Output unavailable";
    }
    if (!body.childNodes.length) body.append(el("small", {}, "No output"));
  };
  const node = el(
    "details",
    { class: "step " + item.status },
    el(
      "summary",
      {},
      icon(symbol),
      el(
        "span",
        { class: "step-label" },
        verb && el("span", {}, verb + " "),
        el("code", {}, target),
      ),
      item.additions || item.deletions
        ? el(
            "small",
            { class: "stat" },
            el("ins", {}, "+" + item.additions),
            " ",
            el("del", {}, "−" + item.deletions),
          )
        : null,
      item.status === "running"
        ? el("i", { class: "spinner" })
        : item.status === "failed"
          ? icon("warning", "failed")
          : null,
    ),
    body,
  );
  node.ontoggle = () => {
    if (node.open && !body.childNodes.length) fill().catch(actions.report);
  };
  return node;
}

function steps(actions) {
  const label = el("span", {});
  const state = el("span", { class: "state" });
  const body = el("div", { class: "steps-body" });
  const node = el(
    "details",
    { class: "steps" },
    el(
      "summary",
      {},
      icon("terminal"),
      label,
      state,
      icon("chevron", "chevron"),
    ),
    body,
  );
  const known = new Map();
  node.update = ({ items }) => {
    const running = items.find((item) => item.status === "running");
    const failed = items.filter((item) => item.status === "failed").length;
    label.textContent = running
      ? describe(running).slice(1).filter(Boolean).join(" ")
      : summarize(items);
    state.replaceChildren(
      ...(running
        ? [el("i", { class: "spinner" })]
        : failed
          ? [el("small", { class: "failed" }, failed + " failed")]
          : []),
    );
    const rows = items.map((item) => {
      const signature = JSON.stringify(item);
      const old = known.get(item.id);
      if (old?.signature === signature) return old.row;
      const row = step(item, actions);
      if (old?.row.open) row.open = true;
      known.set(item.id, { signature, row });
      return row;
    });
    rows.forEach((row, i) => {
      if (body.children[i] !== row)
        body.insertBefore(row, body.children[i] ?? null);
    });
    while (body.children.length > rows.length) body.lastChild.remove();
  };
  return node;
}

function message(first, actions) {
  const user = first.type === "user_message";
  const content = el("div", { class: "markdown" });
  const files = el("div", { class: "files" });
  const tools = el("div", { class: "message-tools" });
  const node = el(
    "article",
    { class: user ? "user" : "assistant" },
    el("div", { class: "bubble" }, content, files),
    tools,
  );
  node.update = ({ item }) => {
    if (user) content.textContent = item.text;
    else markdown(content, item.markdown ?? item.text);
    node.classList.toggle("streaming", !!item.streaming);
    files.replaceChildren(
      ...(item.attachments ?? []).map((file) =>
        button(file.name, () => actions.download(file), { symbol: "file" }),
      ),
    );
    tools.replaceChildren(
      ...(item.streaming
        ? []
        : [
            el(
              "button",
              {
                type: "button",
                "aria-label": "Copy message",
                onclick: () => copy(item.text),
              },
              icon("copy"),
            ),
            el(
              "time",
              {},
              new Date(item.startedAt).toLocaleTimeString([], {
                hour: "2-digit",
                minute: "2-digit",
              }),
            ),
          ]),
    );
  };
  return node;
}

function other() {
  const node = el("article", { class: "notice" });
  node.update = ({ item }) => {
    const answers = Object.values(item.answers ?? {})
      .flat()
      .join(", ");
    node.replaceChildren(
      ...(item.questions
        ? [el("small", {}, item.questions[0].question), el("p", {}, answers)]
        : [
            el(
              "p",
              {},
              item.message ??
                item.reason ??
                item.title ??
                item.type.replaceAll("_", " "),
            ),
          ]),
    );
  };
  return node;
}

/** Updates the feed in place, keeping the element of every block that is still there. */
export function render(feed, items, actions, before = []) {
  const known = new Map(
    [...feed.children].map((node) => [node.dataset.id, node]),
  );
  const rows = blocks(items).map((block) => {
    let node = known.get(block.id);
    if (!node) {
      node =
        block.kind === "steps"
          ? steps(actions)
          : isMessage(block.item)
            ? message(block.item, actions)
            : other();
      node.dataset.id = block.id;
    }
    const signature = JSON.stringify(block);
    if (node.signature !== signature) node.update(block);
    node.signature = signature;
    return node;
  });
  const wanted = [...before, ...rows];
  wanted.forEach((row, i) => {
    if (feed.children[i] !== row)
      feed.insertBefore(row, feed.children[i] ?? null);
  });
  while (feed.children.length > wanted.length) feed.lastChild.remove();
}

/** The approval or question an agent waits for. */
export function request(item, respond) {
  const reply = (extra) => () =>
    respond({ requestId: item.requestId, ...extra }, item.threadId);
  if (item.type === "approval_request") {
    return [
      el("strong", {}, item.reason || item.title || "Allow this?"),
      item.prompt && el("pre", {}, item.prompt),
      el(
        "div",
        { class: "buttons" },
        item.options.map((option) =>
          button(option.label, reply({ decision: option.decision }), {
            class: option.decision === "accept" ? "primary" : "",
          }),
        ),
      ),
    ];
  }
  const [question] = item.questions;
  const chosen = new Set();
  const answer = el("textarea", {
    rows: 1,
    placeholder: "Write an answer…",
    "aria-label": "Answer",
  });
  const submit = button(
    "Answer",
    () => {
      const custom = answer.value.trim();
      const values = [...chosen];
      if (custom) {
        if (!question.multiSelect) values.length = 0;
        values.push(custom);
      }
      if (!values.length) throw Error("Choose or write an answer first.");
      return reply({ answers: { [question.id]: values } })();
    },
    { class: "primary" },
  );
  const options = question.options.map((option) => {
    const row = el(
      "button",
      {
        type: "button",
        class: "option",
        "aria-pressed": "false",
        onclick: () => {
          if (!question.multiSelect)
            return reply({ answers: { [question.id]: [option.label] } })();
          const on = !chosen.delete(option.label);
          if (on) chosen.add(option.label);
          row.setAttribute("aria-pressed", String(on));
        },
      },
      el("span", {}, option.label),
      option.description !== option.label &&
        el("small", {}, option.description),
    );
    return row;
  });
  return [
    question.header !== "Question" && el("small", {}, question.header),
    el("strong", {}, question.question),
    options,
    question.allowCustomAnswer && answer,
    el(
      "div",
      { class: "buttons" },
      button("Decline", reply({ decision: "decline" })),
      (question.allowCustomAnswer || question.multiSelect) && submit,
    ),
  ];
}
