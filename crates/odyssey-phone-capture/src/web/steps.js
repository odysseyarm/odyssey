// The three photos, each on a card of its own.
import { find, outline, say } from './dom.js';

/** @typedef {import('./types').Place} Place */
/** @typedef {import('./types').Report} Report */
/** @typedef {ReturnType<typeof makeCard>} Card */

/** @type {{ id: Place, title: string, hint: string, at: [number, number] }[]} */
export const PLACES = [
  { id: 'left', title: 'From the left', hint: 'Stand to the left and point the phone at the middle of the screen.', at: [12, 39] },
  { id: 'middle', title: 'From the middle', hint: 'Stand in front of the screen.', at: [36, 47] },
  { id: 'right', title: 'From the right', hint: 'Stand as far to the right as you did to the left.', at: [60, 39] },
];

/**
 * The shutter works even before the camera has found the screen.
 * @param {Place[]} missing
 * @param {Place | null} toward
 */
export function shutterPlace(missing, toward) {
  if (toward && missing.includes(toward)) return toward;
  return missing.includes('middle') ? 'middle' : missing[0];
}

// Enough detail for the markers, and a small enough photo for a slow network.
const LONG_SIDE = 3200;

/**
 * Adds the cards to the page.
 * @param {{ picked: (place: Place, file: File) => void, retake: (place: Place) => void }} on
 */
export function makeSteps(on) {
  const cards = PLACES.map((place, i) => makeCard(place, i, on));
  find(HTMLElement, '#steps').append(...cards.map(({ item }) => item));
  /** @param {Place} place */
  const card = (place) => cards[PLACES.findIndex(({ id }) => id === place)];
  return { cards, card };
}

/**
 * @param {typeof PLACES[number]} place
 * @param {number} index
 * @param {Parameters<typeof makeSteps>[0]} on
 */
function makeCard({ id, title, hint, at }, index, on) {
  const content = document.importNode(find(HTMLTemplateElement, '#step').content, true);
  const item = find(HTMLLIElement, 'li', content);
  const heading = find(HTMLElement, 'h2', item);
  const you = find(SVGElement, '.you', item);
  const shot = find(HTMLElement, '.shot', item);
  const canvas = find(HTMLCanvasElement, 'canvas', shot);
  const marks = find(SVGSVGElement, 'svg', shot);
  const message = find(HTMLElement, '.message', item);
  const retake = find(HTMLButtonElement, '.retake', item);
  const file = find(HTMLElement, '.file', item);
  const input = find(HTMLInputElement, 'input', file);
  const label = find(HTMLLabelElement, 'label', file);
  heading.textContent = `${index + 1}. ${title}`;
  find(HTMLElement, '.head p', item).textContent = hint;
  you.setAttribute('cx', String(at[0]));
  you.setAttribute('cy', String(at[1]));
  input.id = `photo-${id}`;
  heading.id = `heading-${id}`;
  input.setAttribute('aria-describedby', heading.id);
  retake.setAttribute('aria-describedby', heading.id);
  label.htmlFor = input.id;
  input.addEventListener('change', () => {
    const picked = input.files?.[0];
    input.value = '';
    if (picked) on.picked(id, picked);
  });
  retake.addEventListener('click', () => on.retake(id));

  // Counts the photos, so that one which takes long to open doesn't end up over a newer one.
  let photos = 0;

  // Draws the photo upright and small enough. What is used is the drawing, so the place and time
  // the phone stores in its photos stay on the phone.
  /** @param {Blob} photo */
  const paint = async (photo) => {
    photos += 1;
    const own = photos;
    const url = URL.createObjectURL(photo);
    try {
      const image = new Image();
      image.src = url;
      await image.decode();
      if (own !== photos) return;
      const scale = Math.min(1, LONG_SIDE / Math.max(image.naturalWidth, image.naturalHeight));
      canvas.width = Math.round(image.naturalWidth * scale);
      canvas.height = Math.round(image.naturalHeight * scale);
      canvas.getContext('2d')?.drawImage(image, 0, 0, canvas.width, canvas.height);
      shot.hidden = false;
    } finally {
      URL.revokeObjectURL(url);
    }
  };

  return {
    id,
    item,
    canvas,
    message,
    paint,
    /** Shows a photo from before, unless there is one already. @param {Blob} photo */
    restore: async (photo) => {
      if (photos === 0) await paint(photo);
    },
    checking: () => {
      marks.replaceChildren();
      say(message, 'muted', 'Checking the photo…');
    },
    /** @param {boolean} busy */
    disable: (busy) => {
      input.disabled = busy;
      retake.disabled = busy;
    },
    /**
     * @param {Report | undefined} report
     * @param {{ camera: boolean, circles: boolean }} how `camera`: the live camera takes the
     *   photos. It gives its own directions, in any order.
     */
    update: (report, { camera, circles }) => {
      const good = Boolean(report && !report.problem);
      item.hidden = camera && !report;
      heading.textContent = camera ? title : `${index + 1}. ${title}`;
      file.hidden = camera;
      retake.hidden = !(camera && report);
      label.textContent = report?.problem ? 'Take again' : good ? 'Take a different photo' : 'Take photo';
      label.classList.toggle('again', good);
      if (!report) {
        shot.hidden = true;
        say(message, '', '');
        return;
      }
      outline(marks, report, circles || Boolean(report.problem));
      if (report.problem) say(message, 'warn', report.problem);
      else say(message, 'good', 'Photo saved');
    },
  };
}
