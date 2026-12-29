// Keeps a result until the computer has it. When the computer joins another network, its new code
// opens this page once more, and the photos don't have to be taken again.

/** @typedef {import('./outbox.js').Result} Result */

const KEPT = 'calibration-result';
const KEEP_MS = 60 * 60 * 1000;

// One change after the other, so that a result which is done doesn't come back.
let changing = Promise.resolve();

/**
 * Replaces what is kept. `key` says which code on the computer's screen it belongs to.
 * @param {string} key
 * @param {Result | undefined} result
 */
export function keep(key, result) {
  changing = changing.then(async () => {
    if (!result) {
      localStorage.removeItem(KEPT);
      return;
    }
    const { line, code } = result;
    const [photo, sealed] = await Promise.all([result.photo, result.sealed].map(toUrl));
    localStorage.setItem(KEPT, JSON.stringify({ at: Date.now(), key, line, code, photo, sealed }));
    // It only saves work later, so the page goes on without it.
  }).catch(console.error);
  return changing;
}

/**
 * The result that this page measured before for the same code, or for its newer version.
 * @param {string} key
 * @returns {Result | undefined}
 */
export function kept(key) {
  try {
    const found = JSON.parse(localStorage.getItem(KEPT) ?? 'null');
    if (!found || found.key !== key || Date.now() - found.at > KEEP_MS) return undefined;
    const { line, code, photo, sealed } = found;
    return { line, code, photo: fromUrl(photo), sealed: fromUrl(sealed) };
  } catch (error) {
    console.error(error);
    return undefined;
  }
}

/**
 * @param {Blob} blob
 * @returns {Promise<string>}
 */
const toUrl = (blob) => new Promise((resolve, reject) => {
  const reader = new FileReader();
  reader.onload = () => resolve(String(reader.result));
  reader.onerror = () => reject(reader.error);
  reader.readAsDataURL(blob);
});

/** @param {string} url */
const fromUrl = (url) => new Blob([Uint8Array.from(atob(url.split(',')[1]), (c) => c.charCodeAt(0))]);
