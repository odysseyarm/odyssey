// Saves the page on the phone, for a place without internet, and changes to a newer version.

/** @param {() => boolean} isIdle Whether opening the page again would lose nothing. */
export async function saveOffline(isIdle) {
  const workers = navigator.serviceWorker;
  // Browsers leave it out in private windows.
  if (!workers) return;
  const saved = await workers.register('sw.js');
  let changing = false;
  workers.addEventListener('controllerchange', () => {
    if (changing && isIdle()) location.reload();
  });
  // A newer version waits until no page uses the older one any more, so ask for it to go on.
  const change = () => {
    if (!saved.waiting || !workers.controller || !isIdle()) return;
    changing = true;
    saved.waiting.postMessage('use');
  };
  change();
  saved.addEventListener('updatefound', () => {
    saved.installing?.addEventListener('statechange', change);
  });
}
