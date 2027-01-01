// What `wasm-bindgen` makes from web.rs, as far as worker.js uses it. The website checks the page
// against the real one when it builds it.

export default function init(): Promise<unknown>;

export class Session {
  constructor(invite: string);
  free(): void;
  connection(): string;
  look(rgba: Uint8Array, width: number, again: boolean): string;
  add(place: string, rgba: Uint8Array, width: number, height: number, held: Float64Array): string;
  choose(chosen: Uint32Array): string;
  forget(place: string): void;
  progress(): string;
  solved(): string | undefined;
  sealed(photo: Uint8Array, nonce: Uint8Array): Uint8Array<ArrayBuffer> | undefined;
  code(): string | undefined;
}
