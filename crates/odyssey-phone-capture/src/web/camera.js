// The live camera: leads to the three places and takes the photos by itself.
import { find, outline, pause, shape } from './dom.js';
import { PLACES } from './steps.js';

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
 * }} page `missing` are the places that still need a photo, and `stopped` hears when the phone ends
 *   the camera, `failed` when looking for the screen doesn't work.
 */
export function makeCamera(phone, page) {
  const section = find(HTMLElement, '#live');
  const video = find(HTMLVideoElement, 'video', section);
  const view = find(HTMLElement, '.view', section);
  const marks = find(SVGSVGElement, '.view svg', section);
  const words = find(HTMLElement, '#hint', section);
  const spots = PLACES.map(({ id, at: [cx, cy] }) => ({ id, spot: shape('circle', { class: 'place', cx, cy, r: 6 }) }));
  find(SVGSVGElement, '.guide svg', section).append(...spots.map(({ spot }) => spot));

  // Everything that belongs to the camera ends with this.
  /** @type {AbortController | undefined} */
  let running;
  /** The place that the directions lead to. @type {Place | null} */
  let toward = null;

  /** @param {string} text */
  const hint = (text) => {
    if (words.textContent !== text) words.textContent = text;
  };

  /** @param {Place | null} [now] */
  const mark = (now) => {
    const missing = page.missing();
    for (const { id, spot } of spots) {
      spot.setAttribute('class', `place ${missing.includes(id) ? (id === now ? 'now' : '') : 'done'}`);
    }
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
    hint(problem ?? 'Photo taken');
    mark();
  };

  /** @param {AbortSignal} end */
  const watch = async (end) => {
    while (!end.aborted) {
      if (page.isBusy() || document.hidden || video.readyState < HTMLMediaElement.HAVE_CURRENT_DATA) {
        await pause(200);
        continue;
      }
      let good = false;
      try {
        const seen = await grab();
        const { look, picture } = await phone.look(seen.picture);
        if (end.aborted) return;
        toward = look.toward;
        hint(look.hint);
        view.style.aspectRatio = `${look.size[0]} / ${look.size[1]}`;
        outline(marks, look, true);
        mark(look.toward);
        const place = look.take;
        if (place && picture && !page.isBusy()) {
          good = await page.whileBusy(async () => {
            const { problem, taken } = await phone.take(place, await shots(end, { ...seen, picture }));
            if (taken) await took(place, taken);
            else hint(problem);
            return Boolean(taken);
          });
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
      await pause(good ? 1000 : 60);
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
      section.hidden = true;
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
    hint('Point the phone at the screen, with the whole screen in view.');
    section.hidden = false;
    mark();
    stayAwake(signal);
    watch(signal);
  };

  const stop = () => {
    running?.abort();
    running = undefined;
  };

  // Takes a photo right now, good or not.
  const shutter = () => page.whileBusy(async () => {
    const place = toward ?? page.missing()[0];
    if (!place || !running) return;
    try {
      await took(place, await phone.snap(place, await shots(running.signal)));
    } catch (error) {
      console.error(error);
      hint(phone.lost);
    }
  });

  return {
    start,
    shutter,
    isOn: () => Boolean(running),
    scroll: () => section.scrollIntoView({ behavior: 'smooth', block: 'start' }),
  };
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
