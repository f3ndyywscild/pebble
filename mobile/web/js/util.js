/** An error whose message is meant for the person using Pebble. */
export class Problem extends Error {}
export class SignedOut extends Problem {
  constructor() { super('Please sign in to Spotify again.'); }
}
export class NotFound extends Problem {
  constructor() { super('Spotify could not find that.'); }
}

export const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
export const clamp = (value, low, high) => Math.min(Math.max(value, low), high);

export function clock(ms) {
  const seconds = Math.floor(Math.max(ms, 0) / 1000);
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}`;
}

/** Client IDs are 32 hexadecimal characters. */
export const validClientId = (id) => /^[0-9a-f]{32}$/i.test(id);

export function songLink(uri) {
  const id = /^spotify:track:([0-9A-Za-z]+)$/.exec(uri ?? '')?.[1];
  return id ? `https://open.spotify.com/track/${id}` : null;
}

/** Puts the items in random order. */
export function mix(items) {
  for (let i = items.length - 1; i > 0; i--) {
    const [random] = crypto.getRandomValues(new Uint32Array(1));
    const j = random % (i + 1);
    [items[i], items[j]] = [items[j], items[i]];
  }
  return items;
}
