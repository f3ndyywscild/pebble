// A made-up Spotify for trying and testing Pebble without an account: sign-in,
// library, search, devices, and a silent player for the phone. It never ends
// up in the Android app.

import { createHash } from 'node:crypto';

const WORDS = ['Amber', 'Paper', 'Northern', 'Velvet', 'Slow', 'Glass', 'Hollow', 'Silver', 'Quiet', 'Electric', 'Distant', 'Golden'];
const THINGS = ['Harbor', 'Letters', 'Motorway', 'Garden', 'Signals', 'Tide', 'Lanterns', 'Weather', 'Orbit', 'Parade', 'Static'];
const ARTISTS = ['Mira Lund', 'The Tin Foxes', 'Okra', 'Juno Pale', 'Harbour Lights Orchestra', 'Sam & the Satellites', 'Ede'];
const HUES = [262, 18, 200, 334, 150, 44, 226, 0, 285, 100];
const PAGE_LIMIT = { search: 10 };

const artist = (n) => ({ id: `artist${n}`, uri: `spotify:artist:artist${n}`, name: ARTISTS[n] });
const images = (hue, origin) => [640, 300, 64].map((width) => ({ width, url: `${origin}/fake/cover/${hue}/${width}.svg` }));
// Every tenth song is on the same album, and an album belongs to one artist.
const makeAlbum = (n, origin) => ({
  id: `album${n}`, uri: `spotify:album:album${n}`, name: `${THINGS[n]} ${WORDS[(n * 5) % 12]}`, album_type: n % 3 === 2 ? 'single' : 'album',
  release_date: `${1990 + n}-04-01`, artists: [artist(n % 7)], images: images(n, origin),
});
const albumSongs = (n) => Array.from({ length: n === 0 ? 60 : 12 }, (_, i) => i * 10 + n);

const makeTrack = (i, origin) => ({
  type: 'track',
  uri: `spotify:track:demo${i}`,
  name: `${WORDS[i % 12]} ${THINGS[(i * 7) % 11]}${i % 9 === 4 ? ' (Live at the Old Observatory, Remastered)' : ''}`,
  duration_ms: 95_000 + ((i * 37_411) % 200_000),
  artists: [artist(i % 7), ...(i % 5 === 2 ? [artist((i + 3) % 7)] : [])],
  album: makeAlbum(i % 10, origin),
});

const PLAYLISTS = [
  ['road', 'Road trip', 40], ['focus', 'Deep focus', 230], ['rain', 'Rainy evenings', 18], ['empty', 'Ideas for later', 0],
  ['foreign', 'Someone else’s mix', 60], ['long', 'A playlist with a name that is far too long for a phone', 75],
  ...Array.from({ length: 14 }, (_, i) => [`more${i}`, `Mixtape no. ${i + 1}`, 12 + i]),
];
const LIKED = 1234;

export function fakeSpotify({ likes = LIKED } = {}) {
  const codes = new Map();
  let access = 0;
  let refresh = 'refresh0';
  let phone = null; // { id, name, events }
  const computer = { id: 'computer', name: 'Pebble', type: 'Computer' };
  const player = { device: null, uris: [], context: null, index: 0, queued: 0, playing: false, position: 0, at: 0, shuffle: false, repeat: 'off', volume: { computer: 65 } };
  const faults = { status: 0, count: 0, after: 1, path: '' };
  const requests = {}; // how many of each kind came
  const elsewhere = { count: 0, uri: '' };
  const liked = new Set();
  const gone = new Set(); // no longer liked
  const albums = new Set([0, 3, 5].map((n) => `spotify:album:album${n}`)); // saved ones
  const made = []; // new playlists
  const removed = {}; // songs taken out of playlists
  const added = {}; // songs added to playlists
  const snapshot = (id) => `state${added[id]?.length ?? 0}${removed[id] ? `-${removed[id].size}` : ''}`;
  let readOnly = false; // signed in without permission to change anything

  const trackOf = (uri, origin) => makeTrack(Number(uri.replace(/\D/g, '')), origin);
  const now = () => (player.playing ? player.position + Date.now() - player.at : player.position);
  const move = (position, playing = player.playing) => Object.assign(player, { position, playing, at: Date.now() });

  function sdkState(origin) {
    if (!player.device || player.device !== phone?.id || !player.uris.length) return null;
    const { album, ...track } = trackOf(player.uris[player.index], origin);
    return {
      paused: !player.playing, position: now(), duration: track.duration_ms, shuffle: player.shuffle,
      repeat_mode: ['off', 'context', 'track'].indexOf(player.repeat),
      track_window: { current_track: { ...track, album: { images: album.images.map(({ url, width }) => ({ url, width, height: width })) } } },
    };
  }
  const tell = (origin) => phone?.events?.write(`data: ${JSON.stringify(sdkState(origin))}\n\n`);

  function skip(by) {
    const last = player.uris.length - 1;
    const next = player.index + by;
    player.index = next > last ? 0 : Math.max(next, 0);
    player.queued = by > 0 ? Math.max(player.queued - by, 0) : 0;
    move(0, next <= last || player.repeat !== 'off');
  }

  setInterval(() => {
    if (!player.playing || !player.uris.length) return;
    if (now() < trackOf(player.uris[player.index], '').duration_ms) return;
    if (player.repeat === 'track') move(0);
    else skip(1);
    tell(player.origin);
  }, 250).unref();

  const listUris = (id) => {
    const at = PLAYLISTS.findIndex(([name]) => name === id);
    if (id.startsWith('album')) return albumSongs(Number(id.slice(5))).map((i) => `spotify:track:demo${i}`);
    if (id.startsWith('artist')) return Array.from({ length: 10 }, (_, i) => `spotify:track:demo${Number(id.slice(6)) + i * 7}`);
    return [...Array.from({ length: PLAYLISTS[at]?.[2] ?? 0 }, (_, i) => `spotify:track:demo${at * 31 + i}`), ...(added[id] ?? [])].filter((uri) => !removed[id]?.has(uri));
  };

  /** Answers a request to the Web API with `[status, body]`. */
  function api(method, path, query, body, origin) {
    const page = (items, total, limit) => {
      const offset = Number(query.get('offset') ?? 0);
      if (Number(query.get('limit')) > limit) return [400, { error: { message: 'Invalid limit' } }];
      return [200, { items: items(offset, Math.min(offset + Number(query.get('limit')), total)), total }];
    };
    const range = (from, to, make) => Array.from({ length: Math.max(to - from, 0) }, (_, i) => make(from + i));
    const change = /^me\/library$|^playlists\/(\w+)\/items$/.exec(path);
    if (method !== 'GET' && change) {
      if (readOnly) return [403, { error: { message: 'Insufficient client scope' } }];
      if (change[1] && method === 'DELETE') {
        for (const { uri } of body.items) (removed[change[1]] ??= new Set()).add(uri);
        return [200, { snapshot_id: snapshot(change[1]) }];
      }
      if (change[1]) {
        (added[change[1]] ??= []).push(...body.uris);
        return [201, { snapshot_id: snapshot(change[1]) }];
      }
      for (const uri of query.get('uris').split(',')) {
        if (uri.startsWith('spotify:album:')) albums[method === 'PUT' ? 'add' : 'delete'](uri);
        else if (method === 'PUT') liked.add(uri);
        else { liked.delete(uri); gone.add(uri); }
      }
      return [200];
    }
    if (method === 'POST' && path === 'me/playlists') {
      if (readOnly) return [403, { error: { message: 'Insufficient client scope' } }];
      made.unshift([`made${made.length}`, body.name, body.public]);
      return [201, { id: made[0][0] }];
    }
    if (method === 'GET') {
      if (path === 'me') return [200, { id: 'me' }];
      if (path === 'me/library/contains') return [200, query.get('uris').split(',').map((uri) => liked.has(uri) || albums.has(uri))];
      if (path === 'me/albums') return [200, { items: [...albums].map((uri) => ({ album: makeAlbum(Number(uri.replace(/\D/g, '')), origin) })), next: null }];
      if (path === 'me/player/queue') return [200, { queue: player.uris.slice(player.index + 1, player.index + 21).map((uri) => trackOf(uri, origin)) }];
      const [, kind, which, part] = /^(tracks|albums|artists)\/[a-z]+(\d+)(?:\/([a-z-]+))?$/.exec(path) ?? [];
      const n = Number(which);
      if (kind === 'tracks') return [200, makeTrack(n, origin)];
      if (kind === 'albums') {
        const songs = albumSongs(n);
        const bare = (from, to) => songs.slice(from, to).map((i) => ({ ...makeTrack(i, origin), album: undefined }));
        if (part === 'tracks') return page(bare, songs.length, 50);
        return [200, { ...makeAlbum(n, origin), tracks: { items: bare(0, 50), total: songs.length } }];
      }
      // Like Spotify for personal apps, without an artist's top songs.
      if (part === 'top-tracks') return [403, { error: { message: 'Forbidden' } }];
      if (part === 'albums') {
        const releases = range(0, 10, (i) => makeAlbum(i, origin)).filter((a) => a.artists[0].id === `artist${n}` && a.album_type === query.get('include_groups'));
        return page((from, to) => releases.slice(from, to), releases.length, 10);
      }
      if (kind === 'artists') return [200, { ...artist(n), images: images(n, origin) }];
      if (path === 'me/playlists') {
        const items = [...made, ...PLAYLISTS].map(([id, name], i) => ({
          id, name, uri: `spotify:playlist:${id}`, owner: { id: id === 'foreign' ? 'you' : 'me' }, images: id === 'empty' ? null : [{ url: `${origin}/fake/cover/${(i + 3) % 10}/300.svg`, width: null }],
        }));
        return [200, { items, next: null }];
      }
      if (path === 'me/tracks') {
        // The latest come first.
        const songs = [...[...liked].reverse().map((uri) => trackOf(uri, origin)), ...range(0, likes, (i) => makeTrack(i, origin)).filter((t) => !gone.has(t.uri) && !liked.has(t.uri))];
        return page((from, to) => songs.slice(from, to).map((track) => ({ track })), songs.length, 50);
      }
      const about = /^playlists\/(\w+)$/.exec(path)?.[1];
      if (about) return [200, { snapshot_id: snapshot(about) }];
      const id = /^playlists\/(\w+)\/items$/.exec(path)?.[1];
      if (id === 'foreign') return [403, { error: { message: 'Forbidden' } }];
      if (id) {
        const uris = listUris(id);
        // Every eighth entry is a file that Pebble cannot show.
        return page((from, to) => range(from, to, (i) => ({ item: i % 8 === 7 ? { uri: 'spotify:local:x' } : trackOf(uris[i], origin) })), uris.length, 50);
      }
      if (path === 'search') {
        const words = query.get('q').toLowerCase();
        const by = /^artist:"(.*)"$/.exec(words)?.[1];
        const found = range(0, 300, (i) => makeTrack(i, origin)).filter((t) => (by ? t.artists[0].name.toLowerCase() === by : t.name.toLowerCase().includes(words)));
        const matches = (thing) => thing.name.toLowerCase().includes(words);
        const others = query.get('type') !== 'track' && {
          artists: { items: ARTISTS.map((_, i) => ({ ...artist(i), images: images(i, origin) })).filter(matches) },
          albums: { items: range(0, 10, (i) => makeAlbum(i, origin)).filter(matches) },
        };
        const [status, reply] = page((from, to) => found.slice(from, to), found.length, PAGE_LIMIT.search);
        return [status, status === 200 ? { tracks: reply, ...others } : reply];
      }
      const devices = [computer, ...(phone ? [{ id: phone.id, name: phone.name, type: 'Computer' }] : [])].map((d) => ({
        ...d, is_active: d.id === player.device, is_restricted: false, volume_percent: player.volume[d.id] ?? 100, supports_volume: true,
      }));
      if (path === 'me/player/devices') return [200, { devices }];
      if (path === 'me/player') {
        if (!player.uris.length) return [204];
        return [200, {
          device: devices.find((d) => d.id === player.device), item: trackOf(player.uris[player.index], origin), is_playing: player.playing,
          progress_ms: now(), shuffle_state: player.shuffle, repeat_state: player.repeat,
        }];
      }
      return [404];
    }
    const device = body?.device_ids?.[0] ?? query.get('device_id') ?? player.device;
    if (device !== computer.id && device !== phone?.id) return [404, { error: { message: 'Device not found' } }];
    switch (`${method} ${path}`) {
      case 'PUT me/player':
        if (!player.uris.length && body.play) return [403, { error: { message: 'Nothing to play' } }];
        move(now(), body.play);
        break;
      case 'PUT me/player/play':
        if (body?.context_uri) {
          Object.assign(player, { uris: listUris(body.context_uri.split(':')[2]), context: body.context_uri, index: body.offset?.position ?? 0, queued: 0 });
          move(0, true);
        } else if (body?.uris) {
          if (body.uris.length > 100) return [400, { error: { message: 'Too many songs' } }];
          Object.assign(player, { uris: body.uris, context: null, index: 0, queued: 0 });
          move(0, true);
        } else move(now(), true);
        break;
      case 'PUT me/player/pause': move(now(), false); break;
      case 'POST me/player/next': skip(1); break;
      case 'POST me/player/queue':
        player.queued++;
        player.uris.splice(player.index + player.queued, 0, query.get('uri'));
        break;
      case 'POST me/player/previous': skip(-1); break;
      case 'PUT me/player/seek': move(Number(query.get('position_ms'))); break;
      case 'PUT me/player/shuffle': player.shuffle = query.get('state') === 'true'; break;
      case 'PUT me/player/repeat': player.repeat = query.get('state'); break;
      case 'PUT me/player/volume': player.volume[device] = Number(query.get('volume_percent')); break;
      default: return [404];
    }
    const old = player.device;
    player.device = device;
    player.origin = origin;
    if (old === phone?.id || device === phone?.id) tell(origin);
    return [204];
  }

  return async function handle(request, response, url) {
    const { origin, pathname, searchParams } = url;
    const send = (status, body, type = 'application/json') => {
      response.writeHead(status, { 'Content-Type': type, 'Cache-Control': 'no-store' });
      response.end(body === undefined || status === 204 ? '' : typeof body === 'string' ? body : JSON.stringify(body));
      return true;
    };
    const read = async () => {
      let text = '';
      for await (const chunk of request) text += chunk;
      return text;
    };
    if (pathname === '/js/config.js') {
      return send(200, ['API', 'ACCOUNTS', 'PLAYBACK_SDK', 'PICTURES'].map((name, i) =>
        `export const ${name} = ${JSON.stringify(origin + ['/fake/v1/', '/fake/accounts/', '/fake/sdk.js', '/'][i])};`).join('\n'), 'text/javascript');
    }
    if (!pathname.startsWith('/fake/')) return false;
    const path = pathname.slice(6);

    if (path === 'accounts/authorize') {
      const code = `code${codes.size}`;
      codes.set(code, { challenge: searchParams.get('code_challenge'), redirect: searchParams.get('redirect_uri') });
      const back = new URL(searchParams.get('redirect_uri'));
      back.search = new URLSearchParams({ code, state: searchParams.get('state') });
      response.writeHead(302, { Location: back.href }).end();
      return true;
    }
    if (path === 'accounts/api/token') {
      const form = new URLSearchParams(await read());
      if (form.get('grant_type') === 'authorization_code') {
        const asked = codes.get(form.get('code'));
        const proof = createHash('sha256').update(form.get('code_verifier') ?? '').digest('base64url');
        if (asked?.challenge !== proof || asked.redirect !== form.get('redirect_uri')) return send(400, { error_description: 'Invalid code' });
        codes.delete(form.get('code'));
      } else if (form.get('refresh_token') !== refresh) {
        return send(400, { error_description: 'Refresh token revoked' });
      }
      // Like Spotify, every refresh token works once.
      access++;
      refresh = `refresh${access}`;
      return send(200, { access_token: `access${access}`, refresh_token: refresh, expires_in: 3600 });
    }
    if (path === 'sdk.js') return send(200, `(${fakeSdk})(); window.onSpotifyWebPlaybackSDKReady?.();`, 'text/javascript');
    if (path === 'events') {
      response.writeHead(200, { 'Content-Type': 'text/event-stream', 'Cache-Control': 'no-store' });
      const id = `phone${Date.now()}`;
      phone = { id, name: searchParams.get('name'), events: response };
      request.on('close', () => {
        if (phone?.id !== id) return;
        if (player.device === id) move(now(), false);
        phone = null;
      });
      response.write(`event: ready\ndata: ${id}\n\n`);
      return true;
    }
    // For tests: the next answers fail with this status, or only those to paths
    // that start like this; look at the player; or count the requests. With
    // after=none a limit does not say how long it takes, as in browsers.
    if (path === 'fail') {
      return send(200, Object.assign(faults, {
        status: Number(searchParams.get('status')), count: Number(searchParams.get('count') ?? 1),
        after: searchParams.get('after') ?? 1, path: searchParams.get('path') ?? '',
      }));
    }
    if (path === 'requests') return send(200, requests);
    // Likes a song after so many more requests, as if on another device.
    if (path === 'like-after') return send(200, Object.assign(elsewhere, { count: Number(searchParams.get('count')), uri: searchParams.get('uri') }));
    if (path === 'revoke') return send(200, { refresh: (refresh = 'revoked'), access: ++access });
    if (path === 'readonly') return send(200, { readOnly: (readOnly = searchParams.get('on') === '1') });
    if (path === 'look') return send(200, { ...player, now: now(), phone: phone?.id });
    const [, cover, size] = /^cover\/(\d+)\/(\d+)\.svg$/.exec(path) ?? [];
    if (cover) return send(200, drawCover(HUES[cover], size), 'image/svg+xml');
    if (path.startsWith('v1/')) {
      const text = await read();
      const kind = `${request.method} ${path.slice(3)}`;
      requests[kind] = (requests[kind] ?? 0) + 1;
      if (elsewhere.count > 0 && --elsewhere.count === 0) liked.add(elsewhere.uri);
      if (faults.count > 0 && path.slice(3).startsWith(faults.path)) {
        faults.count--;
        if (faults.after !== 'none') response.setHeader('Retry-After', faults.after);
        return send(faults.status, { error: { message: 'Made to fail' } });
      }
      if (request.headers.authorization !== `Bearer access${access}`) return send(401);
      return send(...api(request.method, path.slice(3), searchParams, text ? JSON.parse(text) : null, origin));
    }
    return send(404);
  };
}

const drawCover = (hue, size) => `<svg xmlns="http://www.w3.org/2000/svg" width="${size}" height="${size}" viewBox="0 0 100 100">
<rect width="100" height="100" fill="hsl(${hue} 60% 30%)"/><circle cx="70" cy="30" r="38" fill="hsl(${hue + 40} 80% 60%)"/>
<circle cx="28" cy="74" r="30" fill="hsl(${hue - 30} 70% 45%)"/><path d="M0 100 L60 40 L100 100Z" fill="hsl(${hue + 15} 65% 20%)"/></svg>`;

/** Runs in the browser in place of Spotify's Web Playback SDK. */
function fakeSdk() {
  window.Spotify = {
    Player: class {
      #name;
      #volume;
      #token;
      #events;
      #listeners = {};
      constructor({ name, volume, getOAuthToken }) {
        this.#name = name;
        this.#volume = volume;
        this.#token = getOAuthToken;
      }
      #emit(event, value) { for (const heard of this.#listeners[event] ?? []) heard(value); }
      async #command(method, path) {
        const token = await new Promise((give) => this.#token(give));
        await fetch(`/fake/v1/me/player/${path}`, { method, headers: { Authorization: `Bearer ${token}` } });
      }
      addListener(event, heard) { (this.#listeners[event] ??= []).push(heard); return true; }
      async connect() {
        await new Promise((give) => this.#token(give));
        this.#events = new EventSource(`/fake/events?name=${encodeURIComponent(this.#name)}`);
        this.#events.addEventListener('ready', ({ data }) => this.#emit('ready', { device_id: data }));
        this.#events.onmessage = ({ data }) => this.#emit('player_state_changed', JSON.parse(data));
        return true;
      }
      disconnect() { this.#events?.close(); }
      async activateElement() {}
      async getVolume() { return this.#volume; }
      async setVolume(volume) { this.#volume = volume; }
      pause() { return this.#command('PUT', 'pause'); }
      resume() { return this.#command('PUT', 'play'); }
      nextTrack() { return this.#command('POST', 'next'); }
      previousTrack() { return this.#command('POST', 'previous'); }
      seek(ms) { return this.#command('PUT', `seek?position_ms=${Math.round(ms)}`); }
    },
  };
}
