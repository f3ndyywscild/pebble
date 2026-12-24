// The few Spotify Web API calls Pebble needs.

import { API, PICTURES } from './config.js';
import { NotFound, Problem, SignedOut, sleep } from './util.js';

const LONGEST_WAIT = 15;
const TIMEOUT = 20_000;
/** Spotify allows ten search results per request for personal apps. */
const SEARCH_PAGE = 10;
const SEARCH_PAGES = 3;
const LIST_PAGE = 50;
/** Pages of a long list that are asked for at the same time. */
const PARALLEL = 4;

export class Api {
  #session;

  constructor(session) {
    this.#session = session;
  }

  async call(method, path, { query, body } = {}) {
    const url = new URL(path, API);
    // The token must never go to another server, whatever a reply links to.
    if (!url.href.startsWith(API)) throw new Problem('Spotify sent an unexpected link');
    for (const [key, value] of Object.entries(query ?? {})) url.searchParams.set(key, value);
    let rejected = null;
    let waits = 0;
    for (;;) {
      const token = await this.#session.token(rejected);
      const headers = { Authorization: `Bearer ${token}` };
      if (body) headers['Content-Type'] = 'application/json';
      let response;
      try {
        response = await fetch(url, {
          method, headers, body: body && JSON.stringify(body), redirect: 'error', signal: AbortSignal.timeout(TIMEOUT),
        });
      } catch {
        throw new Problem('Could not reach Spotify. Check your connection.');
      }
      if (response.ok) return response.json().catch(() => null);
      if (response.status === 401) {
        if (rejected) throw new SignedOut();
        rejected = token;
      } else if (response.status === 404) {
        throw new NotFound();
      } else if (response.status === 429) {
        const wait = Number(response.headers.get('retry-after')) || 2;
        if (wait > LONGEST_WAIT || waits === 2) throw new Problem(`Spotify asks to wait ${wait} seconds`);
        waits++;
        await sleep((wait + 1) * 1000);
      } else {
        const reply = await response.json().catch(() => null);
        const problem = new Problem(`Spotify said no (${response.status}): ${reply?.error?.message ?? 'no reason given'}`);
        problem.status = response.status;
        throw problem;
      }
    }
  }

  async playlists() {
    const all = [];
    let page = await this.call('GET', 'me/playlists', { query: { limit: 50 } });
    for (;;) {
      all.push(...parsePlaylists(page));
      if (!page?.next) return all;
      page = await this.call('GET', page.next);
    }
  }

  /**
   * Loads a playlist, or the liked songs without an ID, page by page.
   * `onPage` returns false to stop early.
   */
  async tracks(playlist, onPage) {
    const path = playlist ? `playlists/${playlist}/items` : 'me/tracks';
    const load = async (page) => {
      const offset = page * LIST_PAGE;
      const reply = await this.call('GET', path, { query: { limit: LIST_PAGE, offset } });
      return { tracks: parseItems(reply?.items, offset), total: reply?.total ?? 0 };
    };
    const first = await load(0);
    if (onPage(first.tracks) === false) return;
    await inOrder(1, Math.ceil(first.total / LIST_PAGE), async (page) => (await load(page)).tracks, onPage);
  }

  /**
   * Asks for more results only when `thorough`, to go easy on Spotify's request
   * limit while the user is still typing.
   */
  async search(text, thorough, onPage) {
    for (let page = 0; page < (thorough ? SEARCH_PAGES : 1); page++) {
      const offset = page * SEARCH_PAGE;
      const reply = await this.call('GET', 'search', { query: { q: text, type: 'track', limit: SEARCH_PAGE, offset } });
      const items = reply?.tracks?.items ?? [];
      const tracks = items.map((track, i) => parseTrack(track, offset + i)).filter(Boolean);
      if (onPage(tracks) === false || items.length < SEARCH_PAGE) return;
    }
  }

  /** What Spotify plays right now on any device, or null. */
  playback() { return this.call('GET', 'me/player'); }

  async devices() { return (await this.call('GET', 'me/player/devices'))?.devices ?? []; }

  /** Plays the songs, or without any continues what was playing. */
  play(device, start) {
    return this.call('PUT', 'me/player/play', { query: at(device), body: start && playBody(start) });
  }

  transfer(device, play) { return this.call('PUT', 'me/player', { body: { device_ids: [device], play } }); }
  pause(device) { return this.call('PUT', 'me/player/pause', { query: at(device) }); }
  next(device) { return this.call('POST', 'me/player/next', { query: at(device) }); }
  previous(device) { return this.call('POST', 'me/player/previous', { query: at(device) }); }
  seek(device, ms) { return this.call('PUT', 'me/player/seek', { query: { position_ms: Math.round(ms), ...at(device) } }); }
  volume(device, percent) { return this.call('PUT', 'me/player/volume', { query: { volume_percent: Math.round(percent), ...at(device) } }); }
  shuffle(device, on) { return this.call('PUT', 'me/player/shuffle', { query: { state: on, ...at(device) } }); }
  repeat(device, mode) { return this.call('PUT', 'me/player/repeat', { query: { state: mode, ...at(device) } }); }
}

const at = (device) => (device ? { device_id: device } : {});

export const playBody = ({ context, position, uris }) =>
  context ? { context_uri: context, ...(position == null ? {} : { offset: { position } }) } : { uris };

/**
 * Loads several pages at once but hands them over in order. Stops at the first
 * error or when `onPage` returns false.
 */
export async function inOrder(first, end, load, onPage) {
  const waiting = new Map();
  let upcoming = first;
  const fill = () => {
    while (waiting.size < PARALLEL && upcoming < end) {
      const page = load(upcoming);
      page.catch(() => {}); // Reported when its turn comes.
      waiting.set(upcoming++, page);
    }
  };
  for (let due = first; due < end; due++) {
    fill();
    const page = await waiting.get(due);
    waiting.delete(due);
    if (onPage(page) === false) return;
  }
}

export function parsePlaylists(page) {
  return (page?.items ?? [])
    // IDs go into a URL path, so only plain ones are accepted.
    .filter((p) => /^[0-9A-Za-z]+$/.test(p?.id ?? ''))
    .map((p) => ({ id: p.id, name: p.name ?? '', uri: p.uri ?? '', images: parseImages(p.images) }));
}

export function parseItems(items, start) {
  // Playlists use "item"; liked songs use "track".
  return (items ?? []).map((entry, i) => parseTrack(entry?.item ?? entry?.track, start + i)).filter(Boolean);
}

/** `position` is the place in the full list, counting entries that cannot be shown. */
export function parseTrack(track, position) {
  if (!track?.uri?.startsWith('spotify:track:')) return null;
  return {
    title: track.name ?? '',
    artist: (track.artists ?? []).map((a) => a?.name).filter(Boolean).join(', '),
    uri: track.uri,
    duration: track.duration_ms ?? 0,
    position,
    images: parseImages(track.album?.images),
  };
}

/** From small to large. Pictures that users uploaded come without a width. */
export function parseImages(images) {
  return (images ?? [])
    .filter((image) => image?.url?.startsWith(PICTURES))
    .map((image) => ({ url: image.url, width: image.width ?? Infinity }))
    .sort((a, b) => a.width - b.width);
}

/** The smallest picture that is wide enough, else the widest one. */
export function pickImage(images, width) {
  return ((images ?? []).find((image) => image.width >= width) ?? images?.at(-1))?.url ?? '';
}
