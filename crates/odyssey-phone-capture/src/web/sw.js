// Keeps the page on the phone, so it also opens where there is no internet.
const CACHE = 'calibrate';
const FILES = ['./', 'worker.js', 'calibrate.js', 'calibrate_bg.wasm'];
// After this long, the saved page is better than a slow network.
const PATIENCE_MS = 4000;

self.addEventListener('install', (event) => {
  self.skipWaiting();
  const files = FILES.map((file) => new Request(file, { cache: 'reload' }));
  event.waitUntil(caches.open(CACHE).then((cache) => cache.addAll(files)));
});

self.addEventListener('activate', (event) => event.waitUntil(self.clients.claim()));

self.addEventListener('fetch', (event) => {
  const { request } = event;
  if (request.method === 'GET' && request.url.startsWith(self.registration.scope)) {
    event.respondWith(answer(event));
  }
});

// The page from the website when it can be reached, because it may be newer.
async function answer(event) {
  const { request } = event;
  const cache = await caches.open(CACHE);
  const fresh = fetch(request, { cache: 'no-cache' }).then(async (response) => {
    if (response.ok) await cache.put(request, response.clone());
    return response;
  });
  event.waitUntil(fresh.catch(() => {}));
  const patience = new Promise((resolve) => setTimeout(resolve, PATIENCE_MS));
  const saved = () => cache.match(request, { ignoreSearch: true });
  const first = await Promise.race([fresh.catch(() => undefined), patience]);
  if (first?.ok) return first;
  return (await saved()) ?? fresh;
}
