// Loading lists with as few requests as possible, against the made-up Spotify.

import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { after, describe, test } from 'node:test';
import { fakeSpotify } from '../dev/fake-spotify.mjs';
import { Api, join, kindOf } from '../web/js/api.js';
import { API } from '../web/js/config.js';
import { Store } from '../web/js/store.js';
import { Busy, SignedOut, about } from '../web/js/util.js';

const HOUR = 3600_000;
const LIKED = 'GET me/tracks';
const servers = [];
const realFetch = globalThis.fetch;
// Every client ID gets a Spotify of its own, so that tests can run at the same time.
globalThis.fetch = (url, options) => {
  const [, port] = options?.headers?.Authorization?.split('@') ?? [];
  if (!port) return realFetch(url, options);
  const headers = { ...options.headers, Authorization: 'Bearer access0' };
  return realFetch(String(url).replace(API, `http://127.0.0.1:${port}/fake/v1/`), { ...options, headers });
};
after(() => { for (const server of servers) server.close(); });

/** A database in memory that works like the browser's. */
class Memory {
  tables = { lists: new Map(), checked: new Map(), about: new Map() };
  async usable() { return true; }
  async run(mode, work) {
    await null;
    const wrap = (map) => ({
      get: (key) => ({ result: structuredClone(map.get(key)) }),
      put: (value, key) => { map.set(key, structuredClone(value)); },
      delete: (key) => { map.delete(key); },
      clear: () => { map.clear(); },
      getAll: () => ({ result: [...map.values()] }),
      getAllKeys: () => ({ result: [...map.keys()] }),
    });
    const tables = Object.fromEntries(Object.entries(this.tables).map(([name, map]) => [name, wrap(map)]));
    return (work(tables) ?? []).map((request) => request.result);
  }
}

/** A phone with Pebble on it. `restart` starts Pebble again with what is saved. */
async function phone(likes = 230) {
  const handle = fakeSpotify({ likes });
  let port;
  const server = createServer((request, response) => handle(request, response, new URL(request.url, `http://127.0.0.1:${port}`)));
  await new Promise((done) => { server.listen(0, '127.0.0.1', done); });
  ({ port } = server.address());
  servers.push(server);
  const database = new Memory();
  const saved = {};
  const platform = {
    load: (key) => saved[key] ?? null,
    save: (key, value) => { saved[key] = value; },
    retryAfter: async () => null,
  };
  const session = { clientId: 'c', signedOut: false, async token() { if (this.signedOut) throw new SignedOut(); return `t@${port}`; } };
  const ask = async (path) => (await realFetch(`http://127.0.0.1:${port}/fake/${path}`)).json();
  let counted = {};
  const it = {
    database, platform, session, ask, saved,
    restart() { it.store = new Store(database); it.api = new Api(session, platform, it.store); },
    /** The requests since the last time, by kind. */
    async sent() {
      const all = await ask('requests');
      const fresh = {};
      for (const [request, count] of Object.entries(all)) {
        const [method, path] = request.split(' ');
        const kind = kindOf(method, API + path);
        if (count > (counted[request] ?? 0)) fresh[kind] = (fresh[kind] ?? 0) + count - (counted[request] ?? 0);
      }
      counted = all;
      return fresh;
    },
    /** Opens a list and tells what is on screen in the end, and every step. */
    async open(playlist, until = () => true) {
      const steps = [];
      let songs = [];
      const show = (tracks, anew) => {
        songs = anew ? tracks : songs.concat(tracks);
        steps.push(songs.length);
        return until(songs.length);
      };
      const problem = await it.api.tracks(playlist, show).then(() => null, (error) => error);
      return { songs, steps, problem };
    },
    /** Lets time pass for the saved lists. */
    later(ms) { for (const table of [database.tables.checked]) for (const [name, time] of table) table.set(name, time - ms); },
  };
  it.restart();
  return it;
}

const positions = (songs) => songs.map((song) => song.position);
const upTo = (count) => Array.from({ length: count }, (_, i) => i);

describe('lists', { concurrency: true }, () => {
  test('opening the liked songs again costs at most one request', async () => {
    const it = await phone();
    const first = await it.open();
    assert.deepEqual([first.problem, first.songs.length], [null, 230]);
    assert.deepEqual(await it.sent(), { [LIKED]: 5 });
    it.restart();
    const soon = await it.open();
    assert.deepEqual([soon.steps, await it.sent()], [[230], {}]);
    it.later(HOUR);
    const later = await it.open();
    assert.deepEqual(later.songs, first.songs);
    assert.deepEqual(await it.sent(), { [LIKED]: 1 });
    // That it is still the same is worth knowing for a while, too.
    await it.open();
    assert.deepEqual(await it.sent(), {});
  });

  test('only new and removed liked songs are loaded', async () => {
    const it = await phone();
    await it.open();
    await it.ask('like-after?count=1&uri=spotify:track:demo900');
    await it.sent();
    it.later(HOUR);
    const { songs, steps } = await it.open();
    assert.deepEqual(steps, [230, 231]);
    assert.equal(songs[0].uri, 'spotify:track:demo900');
    assert.deepEqual(positions(songs), upTo(231));
    assert.deepEqual(await it.sent(), { [LIKED]: 1 });
    await it.api.call('DELETE', 'me/library', { query: { uris: 'spotify:track:demo60' } });
    await it.sent();
    it.later(HOUR);
    const fewer = await it.open();
    assert.ok(!fewer.songs.some((song) => song.uri === 'spotify:track:demo60'));
    assert.deepEqual(positions(fewer.songs), upTo(230));
    // The page after the change is asked for at the same time as the one with it.
    assert.ok((await it.sent())[LIKED] <= 3);
  });

  test('a list that changes while it loads is still right', async () => {
    const it = await phone();
    await it.ask('like-after?count=3&uri=spotify:track:demo900');
    const { songs, problem } = await it.open();
    assert.equal(problem, null);
    assert.equal(songs[0].uri, 'spotify:track:demo900');
    assert.deepEqual(positions(songs), upTo(231));
    assert.equal(new Set(songs.map((song) => song.uri)).size, 231);
  });

  test('goes on where a load ended', async () => {
    const it = await phone();
    const part = await it.open(null, (count) => count < 100);
    assert.equal(part.songs.length, 100);
    it.restart();
    await it.sent();
    const { songs, steps } = await it.open();
    assert.equal(steps[0], 100);
    assert.deepEqual(positions(songs), upTo(230));
    // The first page shows what changed; the first 100 songs are known.
    assert.ok((await it.sent())[LIKED] <= 4);
  });

  test('opening a list twice does not load it twice', async () => {
    const it = await phone();
    let opened = 0;
    const first = it.open(null, () => opened === 0);
    await new Promise((done) => setTimeout(done, 250));
    opened++;
    const [, second] = await Promise.all([first, it.open()]);
    assert.deepEqual(positions(second.songs), upTo(230));
    assert.ok((await it.sent())[LIKED] <= 7);
  });

  test('a playlist is only loaded when Spotify has another state of it', async () => {
    const it = await phone();
    const first = await it.open('focus');
    assert.deepEqual(await it.sent(), { 'GET playlists': 1, 'GET playlists/items': 5 });
    it.later(HOUR);
    const again = await it.open('focus');
    assert.deepEqual(again.songs, first.songs);
    assert.deepEqual(await it.sent(), { 'GET playlists': 1 });
    await it.api.call('POST', 'playlists/focus/items', { body: { uris: ['spotify:track:demo900'] } });
    it.later(HOUR);
    const longer = await it.open('focus');
    // The old state stays on screen until the new one is complete.
    assert.deepEqual(longer.steps, [first.songs.length, first.songs.length + 1]);
    assert.equal(longer.songs.at(-1).uri, 'spotify:track:demo900');
  });

  test('playlists of others are not listed, and empty ones are', async () => {
    const it = await phone();
    assert.equal((await it.open('foreign')).problem.status, 403);
    assert.deepEqual(await it.open('empty'), { songs: [], steps: [0], problem: null });
  });

  test('the playlists are shown at once and only replaced when they changed', async () => {
    const it = await phone();
    const shown = [];
    const show = (found) => { shown.push(found.length); };
    await it.api.playlists(show);
    assert.deepEqual(await it.sent(), { 'GET me/playlists': 1, 'GET me': 1 });
    await it.api.playlists(show);
    assert.deepEqual(await it.sent(), {});
    it.later(HOUR);
    await it.api.playlists(show);
    assert.deepEqual(shown, [20, 20, 20]);
    assert.deepEqual(await it.sent(), { 'GET me/playlists': 1 });
  });

  test('nothing of a limited kind is sent until the limit ends, also after a restart', async () => {
    const it = await phone();
    await it.open();
    await it.ask('fail?status=429&after=14689&path=me/tracks');
    it.later(HOUR);
    // What is saved is still there.
    const saved = await it.open();
    assert.deepEqual([saved.problem, saved.songs.length], [null, 230]);
    await it.sent();
    for (let i = 0; i < 3; i++) {
      it.restart();
      assert.equal((await it.open()).songs.length, 230);
      await assert.rejects(it.api.call('GET', 'me/tracks', { query: { limit: 50 } }), {
        message: "Spotify's limit for requests is reached. Try again in about 4 hours.",
      });
    }
    assert.deepEqual(await it.sent(), {});
    // Other kinds go on.
    assert.equal((await it.open('rain')).problem, null);
    // Another app in Spotify's dashboard may have limits of its own.
    it.session.clientId = 'other';
    assert.equal((await it.open()).problem, null);
    assert.deepEqual((await it.sent())[LIKED], 1);
  });

  test('a limit during the first load keeps what came and says how long it takes', async () => {
    const it = await phone();
    const wanted = it.open();
    await new Promise((done) => setTimeout(done, 300));
    await it.ask('fail?status=429&after=7200&count=9&path=me/tracks');
    const { songs, problem } = await wanted;
    assert.ok(problem instanceof Busy);
    assert.match(problem.message, /about 2 hours/);
    assert.ok(songs.length >= 50 && songs.length < 230);
    await it.sent();
    it.restart();
    const again = await it.open();
    assert.equal(again.songs.length, songs.length);
    assert.ok(again.problem instanceof Busy);
    assert.deepEqual(await it.sent(), {});
  });

  test('signing out deletes everything, also what is still loading', async () => {
    const it = await phone();
    await it.api.playlists(() => {});
    await it.open('rain');
    let signedOut;
    const { problem } = await it.open(null, (count) => {
      if (count === 100) {
        it.session.signedOut = true;
        signedOut = it.api.forget();
      }
      return true;
    });
    await signedOut;
    assert.ok(problem instanceof SignedOut);
    assert.deepEqual(Object.values(it.database.tables).map((table) => table.size), [0, 0, 0]);
  });

  test('a load of before does not go on for somebody else', async () => {
    const it = await phone();
    await it.open('focus');
    await it.api.call('POST', 'playlists/focus/items', { body: { uris: ['spotify:track:demo900'] } });
    it.later(HOUR);
    await it.sent();
    // The changed playlist loads unseen while the old one is on screen.
    const late = it.open('focus');
    await new Promise((done) => setTimeout(done, 150));
    await it.api.forget();
    assert.ok((await late).problem instanceof SignedOut);
    assert.ok((await it.sent())['GET playlists/items'] <= 3);
    assert.equal(it.database.tables.lists.size, 0);
  });

  test('a load that hangs does not hold up whoever signs in next', async () => {
    for (const answered of [0, 1]) {
      const it = await phone(130);
      const { token } = it.session;
      let asked = 0;
      it.session.token = () => (asked++ < answered ? token.call(it.session) : new Promise(() => {}));
      it.open();
      await new Promise((done) => setTimeout(done, 300));
      assert.ok(asked > answered);
      await it.api.forget();
      it.session.token = token;
      assert.equal((await it.open()).songs.length, 130);
    }
  });

  test('a limit that only the Android app can see is remembered, too', async () => {
    const it = await phone(60);
    let asked = 0;
    // Nobody answers there, which looks to the page like a refusal it may not read.
    it.session.token = async () => { asked++; return 't@1'; };
    assert.match((await it.open()).problem.message, /Could not reach Spotify/);
    it.platform.retryAfter = async () => '14689';
    assert.match((await it.open()).problem.message, /about 4 hours/);
    it.restart();
    assert.ok((await it.open()).problem instanceof Busy);
    assert.equal(asked, 2);
  });

  test('even an absurdly long limit is respected, for a week', async () => {
    const it = await phone(60);
    await it.ask('fail?status=429&after=99999999&path=me/tracks');
    assert.ok((await it.open()).problem instanceof Busy);
    await it.sent();
    assert.match((await it.open()).problem.message, /about 7 days/);
    assert.deepEqual(await it.sent(), {});
  });

  test('the lists of somebody else are deleted when signing in', async () => {
    const it = await phone();
    await it.api.welcome();
    await it.open('rain');
    assert.equal(await it.store.owner(), 'me');
    await it.api.welcome();
    assert.ok(await it.store.read('playlist-rain'));
    await it.store.setOwner(it.store.age, 'you');
    await it.api.welcome();
    assert.equal(await it.store.read('playlist-rain'), null);
    assert.equal(await it.store.owner(), 'me');
  });

  test('works without a place to save lists', async () => {
    const it = await phone(60);
    it.database.run = async () => { throw new Error('denied'); };
    it.database.usable = async () => false;
    await it.api.welcome();
    assert.equal((await it.open()).songs.length, 60);
    await it.store.clean();
    await it.api.forget();
  });

  test('old lists are deleted', async () => {
    const it = await phone(60);
    await it.open();
    await it.store.clean();
    assert.ok(await it.store.read('liked'));
    it.later(31 * 24 * HOUR);
    await it.store.clean();
    assert.deepEqual([it.database.tables.lists.size, it.database.tables.checked.size], [0, 0]);
  });
});

test('waits longer and longer when Spotify does not say how long', async (t) => {
  const it = await phone(60);
  await it.ask('fail?status=429&after=none&count=5&path=me/tracks');
  const expect = async (words, requests) => {
    await assert.rejects(it.api.call('GET', 'me/tracks', { query: { limit: 50 } }), { message: new RegExp(`in ${words}\\.`) });
    assert.deepEqual(await it.sent(), requests ? { [LIKED]: requests } : {});
  };
  await expect('a minute', 2);
  await expect('a minute', 0);
  t.mock.timers.enable({ apis: ['Date'], now: Date.now() });
  t.mock.timers.tick(61_000);
  await expect('2 minutes', 1);
  t.mock.timers.tick(121_000);
  await expect('4 minutes', 1);
  // The Android app knows how long.
  t.mock.timers.tick(241_000);
  it.platform.retryAfter = async (url) => (url === `${API}me/tracks?limit=50` ? '14689' : null);
  await expect('about 4 hours', 1);
  t.mock.timers.tick(5 * HOUR);
  await it.api.call('GET', 'me/tracks', { query: { limit: 50 } });
  assert.deepEqual(JSON.parse(it.saved.limits).kinds, {});
});

/** Liked songs with these names, of which so many are loaded. */
const songs = (names, seen) => ({
  total: names.length, seen: Math.min(seen, names.length), rows: names.slice(0, seen).map((name, position) => ({ uri: `spotify:track:${name}`, position })),
});

test('joins new liked songs with saved ones', () => {
  const before = Array.from({ length: 300 }, (_, i) => 100 + i);
  const old = songs(before, 300);
  const check = (now, pages) => {
    // Not before every change has been passed.
    for (let page = 1; page < pages; page++) assert.ok(!join(songs(now, page * 50), old), `${page} of ${pages}`);
    const list = songs(now, pages * 50);
    assert.ok(join(list, old));
    assert.deepEqual(list, songs(now, now.length));
  };
  const without = (list, ...names) => list.filter((name) => !names.includes(name));
  check(before, 1);
  check([1, 2, 3, ...before], 1);
  check([...upTo(45), ...before], 2);
  check(without(before, 180), 2);
  check(without(before, 110, 290), 4);
  // One came and one went, so the total is the same.
  check(without([1, ...before], 230), 3);
  // Only the beginning was saved.
  const list = songs([1, 2, ...before], 50);
  assert.ok(join(list, songs(before, 150)));
  assert.deepEqual(list, songs([1, 2, ...before], 152));
  assert.ok(!join(songs([1, 2, 3], 3), songs([1, 2, 3], 3)), 'too few to be sure');
});

test('names kinds of requests and lengths of time', () => {
  assert.equal(kindOf('GET', `${API}playlists/abc/items?offset=50`), 'GET playlists/items');
  assert.equal(kindOf('GET', `${API}playlists/abc`), 'GET playlists');
  assert.equal(kindOf('PUT', `${API}me/player/play`), 'PUT me/player/play');
  assert.deepEqual([30, 91, 7200, 14_689, 200_000].map(about), ['a minute', '2 minutes', 'about 2 hours', 'about 4 hours', 'about 2 days']);
});
