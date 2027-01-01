// Measures on the phone, next to the page so that the live camera stays smooth.
import init, { Session } from './calibrate.js';

/** @typedef {import('./types').Place} Place */
/** @typedef {typeof jobs} Jobs */

// Longer than this, a picture holds more detail than the markers need.
const PHOTO_SIDE = 3200;
// Enough for a person to check the circles, and quick to send.
const SENT_SIDE = 1600;
// The live camera is looked at in less detail, and in still less if that takes too long.
const LOOK_SIDES = [1280, 960, 720];
const MAX_LOOK_MS = 350;

const canvas = new OffscreenCanvas(1, 1);
const context = /** @type {OffscreenCanvasRenderingContext2D} */ (canvas.getContext('2d', { willReadFrequently: true }));
const ready = init();
/** @type {Session | undefined} */
let started;
let detail = 0;

function session() {
  if (!started) throw new Error('not started');
  return started;
}

/**
 * @param {ImageBitmap} bitmap
 * @param {number} side
 */
function draw(bitmap, side) {
  const scale = Math.min(1, side / Math.max(bitmap.width, bitmap.height));
  canvas.width = Math.round(bitmap.width * scale);
  canvas.height = Math.round(bitmap.height * scale);
  context.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
  return context.getImageData(0, 0, canvas.width, canvas.height);
}

/**
 * Keeps a photo and returns what came out, with the photo as the computer gets it. It is the first
 * of `pictures`, and the others were taken right after it. `held` says for each how the phone was
 * held, if that is known.
 * @param {{ place: Place, pictures: ImageBitmap[], held: ([number, number] | undefined)[] }} taken
 */
async function add({ place, pictures, held }) {
  const drawn = pictures.map((picture, i) => ({ pixels: draw(picture, PHOTO_SIDE), held: held[i] }));
  const [{ pixels: { data, width, height } }] = drawn;
  // The phone may be turned in between.
  const alike = drawn.filter(({ pixels }) => pixels.width === width && pixels.height === height);
  const all = new Uint8Array(alike.length * data.length);
  alike.forEach(({ pixels }, i) => all.set(pixels.data, i * data.length));
  const angles = Float64Array.from(alike.flatMap((picture) => picture.held ?? [NaN, NaN]));
  /** @type {string[]} */
  const lines = JSON.parse(session().add(place, all, width, height, angles));
  draw(pictures[0], SENT_SIDE);
  const photo = await canvas.convertToBlob({ type: 'image/jpeg', quality: 0.85 });
  return { place, photo, ...outcome(lines) };
}

/** Where the photos stand. @param {string[]} lines What to tell the computer about that. */
function outcome(lines) {
  /** @type {import('./types').Progress} */
  const progress = JSON.parse(session().progress());
  return { lines, progress, solved: session().solved(), code: session().code() };
}

const jobs = {
  /** @param {{ invite: string }} details */
  start({ invite }) {
    started?.free();
    started = undefined;
    started = new Session(invite);
    /** @type {import('./types').Connection} */
    const connection = JSON.parse(started.connection());
    return { connection };
  },
  /**
   * Looks at the live camera, and gives the picture back if it is good enough for a photo.
   * @param {{ pictures: [ImageBitmap] }} details
   */
  look({ pictures: [picture] }) {
    /** @returns {import('./types').Look} */
    const lookIn = (/** @type {number} */ side, /** @type {boolean} */ again) => {
      const { data, width } = draw(picture, side);
      return JSON.parse(session().look(new Uint8Array(data.buffer), width, again));
    };
    const began = performance.now();
    const side = LOOK_SIDES[detail];
    let look = lookIn(side, false);
    if (performance.now() - began > MAX_LOOK_MS && detail < LOOK_SIDES.length - 1) detail += 1;
    if (look.closer && Math.max(picture.width, picture.height) > side) look = lookIn(PHOTO_SIDE, true);
    return { look, picture: look.take ? picture : undefined };
  },
  /**
   * Takes a photo that looked good. If it isn't in full detail, the next look tries again.
   * @param {Parameters<typeof add>[0]} details
   */
  async take(details) {
    const taken = await add(details);
    const problem = taken.progress.photos.find((photo) => photo.place === details.place)?.problem;
    if (!problem) return { taken };
    session().forget(details.place);
    return { problem };
  },
  /** @param {Parameters<typeof add>[0]} details */
  photo: (details) => add(details),
  /** @param {{ chosen: number[] }} details */
  choose({ chosen }) {
    return outcome(JSON.parse(session().choose(Uint32Array.from(chosen))));
  },
  /** The result as only the computer can read it. @param {{ photo: Blob }} details */
  async seal({ photo }) {
    const nonce = crypto.getRandomValues(new Uint8Array(12));
    const sealed = session().sealed(new Uint8Array(await photo.arrayBuffer()), nonce);
    if (!sealed) throw new Error('there is no result');
    return sealed;
  },
  /** @param {{ place: Place }} details */
  forget({ place }) {
    session().forget(place);
    return outcome([]);
  },
};

// One job at a time, in order.
let last = Promise.resolve();
onmessage = ({ data: { id, job, details } }) => {
  last = last.then(async () => {
    try {
      await ready;
      const answer = await jobs[/** @type {keyof Jobs} */ (job)](details);
      postMessage({ id, answer }, { transfer: answer && 'picture' in answer && answer.picture ? [answer.picture] : [] });
    } catch (error) {
      postMessage({ id, error: error instanceof Error ? error.message : String(error) });
    } finally {
      for (const picture of details.pictures ?? []) picture.close();
    }
  });
};
