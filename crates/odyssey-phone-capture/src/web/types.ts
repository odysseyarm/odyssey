// Written by the test `the_page_knows_the_types_of_its_messages` in lib.rs.

export type Place = "left" | "middle" | "right";

export type Report = { place: Place, 
/**
 * Why the photo can't be used and what to do, or `None` if it can.
 */
problem: string | null, 
/**
 * Width and height in pixels.
 */
size: [number, number], 
/**
 * The picture's corners from the top left, clockwise, in pixels.
 */
screen: [[number, number], [number, number], [number, number], [number, number]] | null, 
/**
 * The markers' lights in pixels: the ones picked if the photos fit together, and before
 * that everything that could be one.
 */
lights: Array<[number, number]>, };

export type Outcome = { 
/**
 * Why the photos give no calibration and what to do, or `None` if they do.
 */
problem: string | null, 
/**
 * Lights in the photo from the middle that stay in place, in pixels: the screen's top row
 * first, each row from the left. Six of them can be chosen as the markers.
 */
choices: Array<[number, number]>, 
/**
 * Which of `choices` count as the markers.
 */
chosen: Array<number>, 
/**
 * Whether choosing the markers is what is left to do. With only six `choices`, all of them
 * are chosen, and the person only has to say whether they are the markers.
 */
choose: boolean, 
/**
 * Whether there is a calibration that counts the screen as upright, because the photos don't
 * say how it leans.
 */
assumes_straight: boolean, };

export type Progress = { photos: Array<Report>, 
/**
 * Set once all three photos are good on their own.
 */
result: Outcome | null, };

export type Look = { 
/**
 * What to do, in words.
 */
hint: string, 
/**
 * How to turn the phone, in words, when that makes the screen clearly bigger in the picture.
 * Goes by the picture, because a page doesn't turn with a phone whose rotation lock is on.
 * The photo also works without.
 */
turn: string | null, 
/**
 * The phone is held still in the right place for this photo.
 */
take: Place | null, 
/**
 * The place the hint leads to.
 */
toward: Place | null, 
/**
 * Whether only marker lights are missing. With the lights on they can be so faint that only
 * the picture in full detail shows them.
 */
closer: boolean, 
/**
 * Width and height of the camera's picture in pixels.
 */
size: [number, number], 
/**
 * The screen's corners from the top left, clockwise, in pixels.
 */
screen: [[number, number], [number, number], [number, number], [number, number]] | null, 
/**
 * Lights that could be markers, in pixels.
 */
lights: Array<[number, number]>, };

export type Connection = { 
/**
 * The computer's `ice-ufrag` and `ice-pwd`.
 */
name: string, password: string, 
/**
 * SHA-256 of the computer's certificate, as SDP writes it.
 */
fingerprint: string, 
/**
 * IP addresses with their ports.
 */
addresses: Array<[string, number]>, 
/**
 * Where to leave the result if there is no link, under the page's own address.
 */
drop_box: string | null, };

export type Answer = { "type": "received" } | { "type": "invalid" };
