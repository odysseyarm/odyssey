// Lets a person choose which lights are the markers.
import { find, shape } from './dom.js';

export const MARKERS = 6;

/** @typedef {import('./types').Outcome} Outcome */
/** @typedef {import('./types').Report} Report */

/** @param {(chosen: number[]) => void} choose */
export function makeChooser(choose) {
  const section = find(HTMLElement, '#chooser');
  const heading = find(HTMLElement, 'h2', section);
  const advice = find(HTMLElement, '.muted', section);
  const canvas = find(HTMLCanvasElement, '.shot canvas', section);
  const svg = find(SVGSVGElement, '.shot svg', section);
  const list = find(HTMLElement, '#lights', section);
  const use = find(HTMLButtonElement, '#use', section);
  /** @type {HTMLInputElement[]} */
  let boxes = [];
  let busy = false;

  // With only six there is nothing to choose, only to say whether these are the markers.
  const onlySix = () => boxes.length === MARKERS;
  const chosen = () => boxes.flatMap((box, i) => (box.checked ? [i] : []));

  const count = () => {
    const missing = MARKERS - chosen().length;
    use.disabled = missing !== 0 || busy;
    if (missing > 0) use.textContent = `Select ${missing} more`;
    else if (missing < 0) use.textContent = `Unselect ${-missing}`;
    else use.textContent = onlySix() ? 'Yes, use these six' : 'Use these six';
  };
  use.addEventListener('click', () => choose(chosen()));

  return {
    /** @param {boolean} now */
    disable: (now) => {
      busy = now;
      count();
    },
    close: () => {
      section.hidden = true;
    },
    /**
     * Shows every light that could be a marker: numbered in the photo from the middle, and
     * enlarged.
     * @param {Outcome} outcome
     * @param {Report} middle
     * @param {HTMLCanvasElement} photo
     */
    open: ({ choices, chosen: before }, middle, photo) => {
      const only = choices.length === MARKERS;
      heading.textContent = only ? 'Are these the six markers?' : 'Choose the six markers';
      advice.textContent = only
        ? 'Check that every circle is on a marker.'
        : 'Tap the close-ups to select or clear a light. If a marker is missing, retake the photo.';
      const [width, height] = middle.size;
      canvas.width = photo.width;
      canvas.height = photo.height;
      if (photo.width) canvas.getContext('2d')?.drawImage(photo, 0, 0);
      const unit = Math.max(width, height) / 100;
      svg.setAttribute('viewBox', `0 0 ${width} ${height}`);
      svg.replaceChildren();
      list.replaceChildren();
      boxes = choices.map(([cx, cy], i) => {
        const circle = shape('circle', { cx, cy, r: unit * 1.6, 'stroke-width': unit * 0.5 });
        const number = shape('text', { x: cx, y: cy + unit * (cy < height / 2 ? -2.4 : 5), 'font-size': unit * 3.6, 'stroke-width': unit * 0.7 });
        number.textContent = String(i + 1);
        svg.append(circle, number);

        const tile = document.createElement('label');
        const box = document.createElement('input');
        box.type = 'checkbox';
        box.checked = before.includes(i);
        box.setAttribute('aria-label', `Light ${i + 1}`);
        box.hidden = only;
        box.disabled = only;
        const close = document.createElement('canvas');
        close.width = 200;
        close.height = 200;
        if (photo.width) {
          // The photo is as wide as the report says, unless it was opened again.
          const scale = photo.width / width;
          const side = unit * 9 * scale;
          close.getContext('2d')?.drawImage(photo, cx * scale - side / 2, cy * scale - side / 2, side, side, 0, 0, 200, 200);
        }
        const label = document.createElement('span');
        label.textContent = String(i + 1);
        const mark = () => {
          circle.setAttribute('class', box.checked ? 'light' : 'light off');
          number.setAttribute('class', box.checked ? 'number' : 'number off');
        };
        box.addEventListener('change', () => {
          mark();
          count();
        });
        mark();
        tile.append(box, close, label);
        list.append(tile);
        return box;
      });
      count();
      section.hidden = false;
    },
    scroll: () => {
      heading.focus({ preventScroll: true });
      section.scrollIntoView({ block: 'start' });
    },
  };
}
