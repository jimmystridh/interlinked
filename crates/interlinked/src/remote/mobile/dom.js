export const $ = (id) => document.getElementById(id);

const append = (parent, children) => {
  for (const child of children.flat(Infinity))
    if (
      child !== null &&
      child !== undefined &&
      child !== false &&
      child !== ""
    )
      parent.append(child);
  return parent;
};

/** Builds an element. Text always goes in as text, never as markup. */
export function el(tag, props = {}, ...children) {
  const node = document.createElement(tag);
  for (const [name, value] of Object.entries(props)) {
    if (value === undefined || value === null || value === false) continue;
    if (name === "class") node.className = value;
    else if (name.startsWith("on")) node[name] = guard(value);
    else if (name in node && name !== "autocorrect") node[name] = value;
    else node.setAttribute(name, value === true ? "" : value);
  }
  return append(node, children);
}

export function icon(name, extra = "") {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("class", "icon " + extra);
  svg.setAttribute("aria-hidden", "true");
  const use = document.createElementNS(ns, "use");
  use.setAttribute("href", "/icons.svg#" + name);
  svg.append(use);
  return svg;
}

let toastTimer;
export function toast(message) {
  const box = $("toast");
  const open = [...document.querySelectorAll("dialog[open]")].at(-1);
  (open ?? document.body).append(box);
  box.textContent = message?.message ?? String(message);
  box.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (box.hidden = true), 5000);
}

/** Shows an action's error, and ignores further taps until it is done. */
export function guard(action) {
  let busy = false;
  return async function (event) {
    if (busy) return;
    const button = event?.currentTarget;
    try {
      const result = action.call(this, event);
      if (!result?.then) return;
      busy = true;
      button?.setAttribute?.("aria-busy", "true");
      await result;
    } catch (error) {
      toast(error);
    } finally {
      busy = false;
      button?.removeAttribute?.("aria-busy");
    }
  };
}

export function button(label, onclick, props = {}) {
  const { symbol, ...rest } = props;
  return el(
    "button",
    { type: "button", onclick, ...rest },
    symbol && icon(symbol),
    label && el("span", {}, label),
  );
}

export function iconButton(symbol, label, onclick, extra = "") {
  return el(
    "button",
    {
      type: "button",
      class: "icon-button " + extra,
      "aria-label": label,
      onclick,
    },
    icon(symbol),
  );
}

/** A row in a sheet: icon, title, detail and something on the right. */
export function item(symbol, title, detail, onclick, end) {
  return el(
    "button",
    { type: "button", class: "item", onclick },
    symbol && icon(symbol),
    el(
      "span",
      { class: "item-text" },
      el("span", {}, title),
      detail && el("small", {}, detail),
    ),
    end,
  );
}

const layers = [];

function dismiss(dialog) {
  const index = layers.findIndex((layer) => layer.dialog === dialog);
  if (index < 0) return;
  const [layer] = layers.splice(index, 1);
  layer.onclose?.();
  const notice = dialog.querySelector("#toast");
  if (notice) document.body.append(notice);
  dialog.close();
  dialog.remove();
}

export function closeSheets() {
  for (const { dialog } of [...layers]) dismiss(dialog);
}

/** Opens a sheet over the page: from the bottom on a phone, centred on a larger screen. */
export function sheet(title, options = {}, ...children) {
  const heading = el("strong", {}, title);
  const actions = el("div", { class: "sheet-actions" }, options.actions ?? []);
  const body = append(el("div", { class: "sheet-body" }), children);
  const dialog = el(
    "dialog",
    { class: "sheet " + (options.class ?? "") },
    el(
      "header",
      {},
      options.back && iconButton("back", "Back", options.back),
      heading,
      actions,
      iconButton("close", "Close", () => dismiss(dialog)),
    ),
    body,
  );
  dialog.oncancel = (event) => {
    event.preventDefault();
    dismiss(dialog);
  };
  dialog.onclick = (event) => {
    if (event.target === dialog) dismiss(dialog);
  };
  document.body.append(dialog);
  layers.push({ dialog, onclose: options.onclose });
  dialog.showModal();
  dialog.focus();
  return {
    body,
    actions,
    get open() {
      return dialog.open;
    },
    title(text) {
      heading.textContent = text;
    },
    show(...content) {
      body.replaceChildren();
      append(body, content);
      body.scrollTop = 0;
    },
    close: () => dismiss(dialog),
  };
}

/** Asks before something that is hard to undo. */
export function ask(title, detail, label, danger = false) {
  return new Promise((resolve) => {
    let answer = false;
    const box = sheet(
      title,
      { class: "ask", onclose: () => resolve(answer) },
      detail && el("p", {}, detail),
      el(
        "div",
        { class: "buttons" },
        button("Cancel", () => box.close()),
        button(
          label,
          () => {
            answer = true;
            box.close();
          },
          { class: danger ? "danger" : "primary" },
        ),
      ),
    );
  });
}

export async function copy(text) {
  await navigator.clipboard.writeText(text);
  toast("Copied");
}

const units = [
  [60, 60, "m"],
  [3600, 24, "h"],
  [86400, 7, "d"],
  [604800, 52, "w"],
];
export function ago(at, now = Date.now()) {
  const seconds = Math.max(0, (now - Date.parse(at)) / 1000);
  if (seconds < 60) return "now";
  for (const [size, limit, unit] of units)
    if (seconds / size < limit) return Math.floor(seconds / size) + unit;
  return Math.floor(seconds / 31449600) + "y";
}
