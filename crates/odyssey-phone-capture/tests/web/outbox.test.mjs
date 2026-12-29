// How a result gets from the page to the computer.
import assert from 'node:assert/strict';
import { beforeEach, mock, test } from 'node:test';

import { openOutbox } from '../../src/web/outbox.js';
import { keep, kept } from '../../src/web/kept.js';

const KEY = 'password';
const KEPT = 'calibration-result';

/** The computer's end of the channel: remembers what arrives, and answers when a test says so. */
class Channel {
  readyState = 'connecting';
  bufferedAmount = 0;
  /** Each line with the bytes that came before it, as the computer reads them. */
  messages = [];
  #photo = [];

  open() {
    this.readyState = 'open';
    this.onopen();
  }

  send(data) {
    if (typeof data === 'string') {
      this.messages.push({ line: data, photo: Buffer.concat(this.#photo).toString() });
      this.#photo = [];
    } else {
      this.#photo.push(Buffer.from(data));
      this.bufferedAmount += data.byteLength;
    }
  }

  answer(type) {
    this.onmessage({ data: JSON.stringify({ v: 2, type }) });
  }

  close() {
    this.readyState = 'closed';
    this.onclose();
  }
}

let channels;
let stored;
let requests;
let website;

beforeEach(() => {
  mock.timers.reset();
  mock.timers.enable({ apis: ['setTimeout'] });
  channels = [];
  stored = new Map();
  requests = [];
  website = () => { throw new TypeError('no internet'); };
  globalThis.localStorage = {
    getItem: (name) => stored.get(name) ?? null,
    setItem: (name, value) => stored.set(name, value),
    removeItem: (name) => stored.delete(name),
  };
  globalThis.FileReader = class {
    async readAsDataURL(blob) {
      this.result = `data:;base64,${Buffer.from(await blob.arrayBuffer()).toString('base64')}`;
      this.onload();
    }
  };
  globalThis.RTCPeerConnection = class {
    connectionState = 'new';
    createDataChannel() {
      const channel = new Channel();
      channels.push(channel);
      return channel;
    }
    async createOffer() {}
    async setLocalDescription() {}
    async setRemoteDescription() {}
    close() {}
  };
  globalThis.fetch = async (url, { method }) => {
    requests.push(method);
    return { status: await website(method) };
  };
});

/** Lets everything run that waits for nothing but its turn. */
const settle = async () => { for (let i = 0; i < 50; i += 1) await new Promise(setImmediate); };

async function after(ms) {
  // In steps, because a new timer starts only when the code before it has run.
  for (let passed = 0; passed < ms; passed += 100) {
    mock.timers.tick(100);
    await settle();
  }
}

const result = (name, photo = `photo of ${name}`) => ({ line: name, photo: new Blob([photo]), sealed: new Blob([`sealed ${name}`]), code: name });

async function start({ box = null, addresses = [['192.168.1.2', 8766]] } = {}) {
  const states = [];
  const connection = { name: 'odyssey', password: KEY, fingerprint: 'AA', addresses, drop_box: box };
  const outbox = openOutbox(connection, { changed: (status) => states.push(status), linked: () => {} });
  await after(100);
  return { outbox, states };
}

test('a result waits for the computer and is kept until it arrived', async () => {
  const { outbox, states } = await start();
  outbox.send(result('first'));
  await settle();
  assert.equal(kept(KEY).line, 'first');
  assert.equal(kept('another code'), undefined);
  channels[0].open();
  await settle();
  assert.deepEqual(channels[0].messages, [{ line: 'first', photo: 'photo of first' }]);
  channels[0].answer('received');
  await settle();
  assert.deepEqual(states, ['sending', 'received']);
  assert.equal(stored.has(KEPT), false);
});

test('a result comes back with its photo after the page was opened again', async () => {
  await keep(KEY, result('before'));
  const { outbox, states } = await start();
  assert.equal(outbox.resume(), true);
  channels[0].open();
  await settle();
  assert.deepEqual(channels[0].messages, [{ line: 'before', photo: 'photo of before' }]);
  assert.deepEqual([states, outbox.code()], [['sending'], 'before']);
});

test('photos and lines never mix, even on a slow link', async () => {
  const { outbox } = await start();
  channels[0].open();
  const large = 'x'.repeat(3 << 20);
  outbox.send(result('first', large));
  await settle();
  assert.equal(channels[0].messages.length, 0, 'the link is full');
  outbox.tell('about a photo');
  outbox.send(result('second'));
  for (let i = 0; i < 5; i += 1) {
    channels[0].bufferedAmount = 0;
    await after(100);
  }
  assert.deepEqual(channels[0].messages.map(({ line, photo }) => [line, photo.length]), [
    ['first', large.length], ['about a photo', 0], ['second', 'photo of second'.length],
  ]);
});

test('an answer to an earlier result says nothing about the newer one', async () => {
  const { outbox, states } = await start();
  channels[0].open();
  outbox.send(result('first'));
  await settle();
  outbox.send(result('second'));
  await settle();
  channels[0].answer('received');
  assert.equal(outbox.status(), 'sending');
  channels[0].answer('received');
  assert.deepEqual(states, ['sending', 'sending', 'received']);
});

test('a photo that is taken again takes the result back', async () => {
  const { outbox } = await start();
  channels[0].open();
  outbox.send(result('first'));
  outbox.clear();
  await settle();
  channels[0].answer('received');
  assert.equal(outbox.status(), 'none');
  await after(20000);
  assert.equal(outbox.status(), 'none', 'nobody waits for it any more');
  assert.equal(stored.has(KEPT), false);
});

test('a refused result stays refused, and the next one is sent', async () => {
  const { outbox } = await start();
  channels[0].open();
  outbox.send(result('first'));
  await settle();
  channels[0].answer('invalid');
  await after(20000);
  assert.equal(outbox.status(), 'refused');
  outbox.send(result('second'));
  await settle();
  channels[0].answer('received');
  assert.equal(outbox.status(), 'received');
});

test('an old Odyssey asks for an update', async () => {
  const { outbox } = await start();
  channels[0].open();
  outbox.tell('about a photo');
  await settle();
  channels[0].answer('update');
  outbox.send(result('first'));
  assert.equal(outbox.status(), 'outdated');
});

test('without a link the drop box takes it once and the page notices when it is gone', async () => {
  const { outbox, states } = await start({ box: 'drop/x' });
  const answers = { PUT: [500, 204], HEAD: [200, 429, 503, 410] };
  website = (method) => answers[method].shift();
  outbox.send(result('first'));
  await after(15000);
  assert.deepEqual(requests, ['PUT', 'PUT', 'HEAD', 'HEAD', 'HEAD', 'HEAD']);
  assert.deepEqual(states, ['sending', 'stuck', 'received']);
});

test('leaves the result again if the website forgot it', async () => {
  const { outbox } = await start({ box: 'drop/x', addresses: [] });
  const answers = { PUT: [204, 204], HEAD: [404, 410] };
  website = (method) => answers[method].shift();
  outbox.send(result('first'));
  await after(12000);
  assert.deepEqual(requests, ['PUT', 'HEAD', 'PUT', 'HEAD']);
  assert.equal(outbox.status(), 'received');
});
