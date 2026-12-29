// This page works in two places. From the website it measures on the phone, with the live camera,
// and sends the result to the computer over a direct link. From the computer itself it only takes
// photos, because browsers allow no live camera there, and the computer measures.
import { makeChooser, MARKERS } from './chooser.js';
import { find, say } from './dom.js';
import { makeSteps, PLACES } from './steps.js';

/** @typedef {import('./types').Place} Place */
/** @typedef {import('./types').Progress} Progress */

/**
 * What measures the photos. `lost` says why it may not answer.
 * @typedef {{
 *   lost: string,
 *   photo: (place: Place, canvas: HTMLCanvasElement) => Promise<Progress>,
 *   choose: (chosen: number[]) => Promise<Progress>,
 * }} Meter
 */

const LOCAL = location.protocol === 'http:';
const TITLE = 'Take three photos of the screen';
const PHOTO_INTRO = 'Fit the whole screen and all six markers in each photo. Hold the phone sideways, stand as close as that allows, and turn off the flash and the zoom.';
const LIVE_INTRO = 'Hold the phone sideways and point the camera at the screen. The page takes a photo from the middle and from both sides by itself.';
const ASKS = 'If the browser asks for motion and orientation, allow it, so that Odyssey knows whether the screen leans.';
const STRAIGHT = 'Assuming the screen is straight, not leaning forward, back or to a side.';

const title = find(HTMLElement, '#title');
const intro = find(HTMLElement, '#intro');
const link = find(HTMLElement, '#link');
const note = find(HTMLElement, '#note');
const result = find(HTMLElement, '#result');
const list = find(HTMLElement, '#steps');
const typed = find(HTMLElement, '#typed');
const start = find(HTMLButtonElement, '#start');
const shutter = find(HTMLButtonElement, '#shutter');
const restart = find(HTMLButtonElement, '#restart');
const correct = find(HTMLButtonElement, '#correct');

/** @type {Meter | undefined} */
let meter;
/** Whether the live camera takes the photos. */
let live = false;
/** @type {Progress} */
let last = { photos: [], result: null };
/** Shows what became of a finished calibration. */
let report = () => say(result, 'good', 'Screen measured');
/** What the buttons for the live camera do. @type {(place?: Place) => Promise<void>} */
let again = async () => {};

const steps = makeSteps({ picked: send, retake: (place) => again(place) });
const chooser = makeChooser(choose);

let jobs = 0;

/**
 * Turns the buttons off until `job` is over, however it ends.
 * @template T
 * @param {() => Promise<T>} job
 */
async function whileBusy(job) {
  /** @param {number} change */
  const count = (change) => {
    jobs += change;
    const busy = jobs > 0;
    for (const button of [start, shutter, restart]) button.disabled = busy;
    for (const card of steps.cards) card.disable(busy);
    chooser.disable(busy);
  };
  count(1);
  try {
    return await job();
  } finally {
    count(-1);
  }
}

/**
 * Checks a photo from the phone's camera app.
 * @param {Place} place
 * @param {File} file
 */
function send(place, file) {
  return whileBusy(async () => {
    if (!meter) return;
    const card = steps.card(place);
    clearResult();
    card.checking();
    try {
      await card.paint(file);
    } catch {
      // The photos from before still count.
      show(last);
      say(card.message, 'bad', "Couldn't read this photo. Take it again.");
      return;
    }
    try {
      show(await meter.photo(place, card.canvas));
    } catch (error) {
      console.error(error);
      say(card.message, 'bad', `${meter.lost} Then take the photo again.`);
    }
  });
}

/** @param {number[]} chosen */
function choose(chosen) {
  return whileBusy(async () => {
    if (!meter) return;
    try {
      show(await meter.choose(chosen));
    } catch (error) {
      console.error(error);
      say(result, 'bad', `${meter.lost} Then try again.`);
    }
  });
}

function clearResult() {
  say(result, '', '');
  chooser.close();
  for (const element of [correct, restart, typed]) element.hidden = true;
}

function openChooser() {
  const middle = last.photos.find((photo) => photo.place === 'middle');
  if (last.result && middle) chooser.open(last.result, middle, steps.card('middle').canvas);
  correct.hidden = true;
}

correct.addEventListener('click', () => {
  openChooser();
  chooser.scroll();
});

/** @param {Progress} progress */
function show(progress) {
  last = progress;
  const { photos, result: outcome } = progress;
  const solved = Boolean(outcome && !outcome.problem);
  for (const card of steps.cards) {
    // Until the markers are known, a circle would also be on lights that aren't markers.
    const circles = Boolean(outcome && !outcome.choose);
    card.update(photos.find((photo) => photo.place === card.id), { camera: live, circles });
  }
  clearResult();
  const others = (outcome?.choices.length ?? 0) > MARKERS;
  title.textContent = solved ? 'Finish on the computer' : TITLE;
  if (solved) {
    intro.textContent = `Check that every circle is on a marker. If one is on something else, ${others ? 'choose the markers yourself' : 'turn that light off or cover it and take the photos again'}.`;
    say(note, 'warn', outcome?.assumes_straight ? STRAIGHT : '');
    report();
  } else {
    intro.textContent = live ? LIVE_INTRO : PHOTO_INTRO;
    say(result, 'warn', outcome?.problem ?? '');
  }
  restart.hidden = !(live && outcome && !solved);
  correct.hidden = !(solved && others);
  if (outcome?.choose) openChooser();
  if (outcome) (solved ? title : result).scrollIntoView({ behavior: 'smooth', block: 'center' });
}

/** The places that still need a photo. */
function missing() {
  const good = last.photos.filter((photo) => !photo.problem).map((photo) => photo.place);
  return PLACES.map((place) => place.id).filter((place) => !good.includes(place));
}

/**
 * Shows only why the page can't go on.
 * @param {string} what
 * @param {string} why
 */
function stop(what, why) {
  title.textContent = what;
  intro.textContent = why;
  for (const element of [list, start]) element.hidden = true;
}

const failed = () => stop("Couldn't start", "Reload the page. If that doesn't help, update the phone's software or open the page in another browser.");

// The page from the computer.
async function onComputer() {
  intro.textContent = PHOTO_INTRO;
  const { computer, photo, progress } = await import('./computer.js');
  meter = computer;
  try {
    // Phones often reload the page after the camera app. It then picks up where it was.
    const before = await progress();
    const good = before.photos.filter(({ problem }) => !problem);
    await Promise.all(good.map(async ({ place }) => steps.card(place).restore(await photo(place))));
    if (!jobs && !last.photos.length) show(before);
  } catch (error) {
    console.error(error);
  }
}

// The page from the website.
async function onPhone() {
  const [{ saveOffline }, { openPhone }, { asksForMotion, makeCamera, useMotion }] = await Promise.all([
    import('./offline.js'), import('./phone.js'), import('./camera.js'),
  ]);
  let touched = false;
  saveOffline(() => !touched).catch(console.error);
  addEventListener('hashchange', () => location.reload());
  const invite = location.hash.slice(1);
  if (!invite) {
    stop('Calibrate the screen', 'In Odyssey on the computer, start the calibration with a phone. Then scan the code on the screen.');
    return;
  }
  if (typeof OffscreenCanvas === 'undefined' || typeof RTCPeerConnection === 'undefined') {
    stop('This browser is too old', "Update the phone's software or open the page in another browser.");
    return;
  }
  intro.textContent = asksForMotion ? `${LIVE_INTRO} ${ASKS}` : LIVE_INTRO;
  list.hidden = true;

  /** @type {import('./phone.js').Phone} */
  let phone;
  try {
    phone = await openPhone(invite, { changed: deliver, linked });
  } catch (error) {
    console.error(error);
    const why = error instanceof Error ? error.message : '';
    if (why === 'newer') stop('This page is out of date', 'Connect the phone to the internet, then reload the page.');
    else if (why === 'damaged') stop('This code is incomplete', 'Scan the code on the screen again.');
    else failed();
    return;
  }
  const { outbox } = phone;
  meter = phone;
  report = () => deliver(outbox.status(), outbox.code());

  // Without a live camera, the phone's camera app takes the photos.
  /** @param {string} why */
  const usePhotos = (why) => {
    live = false;
    touched = true;
    start.hidden = true;
    list.hidden = false;
    show(last);
    if (why) say(note, 'warn', why);
  };

  const camera = makeCamera(phone, {
    whileBusy,
    isBusy: () => jobs > 0,
    missing,
    took: async (place, photo, progress) => {
      await steps.card(place).paint(photo);
      show(progress);
    },
    stopped: () => { start.hidden = missing().length === 0; },
    failed: () => usePhotos(phone.lost),
  });

  const startCamera = () => whileBusy(async () => {
    touched = true;
    if (await useMotion()) say(note, 'warn', STRAIGHT);
    try {
      await camera.start();
    } catch (error) {
      console.error(error);
      usePhotos(error instanceof Error && error.name === 'NotAllowedError'
        ? "The camera is blocked for this page. Allow it in the browser's settings and reload the page, or take the photos with the buttons below."
        : "Couldn't open the live camera. Take the photos with the buttons below.");
      return;
    }
    live = true;
    start.hidden = true;
    list.hidden = false;
    show(last);
    camera.scroll();
  });

  again = (place) => whileBusy(async () => {
    try {
      for (const { id } of place ? [{ id: place }] : PLACES) last = await phone.forget(id);
      show(last);
      if (!camera.isOn()) await startCamera();
    } catch (error) {
      console.error(error);
      say(result, 'bad', phone.lost);
    }
  });

  start.addEventListener('click', startCamera);
  shutter.addEventListener('click', camera.shutter);
  restart.addEventListener('click', () => again());

  if (outbox.resume()) {
    title.textContent = 'Finish on the computer';
    intro.textContent = 'This phone measured the screen before. To measure it again, start the camera.';
  }
  if (navigator.mediaDevices) start.hidden = false;
  else usePhotos('');
}

/** Whether the page has reached the computer. */
let reached = false;

/** @param {boolean} open */
function linked(open) {
  if (open) say(link, 'good', 'Connected to the computer');
  else say(link, 'muted', reached ? '' : 'Looking for the computer…');
}

/** @type {import('./outbox.js').Status} */
let delivered = 'none';

/**
 * Says how far the result has come.
 * @param {import('./outbox.js').Status} status
 * @param {string | undefined} code
 */
function deliver(status, code) {
  const news = status !== delivered;
  delivered = status;
  reached = status === 'received' || status === 'outdated';
  typed.hidden = status !== 'stuck';
  switch (status) {
    case 'none':
      break;
    case 'sending':
      say(result, 'good', 'Screen measured. Sending the result to the computer…');
      break;
    case 'received':
      say(result, 'good', 'Screen measured. The result is on the computer.');
      break;
    case 'refused':
      say(result, 'bad', "The computer couldn't use this result. Take the photos again.");
      break;
    case 'outdated':
      say(result, 'bad', 'This page needs a newer Odyssey. Update Odyssey on the computer, then scan the new code.');
      break;
    case 'stuck': {
      say(result, 'warn', "Screen measured, but the result isn't on the computer yet.");
      find(HTMLElement, '#code').replaceChildren(...(code ?? '').split(' ').flatMap((group) => {
        const part = document.createElement('span');
        part.textContent = group;
        return [part, ' '];
      }));
      find(HTMLDetailsElement, 'details', typed).hidden = !code;
      if (news) typed.scrollIntoView({ behavior: 'smooth', block: 'center' });
    }
  }
}

(LOCAL ? onComputer() : onPhone()).catch((error) => {
  console.error(error);
  failed();
});
