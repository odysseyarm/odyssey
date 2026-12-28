// Measures on the phone, next to the page so that the live camera stays smooth.
import init, { Session } from './calibrate.js';

// Longer than this, a picture holds more detail than the markers need.
const PHOTO_SIDE = 3200;
// Enough for a person to check the circles, and quick to send.
const SENT_SIDE = 1600;
// The live camera is looked at in less detail, and in still less if that takes too long.
const LOOK_SIDES = [1280, 960, 720];
const MAX_LOOK_MS = 350;

const canvas = new OffscreenCanvas(1, 1);
const context = canvas.getContext('2d', { willReadFrequently: true });
const ready = init();
let session;
let detail = 0;

function draw(bitmap, side) {
  const scale = Math.min(1, side / Math.max(bitmap.width, bitmap.height));
  canvas.width = Math.round(bitmap.width * scale);
  canvas.height = Math.round(bitmap.height * scale);
  context.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
  return context.getImageData(0, 0, canvas.width, canvas.height);
}

// Keeps a photo and returns what came out, with the photo as the computer gets it.
async function add(place, bitmap) {
  const { data, width } = draw(bitmap, PHOTO_SIDE);
  const lines = JSON.parse(session.add(place, data, width));
  draw(bitmap, SENT_SIDE);
  const photo = await canvas.convertToBlob({ type: 'image/jpeg', quality: 0.85 });
  return { place, lines, photo, ...state() };
}

function state() {
  return {
    progress: JSON.parse(session.progress()),
    solved: session.solved(),
    code: session.code(),
  };
}

const jobs = {
  start({ invite }) {
    session?.free();
    session = undefined;
    session = new Session(invite);
    return { connection: JSON.parse(session.connection()) };
  },
  // Looks at the live camera, and takes the photo from the same picture when it is good.
  async look({ bitmap }) {
    const started = performance.now();
    const { data, width } = draw(bitmap, LOOK_SIDES[detail]);
    const look = JSON.parse(session.look(data, width));
    if (performance.now() - started > MAX_LOOK_MS && detail < LOOK_SIDES.length - 1) detail += 1;
    if (!look.take) return { look };
    const taken = await add(look.take, bitmap);
    const { problem } = taken.progress.photos.find((photo) => photo.place === look.take);
    if (!problem) return { look, taken };
    // Not good enough in full detail. The next look tries again.
    session.forget(look.take);
    return { look: { ...look, take: null, hint: problem } };
  },
  photo: ({ place, bitmap }) => add(place, bitmap),
  choose({ chosen }) {
    const lines = JSON.parse(session.choose(Uint32Array.from(chosen)));
    return { lines, ...state() };
  },
  // The result as only the computer can read it.
  async seal({ photo }) {
    const nonce = crypto.getRandomValues(new Uint8Array(12));
    return session.sealed(new Uint8Array(await photo.arrayBuffer()), nonce);
  },
  forget({ place }) {
    session.forget(place);
    return state();
  },
};

// One job at a time, in order.
let last = Promise.resolve();
onmessage = ({ data }) => {
  last = last.then(async () => {
    try {
      await ready;
      postMessage({ id: data.id, answer: await jobs[data.job](data) });
    } catch (error) {
      postMessage({ id: data.id, error: String(error?.message ?? error) });
    } finally {
      data.bitmap?.close();
    }
  });
};
