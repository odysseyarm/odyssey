// The direct link to the computer. The computer's half of the WebRTC handshake comes from the QR
// code, so nothing has to go through a server.
import { pause } from './dom.js';

/** @typedef {import('./types').Answer['type']} Answer */
/** @typedef {import('./types').Connection} Connection */
/** @typedef {import('./outbox.js').Result} Result */

const CONNECT_MS = 10000;
const RETRY_MS = 2000;
const PIECE = 16 * 1024;
const MAX_WAITING = 1 << 20;

/**
 * Connects, and keeps connecting again.
 * @param {Connection} connection
 * @param {{
 *   opened: () => void,
 *   closed: () => void,
 *   answered: (answer: Answer, result: Result | undefined) => void,
 * }} on `answered` gets the result that the computer means, if it means one.
 */
export function openLink(connection, on) {
  /** @type {RTCDataChannel | undefined} */
  let channel;
  // The results that the computer hasn't answered yet. It answers in order.
  /** @type {Result[]} */
  let unanswered = [];

  // Resolves when the connection is over.
  const attempt = () => new Promise((/** @type {(over: void) => void} */ resolve) => {
    const peer = new RTCPeerConnection();
    const opening = peer.createDataChannel('odyssey', { negotiated: true, id: 0 });
    const end = () => {
      clearTimeout(timer);
      peer.close();
      if (channel === opening) channel = undefined;
      resolve();
    };
    const timer = setTimeout(end, CONNECT_MS);
    opening.onopen = () => {
      clearTimeout(timer);
      channel = opening;
      unanswered = [];
      on.opened();
    };
    opening.onclose = end;
    opening.onmessage = ({ data }) => {
      const { type } = JSON.parse(data);
      on.answered(type, unanswered.shift());
    };
    peer.onconnectionstatechange = () => {
      if (['failed', 'closed'].includes(peer.connectionState)) end();
    };
    peer.createOffer()
      .then((offer) => peer.setLocalDescription(offer))
      .then(() => peer.setRemoteDescription({ type: 'answer', sdp: describe(connection) }))
      .catch((error) => {
        console.error(error);
        end();
      });
  });

  const keep = async () => {
    for (;;) {
      on.closed();
      await attempt();
      await pause(RETRY_MS);
    }
  };
  if (connection.addresses.length) setTimeout(keep);

  // One message after the other: the computer takes all the pieces before a line as its photo.
  let sending = Promise.resolve();
  /** @param {(to: RTCDataChannel) => Promise<void> | void} send */
  const queue = (send) => {
    const to = channel;
    // Whoever sends hears when it opens.
    if (to?.readyState !== 'open') return;
    sending = sending.then(() => {
      if (to.readyState === 'open') return send(to);
    }).catch(console.error);
  };

  /** @type {Result | undefined} */
  let wanted;
  return {
    isOpen: () => channel?.readyState === 'open',
    /** Sends a line, if the computer is there. @param {string} line */
    tell: (line) => queue((to) => to.send(line)),
    /**
     * Sends the photo from the middle, then the result, if the computer is there. Skips an earlier
     * result that hasn't begun.
     * @param {Result} result
     */
    deliver: (result) => {
      wanted = result;
      queue(async (to) => {
        const photo = await result.photo.arrayBuffer();
        if (result !== wanted) return;
        for (let at = 0; at < photo.byteLength; at += PIECE) {
          while (to.bufferedAmount > MAX_WAITING) await pause(10);
          if (to.readyState !== 'open') return;
          to.send(photo.slice(at, at + PIECE));
        }
        if (to.readyState !== 'open') return;
        to.send(result.line);
        unanswered.push(result);
      });
    },
  };
}

/** The answer that the computer would give in a normal handshake. @param {Connection} connection */
function describe({ name, password, fingerprint, addresses }) {
  const [[ip, port]] = addresses;
  return [
    'v=0', 'o=- 1 1 IN IP4 0.0.0.0', 's=-', 't=0 0', 'a=ice-lite', 'a=group:BUNDLE 0',
    `m=application ${port} UDP/DTLS/SCTP webrtc-datachannel`, `c=IN IP4 ${ip}`, 'a=mid:0',
    `a=ice-ufrag:${name}`, `a=ice-pwd:${password}`, `a=fingerprint:sha-256 ${fingerprint}`,
    'a=setup:passive', 'a=sctp-port:5000', 'a=max-message-size:262144',
    ...addresses.map(([to, at], i) => `a=candidate:${i + 1} 1 udp ${2130706431 - i} ${to} ${at} typ host`),
    'a=end-of-candidates', '',
  ].join('\r\n');
}
