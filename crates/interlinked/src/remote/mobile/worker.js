// Replaced with a hash of every file by the host, so an update never mixes old and new files.
const cacheName = "interlinked-__VERSION__";
const shell = [
  "/",
  "/app.js",
  "/dom.js",
  "/markdown.js",
  "/sync.js",
  "/terminal.js",
  "/transcript.js",
  "/work.js",
  "/app.css",
  "/theme.css",
  "/icons.svg",
  "/icon.png",
  "/icon.svg",
];
const large = [
  "/vendor/marked.js",
  "/vendor/xterm.js",
  "/vendor/xterm.css",
  "/vendor/addon-fit.js",
  "/fonts/inter.ttf",
  "/fonts/mono.ttf",
  "/fonts/mono-medium.ttf",
];

self.addEventListener("install", (event) => {
  self.skipWaiting();
  event.waitUntil(
    caches.open(cacheName).then((cache) => cache.addAll([...shell, ...large])),
  );
});
self.addEventListener("activate", (event) =>
  event.waitUntil(
    (async () => {
      for (const name of await caches.keys())
        if (name !== cacheName) await caches.delete(name);
      await clients.claim();
    })(),
  ),
);

async function fresh(request) {
  const cache = await caches.open(cacheName);
  try {
    const response = await fetch(request);
    if (response.ok) await cache.put(request, response.clone());
    return response;
  } catch (error) {
    const saved = await cache.match(request);
    if (saved) return saved;
    throw error;
  }
}

self.addEventListener("fetch", (event) => {
  const { request } = event;
  const url = new URL(request.url);
  if (request.method !== "GET" || url.origin !== location.origin || url.search)
    return;
  if (large.includes(url.pathname))
    event.respondWith(
      caches.match(request).then((saved) => saved ?? fetch(request)),
    );
  else if (shell.includes(url.pathname)) event.respondWith(fresh(request));
});
self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  const id = event.notification.data;
  event.waitUntil(
    (async () => {
      const [open] = await clients.matchAll({ type: "window" });
      if (!open)
        return clients.openWindow("/#session=" + encodeURIComponent(id));
      open.postMessage({ session: id });
      return open.focus();
    })(),
  );
});
