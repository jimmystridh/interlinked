import { lexer } from "./vendor/marked.js";
import { el, icon, copy } from "./dom.js";

/** Local files that an agent links to. The app decides whether it can open one. */
let openFile = () => false;
export function onFile(handler) {
  openFile = handler;
}

function link(token) {
  const text = inline(token.tokens ?? [], token.text);
  const target = token.href ?? "";
  if (/^(https?:|mailto:)/i.test(target))
    return el(
      "a",
      { href: target, target: "_blank", rel: "noopener noreferrer" },
      text,
    );
  if (/^[a-z][a-z0-9+.-]*:/i.test(target) || target.startsWith("#"))
    return el("span", {}, text);
  let path = target;
  try {
    path = decodeURI(target);
  } catch {}
  return el(
    "button",
    {
      type: "button",
      class: "file-link",
      onclick: () => openFile(path.replace(/(#L|:)\d+.*$/, "")),
    },
    text,
  );
}

function inline(tokens, fallback = "") {
  if (!tokens.length) return [fallback];
  return tokens.map((token) => {
    switch (token.type) {
      case "strong":
      case "em":
      case "del":
        return el(token.type, {}, inline(token.tokens));
      case "codespan":
        return el("code", {}, token.text);
      case "br":
        return el("br");
      case "link":
        return link(token);
      case "image":
        return link({ href: token.href, text: token.text || token.href });
      case "text":
      case "paragraph":
        return token.tokens?.length ? inline(token.tokens) : token.text;
      default:
        return token.text ?? token.raw;
    }
  });
}

/** Unified diffs with a colour per line. */
export function diff(text) {
  return text
    .replace(/\n$/, "")
    .split("\n")
    .filter(
      (line) =>
        !/^(diff --git|index |--- |\+\+\+ |new file|deleted file)/.test(line),
    )
    .map((line) => {
      const kind = { "+": "add", "-": "remove", "@": "hunk" }[line[0]] ?? "";
      return el("span", { class: "line " + kind }, line || " ");
    });
}

export function code(text, language = "") {
  return el(
    "figure",
    { class: "code" },
    el(
      "figcaption",
      {},
      el("span", {}, language || "text"),
      el(
        "button",
        {
          type: "button",
          "aria-label": "Copy code",
          onclick: () => copy(text),
        },
        icon("copy"),
      ),
    ),
    el("pre", {}, language === "diff" ? diff(text) : text),
  );
}

function list(token) {
  const items = token.items.map((entry) =>
    el(
      "li",
      { class: entry.task ? "task" : "" },
      entry.task &&
        el("span", { class: "tick" }, entry.checked ? icon("check") : ""),
      entry.tokens.filter((part) => part.type !== "checkbox").map(block),
    ),
  );
  return el(
    token.ordered ? "ol" : "ul",
    { start: token.ordered ? token.start || 1 : undefined },
    items,
  );
}

function table(token) {
  const cells = (tag, row) =>
    row.map((cell, i) =>
      el(
        tag,
        { style: token.align[i] ? "text-align:" + token.align[i] : undefined },
        inline(cell.tokens, cell.text),
      ),
    );
  return el(
    "div",
    { class: "table" },
    el(
      "table",
      {},
      el("thead", {}, el("tr", {}, cells("th", token.header))),
      el(
        "tbody",
        {},
        token.rows.map((row) => el("tr", {}, cells("td", row))),
      ),
    ),
  );
}

function block(token) {
  switch (token.type) {
    case "space":
    case "def":
      return null;
    case "heading":
      return el(
        "h" + Math.min(token.depth + 1, 5),
        {},
        inline(token.tokens, token.text),
      );
    case "code":
      return code(token.text, token.lang?.split(/\s/)[0]);
    case "blockquote":
      return el("blockquote", {}, token.tokens.map(block));
    case "list":
      return list(token);
    case "table":
      return table(token);
    case "hr":
      return el("hr");
    case "text":
      return el("span", {}, inline(token.tokens ?? [], token.text));
    case "paragraph":
      return el("p", {}, inline(token.tokens, token.text));
    default:
      return el("p", {}, token.text ?? token.raw);
  }
}

/** Renders into `target` and leaves the blocks that didn't change alone, so a reply that is
 *  still being written doesn't flicker or lose a text selection. */
export function render(target, text) {
  const tokens = lexer(text).filter(
    (token) => !["space", "def"].includes(token.type),
  );
  const previous = target.blocks ?? [];
  let same = 0;
  while (same < tokens.length && previous[same] === tokens[same].raw) same++;
  while (target.children.length > same) target.lastChild.remove();
  target.append(...tokens.slice(same).map(block));
  target.blocks = tokens.map((token) => token.raw);
  return target;
}
