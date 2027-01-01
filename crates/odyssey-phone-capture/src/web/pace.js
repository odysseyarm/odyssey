// When the live camera takes a photo by itself, so that nobody is surprised by it.

/** How long the phone is held still for it, in milliseconds. */
export const STILL_MS = 1000;
/** How long the page only asks to turn the phone, once it sees the screen, in milliseconds. */
export const ASK_MS = 3000;

export function makePace() {
  /** @type {number | undefined} */
  let last;
  /** @type {import('./types').Place | null} */
  let place = null;
  let still = 0;
  let asked = 0;

  return {
    /**
     * Follows the camera from one look to the next.
     * @param {Pick<import('./types').Look, 'turn' | 'take' | 'toward' | 'screen'>} look
     * @param {number} now In milliseconds.
     * @returns `asks` is whether to ask for turning the phone before anything else, and `still` how
     *   much of the time to hold still has passed, from 0 to 1. At 1 it is time for the photo.
     */
    follow: (look, now) => {
      const passed = now - (last ?? now);
      last = now;
      const asks = Boolean(look.turn) && asked < ASK_MS;
      if (asks && look.screen) asked += passed;
      if (look.toward !== place) still = 0;
      place = look.toward;
      // A hand is never quite still, so a small movement only costs the time that it took.
      still = look.take && !asks ? Math.min(still + passed, STILL_MS) : Math.max(still - passed, 0);
      return { asks, still: still / STILL_MS };
    },
    /** Starts over after a photo. */
    restart: () => {
      last = undefined;
      still = 0;
    },
  };
}
