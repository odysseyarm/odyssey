// Helpers for the page's elements.

/** @param {number} ms */
export const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/**
 * The first element that matches `selector`. It has to be there and to be a `kind`.
 * @template {Element} T
 * @param {new () => T} kind
 * @param {string} selector
 * @param {ParentNode} [root]
 * @returns {T}
 */
export function find(kind, selector, root = document) {
  const element = root.querySelector(selector);
  if (!(element instanceof kind)) throw new Error(`the page has no ${selector}`);
  return element;
}

/**
 * Shows `text`, or hides the element if there is none.
 * @param {HTMLElement} element
 * @param {'' | 'good' | 'warn' | 'bad' | 'muted'} kind
 * @param {string} text
 */
export function say(element, kind, text) {
  if (element.textContent !== text) element.textContent = text;
  element.className = `message ${kind}`;
  element.hidden = !text;
}

/**
 * @template {keyof SVGElementTagNameMap} K
 * @param {K} name
 * @param {Record<string, string | number>} attributes
 */
export function shape(name, attributes) {
  const element = document.createElementNS('http://www.w3.org/2000/svg', name);
  for (const [key, value] of Object.entries(attributes)) element.setAttribute(key, String(value));
  return element;
}

/**
 * How many quarters to the right something has to be turned to be as upright as the screen in the
 * picture.
 * @param {NonNullable<import('./types').Look['screen']>} screen
 */
export function quarters([topLeft, topRight]) {
  const turned = Math.atan2(topRight[1] - topLeft[1], topRight[0] - topLeft[0]);
  return Math.round(turned / (Math.PI / 2));
}

/**
 * Marks the screen, and the lights if `circles` is set, in a picture under `svg`.
 * @param {SVGSVGElement} svg
 * @param {Pick<import('./types').Report, 'size' | 'screen' | 'lights'>} report
 * @param {boolean} circles
 */
export function outline(svg, report, circles) {
  const [width, height] = report.size;
  const unit = Math.max(width, height) / 100;
  svg.setAttribute('viewBox', `0 0 ${width} ${height}`);
  svg.replaceChildren();
  if (report.screen) {
    svg.append(shape('polygon', { class: 'outline', points: report.screen.map((p) => p.join()).join(' '), 'stroke-width': unit * 0.5 }));
  }
  for (const [cx, cy] of circles ? report.lights : []) {
    svg.append(shape('circle', { class: 'light', cx, cy, r: unit * 1.6, 'stroke-width': unit * 0.5 }));
  }
}
