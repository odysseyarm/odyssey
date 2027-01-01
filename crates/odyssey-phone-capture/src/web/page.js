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
const PHOTO_INTRO = 'Hold the phone sideways. Get as close as you can with the whole screen and all six markers in view. Turn off the flash and zoom.';
const LIVE_INTRO = 'Start in the middle. Keep the whole screen and all six markers in view. Hold still for about a second at each spot. Odyssey takes the photos automatically.';
const STRAIGHT = "Odyssey couldn't measure the tilt, so it will treat the screen as upright.";

const title = find(HTMLElement, '#title');
const intro = find(HTMLElement, '#intro');
const plan = find(HTMLElement, '#plan');
const permission = find(HTMLElement, '#permission');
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
let report = () => say(result, 'good', 'If the circles match, select Save calibration on the computer.');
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
    for (const button of [start, shutter, restart, correct]) button.disabled = busy;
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
      const progress = await meter.photo(place, card.canvas);
      show(progress);
      if (!progress.result) {
        const left = missing();
        const next = left.includes(place) ? place : left[0];
        if (next) steps.card(next).item.scrollIntoView({ block: 'start' });
      }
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
  plan.hidden = !live || photos.length > 0;
  permission.hidden = true;
  list.hidden = live && photos.length === 0;
  restart.hidden = !(live && outcome && !solved);
  correct.hidden = !(solved && others);
  if (outcome) {
    start.hidden = true;
    title.textContent = solved || outcome.choose ? 'Check the markers' : 'Check the photos';
    intro.textContent = '';
    say(note, 'muted', outcome.assumes_straight ? STRAIGHT : '');
    if (solved) {
      intro.textContent = others
        ? 'Check each photo. If a circle is on the wrong light, choose the six markers.'
        : 'Check each photo. If a circle is on the wrong light, cover that light and take the photo again.';
      report();
    } else {
      say(result, 'warn', outcome.problem ?? '');
      if (outcome.choose) openChooser();
    }
    title.focus({ preventScroll: true });
    window.scrollTo(0, 0);
  } else {
    title.textContent = 'Take three photos';
    intro.textContent = live ? LIVE_INTRO : PHOTO_INTRO;
    start.classList.remove('again');
    if (!photos.length && delivered !== 'none') {
      plan.hidden = true;
      title.textContent = 'Screen measured';
      if (live) {
        intro.textContent = 'Odyssey kept the result from your last visit.';
        start.textContent = 'Measure again';
        start.classList.add('again');
      }
      report();
    } else if (live && photos.length) {
      const left = missing();
      title.textContent = `${PLACES.length - left.length} of ${PLACES.length} photos saved`;
      intro.textContent = left.length === 1
        ? `Resume the camera to take the photo from the ${left[0]}.`
        : 'Resume the camera and follow the directions for the remaining photos.';
    }
  }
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
  for (const element of [list, start, plan, permission]) element.hidden = true;
}

const failed = () => stop("Couldn't start", "Reload the page. If that doesn't help, update the phone's software or open the page in another browser.");

// The page from the computer.
async function onComputer() {
  intro.textContent = PHOTO_INTRO;
  const { computer, photo, progress } = await import('./computer.js');
  meter = computer;
  list.hidden = false;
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
  intro.textContent = LIVE_INTRO;
  plan.hidden = false;
  permission.textContent = asksForMotion
    ? "Allow camera access when asked. Motion and orientation let Odyssey measure the screen's tilt."
    : 'Allow camera access when your browser asks.';
  permission.hidden = false;
  say(link, 'muted', 'Preparing the camera…');

  /** @type {import('./phone.js').Phone} */
  let phone;
  try {
    phone = await openPhone(invite, { changed: deliver, linked });
  } catch (error) {
    console.error(error);
    say(link, '', '');
    const why = error instanceof Error ? error.message : '';
    if (why === 'newer') stop('This page is out of date', 'Connect the phone to the internet, then reload the page.');
    else if (why === 'older') stop('Odyssey is out of date', 'Update Odyssey on the computer, then scan the new code.');
    else if (why === 'damaged') stop('This code is incomplete', 'Scan the code on the screen again.');
    else failed();
    return;
  }
  const { outbox } = phone;
  say(link, '', '');
  meter = phone;
  report = () => deliver(outbox.status(), outbox.code());

  // Without a live camera, the phone's camera app takes the photos.
  /** @param {string} why */
  const usePhotos = (why) => {
    live = false;
    touched = true;
    start.hidden = true;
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
    stopped: () => {
      start.hidden = missing().length === 0;
      if (last.photos.length) start.textContent = 'Resume camera';
      start.focus();
    },
    failed: () => usePhotos(phone.lost),
  });

  const startCamera = () => whileBusy(async () => {
    touched = true;
    say(note, 'warn', await useMotion() ? STRAIGHT : '');
    try {
      await camera.start();
    } catch (error) {
      console.error(error);
      usePhotos(error instanceof Error && error.name === 'NotAllowedError'
        ? "Camera access is blocked. Use the buttons below or allow access in your browser settings and reload."
        : "Couldn't open the live camera. Take the photos with the buttons below.");
      return;
    }
    if (!camera.isOn()) return;
    live = true;
    start.hidden = true;
    show(last);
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
  restart.addEventListener('click', () => again());

  const resumed = outbox.resume();
  if (navigator.mediaDevices) {
    start.hidden = false;
    if (resumed) {
      live = true;
      show(last);
    }
  } else usePhotos('');
}

/** @type {boolean | undefined} */
let connected;

/** @param {boolean | undefined} open */
function linked(open) {
  connected = open;
  if (delivered !== 'none' || open === undefined) say(link, '', '');
  else if (open) say(link, 'good', 'Connected to the computer');
  else say(link, 'muted', 'Looking for the computer. You can take photos now.');
}

/** @type {import('./outbox.js').Status} */
let delivered = 'none';

/**
 * Says how far the result has come.
 * @param {import('./outbox.js').Status} status
 * @param {string | undefined} code
 */
function deliver(status, code) {
  delivered = status;
  linked(connected);
  typed.hidden = status !== 'stuck';
  switch (status) {
    case 'none':
      say(result, '', '');
      break;
    case 'sending':
      say(result, 'muted', 'Sending the result to the computer…');
      break;
    case 'received':
      say(result, 'good', 'Result sent. Review it on the computer and select Save calibration.');
      break;
    case 'refused':
      say(result, 'bad', "The computer couldn't use this result. Take the photos again.");
      break;
    case 'stuck': {
      say(result, 'warn', "The computer hasn't received the result yet.");
      find(HTMLElement, '#code').replaceChildren(...(code ?? '').split(' ').flatMap((group) => {
        const part = document.createElement('span');
        part.textContent = group;
        return [part, ' '];
      }));
      find(HTMLElement, '#manual', typed).hidden = !code;
    }
  }
}

(LOCAL ? onComputer() : onPhone()).catch((error) => {
  console.error(error);
  failed();
});
