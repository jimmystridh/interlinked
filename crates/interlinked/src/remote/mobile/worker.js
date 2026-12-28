const shell = [
  "/",
  "/app.js",
  "/sync.js",
  "/app.css",
  "/icon.svg",
  "/app.webmanifest",
];
const cacheName = "interlinked-shell-v1";
self.addEventListener("install", (event) =>
  event.waitUntil(caches.open(cacheName).then((cache) => cache.addAll(shell))),
);
self.addEventListener("fetch", (event) => {
  const url = new URL(event.request.url);
  if (
    event.request.method !== "GET" ||
    url.origin !== location.origin ||
    url.search ||
    !shell.includes(url.pathname)
  )
    return;
  event.respondWith(
    (async () => {
      const cache = await caches.open(cacheName);
      try {
        const response = await fetch(event.request);
        if (response.ok) await cache.put(event.request, response.clone());
        return response;
      } catch {
        return cache.match(event.request);
      }
    })(),
  );
});
self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  event.waitUntil(
    clients.openWindow(
      "/#session=" + encodeURIComponent(event.notification.data),
    ),
  );
});
