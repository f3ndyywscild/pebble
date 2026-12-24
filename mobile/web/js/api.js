// The few Spotify Web API calls Pebble needs.

import { API, PICTURES } from './config.js';
import { complete } from './store.js';
import { Busy, Changed, NotFound, Problem, SignedOut, sleep } from './util.js';

/** Seconds that Pebble waits by itself when Spotify asks for it. */
const LONGEST_WAIT = 15;
/** Pebble asks again after this many seconds, whatever Spotify said or the clock shows. */
const LONGEST_BLOCK = 7 * 24 * 3600;
/** Seconds to wait when Spotify does not say; doubled each time it was too short. */
const FIRST_GUESS = 60;
const LONGEST_GUESS = 3600;
const TIMEOUT = 20_000;
/** Spotify allows ten search results per request for personal apps. */
const SEARCH_PAGE = 10;
const SEARCH_PAGES = 3;
const LIST_PAGE = 50;
/**
 * Pages of a long list that are asked for at the same time, and the time between
 * two of them: Spotify dislikes bursts.
 */
const PARALLEL = 2;
const PAGE_PAUSE = 200;
/** How long a saved list is trusted before Spotify is asked what changed. */
const LIST_FRESH = 2 * 60_000;
/** So many songs in a row prove that a saved list goes on as before. */
const PROOF = 10;
/** How often a list is loaded anew when it changes meanwhile. */
const RESTARTS = 2;
/** Pages after which a long load is saved, because Android may end Pebble at any time. */
const SAVE_EVERY = 20;

export class Api {
  #session;
  #platform;
  #store;
  /** The last page that each of the parallel loads waits for, and when the next may start. */
  #lanes = Array.from({ length: PARALLEL }, () => Promise.resolve());
  #nextPage = 0;
  /** Lists that are loading, by name. */
  #loads = new Map();

  constructor(session, platform, store) {
    this.#session = session;
    this.#platform = platform;
    this.#store = store;
  }

  async call(method, path, { query, body } = {}) {
    const url = new URL(path, API);
    // The token must never go to another server, whatever a reply links to.
    if (!url.href.startsWith(API)) throw new Problem('Spotify sent an unexpected link');
    const kind = kindOf(method, url.href);
    for (const [key, value] of Object.entries(query ?? {})) url.searchParams.set(key, value);
    let rejected = null;
    let waits = 0;
    for (;;) {
      // Asking all the same would only make it worse.
      const limit = this.#limits()[kind];
      const left = Math.ceil(((limit?.until ?? 0) - Date.now()) / 1000);
      if (left > 0 && left <= LONGEST_BLOCK) throw new Busy(left);
      const token = await this.#session.token(rejected);
      const headers = { Authorization: `Bearer ${token}` };
      if (body) headers['Content-Type'] = 'application/json';
      let response;
      try {
        response = await fetch(url, {
          method, headers, body: body && JSON.stringify(body), redirect: 'error', signal: AbortSignal.timeout(TIMEOUT),
        });
      } catch {
        // The browser may keep even a refusal from the page, but not from the Android app.
        const wait = Number(await this.#platform.retryAfter(url.href));
        if (wait) throw this.#refused(kind, wait);
        throw new Problem('Could not reach Spotify. Check your connection.');
      }
      if (response.ok) {
        if (limit) this.#limit(kind, null);
        return response.json().catch(() => null);
      }
      if (response.status === 401) {
        if (rejected) throw new SignedOut();
        rejected = token;
      } else if (response.status === 404) {
        throw new NotFound();
      } else if (response.status === 429) {
        // Spotify does not let pages read this, but the Android app can.
        const wait = Number(response.headers.get('retry-after') ?? (await this.#platform.retryAfter(url.href)));
        if (!wait && (waits || limit)) {
          const guess = Math.min(limit?.guess * 2 || FIRST_GUESS, LONGEST_GUESS);
          throw this.#refused(kind, guess, guess);
        }
        if (wait > LONGEST_WAIT || waits === 2) throw this.#refused(kind, wait);
        waits++;
        await sleep(((wait || 2) + 1) * 1000);
      } else {
        const reply = await response.json().catch(() => null);
        const problem = new Problem(`Spotify said no (${response.status}): ${reply?.error?.message ?? 'no reason given'}`);
        problem.status = response.status;
        throw problem;
      }
    }
  }

  /**
   * The kinds of requests that Spotify does not answer for now, and until when.
   * Kept on the device, or every start of Pebble would ask again.
   */
  #limits() {
    try {
      const { client, kinds } = JSON.parse(this.#platform.load('limits'));
      // Another app in Spotify's dashboard may have limits of its own.
      if (client === this.#session.clientId) return kinds;
    } catch { /* Nothing was limited yet. */ }
    return {};
  }

  #limit(kind, limit) {
    const kinds = { ...this.#limits(), [kind]: limit ?? undefined };
    this.#platform.save('limits', JSON.stringify({ client: this.#session.clientId, kinds }));
  }

  /** Notes that Spotify answers nothing of this kind for so long, and returns the error that says so. */
  #refused(kind, seconds, guess) {
    this.#limit(kind, { until: Date.now() + Math.min(seconds, LONGEST_BLOCK) * 1000, guess });
    return new Busy(seconds);
  }

  /** After signing in: the lists of somebody else must not show up. */
  async welcome() {
    const owner = await this.#store.owner();
    const me = await this.#me().catch(() => null);
    if (owner && me === owner) return;
    await this.forget();
    if (me) await this.#store.setOwner(this.#store.age, me);
  }

  async #me() { return (await this.call('GET', 'me'))?.id ?? null; }

  /** Deletes the saved lists. */
  forget() {
    // Nobody waits for what still loads.
    this.#loads.clear();
    this.#lanes = this.#lanes.map(() => Promise.resolve());
    return this.#store.forget();
  }

  /** Hands over the saved playlists, then Spotify's if they are different. */
  async playlists(show) {
    const name = 'playlists';
    const { age } = this.#store;
    const old = await this.#store.read(name);
    if (old) {
      show(old.rows);
      if (await this.#store.isFresh(name, LIST_FRESH)) return;
    }
    try {
      const rows = [];
      let page = await this.call('GET', 'me/playlists', { query: { limit: 50 } });
      for (;;) {
        rows.push(...parsePlaylists(page));
        if (!page?.next) break;
        page = await this.call('GET', page.next);
      }
      if (old && same(old.rows, rows)) {
        await this.#store.touch(name, age);
      } else {
        show(rows);
        await this.#store.write(name, age, { rows });
      }
    } catch (error) {
      if (!(error instanceof Busy && old)) throw error;
    }
    // Signed in before Pebble saved lists, or Spotify did not answer then.
    if (!(await this.#store.owner())) {
      const me = await this.#me().catch(() => null);
      if (me) await this.#store.setOwner(age, me);
    }
  }

  /**
   * Loads a playlist, or the liked songs without an ID: first what is saved, then
   * what Spotify has to add. `show` gets songs, and whether they replace all
   * earlier ones. It returns false to stop early.
   */
  tracks(playlist, show) {
    const name = playlist ? `playlist-${playlist}` : 'liked';
    const load = this.#tracks(playlist, name, show, this.#loads.get(name));
    const ended = load.catch(() => {}).then(() => { if (this.#loads.get(name) === ended) this.#loads.delete(name); });
    this.#loads.set(name, ended);
    return load;
  }

  async #tracks(playlist, name, show, earlier) {
    const { age } = this.#store;
    let screen = [];
    const put = (tracks, anew) => {
      screen = anew ? tracks : screen.concat(tracks);
      return show(tracks, anew) !== false;
    };
    let old = await this.#store.read(name);
    if (old && !put(old.rows, true)) return;
    if (earlier) {
      // The same list was opened a moment ago. What that saves need not be loaded twice.
      await earlier;
      old = await this.#store.read(name);
      if (old && !same(old.rows, screen) && !put(old.rows, true)) return;
    }
    if (old && complete(old) && (await this.#store.isFresh(name, LIST_FRESH))) return;

    // Part of a list is worth keeping: next time the rest will do.
    const better = (list) => !old || complete(list) || (!complete(old) && list.seen > old.seen);
    let unsaved = 0;
    const save = (list) => {
      if (++unsaved % SAVE_EVERY === 0 && !complete(list) && better(list)) this.#store.write(name, age, list);
    };
    let from = old;
    let list;
    let problem;
    for (let restarts = 0; ; restarts++) {
      list = { version: '', total: 0, seen: 0, rows: [] };
      problem = await this.#update({ playlist, age, list, from, put, save, screen: () => screen }).then(() => null, (error) => error);
      if (!(problem instanceof Changed) || restarts === RESTARTS) break;
      // Nothing of a changed playlist can be trusted.
      if (playlist) from = null;
      else if (list.seen > (from?.seen ?? 0)) from = list;
    }
    // Liked songs of before still fit; the next time finds out where.
    if (!playlist && !complete(list) && from?.seen > list.seen) list = from;
    if (old && ['version', 'total', 'seen'].every((key) => old[key] === list[key]) && same(old.rows, list.rows)) {
      if (!problem && complete(list)) await this.#store.touch(name, age);
    } else if (better(list) && (list.total || !problem)) {
      await this.#store.write(name, age, list);
    }
    // What is on screen is all there is for now.
    if (problem instanceof Busy && old && complete(old)) return;
    if (problem) throw problem;
  }

  /** Fills `list` with what Spotify has, using as much as possible of the list `from` before. */
  async #update({ playlist, age, list, from, put, save, screen }) {
    if (playlist) {
      const about = await this.call('GET', `playlists/${playlist}`, { query: { fields: 'snapshot_id' } });
      list.version = about?.snapshot_id ?? '';
      if (list.version && list.version === from?.version) {
        const { total, seen, rows } = from;
        Object.assign(list, { total, seen, rows });
        if (complete(list)) return;
      }
    }
    const load = async (offset) => {
      // Signing out ends this; somebody else may be signed in by now.
      if (age !== this.#store.age) throw new SignedOut();
      const path = playlist ? `playlists/${playlist}/items` : 'me/tracks';
      const reply = await this.call('GET', path, { query: { limit: LIST_PAGE, offset } });
      return { tracks: parseItems(reply?.items, offset), total: reply?.total ?? 0 };
    };
    // Liked songs only come and go, but the songs of a playlist can move.
    let joinable = playlist ? null : from;
    // While an old list is on screen, it stays until the new one is ready.
    let hidden = screen().length > 0 && !list.seen;
    /** Returns what to do next: load the next 'page', the 'rest' after what was saved, or 'nothing'. */
    const add = (tracks) => {
      list.seen = Math.min(list.seen + LIST_PAGE, list.total);
      list.rows = list.rows.concat(tracks);
      const joined = Boolean(joinable) && join(list, joinable);
      let wanted = true;
      if (joined || (hidden && complete(list))) {
        wanted = same(screen(), list.rows) ? put([], false) : put(list.rows, true);
        hidden = false;
      } else if (!hidden) {
        wanted = put(tracks, false);
      }
      if (joined) joinable = null;
      save(list);
      return !wanted ? 'nothing' : joined ? 'rest' : 'page';
    };
    if (!list.seen) {
      const { tracks, total } = await load(0);
      list.total = total;
      if (add(tracks) === 'nothing') return;
    }
    while (!complete(list)) {
      const { seen, total } = list;
      let next = 'page';
      let over = false;
      const more = (page) => this.#inTurn(async () => {
        if (over) return null;
        const reply = await load(seen + page * LIST_PAGE);
        // Another total means that the places have shifted.
        if (reply.total !== total) throw new Changed();
        return reply.tracks;
      });
      try {
        await inOrder(0, Math.ceil((total - seen) / LIST_PAGE), more, (tracks) => (next = add(tracks)) === 'page');
      } finally {
        over = true;
      }
      if (next === 'nothing') return;
    }
  }

  /** Loads one more page of a long list as soon as it is its turn. */
  #inTurn(load) {
    const page = this.#lanes.shift().then(async () => {
      const now = performance.now();
      const turn = Math.max(this.#nextPage, now);
      this.#nextPage = turn + PAGE_PAUSE;
      if (turn > now) await sleep(turn - now);
      return load();
    });
    this.#lanes.push(page.catch(() => {}));
    return page;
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
 * The kind of a request, without the IDs in it. Spotify counts requests by kind
 * but does not say which ones it counts together.
 */
export function kindOf(method, url) {
  const parts = url.slice(API.length).split('?')[0].split('/');
  if (parts.length > 1 && parts[0] === 'playlists') parts.splice(1, 1);
  return `${method} ${parts.join('/')}`;
}

/** Whether two lists show the same. */
const same = (some, others) =>
  some.length === others.length && some.every((one, i) => one === others[i] || JSON.stringify(one) === JSON.stringify(others[i]));

/**
 * Completes the liked songs loaded so far with saved ones, if they fit.
 *
 * Liked songs are only added at the top or removed, so their places all shift by
 * the difference of the two totals once every change has been passed.
 */
export function join(list, old) {
  const shift = list.total - old.total;
  const before = new Map(old.rows.map((track) => [track.position + shift, track]));
  const last = list.rows.slice(-PROOF);
  if (last.length < PROOF || !last.every((track) => before.get(track.position)?.uri === track.uri)) return false;
  const rest = old.rows.filter((track) => track.position + shift >= list.seen);
  list.rows = list.rows.concat(shift ? rest.map((track) => ({ ...track, position: track.position + shift })) : rest);
  list.seen = Math.min(Math.max(list.seen, old.seen + shift), list.total);
  return true;
}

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
