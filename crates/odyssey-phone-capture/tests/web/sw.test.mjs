// The copy of the page on the phone.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import vm from 'node:vm';

const SOURCE = readFileSync(new URL('../../src/web/sw.js', import.meta.url), 'utf8');
const SCOPE = 'https://example.com/tools/calibrate/';

const hash = (text) => `sha256-${createHash('sha256').update(text).digest('base64')}`;

/** A phone and a website, with the parts of a browser that the script uses. */
class Phone {
  caches = new Map();
  website = {};

  /** The script for `files`, as the website has it. */
  script(version, files) {
    const list = Object.entries(files).map(([name, text]) => [name, hash(text)]);
    const listeners = {};
    const worker = {
      registration: { scope: SCOPE },
      skipped: false,
      skipWaiting() { this.skipped = true; },
      addEventListener: (type, listener) => { listeners[type] = listener; },
    };
    const fetch = async (request) => {
      const text = this.website[request.url.slice(SCOPE.length) || './'];
      if (text === undefined) throw new TypeError('no internet');
      if (request.integrity && request.integrity !== hash(text)) throw new TypeError('another version');
      return text;
    };
    const caches = {
      open: async (name) => {
        if (!this.caches.has(name)) this.caches.set(name, new Map());
        const cache = this.caches.get(name);
        return {
          addAll: async (requests) => {
            const all = await Promise.all(requests.map(async (request) => [request.url, await fetch(request)]));
            for (const [url, text] of all) cache.set(url, text);
          },
          match: async ({ url }) => cache.get(url.split('?')[0]),
        };
      },
      keys: async () => [...this.caches.keys()],
      delete: async (name) => this.caches.delete(name),
    };
    class Request {
      constructor(url, options) { Object.assign(this, options, { url: new URL(url, SCOPE).href }); }
    }
    const source = SOURCE.replace("VERSION = '';", `VERSION = '${version}';`).replace('FILES = [];', `FILES = ${JSON.stringify(list)};`);
    vm.runInNewContext(source, { self: worker, caches, fetch, Request, URL });
    const send = async (type, event = {}) => {
      let done;
      listeners[type]({ ...event, waitUntil: (work) => { done = work; }, respondWith: (work) => { done = work; } });
      return done;
    };
    const get = (file, method = 'GET') => send('fetch', { request: { method, url: new URL(file, SCOPE).href } });
    return { worker, send, get };
  }
}

const OLD = { './': 'old page', 'page.js': 'old script' };
const NEW = { './': 'new page', 'page.js': 'new script' };

test('the page opens without internet', async () => {
  const phone = new Phone();
  phone.website = { ...OLD };
  const { send, get } = phone.script('1', OLD);
  await send('install');
  await send('activate');
  phone.website = {};
  assert.equal(await get('./'), 'old page');
  assert.equal(await get('page.js?x'), 'old script');
});

test('files of two versions never mix', async () => {
  const phone = new Phone();
  phone.website = { ...OLD };
  const old = phone.script('1', OLD);
  await old.send('install');
  await old.send('activate');
  // The website has only a part of the new version so far, or the connection breaks in between.
  const next = phone.script('2', NEW);
  for (const website of [{ ...NEW, 'page.js': 'old script' }, { './': 'new page' }]) {
    phone.website = website;
    await assert.rejects(next.send('install'));
    assert.deepEqual([await old.get('./'), await old.get('page.js')], ['old page', 'old script']);
  }
  phone.website = { ...NEW };
  await next.send('install');
  assert.equal(await old.get('page.js'), 'old script', 'an open page keeps its version');
  assert.equal(next.worker.skipped, false);
  await next.send('message', { data: 'use' });
  assert.equal(next.worker.skipped, true);
  await next.send('activate');
  assert.deepEqual([...phone.caches.keys()], ['calibrate-2']);
  assert.deepEqual([await next.get('./'), await next.get('page.js')], ['new page', 'new script']);
});

test('leaves the drop box alone', async () => {
  const { get } = new Phone().script('1', OLD);
  assert.equal(await get('drop/x', 'HEAD'), undefined);
  assert.equal(await get('drop/x', 'PUT'), undefined);
});
