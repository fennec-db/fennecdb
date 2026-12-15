// The shell, kept: a board opened once opens again offline, from these
// files and the replica persisted in IndexedDB. Network first, so a new
// version is taken whenever the server answers; the cache only when it
// does not. API calls and the router are never cached.
const SHELL = 'rookery-shell-v1';
const FILES = ['/', '/style.css', '/icon.svg', '/app.js', '/canvas.js', '/ui.js', '/merge.js', '/pending.js', '/history.js', '/export.js',
  '/vendor/fennec.js', '/vendor/builder.js', '/vendor/http.js', '/vendor/fennec.wasm', '/vendor/diff3.mjs'];

self.addEventListener('install', (e) => e.waitUntil(caches.open(SHELL).then((c) => c.addAll(FILES))));
self.addEventListener('activate', (e) => e.waitUntil(self.clients.claim()));
self.addEventListener('fetch', (e) => {
  const url = new URL(e.request.url);
  if (e.request.method !== 'GET' || url.origin !== location.origin || url.pathname.startsWith('/api/')) return;
  const page = e.request.mode === 'navigate';
  e.respondWith(
    fetch(e.request)
      .then((res) => {
        if (res.ok) caches.open(SHELL).then((c) => c.put(page ? '/' : e.request, res.clone()));
        return res;
      })
      .catch(() => caches.match(page ? '/' : e.request).then((r) => r ?? Response.error())),
  );
});
