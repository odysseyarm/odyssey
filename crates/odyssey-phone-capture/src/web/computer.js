// Measuring on the computer, for the page that comes from there.

/** @typedef {import('./types').Place} Place */
/** @typedef {import('./types').Progress} Progress */

/** @type {import('./page.js').Meter} */
export const computer = {
  lost: "Couldn't reach the computer. Make sure the phone is on the same network and the dots are still on the screen.",
  photo: async (place, canvas) => json(await ask(`photo/${place}`, { method: 'POST', body: await jpeg(canvas) })),
  choose: async (chosen) => json(await ask('markers', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(chosen),
  })),
};

/** What the computer has already. Phones often reload a page after the camera app. */
export const progress = async () => json(await ask('progress'));

/** A photo that the computer has. @param {Place} place */
export const photo = async (place) => (await ask(`photo/${place}`)).blob();

/**
 * @param {string} path
 * @param {RequestInit} [options]
 */
async function ask(path, options) {
  const answer = await fetch(path, options);
  if (!answer.ok) throw new Error(`the computer answered ${answer.status}`);
  return answer;
}

/**
 * @param {Response} answer
 * @returns {Promise<Progress>}
 */
const json = (answer) => answer.json();

/**
 * @param {HTMLCanvasElement} canvas
 * @returns {Promise<Blob>}
 */
const jpeg = (canvas) => new Promise((resolve, reject) => {
  canvas.toBlob((blob) => (blob ? resolve(blob) : reject(new Error('no photo'))), 'image/jpeg', 0.92);
});
