import assert from 'node:assert/strict';
import { afterEach, test } from 'node:test';
import { Api, inOrder, parseImages, parseItems, parsePlaylists, pickImage, playBody } from '../web/js/api.js';
import { Session, challenge, randomText, readRedirect } from '../web/js/auth.js';
import { NotFound, SignedOut, clock, mix, songLink, validClientId } from '../web/js/util.js';

const realFetch = globalThis.fetch;
afterEach(() => { globalThis.fetch = realFetch; });

/** Answers requests in turn and remembers them. */
function serve(...answers) {
  const seen = [];
  globalThis.fetch = async (url, options = {}) => {
    seen.push({ url: String(url), method: options.method, body: String(options.body ?? ''), auth: options.headers?.Authorization });
    const [status, body, headers] = answers.shift() ?? [500];
    if (status === 0) throw new TypeError('offline');
    return new Response(body === undefined ? null : JSON.stringify(body), { status, headers });
  };
  return seen;
}

const session = (tokens = ['one', 'two']) => ({ token: async (rejected) => (rejected ? tokens[1] : tokens[0]) });

function store(values = {}) {
  return { values, load: (key) => values[key] ?? null, save(key, value) { values[key] = value; } };
}

const api = () => new Api(session(), { ...store(), retryAfter: async () => null });

const track = (name) => ({ name, uri: `spotify:track:${name}`, duration_ms: 1000, artists: [{ name: 'A' }, { name: 'B' }] });

test('positions count entries that are not shown', () => {
  const found = parseItems([{ item: track('one') }, { item: null }, null, { item: { uri: 'spotify:local:x' } }, { track: track('two') }], 50);
  assert.deepEqual(found.map((t) => [t.title, t.position]), [['one', 50], ['two', 54]]);
  assert.equal(found[0].artist, 'A, B');
});

test('pages arrive in order, and stop at an error or when told to', async () => {
  const slowFirst = async (page) => {
    await new Promise((done) => setTimeout(done, page % 4 === 1 ? 8 : 1));
    if (page === 30) throw new Error('broken');
    return page;
  };
  const seen = [];
  await inOrder(1, 20, slowFirst, (page) => { seen.push(page); });
  assert.deepEqual(seen, Array.from({ length: 19 }, (_, i) => i + 1));
  let count = 0;
  await assert.rejects(inOrder(1, 99, slowFirst, () => { count++; }), /broken/);
  assert.equal(count, 29);
  count = 0;
  await inOrder(1, 99, slowFirst, () => ++count < 5);
  assert.equal(count, 5);
  await inOrder(1, 0, slowFirst, () => assert.fail('no pages'));
});

test('picks the smallest sharp picture', () => {
  const image = (width, name) => ({ width, url: `https://i/${name}` });
  const album = parseImages([image(640, 'l'), image(300, 'm'), image(64, 's')]);
  assert.equal(pickImage(album, 60), 'https://i/s');
  assert.equal(pickImage(album, 200), 'https://i/m');
  assert.equal(pickImage(album, 2000), 'https://i/l');
  assert.equal(pickImage(parseImages([image(null, 'own')]), 60), 'https://i/own');
  assert.equal(pickImage(parseImages([{ width: 64, url: 'http://plain' }]), 60), '');
  assert.equal(pickImage(parseImages(null), 60), '');
});

test('drops playlists with unusable IDs', () => {
  const page = { items: [{ id: 'abc123', name: 'Good' }, { id: '../me', name: 'Bad' }, null] };
  assert.deepEqual(parsePlaylists(page).map((p) => p.name), ['Good']);
});

test('never sends the token to other servers', async () => {
  const seen = serve();
  for (const url of ['https://example.com/v1/', 'http://api.spotify.com/v1/', 'https://api.spotify.com.evil.test/v1/', '//evil.test/', '../../x']) {
    await assert.rejects(api().call('GET', url), /unexpected/, url);
  }
  assert.equal(seen.length, 0);
});

test('asks once more with a new token, then gives up', async () => {
  let seen = serve([401], [200, { items: [], total: 0 }]);
  await api().call('GET', 'me/tracks');
  assert.deepEqual(seen.map((r) => r.auth), ['Bearer one', 'Bearer two']);
  seen = serve([401], [401]);
  await assert.rejects(api().call('GET', 'me/tracks'), SignedOut);
  serve([404]);
  await assert.rejects(api().call('GET', 'me/tracks'), NotFound);
  serve([0]);
  await assert.rejects(api().call('GET', 'me/tracks'), /Could not reach Spotify/);
});

test('waits when Spotify asks for it, but not for long', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const seen = serve([429, undefined, { 'retry-after': '1' }], [200, { ok: true }]);
  const reply = api().call('GET', 'me/player');
  while (seen.length < 2) {
    await new Promise((done) => setImmediate(done));
    t.mock.timers.tick(2000);
  }
  assert.deepEqual(await reply, { ok: true });
  serve([429, undefined, { 'retry-after': '900' }]);
  await assert.rejects(api().call('GET', 'me/player'), /Try again in 15 minutes/);
});

test('builds play requests', () => {
  assert.deepEqual(playBody({ context: 'spotify:playlist:x', position: 7 }), { context_uri: 'spotify:playlist:x', offset: { position: 7 } });
  assert.deepEqual(playBody({ context: 'spotify:playlist:x' }), { context_uri: 'spotify:playlist:x' });
  assert.deepEqual(playBody({ uris: ['u'] }), { uris: ['u'] });
});

test('the challenge matches the RFC 7636 example', async () => {
  assert.equal(await challenge('dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk'), 'E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM');
  assert.match(randomText(), /^[\w-]{43,128}$/);
  assert.notEqual(randomText(), randomText());
});

test('a redirect needs the right state', () => {
  assert.equal(readRedirect('?code=a%2Db&state=s', 's'), 'a-b');
  assert.throws(() => readRedirect('code=a&state=other', 's'), /not started here/);
  assert.throws(() => readRedirect('code=a', undefined), /not started here/);
  assert.throws(() => readRedirect('error=access_denied&state=s', 's'), /declined/);
});

test('parallel calls share one refresh, and the new refresh token is kept', async () => {
  const platform = store({ client: 'c', refresh: 'old' });
  const seen = serve([200, { access_token: 'a1', refresh_token: 'new', expires_in: 3600 }], [200, { access_token: 'a2' }]);
  const signedIn = new Session(platform);
  assert.deepEqual(await Promise.all([signedIn.token(), signedIn.token(), signedIn.token()]), ['a1', 'a1', 'a1']);
  assert.equal(seen.length, 1);
  assert.equal(platform.values.refresh, 'new');
  assert.equal(await signedIn.token('a1'), 'a2');
  assert.match(seen[1].body, /refresh_token=new/);
  assert.equal(platform.values.refresh, 'new');
});

test('only a refusal ends the sign-in, not a bad connection', async () => {
  const platform = store({ client: 'c', refresh: 'old' });
  const signedIn = new Session(platform);
  serve([0]);
  await assert.rejects(signedIn.token(), /Could not reach/);
  serve([503, {}]);
  await assert.rejects(signedIn.token(), /503/);
  assert.equal(platform.values.refresh, 'old');
  serve([400, { error_description: 'revoked' }]);
  await assert.rejects(signedIn.token(), SignedOut);
  assert.equal(platform.values.refresh, null);
  assert.equal(signedIn.signedIn, false);
});

test('a late refresh does not undo signing out', async () => {
  for (const answer of [[200, { access_token: 'a1', refresh_token: 'new' }], [400, { error_description: 'revoked' }]]) {
    const platform = store({ client: 'c', refresh: 'old' });
    const signedIn = new Session(platform);
    serve(answer);
    const late = signedIn.token();
    signedIn.signOut();
    await assert.rejects(late, SignedOut);
    assert.equal(platform.values.refresh, null);
    await assert.rejects(signedIn.token(), SignedOut);
  }
});

test('small helpers', () => {
  assert.deepEqual([0, 65_999, 3_600_000].map(clock), ['0:00', '1:05', '60:00']);
  assert.equal(songLink('spotify:track:abc1'), 'https://open.spotify.com/track/abc1');
  for (const uri of ['spotify:track:a/../b', 'spotify:ad:abc', '', null]) assert.equal(songLink(uri), null);
  assert.ok(validClientId('0123456789abcdef0123456789abcdef'));
  assert.ok(!validClientId('0123456789abcdef&scope=x89abcdef') && !validClientId(''));
  const songs = Array.from({ length: 200 }, (_, i) => i);
  const mixed = mix([...songs]);
  assert.notDeepEqual(mixed, songs);
  assert.deepEqual(mixed.sort((a, b) => a - b), songs);
  assert.deepEqual(mix([]), []);
});
