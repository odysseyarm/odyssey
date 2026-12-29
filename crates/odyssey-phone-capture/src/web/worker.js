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

// Keeps a photo and returns what came out, with the photo as the computer gets it. It is the first
// of `pictures`, and the others were taken right after it. `held` says for each how the phone was
// held, if that is known.
async function add(place, pictures, held = []) {
  const drawn = pictures.map((picture, i) => ({ pixels: draw(picture, PHOTO_SIDE), held: held[i] }));
  const [{ pixels: { data, width, height } }] = drawn;
  // The phone may be turned in between.
  const alike = drawn.filter(({ pixels }) => pixels.width === width && pixels.height === height);
  const all = new Uint8Array(alike.length * data.length);
  alike.forEach(({ pixels }, i) => all.set(pixels.data, i * data.length));
  const angles = Float64Array.from(alike.flatMap((picture) => picture.held ?? [NaN, NaN]));
  const lines = JSON.parse(session.add(place, all, width, height, angles));
  draw(pictures[0], SENT_SIDE);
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
  // Looks at the live camera, and gives the picture back if it is good enough for a photo.
  look({ pictures: [picture] }) {
    const started = performance.now();
    const { data, width } = draw(picture, LOOK_SIDES[detail]);
    const look = JSON.parse(session.look(data, width));
    if (performance.now() - started > MAX_LOOK_MS && detail < LOOK_SIDES.length - 1) detail += 1;
    return look.take ? { look, picture } : { look };
  },
  // Takes a photo that looked good. If it isn't in full detail, the next look tries again.
  async take({ place, pictures, held }) {
    const taken = await add(place, pictures, held);
    const { problem } = taken.progress.photos.find((photo) => photo.place === place);
    if (!problem) return { taken };
    session.forget(place);
    return { problem };
  },
  photo: ({ place, pictures, held }) => add(place, pictures, held),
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
      const answer = await jobs[data.job](data);
      postMessage({ id: data.id, answer }, answer.picture ? [answer.picture] : []);
    } catch (error) {
      postMessage({ id: data.id, error: String(error?.message ?? error) });
    } finally {
      for (const picture of data.pictures ?? []) picture.close();
    }
  });
};
