// The live camera: leads to the three places and takes the photos by itself.
import { find, outline, pause, quarters, shape } from './dom.js';
import { makePace } from './pace.js';
import { PLACES, shutterPlace } from './steps.js';

/** @typedef {import('./types').Place} Place */
/** @typedef {import('./types').Progress} Progress */
/** @typedef {import('./phone.js').Shot} Shot */

/**
 * @param {import('./phone.js').Phone} phone
 * @param {{
 *   whileBusy: <T>(job: () => Promise<T>) => Promise<T>,
 *   isBusy: () => boolean,
 *   missing: () => Place[],
 *   took: (place: Place, photo: Blob, progress: Progress) => Promise<void>,
 *   stopped: () => void,
 *   failed: () => void,
 * }} page `missing` are the places that still need a photo, and `stopped` hears when the person or
 *   the phone ends the camera, `failed` when looking for the screen doesn't work.
 */
export function makeCamera(phone, page) {
  const section = find(HTMLDialogElement, '#live');
  const video = find(HTMLVideoElement, 'video', section);
  const view = find(HTMLElement, '.view', section);
  const marks = find(SVGSVGElement, '.view svg', section);
  const over = find(HTMLElement, '.over', section);
  const turn = find(SVGElement, '#turn', section);
  const words = find(HTMLElement, '#hint', section);
  const button = find(HTMLButtonElement, '#shutter', section);
  const count = find(HTMLElement, '#count', section);
  const spots = PLACES.map(({ id, at: [cx, cy] }) => ({ id, spot: shape('circle', { class: 'place', cx, cy, r: 6 }) }));
  find(SVGSVGElement, '#map', section).append(...spots.map(({ spot }) => spot));

  // Everything that belongs to the camera ends with this.
  /** @type {AbortController | undefined} */
  let running;
  /** @type {Place | undefined} */
  let target;
  /** How many quarters the words are turned to the right. */
  let turns = 0;

  /** @param {string} text */
  const hint = (text) => {
    if (words.textContent !== text) words.textContent = text;
  };

  /** @param {Place | null} [now] */
  const mark = (now) => {
    const missing = page.missing();
    target = shutterPlace(missing, now ?? null);
    const text = `${PLACES.length - missing.length} of ${PLACES.length} saved`;
    if (count.textContent !== text) count.textContent = text;
    for (const { id, spot } of spots) {
      spot.setAttribute('class', `place ${missing.includes(id) ? (id === target ? 'now' : '') : 'done'}`);
    }
  };

  // The page doesn't turn with a phone whose rotation lock is on. The words then follow the
  // screen in the picture, as they do in a camera app.
  /** @param {import('./types').Look} look */
  const face = ({ screen, size: [width, height] }) => {
    if (screen) turns = quarters(screen);
    const across = turns % 2 !== 0;
    section.style.setProperty('--turns', String(turns));
    over.classList.toggle('across', across);
    // A screen that is taller than wide needs the phone upright.
    turn.classList.toggle('back', (width > height) !== across);
  };

  // The ring around the shutter shows how soon the photo comes.
  /** @param {number} still From 0 to 1. */
  const ring = (still) => {
    button.classList.toggle('soon', still > 0);
    button.style.setProperty('--still', String(still));
  };

  // What the camera sees now, and how the phone is held for it.
  /** @returns {Promise<Shot>} */
  const grab = async () => {
    // The angles are for the camera on the back.
    const stream = /** @type {MediaStream | null} */ (video.srcObject);
    const back = stream?.getVideoTracks()[0]?.getSettings().facingMode !== 'user';
    const now = back ? held : undefined;
    return { picture: await createImageBitmap(video), held: now };
  };

  // A photo and two more pictures from the same place. The phone's stabilization shifts each a
  // little differently, so together they are more exact than one.
  /**
   * @param {AbortSignal} end
   * @param {Shot} [first]
   */
  const shots = async (end, first) => {
    hint('Taking the photo. Hold still.');
    const all = [first ?? await grab()];
    while (!end.aborted && all.length < 3) {
      await pause(300);
      if (!end.aborted) all.push(await grab());
    }
    return all;
  };

  /**
   * @param {Place} place
   * @param {{ photo: Blob, progress: Progress }} taken
   */
  const took = async (place, { photo, progress }) => {
    const problem = progress.photos.find((report) => report.place === place)?.problem;
    if (!problem) {
      view.classList.remove('taken');
      void view.offsetWidth;
      view.classList.add('taken');
      navigator.vibrate?.(80);
    }
    if (progress.result) stop();
    await page.took(place, photo, progress);
    hint(problem ?? `Photo from the ${place} saved`);
    mark();
  };

  /** @param {AbortSignal} end */
  const watch = async (end) => {
    const pace = makePace();
    ring(0);
    let first = true;
    while (!end.aborted) {
      if (page.isBusy() || document.hidden || video.readyState < HTMLMediaElement.HAVE_CURRENT_DATA) {
        pace.restart();
        ring(0);
        await pause(200);
        continue;
      }
      let tried = false;
      try {
        const seen = await grab();
        const { look, picture } = await phone.look(seen.picture);
        if (end.aborted || page.isBusy()) {
          picture?.close();
          continue;
        }
        const { asks, still } = pace.follow(look, performance.now());
        hint(asks && look.turn ? look.turn : look.hint);
        ring(still);
        face(look);
        turn.toggleAttribute('hidden', !look.turn);
        turn.classList.toggle('small', !asks);
        // The page turns ahead of the phone, once. Only Android can do it, in full screen.
        if (first && look.turn) turnPage(look.size);
        first = false;
        outline(marks, look, true);
        mark(look.toward);
        const place = look.take;
        if (still === 1 && place && picture) {
          tried = true;
          await page.whileBusy(async () => {
            const { problem, taken } = await phone.take(place, await shots(end, { ...seen, picture }));
            if (taken) await took(place, taken);
            else hint(problem);
          });
          pace.restart();
          ring(0);
        } else {
          picture?.close();
        }
      } catch (error) {
        // Such as a picture from a camera that was just turned off.
        if (end.aborted) return;
        console.error(error);
        stop();
        page.failed();
        return;
      }
      // Leaves time to read, and the phone some rest.
      await pause(tried ? 1000 : 60);
    }
  };

  const start = async () => {
    stop();
    const stream = await navigator.mediaDevices.getUserMedia({
      audio: false,
      video: { facingMode: { ideal: 'environment' }, width: { ideal: 1920 }, height: { ideal: 1080 } },
    });
    running = new AbortController();
    const { signal } = running;
    signal.addEventListener('abort', () => {
      for (const track of stream.getTracks()) track.stop();
      video.srcObject = null;
      section.close();
      if (document.fullscreenElement) document.exitFullscreen().catch(console.error);
    });
    stream.getVideoTracks()[0].addEventListener('ended', () => {
      if (signal.aborted) return;
      stop();
      page.stopped();
    });
    try {
      video.srcObject = stream;
      await video.play();
    } catch (error) {
      stop();
      throw error;
    }
    turns = 0;
    section.style.setProperty('--turns', '0');
    over.classList.remove('across');
    turn.setAttribute('hidden', '');
    marks.replaceChildren();
    hint('Fit the whole screen and all six markers in the picture.');
    mark();
    await fillPhone();
    if (signal.aborted) return;
    section.showModal();
    stayAwake(signal);
    watch(signal);
  };

  const stop = () => {
    running?.abort();
    running = undefined;
  };

  // Takes a photo right now, good or not.
  const shutter = () => page.whileBusy(async () => {
    const place = target;
    if (!place || !running) return;
    try {
      await took(place, await phone.snap(place, await shots(running.signal)));
    } catch (error) {
      console.error(error);
      hint(phone.lost);
    }
  });

  button.addEventListener('click', shutter);
  find(HTMLButtonElement, '#close', section).addEventListener('click', () => section.close());
  // Also after Esc, and after Android's gesture to go back where the browser closes dialogs with it.
  section.addEventListener('close', () => {
    if (!running) return;
    stop();
    page.stopped();
  });

  return { start, isOn: () => Boolean(running) };
}

/**
 * Hides the browser's bars. Browsers allow it only soon after a tap, and a question about the
 * camera ends it, so it comes after that. Where it isn't possible, as on an iPhone, they stay.
 */
async function fillPhone() {
  try {
    await document.documentElement.requestFullscreen({ navigationUI: 'hide' });
  } catch (error) {
    console.info(error);
  }
}

/** Turns the page by a quarter, so that the phone follows. @param {[number, number]} size */
async function turnPage([width, height]) {
  try {
    // TypeScript leaves it out because Safari doesn't have it.
    /** @type {any} */
    const orientation = screen.orientation;
    await orientation.lock(width < height ? 'landscape' : 'portrait');
  } catch (error) {
    console.info(error);
  }
}

/** Keeps the phone from going to sleep until `end`. @param {AbortSignal} end */
async function stayAwake(end) {
  /** @type {WakeLockSentinel | undefined} */
  let lock;
  const ask = async () => {
    if (document.hidden || end.aborted) return;
    // Not every browser has it, and a low battery can prevent it.
    lock = await navigator.wakeLock?.request('screen').catch(() => undefined);
    if (end.aborted) lock?.release();
  };
  end.addEventListener('abort', () => lock?.release());
  // Browsers take it back when another app comes to the front.
  document.addEventListener('visibilitychange', ask, { signal: end });
  await ask();
}

// How the phone is held: `beta` and `gamma` of the motion sensor. Unknown without one, or when the
// person or the browser blocks it. Some browsers report it only when it changes, so the last one
// counts for as long as the page is open in front.
/** @type {[number, number] | undefined} */
let held;

/** @param {DeviceOrientationEvent} event */
function feel({ beta, gamma }) {
  held = beta !== null && gamma !== null && Number.isFinite(beta) && Number.isFinite(gamma) ? [beta, gamma] : undefined;
}

document.addEventListener('visibilitychange', () => { held = undefined; });

// Safari's way to ask, which other browsers don't have.
/** @typedef {{ requestPermission?: () => Promise<'granted' | 'denied'> }} Asks */
const motion = /** @type {Asks | undefined} */ (/** @type {unknown} */ (window.DeviceOrientationEvent));

/** Whether the browser asks the person before a page may use the motion sensor. */
export const asksForMotion = Boolean(motion?.requestPermission);

/**
 * Starts to follow how the phone is held. Browsers let a page ask for that only right after a tap.
 * Returns whether the person said no.
 */
export async function useMotion() {
  try {
    if (await motion?.requestPermission?.() === 'denied') return true;
    addEventListener('deviceorientation', feel);
  } catch (error) {
    // Then the screen counts as straight.
    console.error(error);
  }
  return false;
}
