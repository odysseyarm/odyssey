// Keeps the page on the phone, so it also opens where there is no internet.
//
// It keeps one whole version at a time, because files from two versions don't work together. The
// page comes from there even with internet. When the website has a newer version, the browser finds
// a changed list below and saves that version next to the older one. The page then changes to it.
// See offline.js.

// Each file and the hash of its content. `service_worker` in lib.rs fills in both.
const VERSION = '';
/** @type {[file: string, integrity: string][]} */
const FILES = [];

const worker = /** @type {ServiceWorkerGlobalScope} */ (/** @type {unknown} */ (self));
const PREFIX = 'calibrate';
const NAME = `${PREFIX}-${VERSION}`;

// All files or none. A file that doesn't match its hash is from another version.
async function save() {
  const cache = await caches.open(NAME);
  await cache.addAll(FILES.map(([file, integrity]) => new Request(file, { cache: 'reload', integrity })));
}

async function removeOthers() {
  const names = await caches.keys();
  const others = names.filter((name) => name.startsWith(PREFIX) && name !== NAME);
  await Promise.all(others.map((name) => caches.delete(name)));
}

/** @param {Request} request */
async function answer(request) {
  const cache = await caches.open(NAME);
  return await cache.match(request, { ignoreSearch: true }) ?? fetch(request);
}

worker.addEventListener('install', (event) => event.waitUntil(save()));
worker.addEventListener('activate', (event) => event.waitUntil(removeOthers()));
worker.addEventListener('message', ({ data }) => {
  if (data === 'use') worker.skipWaiting();
});
worker.addEventListener('fetch', (event) => {
  const { request } = event;
  if (request.method === 'GET' && request.url.startsWith(worker.registration.scope)) {
    event.respondWith(answer(request));
  }
});
