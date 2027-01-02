import {
  $,
  el,
  icon,
  button,
  iconButton,
  item,
  sheet,
  closeSheets,
  ask,
  toast,
  guard,
  ago,
} from "./dom.js";
import { onFile, render as markdown } from "./markdown.js";
import {
  Connection,
  applyUpdates,
  mergePage,
  http,
  pair,
  pairingCode,
} from "./sync.js";
import { TerminalView } from "./terminal.js";
import { render as transcript, request, isRequest } from "./transcript.js";
import { Work } from "./work.js";

const main = document.querySelector("main");
const feed = $("feed");
const draft = $("draft");
const uuid = () => crypto.randomUUID();
const wide = matchMedia("(min-width: 760px)");
const catalog = { sessions: new Map(), projects: new Map() };

let current = null;
let unsubscribe;
let access = {};
let phone = "";
let config = { providers: [], host: "" };
let archive = [];
let selection;
let revision = 0;
let items = [];
let cursor;
let sharedDraft = "";
let promptHistory;
let connected = false;
let namespace = "";
let visiting = false;
let attachments = [];

const project = (session) => catalog.projects.get(session?.projectId);
const selected = () => catalog.sessions.get(current);
const key = (type, id = current) => namespace + ":" + type + ":" + id;
const dispatch = (payload) =>
  link.call("orchestration.dispatchCommand", payload);
const command = (type, extra = {}, threadId = current) =>
  dispatch({ type, threadId, commandId: uuid(), ...extra });
const isUnread = (session) =>
  !session.lastVisitedAt || session.lastVisitedAt < session.updatedAt;
const isAsleep = (session) => Date.parse(session.snoozedUntil) > Date.now();

/* Connection */

let offlineTimer;
function connection(value) {
  connected = value === "Live";
  const host = config.host || location.hostname.split(".")[0];
  $("connection").textContent = connected ? host : value + "…";
  $("connection").classList.toggle("live", connected);
  clearTimeout(offlineTimer);
  if (connected) $("offline").hidden = true;
  else
    offlineTimer = setTimeout(() => {
      $("offline").textContent = navigator.onLine
        ? "Reconnecting. Tap to try now."
        : "No connection";
      $("offline").hidden = false;
    }, 1500);
  updateComposer();
  if (value === "Pair") {
    clearTimeout(offlineTimer);
    showPairing(!!localStorage.access);
  } else if (localStorage.access) {
    main.hidden = false;
    $("pair").hidden = true;
  }
}

function alertAbout(session, before) {
  if (
    !document.hidden ||
    localStorage.notify !== "yes" ||
    session.status === before?.status
  )
    return;
  const reason = {
    waiting: "Needs your input",
    failed: "Turn failed",
    idle: "Finished",
  }[session.status];
  if (!before || !reason) return;
  navigator.serviceWorker.ready
    .then((worker) =>
      worker.showNotification(session.title, {
        body: reason,
        data: session.id,
        tag: session.id,
        icon: "/icon.png",
      }),
    )
    .catch(() => {});
}

const link = new Connection(
  connection,
  (session) => {
    access = session.access;
    phone = session.name;
    if (namespace !== session.id) {
      namespace = session.id;
      catalog.sessions.clear();
      catalog.projects.clear();
      archive = [];
      feed.replaceChildren();
      current = null;
    }
    link.subscribe(
      "orchestration.subscribeShell",
      {},
      (events) => {
        const fresh = events.some((event) => event.kind === "snapshot");
        for (const { thread } of events)
          if (thread) alertAbout(thread, catalog.sessions.get(thread.id));
        applyUpdates(catalog, events);
        if (fresh) start();
        else if (current && !selected()) go({}, true);
        else updateHeader();
        list();
      },
      (error) => {
        toast(error);
        link.retry();
      },
    );
    link.subscribe("subscribeServerConfig", {}, ([event]) => {
      config = event.config;
      connection("Live");
      updateModels();
    });
  },
  toast,
);

/** Restores the place on the first snapshot, and picks up the open Session after a reconnect. */
function start() {
  connection("Live");
  const requested = new URLSearchParams(location.hash.slice(1)).get("session");
  const place = history.state ?? {};
  const id =
    requested ||
    current ||
    place.session ||
    (wide.matches && localStorage[key("last", "")]);
  if (requested) history.replaceState(null, "", "/");
  if (id && id === current) {
    subscribe();
    if (terminal.open) terminal.attach();
  } else if (id && catalog.sessions.has(id))
    go({ session: id }, !requested && !!place.session);
  else apply({});
  if ($("filter").value === "Archived") loadArchive().catch(toast);
}

function reconnect() {
  if (!localStorage.access) return connection("Pair");
  link.connect();
}

/* Pairing */

function deviceName() {
  const agent = navigator.userAgent;
  if (/iPad|Macintosh/.test(agent) && navigator.maxTouchPoints > 1)
    return "iPad";
  return agent.match(/iPhone|Android|Mac|Windows|Linux/)?.[0] ?? "Phone";
}

function showPairing(removed = false) {
  if (removed) delete localStorage.access;
  closeSheets();
  terminal.hide();
  main.hidden = true;
  $("pair").hidden = false;
  $("pair-note").textContent = removed
    ? "This phone was removed or not used for 30 days. Pair it again from Settings → Phones on your computer."
    : "Open Settings → Phones on your computer and choose Pair a phone.";
  $("name").value ||= deviceName();
  const apple = /iPhone|iPad/.test(deviceName());
  const installed =
    navigator.standalone || matchMedia("(display-mode: standalone)").matches;
  const suggest = apple && !installed && !sessionStorage.stay;
  $("install").hidden = !suggest;
  $("join").hidden = suggest;
}
$("stay").onclick = () => {
  sessionStorage.stay = "yes";
  showPairing();
};
$("code").oninput = () => {
  const code = pairingCode($("code").value);
  if (code) $("code").value = code.replace(/(\d{4})(?=\d)/g, "$1 ");
};
$("join").onsubmit = guard(async (event) => {
  event.preventDefault();
  await pair($("code").value, $("name").value.trim() || deviceName());
  $("code").value = "";
  reconnect();
});

/* Navigation: the phone's own back gesture leaves the terminal, then the Session. */

function go(place, replace = false) {
  history[replace ? "replaceState" : "pushState"](place, "", "/");
  apply(place);
}
function apply(place) {
  const id = catalog.sessions.has(place.session) ? place.session : null;
  if (id !== current) open(id);
  if (id && place.terminal && access.terminal) {
    if (!terminal.open)
      terminal.show(id, project(selected())?.title ?? "").catch(toast);
  } else if (terminal.open) terminal.hide();
}
const back = () => (history.state?.session ? history.back() : go({}, true));
window.onpopstate = ({ state }) => {
  closeSheets();
  apply(state ?? {});
};
const terminal = new TerminalView(link, back);

/* Sessions */

const FILTERS = {
  All: (session) => !isAsleep(session),
  "Needs input": (session) =>
    ["waiting", "interrupted", "failed"].includes(session.status),
  Running: (session) => ["waiting", "running"].includes(session.status),
  Unread: (session) => isUnread(session) && !isAsleep(session),
  Starred: (session) => session.pinnedAt,
  Snoozed: isAsleep,
  Archived: () => true,
};
$("filter").append(...Object.keys(FILTERS).map((name) => new Option(name)));

async function loadArchive() {
  archive = (await link.call("orchestration.getArchivedShellSnapshot")).threads;
  list();
}

function age(session) {
  const start = new Date();
  start.setHours(0, 0, 0, 0);
  const days = (start - Date.parse(session.updatedAt)) / 86400000;
  return days <= 0
    ? "Today"
    : days <= 1
      ? "Yesterday"
      : days <= 6
        ? "This week"
        : days <= 30
          ? "This month"
          : "Older";
}

const known = new Map();
/** Reuses a row until something it shows changes, because live updates arrive several times a second. */
function row(session, archived) {
  const shown = [
    session,
    project(session)?.title,
    current === session.id,
    archived,
    ago(session.updatedAt),
  ];
  const signature = JSON.stringify(shown);
  const old = known.get(session.id);
  if (old?.signature === signature) return old.node;
  const node = createRow(session, archived);
  known.set(session.id, { signature, node });
  return node;
}

function createRow(session, archived) {
  const { id, status } = session;
  const state = {
    waiting: "Needs input",
    running: "Working",
    interrupted: "Interrupted",
    failed: "Failed",
  }[status];
  const face = el(
    "button",
    {
      type: "button",
      onclick: async () => {
        if (!archived) return go({ session: id }, !!history.state?.session);
        if (!(await ask("Restore this Session?", session.title, "Restore")))
          return;
        await command("thread.unarchive", {}, id);
        await loadArchive();
      },
    },
    icon(session.providerInstanceId),
    el("span", { class: "name" }, session.title),
    el(
      "small",
      { class: "when" },
      session.pinnedAt && icon("starred"),
      status === "running"
        ? el("i", { class: "spinner" })
        : ago(session.updatedAt),
    ),
    el(
      "small",
      { class: "about" },
      state && el("b", { class: status }, state),
      state && " · ",
      project(session)?.title ?? "",
    ),
  );
  const node = el(
    "div",
    {
      class: [
        "session",
        current === id && "chosen",
        !archived && isUnread(session) && "unread",
      ]
        .filter(Boolean)
        .join(" "),
    },
    face,
  );
  if (!archived) swipeable(node, face, session);
  return node;
}

/** Swipe right to star, left to mark unread. The row follows the finger. */
function swipeable(node, face, session) {
  let from, distance;
  const settle = () => {
    from = null;
    face.style.transition = "translate .18s";
    face.style.translate = "";
    setTimeout(() => node.querySelector(".swipe")?.remove(), 180);
  };
  face.addEventListener(
    "touchstart",
    ({ touches }) => {
      from =
        touches.length === 1 && touches[0].clientX > 24 ? touches[0] : null;
      distance = 0;
    },
    { passive: true },
  );
  face.addEventListener(
    "touchmove",
    ({ touches }) => {
      if (!from) return;
      const x = touches[0].clientX - from.clientX;
      if (
        !distance &&
        Math.abs(touches[0].clientY - from.clientY) > Math.abs(x)
      )
        return (from = null);
      if (!distance && Math.abs(x) < 10) return;
      if (!node.querySelector(".swipe"))
        node.prepend(
          el(
            "div",
            { class: "swipe" },
            el("span", {}, session.pinnedAt ? "Unstar" : "Star"),
            el("span", {}, "Unread"),
          ),
        );
      distance = Math.max(-120, Math.min(120, x));
      face.style.transition = "none";
      face.style.translate = distance + "px";
    },
    { passive: true },
  );
  face.addEventListener("touchcancel", settle);
  face.addEventListener("touchend", (event) => {
    if (!distance) return;
    event.preventDefault();
    const done = distance;
    settle();
    if (Math.abs(done) < 80) return;
    const type =
      done < 0
        ? "thread.mark-unread"
        : session.pinnedAt
          ? "thread.unpin"
          : "thread.pin";
    command(type, {}, session.id).catch(toast);
  });
}

let touching = false;
$("list").addEventListener("touchstart", () => (touching = true), {
  passive: true,
});
for (const name of ["touchend", "touchcancel"])
  $("list").addEventListener(name, () => {
    touching = false;
    if (stale) setTimeout(list, 200);
  });
let stale = false;
let limit = 100;

function list() {
  // Replacing rows under a finger would cancel the tap or swipe.
  stale = touching;
  if (touching) return;
  const filter = $("filter").value;
  const grouping = localStorage.grouping === "Projects" ? "Projects" : "Recent";
  $("filter-label").textContent = filter;
  $("grouping").replaceChildren(
    ...["Projects", "Recent"].map((name) =>
      button(
        name,
        () => {
          localStorage.grouping = name;
          list();
        },
        { "aria-pressed": String(grouping === name) },
      ),
    ),
  );
  const archived = filter === "Archived";
  const words = $("search").value.toLowerCase().split(/\s+/).filter(Boolean);
  const rows = (archived ? archive : [...catalog.sessions.values()])
    .filter((session) => {
      const text = [
        session.title,
        project(session)?.title,
        project(session)?.workspaceRoot,
      ]
        .join(" ")
        .toLowerCase();
      return (
        FILTERS[filter](session) && words.every((word) => text.includes(word))
      );
    })
    .sort((a, b) => Date.parse(b.updatedAt) - Date.parse(a.updatedAt));
  const groups = new Map();
  for (const session of rows.slice(0, limit)) {
    const name =
      filter === "All" && session.status === "waiting"
        ? "Needs input"
        : grouping === "Projects"
          ? (project(session)?.title ?? "Other")
          : age(session);
    groups.set(name, [...(groups.get(name) ?? []), session]);
  }
  const ordered = [...groups].sort(
    ([a], [b]) => (b === "Needs input") - (a === "Needs input"),
  );
  const position = $("list").scrollTop;
  $("list").replaceChildren(
    ...ordered.flatMap(([name, sessions]) => [
      el("h2", {}, name + " ", el("span", {}, sessions.length)),
      ...sessions.map((session) => row(session, archived)),
    ]),
  );
  if (rows.length > limit)
    $("list").append(
      item("select", `Show more (${rows.length - limit})`, null, () => {
        limit += 200;
        list();
      }),
    );
  $("list").scrollTop = position;
  if (!rows.length)
    $("list").append(
      el(
        "p",
        { class: "empty" },
        !connected
          ? "Connecting…"
          : words.length
            ? "No matching Sessions"
            : "Nothing here",
      ),
    );
}
$("search").oninput = () => {
  limit = 100;
  list();
};
$("filter").onchange = guard(async () => {
  list();
  if ($("filter").value === "Archived") await loadArchive();
});
setInterval(() => !document.hidden && !main.hidden && list(), 60000);

/* The open Session */

function open(id) {
  unsubscribe?.();
  unsubscribe = null;
  revision++;
  closeSheets();
  current = id;
  promptHistory = null;
  selection = null;
  attachments = [];
  showAttachments();
  items = [];
  cursor = null;
  sharedDraft = "";
  feed.replaceChildren();
  $("queue").replaceChildren();
  $("request").hidden = true;
  $("work").hidden = true;
  $("work").open = false;
  $("request").dataset.id = "";
  $("latest").hidden = true;
  $("shared-draft").hidden = true;
  if (namespace) localStorage[key("last", "")] = id ?? "";
  main.classList.toggle("reading", !!id);
  $("detail").classList.toggle("none", !id);
  draft.value = (id && localStorage[key("draft")]) || "";
  grow();
  list();
  updateHeader();
  updateModels();
  recover();
  if (id) subscribe();
}

function subscribe() {
  unsubscribe?.();
  let first = true;
  const id = current;
  unsubscribe = link.subscribe(
    "orchestration.subscribeThread",
    { threadId: id },
    ([snapshot]) => {
      if (snapshot?.kind !== "snapshot" || id !== current) return;
      const latest = snapshot.projection.turnItems;
      revision++;
      if (
        !items.length ||
        !latest.length ||
        latest[0].ordinal > items.at(-1).ordinal + 1
      ) {
        cursor = snapshot.historyCursor;
        items = latest;
      } else items = mergePage(items, latest);
      show(first && !feed.children.length);
      showQueue(
        snapshot.projection.runs.filter((run) => run.status === "queued"),
        snapshot.interrupted,
      );
      showWork(snapshot.work);
      sharedDraft = snapshot.draft?.trim() ? snapshot.draft : "";
      updateShared();
      if (first) visit();
      first = false;
    },
    toast,
  );
}

function updateHeader() {
  const session = selected();
  if (!session) return;
  const state = {
    waiting: "Needs input",
    running: "Working…",
    interrupted: "Interrupted",
    failed: "Failed",
  }[session.status];
  $("title").textContent = session.title;
  $("subtitle").textContent = [project(session)?.title, state]
    .filter(Boolean)
    .join(" · ");
  $("open-terminal").hidden = !access.terminal;
  $("plan").hidden = !config.plan;
  $("plan").setAttribute(
    "aria-pressed",
    String(session.interactionMode === "plan"),
  );
  updateComposer();
  if (!selection) updateModels();
}

function visit() {
  if (!current || visiting || !connected || document.hidden) return;
  visiting = true;
  command("thread.visit", { opened: true })
    .catch(() => {})
    .finally(() => (visiting = false));
}

const atEnd = () => feed.scrollHeight - feed.scrollTop - feed.clientHeight < 60;
const anchor = () =>
  [...feed.children].find(
    (node) =>
      node.dataset.id &&
      node.offsetTop + node.offsetHeight > feed.scrollTop + feed.offsetTop,
  );

function show(first, prepend = false) {
  const follow = atEnd() && !prepend;
  const top = anchor();
  const offset = top?.getBoundingClientRect().top;
  const before = cursor ? [button("Earlier messages", earlier)] : [];
  transcript(feed, items, actions, before);
  if (!items.length)
    feed.append(el("p", { class: "empty" }, "Send a message to start."));
  const saved =
    first &&
    [...feed.children].find(
      (node) => node.dataset.id === localStorage[key("anchor")],
    );
  if (saved) saved.scrollIntoView();
  else if (first || follow) feed.scrollTop = feed.scrollHeight;
  else if (top?.isConnected)
    feed.scrollTop += top.getBoundingClientRect().top - offset;
  $("latest").hidden = atEnd();
  showRequest(items.find(isRequest));
}

/** The plan and running agents stay above the message box while they matter. */
function showWork({ title, summary, proposal, steps, tasks } = { tasks: [] }) {
  const box = $("work");
  box.hidden = !title && !tasks.length;
  if (box.hidden) return;
  const content = JSON.stringify([title, summary, proposal, steps, tasks]);
  if (box.dataset.content === content) return;
  const follow = atEnd();
  box.dataset.content = content;
  const count = tasks.length + (tasks.length === 1 ? " task" : " tasks");
  box.replaceChildren(
    el(
      "summary",
      {},
      icon("chevron", "chevron"),
      el("strong", {}, title ?? count),
      el("span", {}, title ? summary : tasks[0].title),
      title && tasks.length > 0 && el("small", {}, count),
    ),
    el(
      "div",
      { class: "work-body" },
      proposal && markdown(el("div", { class: "markdown" }), proposal),
      (!proposal || steps.some((step) => step.status !== "pending")) &&
        steps.map((step) =>
          el(
            "div",
            { class: "work-step " + step.status },
            icon(step.status === "completed" ? "check" : "unread"),
            step.text,
          ),
        ),
      tasks.map((task) =>
        el(
          "div",
          { class: "work-task" },
          task.title,
          el("small", {}, task.detail),
        ),
      ),
    ),
  );
  if (follow) feed.scrollTop = feed.scrollHeight;
}

function showRequest(waiting) {
  const box = $("request");
  box.hidden = !waiting;
  if (!waiting) return (box.dataset.id = "");
  if (box.dataset.id === waiting.requestId) return;
  const follow = atEnd();
  box.dataset.id = waiting.requestId;
  box.replaceChildren();
  for (const part of request(waiting, (answer, id) =>
    command("runtime-request.respond", answer, id),
  ).flat())
    if (part) box.append(part);
  if (follow) feed.scrollTop = feed.scrollHeight;
}

async function earlier() {
  const version = revision;
  const id = current;
  const page = await http(
    `/api/threads/${encodeURIComponent(id)}/history?cursor=${cursor}`,
  );
  if (id !== current || (version !== revision && page.nextCursor === cursor))
    return;
  items = mergePage(page.items, items);
  cursor = page.nextCursor;
  show(false, true);
}

const actions = {
  report: toast,
  async load(entry) {
    const reply = await link.call("orchestration.getTurnItem", {
      threadId: entry.threadId,
      itemId: entry.id,
    });
    return reply.item;
  },
  async child(entry) {
    await peek(entry.childThreadId, entry.prompt.split("\n")[0]);
  },
  async download(file) {
    const { relativeUrl } = await link.call("assets.createUrl", {
      attachmentId: file.id,
    });
    el("a", { href: relativeUrl, download: file.name }).click();
  },
};

/** Reads a Child Session without leaving the open one. */
async function peek(threadId, title) {
  const { turnItems } = await link.call("orchestration.getThreadProjection", {
    threadId,
  });
  const body = el("div", { class: "transcript" });
  transcript(body, turnItems, actions);
  sheet(
    title,
    { class: "tall" },
    turnItems.length ? body : el("p", { class: "empty" }, "No messages"),
  );
}

onFile(async (path) => {
  const root = project(selected())?.workspaceRoot?.replace(
    /^ssh:\/\/[^/]+/,
    "",
  );
  if (!access.source)
    throw Error(
      "Allow Files and Git for this phone on your computer to open files.",
    );
  if (path.startsWith("/") && !path.startsWith(root + "/"))
    throw Error("That file is outside this Project.");
  await work().edit(
    path.startsWith("/")
      ? path.slice(root.length + 1)
      : path.replace(/^\.\//, ""),
  );
});

let scrolling;
feed.onscroll = () => {
  $("latest").hidden = atEnd();
  clearTimeout(scrolling);
  scrolling = setTimeout(() => {
    if (current)
      localStorage[key("anchor")] = atEnd() ? "" : (anchor()?.dataset.id ?? "");
  }, 200);
};
$("latest").onclick = () => {
  feed.scrollTo({ top: feed.scrollHeight, behavior: "smooth" });
  visit();
};
$("back").onclick = back;
$("open-terminal").onclick = () => go({ session: current, terminal: true });

/* Composer */

function chosen() {
  return selection ?? selected()?.modelSelection;
}

function modelOptions(select, choice) {
  const value = (provider, slug) => JSON.stringify([provider, slug]);
  select.replaceChildren();
  for (const provider of config.providers) {
    const group = el("optgroup", { label: provider.displayName });
    for (const model of [...provider.models].sort(
      (a, b) => !!a.isLegacy - !!b.isLegacy,
    ))
      group.append(
        new Option(model.name, value(provider.instanceId, model.slug)),
      );
    select.append(group);
  }
  if (!choice) return;
  const now = value(choice.instanceId, choice.model);
  if (![...select.options].some((option) => option.value === now))
    select.append(new Option(choice.model, now));
  select.value = now;
}

const descriptor = (choice) =>
  config.providers
    .find((provider) => provider.instanceId === choice?.instanceId)
    ?.models.find((model) => model.slug === choice.model)
    ?.capabilities?.optionDescriptors.find(
      (option) => option.id === "reasoningEffort",
    );

function updateModels() {
  const choice = chosen();
  if (!choice) return;
  modelOptions($("model"), choice);
  const mark = $("model-pill").querySelector(".mark");
  mark?.remove();
  $("model-pill").prepend(icon(choice.instanceId, "mark"));
  $("model-label").textContent = $("model").selectedOptions[0]?.text ?? "Model";
  const effort = descriptor(choice);
  $("effort-pill").hidden = !effort;
  if (!effort) return;
  const value =
    choice.options?.find((option) => option.id === effort.id)?.value ??
    "default";
  $("effort").replaceChildren(
    ...effort.options.map((option) => new Option(option.label, option.id)),
  );
  $("effort").value = value;
  $("effort-label").textContent = value === "default" ? "Effort" : value;
}
$("model").onchange = () => {
  const [instanceId, model] = JSON.parse($("model").value);
  selection = { instanceId, model };
  updateModels();
};
$("effort").onchange = () => {
  const choice = chosen();
  const others = (choice.options ?? []).filter(
    (option) => option.id !== "reasoningEffort",
  );
  selection = {
    ...choice,
    options: [...others, { id: "reasoningEffort", value: $("effort").value }],
  };
  updateModels();
};

function grow() {
  draft.style.height = "auto";
  draft.style.height = draft.scrollHeight + "px";
}

function updateComposer() {
  const session = selected();
  const running = !!session?.activeRunId;
  const written = !!draft.value.trim() || attachments.length > 0;
  $("send").disabled = !connected || !written;
  $("send").hidden = running && !written;
  $("send").setAttribute(
    "aria-label",
    running ? "Queue after this turn" : "Send",
  );
  $("stop").hidden = !running || written;
  $("steer").hidden = !running || !written;
  const provider = config.providers.find(
    (entry) => entry.instanceId === chosen()?.instanceId,
  );
  draft.placeholder = running
    ? "Queue a follow-up…"
    : `Message ${provider?.displayName ?? "your agent"}…`;
}

function updateShared() {
  const show =
    sharedDraft && sharedDraft !== draft.value && !draft.value.trim();
  $("shared-draft").hidden = !show;
  $("shared-draft").replaceChildren(
    icon("edit"),
    el("span", {}, "Draft on the computer: " + sharedDraft),
  );
}
$("shared-draft").onclick = () => {
  draft.value = sharedDraft;
  draft.oninput();
  draft.focus();
};

function saveDraft() {
  if (current) localStorage[key("draft")] = draft.value;
  grow();
  updateComposer();
  updateShared();
}

draft.oninput = () => {
  promptHistory = null;
  saveDraft();
};

const stepPrompt = guard(async (older) => {
  const id = current;
  const previous = promptHistory;
  const { value, selectionStart } = draft;
  const original = previous?.original ?? value;
  const position = previous?.ordinal ?? Infinity;
  const prompt = (item) => item.type === "user_message" && item.text.trim();
  const before = (item) => item.ordinal < position && prompt(item);
  const after = (item) => item.ordinal > position && prompt(item);
  let next = older ? items.findLast(before) : items.find(after);
  while (older && !next && cursor) {
    const page = cursor;
    await earlier();
    if (
      current !== id ||
      promptHistory !== previous ||
      draft.value !== value ||
      draft.selectionStart !== selectionStart ||
      draft.selectionEnd !== selectionStart ||
      document.activeElement !== draft ||
      cursor === page
    )
      return;
    next = items.findLast(before);
  }
  if (older && !next) return;
  promptHistory = next ? { original, ordinal: next.ordinal } : null;
  draft.value = next?.text ?? original;
  const caret = next ? draft.value.length : 0;
  draft.setSelectionRange(caret, caret);
  saveDraft();
});

draft.onkeydown = (event) => {
  if (event.isComposing) return;
  if (
    (event.key === "ArrowUp" || (event.key === "ArrowDown" && promptHistory)) &&
    !event.metaKey &&
    !event.ctrlKey &&
    !event.altKey &&
    !event.shiftKey &&
    draft.selectionStart === draft.selectionEnd &&
    (draft.selectionStart === 0 ||
      (promptHistory && draft.selectionStart === draft.value.length))
  ) {
    event.preventDefault();
    stepPrompt(event.key === "ArrowUp");
    return;
  }
  const keyboard = matchMedia("(hover: hover) and (pointer: fine)").matches;
  if (event.key !== "Enter") return;
  if (event.metaKey || event.ctrlKey || (keyboard && !event.shiftKey)) {
    event.preventDefault();
    $("compose").requestSubmit();
  }
};

$("attach").onclick = () => $("files").click();
$("files").onchange = () => {
  attachments = [...attachments, ...$("files").files];
  $("files").value = "";
  if (attachments.length > 16) {
    attachments.length = 16;
    toast("You can attach up to 16 files.");
  }
  showAttachments();
};
draft.onpaste = (event) => {
  const files = [...(event.clipboardData?.files ?? [])];
  if (!files.length) return;
  event.preventDefault();
  attachments = [...attachments, ...files].slice(0, 16);
  showAttachments();
};
function showAttachments() {
  $("attachments").replaceChildren(
    ...attachments.map((file) =>
      el(
        "button",
        {
          type: "button",
          class: "chip",
          "aria-label": "Remove " + file.name,
          onclick: () => {
            attachments = attachments.filter((other) => other !== file);
            showAttachments();
          },
        },
        el("span", {}, file.name),
        icon("close"),
      ),
    ),
  );
  updateComposer();
}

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
  if (!response.ok) throw Error("Could not upload " + file.name + ".");
  return { ...meta, id: ticket.attachmentId };
}

/* Sending. A receipt stays until the host confirms, so a lost connection never sends twice. */

const sending = new Set();
function recover() {
  const receipt = current && localStorage[key("pending")];
  if (!receipt) return $("pending").replaceChildren();
  const id = current;
  $("pending").replaceChildren(
    sending.has(id)
      ? el(
          "div",
          { class: "waiting-row" },
          el("span", {}, "Sending…"),
          el("i", { class: "spinner" }),
        )
      : el(
          "div",
          { class: "waiting-row" },
          el("span", {}, "Not confirmed: " + JSON.parse(receipt).text),
          button("Retry", () => deliver(JSON.parse(receipt))),
          iconButton("close", "Dismiss", () => {
            delete localStorage[key("pending", id)];
            recover();
          }),
        ),
  );
}

async function deliver(payload) {
  const id = payload.threadId;
  if (sending.has(id)) return;
  const receipt = key("pending", id);
  const saved = key("draft", id);
  localStorage[receipt] = JSON.stringify(payload);
  sending.add(id);
  if (id === current) recover();
  try {
    await dispatch(payload);
    delete localStorage[receipt];
    if (localStorage[saved] === payload.text) delete localStorage[saved];
    if (current === id) {
      if (draft.value === payload.text) {
        draft.value = "";
        promptHistory = null;
      }
      grow();
      selection = null;
      feed.scrollTop = feed.scrollHeight;
    }
  } catch (error) {
    if (error.rejected) delete localStorage[receipt];
    throw error;
  } finally {
    sending.delete(id);
    if (current === id) {
      recover();
      updateComposer();
    }
  }
}

const send = (options = {}) => {
  const session = selected();
  const text = draft.value;
  const files = attachments;
  if (!session || sending.has(session.id) || (!text.trim() && !files.length))
    return;
  if (localStorage[key("pending")])
    throw Error("Retry or dismiss the unconfirmed message first.");
  const modelSelection = selection ?? undefined;
  return (async () => {
    const uploaded = [];
    for (const file of files) uploaded.push(await upload(file));
    if (current !== session.id)
      throw Error("You left the Session, so the message wasn’t sent.");
    const steer = options.steer && session.activeRunId;
    const sent = deliver({
      type: "message.dispatch",
      commandId: uuid(),
      messageId: uuid(),
      threadId: session.id,
      text,
      attachments: uploaded,
      modelSelection,
      freshContext: options.fresh || undefined,
      dispatchMode: steer
        ? { type: "steer_active", targetRunId: session.activeRunId }
        : {
            type: session.activeRunId
              ? "queue_after_active"
              : "start_immediately",
          },
    });
    attachments = [];
    showAttachments();
    await sent;
  })();
};
const submit = guard(send);
$("compose").onsubmit = (event) => {
  event.preventDefault();
  submit({});
};
$("steer").onclick = guard(() => send({ steer: true }));
$("stop").onclick = guard(() =>
  command("run.interrupt", { runId: selected().activeRunId }),
);
$("plan").onclick = guard(() =>
  command("thread.interaction-mode.set", {
    interactionMode: selected().interactionMode === "plan" ? "default" : "plan",
  }),
);

const Recognition = window.SpeechRecognition || window.webkitSpeechRecognition;
$("voice").hidden = !Recognition;
let listening;
$("voice").onclick = guard(async () => {
  if (listening) return listening.stop();
  if (!localStorage.voice) {
    const agreed = await ask(
      "Dictate a message?",
      "Your browser may send audio to its speech service. The text lands in the composer for you to check.",
      "Dictate",
    );
    if (!agreed) return;
    localStorage.voice = "yes";
  }
  const id = current;
  listening = new Recognition();
  listening.lang = navigator.language;
  listening.onresult = ({ results }) => {
    if (id !== current) return;
    draft.value = [draft.value, results[0][0].transcript]
      .filter(Boolean)
      .join(" ");
    draft.oninput();
  };
  listening.onerror = ({ error }) =>
    error !== "aborted" && toast("Dictation stopped: " + error);
  listening.onend = () => {
    listening = null;
    $("voice").setAttribute("aria-pressed", "false");
  };
  listening.start();
  $("voice").setAttribute("aria-pressed", "true");
});

function interruptedRow(prompt) {
  return el(
    "div",
    { class: "waiting-row" },
    el("span", {}, "Resume session? Interrupted during “" + prompt + "”"),
    button("Dismiss", () => command("interrupted-run.dismiss")),
    button("Resume", () => command("interrupted-run.resume"), {
      class: "primary",
    }),
  );
}

function showQueue(runs, interrupted) {
  const offer = interrupted != null;
  $("queue").replaceChildren(
    ...(offer ? [interruptedRow(interrupted)] : []),
    ...runs.map((run) =>
      el(
        "div",
        { class: "waiting-row" },
        el(
          "span",
          {},
          (run.queueHeld ? "Paused: " : "Next: ") + (run.text || "Attachment"),
        ),
        run.queueHeld &&
          !offer &&
          button("Resume", () => command("queue.resume")),
        iconButton("more", "Queued message actions", () => queued(run)),
      ),
    ),
  );
}

function queued(run) {
  const session = current;
  const text = el("textarea", {
    rows: 4,
    value: run.text ?? "",
    "aria-label": "Queued message",
  });
  const act = (type, extra) => async () => {
    await command(type, extra, session);
    box.close();
  };
  const active = selected()?.activeRunId;
  const box = sheet(
    "Queued message",
    {},
    text,
    el(
      "div",
      { class: "buttons" },
      button("Remove", act("queued-run.cancel", { runId: run.id }), {
        class: "danger",
      }),
      active &&
        button(
          "Steer now",
          act("queued-message.promote-to-steer", {
            queuedRunId: run.id,
            targetRunId: active,
          }),
        ),
      button(
        "Save",
        () => act("queued-run.edit", { runId: run.id, text: text.value })(),
        { class: "primary" },
      ),
    ),
  );
}

/* Sheets */

const work = () => new Work(link, current, project(selected()));

function navigation() {
  const box = sheet("Navigate");
  const open = (action) => () => {
    box.close();
    return action();
  };
  box.show(
    el(
      "div",
      { class: "menu" },
      item("new", "Sessions", null, box.close, icon("check")),
      item("folder", "Boards", "Browse project Cards", open(() => boards())),
      item("plus", "New Idea", "Add to a backlog", open(() => boards(true))),
    ),
  );
}

async function boards(capture = false) {
  const box = sheet(capture ? "New Idea" : "Boards");
  box.show(el("p", {}, "Loading Boards…"));
  const { boards, suggested } = await link.call("boards.list", {});
  if (!box.open) return;
  if (!boards.length) {
    box.show(el("p", {}, "Create a Board on the computer to start collecting ideas."));
    return;
  }
  if (capture) return newIdea(box, boards, suggested);
  box.show(
    button("New Idea", () => newIdea(sheet("New Idea"), boards, suggested, box), {
      symbol: "plus",
    }),
    el("div", { class: "menu" }, boards.map((board) =>
      item("folder", board.name, null, () => showBoard(boards, board), icon("chevron")),
    )),
  );
}

async function showBoard(boards, board) {
  const box = sheet(board.name);
  const refresh = async () => {
    const { columns, cards } = await link.call("boards.get", { boardId: board.id });
    if (!box.open) return;
    box.show(
      !cards.length && el("p", {}, "No Cards yet. Add an idea to the backlog."),
      columns.map((column) => {
        const group = cards.filter((card) => card.column === column.id);
        if (!group.length) return null;
        return [
          el("strong", {}, column.name + " · " + group.length),
          el("div", { class: "menu" }, group.map((card) =>
            item("file", card.title, null, () => showCard(card), icon("chevron")),
          )),
        ];
      }),
    );
  };
  box.actions.append(
    iconButton("refresh", "Refresh Cards", refresh),
    iconButton("plus", "New Idea", () =>
      newIdea(sheet("New Idea"), boards, board.id, box, refresh)),
  );
  await refresh();
}

function showCard(card) {
  const sessions = card.threads.map((id) => catalog.sessions.get(id)).filter(Boolean);
  sheet(
    "Card",
    {},
    el("strong", { class: "card-notes" }, card.title),
    card.notes && el("div", { class: "card-notes" }, card.notes),
    sessions.length > 0 && el("strong", {}, "Linked Sessions"),
    sessions.map((session) =>
      item("new", session.title, null, () => {
        closeSheets();
        go({ session: session.id }, !!history.state?.session);
      }, icon("chevron")),
    ),
  );
}

function newIdea(box, boards, suggested, parent, refresh) {
  const board = el("select", {}, boards.map((b) => new Option(b.name, b.id)));
  board.value = suggested ?? boards[0].id;
  const idea = el("textarea", { rows: 5, placeholder: "What’s the idea?", "aria-label": "Idea" });
  let pending;
  const save = button("Save idea", async () => {
    if (!idea.value.trim()) throw Error("Enter an idea first.");
    pending ??= { type: "board.capture", commandId: uuid(), boardId: board.value, text: idea.value };
    idea.disabled = board.disabled = true;
    try {
      await dispatch(pending);
    } catch (error) {
      if (error.rejected) {
        pending = null;
        idea.disabled = board.disabled = false;
      }
      throw error;
    }
    box.close();
    toast("Saved to " + board.selectedOptions[0].text);
    if (!parent?.open) return;
    if (refresh && board.value === suggested) await refresh();
    else {
      parent.close();
      await showBoard(boards, boards.find((b) => b.id === board.value));
    }
  }, { class: "primary" });
  box.show(idea, el("label", {}, "Board", board), save);
  idea.focus();
}

function newSession() {
  const pending = key("launch", "");
  const saved = JSON.parse(localStorage[pending] || "null");
  const folder = el("select", {}, new Option("Scratch", "scratch"));
  for (const entry of [...catalog.projects.values()].sort((a, b) =>
    a.title.localeCompare(b.title),
  ))
    folder.append(new Option(entry.title, entry.id));
  const recent = [...catalog.sessions.values()].sort(
    (a, b) => Date.parse(b.updatedAt) - Date.parse(a.updatedAt),
  )[0];
  folder.value =
    saved?.projectId ??
    selected()?.projectId ??
    recent?.projectId ??
    folder.value;
  const model = el("select", {});
  modelOptions(
    model,
    saved?.modelSelection ??
      selected()?.modelSelection ??
      recent?.modelSelection,
  );
  const prompt = el("textarea", {
    rows: 5,
    placeholder: "What should the agent do?",
    "aria-label": "First message",
    value: saved?.initialMessage.text ?? "",
  });
  const plan = el("input", {
    type: "checkbox",
    checked: saved?.interactionMode === "plan",
  });
  const permissions = el("select", {});
  for (const [value, title] of MODES) {
    const option = new Option(title, value);
    option.disabled = !access.manage && value !== "approval-required";
    permissions.append(option);
  }
  permissions.value = saved?.runtimeMode ?? "approval-required";
  const detail = el("p");
  permissions.onchange = () => {
    detail.textContent = MODES.find(([mode]) => mode === permissions.value)?.[2];
  };
  permissions.onchange();
  for (const field of [folder, model, prompt, plan, permissions]) field.disabled = !!saved;
  permissions.disabled = !!saved || !access.manage;
  const launch = button(
    saved ? "Retry" : "Start",
    async () => {
      if (!prompt.value.trim()) throw Error("Write the first message.");
      if (!folder.value) throw Error("Choose a Project or Scratch.");
      if (!saved && permissions.value === "full-access" && !(await confirmFullAccess())) return;
      const [instanceId, slug] = JSON.parse(model.value);
      const payload = saved ?? {
        type: "thread.create",
        commandId: uuid(),
        threadId: uuid(),
        projectId: folder.value,
        modelSelection: { instanceId, model: slug },
        interactionMode: plan.checked ? "plan" : "default",
        runtimeMode: permissions.value,
        initialMessage: { messageId: uuid(), text: prompt.value },
      };
      localStorage[pending] = JSON.stringify(payload);
      try {
        await dispatch(payload);
        delete localStorage[pending];
      } catch (error) {
        if (error.rejected) delete localStorage[pending];
        box.close();
        throw error;
      }
      box.close();
      await arrival(payload.threadId);
      go({ session: payload.threadId }, !!history.state?.session);
    },
    { class: "primary" },
  );
  const box = sheet(
    "New Session",
    {},
    saved &&
      el(
        "p",
        {},
        "The host didn’t confirm this Session. Retrying won’t start it twice.",
      ),
    prompt,
    el("label", {}, "Project", folder),
    el("label", {}, "Model", model),
    config.plan && el("label", { class: "pill" }, plan, "Plan first"),
    el("label", {}, "Permissions", permissions),
    detail,
    !access.manage && el("small", {}, "Enable “Change permissions” for this phone on the computer to use other modes."),
    el(
      "div",
      { class: "buttons" },
      saved &&
        button("Discard", () => {
          delete localStorage[pending];
          box.close();
        }),
      launch,
    ),
  );
  if (!saved) prompt.focus();
}

async function arrival(id) {
  for (let i = 0; i < 50 && !catalog.sessions.has(id); i++)
    await new Promise((resolve) => setTimeout(resolve, 100));
  if (!catalog.sessions.has(id))
    throw Error("The Session started, but isn’t listed yet.");
}

const MODES = [
  ["approval-required", "Ask first", "Asks before commands and edits"],
  ["auto-accept-edits", "Edit files", "Edits freely, asks before commands"],
  ["auto", "Automatic", "The agent decides what needs approval"],
  ["full-access", "Full access", "Runs everything without asking"],
];

function sessionMenu() {
  const session = selected();
  const id = session.id;
  const box = sheet(session.title);
  const act = (symbol, title, run, detail, extra) => {
    const node = item(
      symbol,
      title,
      detail,
      async () => {
        box.close();
        await run();
      },
      extra,
    );
    return node;
  };
  const mode = MODES.find(([value]) => value === session.runtimeMode);
  const running = !!session.activeRunId;
  const archiveIt = act("archive", "Archive", async () => {
    if (
      !(await ask(
        "Archive this Session?",
        "You can restore it from Archived.",
        "Archive",
      ))
    )
      return;
    await command("thread.archive", {}, id);
    toast("Archived");
  });
  box.show(
    el("small", {}, project(session)?.workspaceRoot),
    access.source || access.terminal
      ? el(
          "div",
          { class: "menu" },
          access.source && act("files", "Files", () => work().files()),
          access.source &&
            act("review", "Changes and Git", () => work().changes()),
          access.terminal &&
            act("terminal", "Terminal", () =>
              go({ session: id, terminal: true }),
            ),
          access.terminal &&
            act("globe", "Shared browser tabs", () => work().tabs()),
        )
      : null,
    el(
      "div",
      { class: "menu" },
      act(
        session.pinnedAt ? "starred" : "star",
        session.pinnedAt ? "Remove Star" : "Star",
        () => command(session.pinnedAt ? "thread.unpin" : "thread.pin", {}, id),
      ),
      act("unread", "Mark unread", async () => {
        await command("thread.mark-unread", {}, id);
        back();
      }),
      isAsleep(session)
        ? act("snooze", "Wake now", () => command("thread.unsnooze", {}, id))
        : act("snooze", "Snooze", () => snooze(id)),
      act("task", "Related Sessions", () => related(id)),
      act("fork", "Fork", () => fork(id), "Continue from here in a copy"),
    ),
    el(
      "div",
      { class: "menu" },
      act("shield", "Permissions", () => permissions(session), mode?.[1]),
      !running &&
        act(
          "new",
          "Send with fresh context",
          () => send({ fresh: true }),
          "Sends the draft without earlier messages",
        ),
      draft.value.trim() &&
        act("share", "Move draft to the computer", async () => {
          if (
            sharedDraft &&
            !(await ask(
              "Replace the draft on the computer?",
              sharedDraft,
              "Replace",
            ))
          )
            return;
          await command("thread.draft.set", { text: draft.value }, id);
          toast("Saved on the computer");
        }),
      access.source &&
        !running &&
        act(
          "undo",
          "Rewind files",
          () => rewind(id),
          "Restore files from an earlier prompt",
        ),
    ),
    el("div", { class: "menu" }, archiveIt),
  );
}

function snooze(id) {
  const at = (days, hour) => {
    const date = new Date();
    date.setDate(date.getDate() + days);
    date.setHours(hour, 0, 0, 0);
    return date;
  };
  const monday = (8 - new Date().getDay()) % 7 || 7;
  const options = [
    ["In an hour", new Date(Date.now() + 3600000)],
    ["In three hours", new Date(Date.now() + 10800000)],
    ["Tomorrow", at(1, 9)],
    ["Next week", at(monday, 9)],
  ];
  const box = sheet("Snooze");
  const when = { weekday: "short", hour: "2-digit", minute: "2-digit" };
  box.show(
    el(
      "div",
      { class: "menu" },
      options.map(([name, date]) =>
        item("snooze", name, date.toLocaleString([], when), async () => {
          await command(
            "thread.snooze",
            { snoozedUntil: date.toISOString() },
            id,
          );
          box.close();
          toast("Snoozed");
        }),
      ),
    ),
  );
}

async function fork(id) {
  const target = uuid();
  await command(
    "thread.fork",
    {
      sourceThreadId: id,
      targetThreadId: target,
      sourcePoint: { type: "latest_stable" },
    },
    undefined,
  );
  await arrival(target);
  go({ session: target }, true);
  toast("This is the fork");
}

function confirmFullAccess() {
  return ask(
    "Give full access?",
    "This Session runs every command without asking.",
    "Allow",
    true,
  );
}

function permissions(session) {
  const box = sheet("Permissions");
  box.show(
    !access.manage &&
      el(
        "p",
        {},
        "Allow “Change permissions” for this phone on your computer to loosen these.",
      ),
    el(
      "div",
      { class: "menu" },
      MODES.map(([value, title, detail]) =>
        item(
          "shield",
          title,
          detail,
          async () => {
            if (value === session.runtimeMode) return box.close();
            if (
              value === "full-access" &&
              !(await confirmFullAccess())
            )
              return;
            await command(
              "thread.runtime-mode.set",
              { runtimeMode: value },
              session.id,
            );
            box.close();
          },
          value === session.runtimeMode && icon("check"),
        ),
      ),
    ),
  );
}

function rewind(id) {
  const prompts = items
    .filter((entry) => entry.type === "user_message")
    .slice(-20)
    .reverse();
  const box = sheet("Rewind files");
  box.show(
    el(
      "p",
      {},
      "Restores the files as they were before a prompt. You see what changes before anything is written.",
    ),
    el(
      "div",
      { class: "menu" },
      prompts.map((entry, index) =>
        item(
          "undo",
          entry.text,
          ago(entry.startedAt) + (index ? "" : " · latest"),
          async () => {
            await command("thread.rewind", { back: index + 1 }, id);
            box.close();
          },
        ),
      ),
    ),
    prompts.length ? null : el("p", { class: "empty" }, "No prompts yet"),
  );
}

async function related(id) {
  const { threads } = await link.call("orchestration.getThreadFamily", {
    threadId: id,
  });
  const others = threads.filter((thread) => thread.id !== id);
  const box = sheet("Related Sessions");
  box.show(
    others.length
      ? el(
          "div",
          { class: "menu" },
          others.map((thread) =>
            item(
              thread.providerInstanceId,
              thread.title,
              thread.status,
              async () => {
                if (!catalog.sessions.has(thread.id))
                  return peek(thread.id, thread.title);
                box.close();
                go({ session: thread.id }, true);
              },
            ),
          ),
        )
      : el("p", { class: "empty" }, "No related Sessions"),
  );
}

function phoneSettings() {
  const box = sheet("This phone");
  const allowed = [
    ["Terminal", access.terminal],
    ["Files and Git", access.source],
    ["Change permissions", access.manage],
  ];
  const alerts = localStorage.notify === "yes";
  box.show(
    el(
      "p",
      {},
      `${phone}, paired with ${config.host || location.hostname}. Change what it may do in Settings → Phones on the computer.`,
    ),
    el(
      "div",
      { class: "menu" },
      allowed.map(([name, on]) =>
        el(
          "div",
          { class: "item" },
          icon(on ? "check" : "close"),
          el("span", { class: "item-text" }, name),
          el("small", {}, on ? "Allowed" : "Off"),
        ),
      ),
    ),
    el(
      "div",
      { class: "menu" },
      "Notification" in window && navigator.serviceWorker
        ? item(
            "notifications",
            "Alerts",
            "While Interlinked stays connected in the background",
            async () => {
              localStorage.notify =
                alerts || (await Notification.requestPermission()) !== "granted"
                  ? "no"
                  : "yes";
              box.close();
              phoneSettings();
            },
            el("small", {}, alerts ? "On" : "Off"),
          )
        : null,
      item("refresh", "Reconnect", location.host, () => {
        box.close();
        reconnect();
      }),
      el(
        "button",
        {
          type: "button",
          class: "item danger",
          onclick: async () => {
            const detail =
              "Removes the pairing and drafts from this phone. Forget the phone on the computer as well.";
            if (!(await ask("Unpair this phone?", detail, "Unpair", true)))
              return;
            link.disconnect();
            localStorage.clear();
            location.replace("/");
          },
        },
        icon("trash"),
        el("span", { class: "item-text" }, "Unpair this phone"),
      ),
    ),
    el("small", {}, "Interlinked " + (config.version ?? "")),
  );
}

$("navigate").onclick = guard(navigation);
$("new").onclick = guard(newSession);
$("more").onclick = guard(sessionMenu);
$("settings").onclick = phoneSettings;
$("connection").onclick = $("offline").onclick = reconnect;

/* The page */

function viewport() {
  const view = window.visualViewport;
  if (!view || view.scale > 1.01) return;
  const style = document.documentElement.style;
  const follow = atEnd();
  style.setProperty("--height", view.height + "px");
  style.setProperty("--offset", view.offsetTop + "px");
  document.documentElement.classList.toggle(
    "typing",
    innerHeight - view.height > 120,
  );
  if (follow && current) feed.scrollTop = feed.scrollHeight;
}
window.visualViewport?.addEventListener("resize", viewport);
window.visualViewport?.addEventListener("scroll", viewport);
viewport();

window.addEventListener("online", reconnect);
window.addEventListener("offline", () => connection("Offline"));
window.addEventListener("pageshow", (event) => event.persisted && reconnect());
document.addEventListener(
  "visibilitychange",
  () => !document.hidden && reconnect(),
);
if ("serviceWorker" in navigator) {
  navigator.serviceWorker.register("/worker.js").catch(() => {});
  navigator.serviceWorker.addEventListener("message", ({ data }) => {
    if (catalog.sessions.has(data.session))
      go({ session: data.session }, !!history.state?.session);
  });
}

const offered = pairingCode(location.hash);
if (location.hash.startsWith("#pair=")) history.replaceState(null, "", "/");
if (offered && !localStorage.access) {
  $("code").value = offered;
  $("code").oninput();
  $("manifest").href = "/app.webmanifest?pair=" + offered;
}
list();
reconnect();
