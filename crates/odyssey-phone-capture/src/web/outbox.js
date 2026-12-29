// Brings the result to the computer: over the direct link if there is one, else through the drop
// box on the website, else as a code to type. It keeps trying the first two.
import { pause } from './dom.js';
import { keep, kept } from './kept.js';
import { openLink } from './link.js';

/**
 * What goes to the computer. `line` is the message and `photo` the photo from the middle. `sealed`
 * is both, as only the computer can read it. A result without a `code` is too long for one.
 * @typedef {{ line: string, photo: Blob, sealed: Blob, code?: string }} Result
 */

/**
 * How far the result has come:
 *
 * - `none`: there is no result.
 * - `sending`: it is on its way.
 * - `stuck`: that takes too long. It is still being tried.
 * - `received`: the computer has it.
 * - `refused`: the computer can't use it.
 * - `outdated`: Odyssey on the computer is too old for this page.
 * @typedef {'none' | 'sending' | 'stuck' | 'received' | 'refused' | 'outdated'} Status
 */

// Long enough to send a photo. After that the page says what else to do.
const ANSWER_MS = 10000;
// The same without a link and without a drop box, when only the code is left.
const NO_WAY_MS = 1500;
// The direct link comes first, if it is just opening.
const LINK_FIRST_MS = 1000;
const LOOK_EVERY_MS = 1500;
const TRY_EVERY_MS = 5000;

/**
 * @param {import('./types').Connection} connection
 * @param {{
 *   changed: (status: Status, code: string | undefined) => void,
 *   linked: (open: boolean) => void,
 * }} on
 */
export function openOutbox(connection, on) {
  /** @type {Result | undefined} */
  let current;
  /** @type {Status} */
  let status = 'none';
  /** @type {ReturnType<typeof setTimeout> | undefined} */
  let patience;

  /** @param {Status} next */
  const become = (next) => {
    status = next;
    clearTimeout(patience);
    if (next === 'received') keep(connection.password, undefined);
    on.changed(status, current?.code);
  };
  /** Whether `result` still has to get to the computer. @param {Result} result */
  const pending = (result) => result === current && (status === 'sending' || status === 'stuck');

  const link = openLink(connection, {
    opened: () => {
      on.linked(true);
      if (current && pending(current)) link.deliver(current);
    },
    closed: () => on.linked(false),
    answered: (answer, result) => {
      if (answer === 'update') become('outdated');
      else if (result && pending(result)) become(answer === 'received' ? 'received' : 'refused');
    },
  });

  // Leaves `result` in the drop box, and watches until the computer has it.
  /**
   * @param {string} box
   * @param {Result} result
   */
  const leave = async (box, result) => {
    let left = false;
    await pause(LINK_FIRST_MS);
    while (pending(result)) {
      if (!link.isOpen()) {
        try {
          if (left) {
            const answer = await fetch(box, { method: 'HEAD' });
            if (answer.status === 410 && pending(result)) become('received');
            // Any other answer, such as to too many requests, says nothing about the result.
            else if (answer.status === 404) left = false;
          } else {
            left = (await fetch(box, { method: 'PUT', body: result.sealed })).status === 204;
          }
        } catch {
          // No internet. The next round tries again.
        }
      }
      await pause(left ? LOOK_EVERY_MS : TRY_EVERY_MS);
    }
  };

  /** @param {Result} result */
  const send = (result) => {
    if (result.line === current?.line) return;
    current = result;
    keep(connection.password, result);
    if (status === 'outdated') return;
    become('sending');
    const { drop_box: box } = connection;
    patience = setTimeout(() => become('stuck'), link.isOpen() || box ? ANSWER_MS : NO_WAY_MS);
    link.deliver(result);
    if (box) leave(box, result);
  };

  return {
    status: () => status,
    code: () => current?.code,
    /** Tells the computer how the photos are coming along. */
    tell: link.tell,
    send,
    /** There is no result any more, because a photo is taken again. */
    clear: () => {
      if (!current) return;
      current = undefined;
      keep(connection.password, undefined);
      if (status !== 'outdated') become('none');
    },
    /** Sends the result from before, and returns whether there is one. */
    resume: () => {
      const before = kept(connection.password);
      if (before) send(before);
      return Boolean(before);
    },
  };
}
