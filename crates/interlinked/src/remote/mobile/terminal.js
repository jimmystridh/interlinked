import { $, el, iconButton, sheet, item, copy, toast, ask } from "./dom.js";

const KEYS = [
  ["Esc", "\x1b"],
  ["Tab", "\t"],
  ["Ctrl", null],
  ["←", "D"],
  ["↑", "A"],
  ["↓", "B"],
  ["→", "C"],
  ["^C", "\x03"],
  ["|", "|"],
  ["/", "/"],
  ["-", "-"],
  ["~", "~"],
  ["PgUp", "\x1b[5~"],
  ["PgDn", "\x1b[6~"],
  ["^D", "\x04"],
  ["^R", "\x12"],
  ["^Z", "\x1a"],
];
const REPEATS = new Set(["←", "↑", "↓", "→", "PgUp", "PgDn"]);
const SIZES = [9, 10, 11, 12, 13, 14, 16, 18];

let loading;
function load() {
  const script = (src) =>
    new Promise((resolve, reject) =>
      document.head.append(
        el("script", {
          src,
          onload: resolve,
          onerror: () => reject(Error("Could not load the terminal.")),
        }),
      ),
    );
  loading ??= Promise.all([
    script("/vendor/xterm.js"),
    script("/vendor/addon-fit.js"),
    new Promise((resolve) =>
      document.head.append(
        el("link", {
          rel: "stylesheet",
          href: "/vendor/xterm.css",
          onload: resolve,
          onerror: resolve,
        }),
      ),
    ),
    document.fonts.load('13px "IBM Plex Mono"').catch(() => {}),
  ]).catch((error) => {
    loading = null;
    throw error;
  });
  return loading;
}

function theme() {
  const style = getComputedStyle(document.documentElement);
  const color = (name) =>
    style
      .getPropertyValue("--" + name)
      .trim()
      .slice(0, 7);
  const dark = matchMedia("(prefers-color-scheme: dark)").matches;
  const [normal, bright] = dark ? [500, 400] : [800, 700];
  const palette = {
    background: color("v2-background-bg-base"),
    foreground: color("v2-text-text-base"),
    cursor: color("v2-text-text-accent"),
    cursorAccent: color("v2-background-bg-base"),
    selectionBackground: color("v2-background-bg-accent") + "66",
    black: color(dark ? "v2-grey-800" : "v2-grey-1100"),
    brightBlack: color("v2-text-text-faint"),
    white: color(dark ? "v2-grey-300" : "v2-grey-700"),
    brightWhite: color("v2-text-text-base"),
  };
  for (const [name, hue] of [
    ["red", "red"],
    ["green", "green"],
    ["yellow", "yellow"],
    ["blue", "blue"],
    ["magenta", "purple"],
    ["cyan", "cyan"],
  ]) {
    palette[name] = color(`v2-${hue}-${normal}`);
    palette["bright" + name[0].toUpperCase() + name.slice(1)] = color(
      `v2-${hue}-${bright}`,
    );
  }
  return palette;
}

/** One shell of a Session, kept by the host. Closing this view leaves it running. */
export class TerminalView {
  constructor(link, leave) {
    this.link = link;
    this.leave = leave;
    $("terminal-back").onclick = () => leave();
    $("terminal-more").onclick = () => this.menu();
    $("terminal-keys").replaceChildren(
      iconButton(
        "keyboard",
        "Show or hide keyboard",
        () => this.toggleKeyboard(),
        "key",
      ),
      ...KEYS.map(([label, data]) => this.key(label, data)),
      el(
        "button",
        { type: "button", class: "key", onclick: () => this.paste() },
        "Paste",
      ),
    );
    matchMedia("(prefers-color-scheme: dark)").addEventListener(
      "change",
      () => {
        if (this.term) this.term.options.theme = theme();
      },
    );
    new ResizeObserver(() => this.fit()).observe($("terminal-screen"));
  }

  get open() {
    return !$("terminal").hidden;
  }

  async show(session, folder) {
    this.session = session;
    $("terminal-folder").textContent = folder;
    $("terminal").hidden = false;
    $("terminal-status").textContent = "Starting…";
    await load();
    if (!this.open || this.session !== session) return;
    this.dispose();
    const term = (this.term = new window.Terminal({
      fontFamily: '"IBM Plex Mono", ui-monospace, monospace',
      fontSize:
        Number(localStorage.terminalSize) || (innerWidth < 600 ? 11 : 13),
      lineHeight: 1.2,
      scrollback: 5000,
      cursorBlink: true,
      macOptionIsMeta: true,
      theme: theme(),
    }));
    this.fitter = new window.FitAddon.FitAddon();
    term.loadAddon(this.fitter);
    term.open($("terminal-screen"));
    Object.assign(term.textarea, {
      autocapitalize: "off",
      autocomplete: "off",
      spellcheck: false,
    });
    term.textarea.setAttribute("autocorrect", "off");
    term.textarea.setAttribute("enterkeyhint", "enter");
    term.onData((data) => this.input(data));
    this.fit();
    this.attach();
    term.focus();
  }

  hide() {
    $("terminal").hidden = true;
    this.detach?.();
    this.detach = null;
    this.dispose();
    this.session = null;
  }

  dispose() {
    this.term?.dispose();
    this.term = null;
  }

  target(extra) {
    return { threadId: this.session, terminalId: "phone", ...extra };
  }

  size() {
    return { cols: this.term.cols, rows: this.term.rows };
  }

  /** Attaches again after a reconnect. The host replays the recent output. */
  attach(restart = false) {
    if (!this.term) return;
    this.detach?.();
    this.sent = JSON.stringify(this.size());
    try {
      this.detach = this.link.subscribe(
        "terminal.attach",
        this.target({ ...this.size(), restart }),
        (events) => events.forEach((event) => this.receive(event)),
        (error) => {
          $("terminal-status").textContent = error.message;
          toast(error);
        },
      );
    } catch {
      $("terminal-status").textContent = "Reconnecting…";
    }
  }

  receive(event) {
    const { term } = this;
    if (!term) return;
    if (event.type === "snapshot") {
      // Old output can hold terminal queries. Answering them again would type into the shell.
      this.replaying = true;
      term.reset();
      term.write(event.snapshot.history, () => (this.replaying = false));
      this.ended(event.snapshot.error);
    } else if (event.type === "output") term.write(event.data);
    else this.ended(event.type === "closed" ? "Shell closed" : "Shell ended");
  }

  ended(reason) {
    this.exited = !!reason;
    $("terminal-status").textContent = reason ? "Shell ended" : "";
    $("terminal-restart").hidden = !reason;
    $("terminal-restart").onclick = () => this.attach(true);
  }

  input(data) {
    if (this.replaying || this.exited) return;
    if (this.control && data.length === 1) {
      data = String.fromCharCode(data.toUpperCase().charCodeAt(0) & 31);
      this.setControl(false);
    }
    this.link.call("terminal.write", this.target({ data })).catch(toast);
  }

  setControl(on) {
    this.control = on;
    $("terminal-keys")
      .querySelector("[data-key=Ctrl]")
      .setAttribute("aria-pressed", String(on));
  }

  /** Acts on pointer down without taking focus, so the on-screen keyboard stays open. */
  key(label, data) {
    const press = () => {
      if (!this.term) return;
      if (label === "Ctrl") return this.setControl(!this.control);
      const arrow = /^[A-D]$/.test(data) && "←↑↓→".includes(label);
      this.input(
        arrow
          ? (this.term.modes.applicationCursorKeysMode ? "\x1bO" : "\x1b[") +
              data
          : data,
      );
    };
    const node = el(
      "button",
      { type: "button", class: "key", "data-key": label },
      label,
    );
    let start, held, repeat;
    const stop = () => {
      clearTimeout(held);
      clearInterval(repeat);
    };
    node.onmousedown = (event) => event.preventDefault();
    node.ontouchend = (event) => event.preventDefault();
    node.onpointerdown = (event) => {
      start = event.clientX;
      if (REPEATS.has(label))
        held = setTimeout(() => {
          start = null;
          press();
          repeat = setInterval(press, 60);
        }, 350);
    };
    node.onpointerup = (event) => {
      stop();
      if (start !== null && Math.abs(event.clientX - start) < 12) press();
    };
    node.onpointercancel = node.onpointerleave = stop;
    node.onkeydown = (event) => {
      if (["Enter", " "].includes(event.key)) {
        event.preventDefault();
        press();
      }
    };
    return node;
  }

  toggleKeyboard() {
    if (document.activeElement === this.term?.textarea) this.term.blur();
    else this.term?.focus();
  }

  async paste() {
    const text = await navigator.clipboard.readText();
    if (text) this.term?.paste(text);
    this.term?.focus();
  }

  fit() {
    if (!this.term || !this.open || !$("terminal-screen").clientHeight) return;
    this.fitter.fit();
    clearTimeout(this.resizing);
    this.resizing = setTimeout(() => {
      if (!this.term || this.exited) return;
      const size = JSON.stringify(this.size());
      if (size === this.sent) return;
      this.sent = size;
      try {
        this.link
          .call("terminal.resize", this.target(this.size()))
          .catch(() => {});
      } catch {}
    }, 120);
  }

  zoom(step) {
    const now = SIZES.indexOf(this.term.options.fontSize);
    const next = SIZES[Math.min(SIZES.length - 1, Math.max(0, now + step))];
    this.term.options.fontSize = localStorage.terminalSize = next;
    this.fit();
  }

  text() {
    const buffer = this.term.buffer.active;
    const lines = [];
    for (let i = 0; i < buffer.length; i++) {
      const line = buffer.getLine(i);
      const text = line.translateToString(true);
      if (line.isWrapped && lines.length) lines[lines.length - 1] += text;
      else lines.push(text);
    }
    return lines.join("\n").trimEnd();
  }

  menu() {
    if (!this.term) return;
    const box = sheet("Terminal", { onclose: () => this.fit() });
    const row = (symbol, title, detail, run) =>
      item(symbol, title, detail, () => {
        box.close();
        return run();
      });
    box.show(
      el(
        "div",
        { class: "stepper" },
        el("span", {}, "Text size"),
        iconButtonText("−", "Smaller text", () => this.zoom(-1)),
        iconButtonText("+", "Larger text", () => this.zoom(1)),
      ),
      row("copy", "Select and copy text", null, () => this.select()),
      row("reset", "Clear screen", null, () => this.input("\x0c")),
      row(
        "refresh",
        "Restart shell",
        "Ends what is running in it",
        async () => {
          if (
            !(await ask(
              "Restart the shell?",
              "Anything running in it stops.",
              "Restart",
              true,
            ))
          )
            return;
          await this.link.call("terminal.close", this.target());
          this.attach();
        },
      ),
      row("trash", "End shell", "Closes the terminal on the host", async () => {
        if (
          !(await ask(
            "End the shell?",
            "Anything running in it stops.",
            "End shell",
            true,
          ))
        )
          return;
        await this.link.call("terminal.close", this.target());
        this.leave();
      }),
    );
  }

  select() {
    const text = this.text();
    const output = el("pre", { class: "selectable" }, text);
    const box = sheet(
      "Terminal text",
      {
        class: "tall",
        actions: [iconButton("copy", "Copy all", () => copy(text))],
      },
      output,
    );
    box.body.scrollTop = box.body.scrollHeight;
  }
}

function iconButtonText(label, name, onclick) {
  return el("button", { type: "button", "aria-label": name, onclick }, label);
}
