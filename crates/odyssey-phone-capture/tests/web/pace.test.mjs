// When the live camera takes a photo by itself.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { ASK_MS, makePace, STILL_MS } from '../../src/web/pace.js';

const screen = [[0, 0], [16, 0], [16, 9], [0, 9]];
const steady = { turn: null, take: 'middle', toward: 'middle', screen };
const shaky = { ...steady, take: null };
const wrongWay = { ...steady, turn: 'Turn the phone' };

/** Looks every 100 ms, and returns what came out of the last look. */
function looks(pace, look, ms, from = 0) {
  let now;
  for (let at = from; at <= from + ms; at += 100) now = pace.follow(look, at);
  return now;
}

test('takes the photo after the phone was held still for long enough', () => {
  const pace = makePace();
  assert.equal(looks(pace, steady, STILL_MS - 100).still < 1, true);
  assert.equal(pace.follow(steady, STILL_MS).still, 1);
  pace.restart();
  assert.equal(pace.follow(steady, STILL_MS + 5000).still, 0);
});

test('a small movement costs little, and a long one all of it', () => {
  const pace = makePace();
  looks(pace, steady, 500);
  assert.equal(pace.follow(shaky, 600).still, 0.4);
  assert.equal(pace.follow(steady, 700).still, 0.5);
  assert.equal(looks(pace, shaky, 900, 800).still, 0);
});

test('another place starts over', () => {
  const pace = makePace();
  looks(pace, steady, 900);
  assert.equal(pace.follow({ ...steady, take: 'left', toward: 'left' }, 1000).still < 0.2, true);
});

test('asks to turn the phone for a while, and then takes the photo anyway', () => {
  const pace = makePace();
  // Without the screen in view, the time doesn't count.
  assert.equal(looks(pace, { ...wrongWay, take: null, screen: null }, 10_000).asks, true);
  const during = looks(pace, wrongWay, ASK_MS, 10_000);
  assert.deepEqual(during, { asks: true, still: 0 });
  const after = looks(pace, wrongWay, STILL_MS, 10_100 + ASK_MS);
  assert.deepEqual(after, { asks: false, still: 1 });
  // It doesn't ask again.
  assert.equal(pace.follow({ ...wrongWay, screen: null }, 20_000).asks, false);
});

test('a turned phone is asked nothing', () => {
  const pace = makePace();
  looks(pace, wrongWay, 1000);
  assert.equal(pace.follow(steady, 1100).asks, false);
  assert.equal(looks(pace, steady, STILL_MS, 1200).still, 1);
});
