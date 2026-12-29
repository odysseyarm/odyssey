// Measuring on the phone, for the page on the website.
import { openOutbox } from './outbox.js';

/** @typedef {import('./types').Place} Place */
/** @typedef {import('./types').Progress} Progress */
/** @typedef {import('./worker.js').Jobs} Jobs */
/** @typedef {Awaited<ReturnType<Jobs['photo']>>} Taken */
/** @typedef {Awaited<ReturnType<typeof openPhone>>} Phone */

/**
 * A picture from the camera, and how the phone was held for it, if that is known: `beta` and
 * `gamma` of the motion sensor.
 * @typedef {{ picture: ImageBitmap, held?: [number, number] }} Shot
 */

/**
 * Throws `newer` for a code that this page is too old for, `older` for one from an Odyssey that is
 * too old for this page, and `damaged` for an incomplete one.
 * @param {string} invite What follows the `#` in the page's address.
 * @param {Parameters<typeof openOutbox>[1]} on
 */
export async function openPhone(invite, on) {
  const ask = openWorker();
  const { connection } = await ask('start', { invite });
  const outbox = openOutbox(connection, on);
  /** The photo from the middle. @type {Blob | undefined} */
  let middle;

  // Tells the computer what came out, and passes the progress on to the page.
  /** @param {Awaited<ReturnType<Jobs['choose' | 'forget']>>} outcome */
  const pass = async ({ progress, lines, solved, code }) => {
    for (const line of lines) outbox.tell(line);
    if (solved && middle) {
      const sealed = await ask('seal', { photo: middle });
      outbox.send({ line: solved, photo: middle, sealed: new Blob([sealed]), code });
    } else {
      outbox.clear();
    }
    return progress;
  };
  /** @param {Taken} taken */
  const keep = async (taken) => {
    if (taken.place === 'middle') middle = taken.photo;
    return { photo: taken.photo, progress: await pass(taken) };
  };
  /** @param {Shot[]} shots */
  const apart = (shots) => ({ pictures: shots.map(({ picture }) => picture), held: shots.map(({ held }) => held) });

  return {
    lost: "This browser couldn't measure the photo. Close other apps or reload the page.",
    outbox,
    /** @param {ImageBitmap} picture */
    look: (picture) => ask('look', { pictures: [picture] }),
    /**
     * Takes a photo that looked good, or says why it isn't good enough after all.
     * @param {Place} place
     * @param {Shot[]} shots
     */
    take: async (place, shots) => {
      const { problem, taken } = await ask('take', { place, ...apart(shots) });
      return taken ? { taken: await keep(taken) } : { problem };
    },
    /**
     * Takes a photo, good or not.
     * @param {Place} place
     * @param {Shot[]} shots
     */
    snap: async (place, shots) => keep(await ask('photo', { place, ...apart(shots) })),
    /**
     * @param {Place} place
     * @param {HTMLCanvasElement} canvas
     */
    photo: async (place, canvas) => {
      const { progress } = await keep(await ask('photo', { place, ...apart([{ picture: await createImageBitmap(canvas) }]) }));
      return progress;
    },
    /** @param {number[]} chosen */
    choose: async (chosen) => pass(await ask('choose', { chosen })),
    /** @param {Place} place */
    forget: async (place) => pass(await ask('forget', { place })),
  };
}

/** Starts the worker, and returns how to ask it for one of its jobs. */
function openWorker() {
  const worker = new Worker('worker.js', { type: 'module' });
  /** @type {Map<number, { resolve: (answer: any) => void, reject: (error: Error) => void }>} */
  const waiting = new Map();
  /** @type {Error | undefined} */
  let broken;
  let last = 0;
  worker.onmessage = ({ data }) => {
    const asked = waiting.get(data.id);
    waiting.delete(data.id);
    if (data.error !== undefined) asked?.reject(new Error(data.error));
    else asked?.resolve(data.answer);
  };
  worker.onerror = (event) => {
    broken = new Error(event.message || 'the worker failed');
    for (const { reject } of waiting.values()) reject(broken);
    waiting.clear();
  };
  /**
   * @template {keyof Jobs} K
   * @param {K} job
   * @param {Parameters<Jobs[K]>[0]} details
   * @returns {Promise<Awaited<ReturnType<Jobs[K]>>>}
   */
  return (job, details) => new Promise((resolve, reject) => {
    if (broken) {
      reject(broken);
      return;
    }
    last += 1;
    waiting.set(last, { resolve, reject });
    worker.postMessage({ id: last, job, details }, 'pictures' in details ? details.pictures : []);
  });
}
