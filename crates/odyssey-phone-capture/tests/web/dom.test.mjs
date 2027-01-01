// What the page draws over the camera's picture.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { quarters } from '../../src/web/dom.js';
import { shutterPlace } from '../../src/web/steps.js';

test('the shutter starts in the middle and never overwrites a saved photo between camera frames', () => {
  assert.equal(shutterPlace(['left', 'middle', 'right'], null), 'middle');
  assert.equal(shutterPlace(['left', 'middle', 'right'], 'right'), 'right');
  assert.equal(shutterPlace(['left', 'right'], 'middle'), 'left');
  assert.equal(shutterPlace(['right'], null), 'right');
  assert.equal(shutterPlace([], 'right'), undefined);
});

test('the words follow the screen when the page does not turn with the phone', () => {
  /** A screen that is a little crooked, in a picture that is turned to the right by `turns`. */
  const turned = (turns) => {
    let corners = [[-80, -46], [82, -40], [80, 47], [-79, 42]];
    for (let i = 0; i < turns; i += 1) corners = corners.map(([x, y]) => [-y, x]);
    return corners;
  };
  assert.equal(quarters(turned(0)), 0);
  assert.equal(quarters(turned(1)), 1);
  assert.equal(Math.abs(quarters(turned(2))), 2);
  assert.equal(quarters(turned(3)), -1);
});
