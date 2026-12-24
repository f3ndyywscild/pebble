// The window: connects the lists, the player and the sign-in to the page.

import { Api, pickImage } from './api.js';
import { Session, authorizeUrl, randomText, readRedirect } from './auth.js';
import { Backdrop } from './glass.js';
import { icon, setIcon } from './icons.js';
import { List } from './list.js';
import { platform } from './platform.js';
import { Player, positionNow } from './player.js';
import { Store } from './store.js';
import { NotFound, Problem, SignedOut, clock, mix, songLink, validClientId } from './util.js';

/** How many songs are handed over when there is no playlist to play from. */
const MAX_LOOSE_SONGS = 100;
const SEARCH_DELAY = 350;
const MESSAGE_TIME = 6000;
const LIKED = { kind: 'liked', title: 'Liked songs', uri: '' };
const DEVICE_ICONS = { Here: 'phone', Smartphone: 'phone', Tablet: 'phone', Computer: 'computer', TV: 'tv' };

const $ = (id) => document.getElementById(id);
const root = document.documentElement;
const wide = matchMedia('(min-width: 760px)');

const session = new Session(platform);
const store = new Store();
const api = new Api(session, platform, store);
const player = new Player({ api, session, platform, changed: showState, report });
const backdrop = new Backdrop($('backdrop').children);

// ---------------------------------------------------------------- messages

let messageTimer;

function say(text) {
  if (!$('setup').hidden) {
    $('setup-message').textContent = text;
    return;
  }
  clearTimeout(messageTimer);
  $('message').textContent = text;
  $('message').hidden = !text;
  if (text) messageTimer = setTimeout(() => say(''), MESSAGE_TIME);
}

function report(error) {
  console.error(error);
  if (error instanceof SignedOut) showSetup();
  say(error.message);
}

/** For handlers: runs the work and shows what goes wrong. */
const attempt = (work) => (...values) => Promise.resolve().then(() => work(...values)).catch(report);

// ------------------------------------------------------------------- views

/** What lies on top of the library, in order: 'list', 'sheet', 'devices'. */
const views = [];
const covering = { sheet: $('sheet'), devices: $('devices') };

function openView(name) {
  if (views.includes(name)) return;
  views.push(name);
  history.pushState({ depth: views.length }, '');
  showViews();
  if (name === 'sheet') {
    $('sheet').classList.add('away');
    paintSheet();
    $('sheet').getBoundingClientRect(); // Start below the screen, then slide in.
    $('sheet').classList.remove('away');
  }
  covering[name]?.querySelector('button').focus({ preventScroll: true });
}

function closeView(name) {
  if (views.at(-1) === name) history.back();
}

function showViews() {
  $('app').dataset.screen = views.includes('list') ? 'list' : 'library';
  for (const [name, element] of Object.entries(covering)) element.hidden = !views.includes(name);
  // Only the view on top can be reached with the keyboard or a screen reader.
  $('app').inert = views.includes('sheet') || views.includes('devices');
  $('sheet').inert = views.includes('devices');
  paint(false);
}

addEventListener('popstate', (event) => {
  const depth = event.state?.depth ?? 0;
  while (views.length > depth) {
    const name = views.pop();
    if (name === 'list' && list.kind === 'search') endSearch();
    if (name === 'sheet') $('open-sheet').focus({ preventScroll: true });
  }
  showViews();
});

platform.on('back', () => (views.length ? history.back() : platform.leave()));

// --------------------------------------------------------------- background

let theme = 'dark';

/** Waits for the layout, because the glass is painted where the panes are. */
function paint(blend) {
  cancelAnimationFrame(paint.waiting);
  paint.blend ||= blend;
  paint.waiting = requestAnimationFrame(() => {
    // The library's pane belongs to a screen that may be closed.
    const library = wide.matches || $('app').dataset.screen === 'library';
    const panes = $('app').hidden ? [] : [...(library ? [$('library')] : []), $('bar')].map((pane) => {
      const { x, y, width, height } = pane.getBoundingClientRect();
      return { x, y, width, height, radius: 22 };
    });
    backdrop.paint(theme, panes, paint.blend);
    paint.blend = false;
    if (views.includes('sheet')) paintSheet();
  });
}

/** The full player lies on the plain background. */
const paintSheet = () => backdrop.paintPlain($('sheet').querySelector('canvas'), theme);

function setTheme(name) {
  theme = name;
  root.dataset.theme = name;
  const light = name === 'light';
  setIcon($('theme'), light ? 'moon' : 'sun');
  $('theme').ariaLabel = light ? 'Dark theme' : 'Light theme';
  document.querySelector('meta[name="theme-color"]').content = light ? '#dcdae2' : '#1f1d26';
  platform.bars(light);
  paint(true);
}

$('theme').onclick = () => {
  setTheme(theme === 'light' ? 'dark' : 'light');
  platform.save('theme', theme);
};

// ------------------------------------------------------------------- lists

function setCover(cover, images, size, fallback) {
  const url = pickImage(images, size * devicePixelRatio);
  setIcon(cover, fallback);
  let image = cover.querySelector('img');
  if (!url) return image?.remove();
  if (image?.src === url) return;
  // A new element, so the picture of another song never stays while loading.
  image?.remove();
  image = Object.assign(document.createElement('img'), { alt: '', decoding: 'async', draggable: false, src: url });
  image.onerror = () => image.remove();
  cover.insertBefore(image, cover.querySelector('.badge'));
}

function makeRow() {
  const row = Object.assign(document.createElement('div'), { className: 'row', tabIndex: 0 });
  row.role = 'listitem';
  row.innerHTML = '<span class="cover"><span class="badge"></span></span><span class="words"><b></b><small></small></span><time></time>';
  row.querySelector('.badge').append(icon('volume'));
  return row;
}

/** Rows are not buttons, so that screen readers count them as a list. */
document.addEventListener('keydown', (event) => {
  if (event.key === 'Enter' && event.target.matches?.('.list .row')) event.target.click();
});

const playlists = new List($('playlists'), {
  make: makeRow,
  fill(row, playlist) {
    row.querySelector('b').textContent = playlist.name;
    const active = list.kind === 'playlist' && list.uri === playlist.uri;
    row.classList.toggle('active', active);
    row.setAttribute('aria-current', active);
    setCover(row.querySelector('.cover'), playlist.images, 46, 'note');
  },
  choose: (playlist) => openList({ kind: 'playlist', title: playlist.name, ...playlist }),
});

const songs = new List($('songs'), {
  make: makeRow,
  fill(row, song) {
    row.querySelector('b').textContent = song.title;
    row.querySelector('small').textContent = song.artist;
    row.querySelector('time').textContent = clock(song.duration);
    const active = song.uri === player.state.uri;
    row.classList.toggle('active', active);
    row.setAttribute('aria-current', active);
    setCover(row.querySelector('.cover'), song.images, 46, 'note');
  },
  choose: attempt((song, index) => {
    const uris = songs.items.slice(index, index + MAX_LOOSE_SONGS).map((s) => s.uri);
    return player.play(list.uri ? { context: list.uri, position: song.position } : { uris });
  }),
});

/** What the song list shows, and the list to go back to when a search ends. */
let list = { ...LIKED };
let lastList = null;
let loading = false;
let latestList = 0;

/** `final` problems are not worth trying again. */
function showHead(problem = '', final = false) {
  const count = songs.items.length;
  $('head').classList.toggle('search', list.kind === 'search');
  $('list-title').textContent = list.title;
  const amount = count === 1 ? '1 song' : `${count} songs`;
  // Without songs there is room for the whole problem below.
  $('list-details').textContent = problem ? (count ? problem : '') : !loading ? amount : count ? `${amount}, loading...` : 'Loading...';
  $('list-details').classList.toggle('warning', Boolean(problem));
  setCover($('list-cover'), list.images, 116, list.kind === 'liked' ? 'heart' : 'note');
  // Spotify only lists the songs of the user's own playlists, but plays all.
  $('play-all').disabled = $('shuffle-all').disabled = !count && !(list.uri && problem);
  $('songs-nothing').hidden = $('songs').hidden = false;
  $(count || loading ? 'songs-nothing' : 'songs').hidden = true;
  const words = list.kind === 'search' ? 'Nothing found. Try other words.' : 'No songs here yet.';
  $('songs-nothing').firstElementChild.textContent = problem || words;
  $('songs-nothing').lastElementChild.hidden = !problem || final;
}

/** Loads songs into the list, unless another list is opened in the meantime. */
async function load(next, request) {
  const number = ++latestList;
  const current = () => number === latestList;
  // Search results stay until the new ones arrive, so typing does not flicker.
  let outdated = next.kind === 'search' && list.kind === 'search';
  list = next;
  loading = true;
  if (!outdated) songs.replace([]);
  playlists.update();
  $('liked').classList.toggle('active', list.kind === 'liked');
  showHead();
  let problem = '';
  let final = false;
  try {
    await request((tracks, anew) => {
      if (!current()) return false;
      if (outdated || anew) songs.replace(tracks, anew);
      else songs.add(tracks);
      outdated = false;
      showHead();
      return true;
    });
  } catch (error) {
    if (!current()) return;
    if (error instanceof SignedOut) return report(error);
    final = next.kind === 'playlist' && (error.status === 403 || error instanceof NotFound);
    problem = final
      ? 'Spotify only lists the songs of your own playlists. You can still play this one.'
      : error.message;
  }
  if (!current()) return;
  // The request ended before any song came: drop the previous list.
  if (outdated) songs.replace([]);
  loading = false;
  showHead(problem, final);
}

function openList(next, show = true) {
  lastList = next;
  clearSearch();
  if (show) openView('list');
  load(next, (onPage) => api.tracks(next.id, onPage));
}

$('liked').onclick = () => openList(LIKED);
$('songs-nothing').lastElementChild.onclick = () => (list.kind === 'search' ? search(true) : openList(list));

const playAll = (shuffle) => attempt(() => {
  // Already mixed, so without a playlist Spotify's own shuffle is not needed.
  const order = shuffle ? mix([...songs.items]) : songs.items;
  return list.uri
    ? player.play({ context: list.uri, position: order[0]?.position }, shuffle)
    : player.play({ uris: order.slice(0, MAX_LOOSE_SONGS).map((s) => s.uri) });
});
$('play-all').onclick = playAll(false);
$('shuffle-all').onclick = playAll(true);

let latestPlaylists = 0;

async function loadPlaylists() {
  const number = ++latestPlaylists;
  $('playlists-nothing').hidden = true;
  $('playlists').hidden = false;
  let shown = false;
  try {
    await api.playlists((found) => {
      if (number !== latestPlaylists) return;
      playlists.replace(found, shown);
      shown = true;
    });
  } catch (error) {
    if (number !== latestPlaylists) return;
    if (error instanceof SignedOut || shown) return report(error);
    $('playlists-nothing').hidden = false;
    $('playlists').hidden = true;
    $('playlists-nothing').firstElementChild.textContent = error.message;
  }
}
$('playlists-nothing').lastElementChild.onclick = loadPlaylists;

// ------------------------------------------------------------------ search

let searchTimer;
/** The search opened the song list itself, so ending it closes the list. */
let searchOpened = false;

function search(thorough) {
  const text = $('search').value.trim();
  if (!text) return;
  if (list.kind !== 'search') searchOpened = !views.includes('list');
  openView('list');
  load({ kind: 'search', title: `Results for "${text}"`, uri: '' }, (onPage) => api.search(text, thorough, onPage));
}

function clearSearch() {
  clearTimeout(searchTimer);
  $('search').value = '';
  $('clear').hidden = true;
}

/** Brings back the list from before the search. */
function endSearch() {
  clearSearch();
  if (views.includes('list') || wide.matches) return openList(lastList ?? LIKED, views.includes('list'));
  latestList++; // Nothing on the way may still arrive.
  loading = false;
  list = { ...LIKED };
}

$('search').oninput = () => {
  const text = $('search').value;
  $('clear').hidden = !text;
  clearTimeout(searchTimer);
  if (text.trim().length >= 2) {
    searchTimer = setTimeout(() => search(false), SEARCH_DELAY);
  } else if (!text && list.kind === 'search') {
    if (searchOpened && !wide.matches) closeView('list');
    else endSearch();
  }
};
$('search').onkeydown = (event) => {
  if (event.key !== 'Enter' || event.isComposing) return;
  clearTimeout(searchTimer);
  search(true);
  $('search').blur();
};
$('clear').onclick = () => {
  $('search').value = '';
  $('search').oninput();
  $('search').focus();
};
$('back').onclick = () => closeView('list');

// ------------------------------------------------------------------ player

let coverUrl = null;

function showState(state) {
  const playing = state.playing;
  for (const element of document.querySelectorAll('[data-title]')) element.textContent = state.title || 'Nothing playing';
  const elsewhere = state.active && !state.here;
  const artist = state.title ? state.artist : 'Pick a song to start';
  for (const element of document.querySelectorAll('[data-artist]')) element.textContent = artist;
  if (elsewhere) $('bar').querySelector('[data-artist]').textContent = `${state.artist} \u00b7 on ${state.deviceName}`;
  for (const button of document.querySelectorAll('[data-do="toggle"]')) {
    setIcon(button, playing ? 'pause' : 'play');
    button.ariaLabel = playing ? 'Pause' : 'Play';
  }
  for (const button of document.querySelectorAll('[data-do="next"], [data-do="previous"], #shuffle, #repeat')) button.disabled = !state.active;
  $('open-song').disabled = !songLink(state.uri);
  $('seek').disabled = !state.duration;

  $('shuffle').ariaPressed = String(state.shuffle);
  $('repeat').ariaPressed = String(state.repeat !== 'off');
  setIcon($('repeat'), state.repeat === 'track' ? 'repeatOne' : 'repeat');
  $('repeat').ariaLabel = { off: 'Repeat', context: 'Repeat all', track: 'Repeat this song' }[state.repeat];

  $('mute').disabled = $('volume').disabled = !state.active || !state.canSetVolume;
  if (!$('volume').matches(':active')) setRange($('volume'), state.volume * 100);
  showVolume(state.volume);

  $('device-name').textContent = elsewhere ? state.deviceName : player.trouble ? 'Pick a device' : 'This phone';
  setIcon($('open-devices'), elsewhere ? 'speaker' : 'phone');

  const [small, large] = document.querySelectorAll('[data-cover]');
  setCover(small, state.images, 52, 'note');
  setCover(large, state.images, 360, 'note');
  followCover(pickImage(state.images, 200));
  showPosition();
  if (songs.items.length && showState.uri !== state.uri) songs.update();
  showState.uri = state.uri;
  document.title = playing && state.title ? `${state.title} - Pebble` : 'Pebble';
  platform.now({
    here: state.here, playing, title: state.title, artist: state.artist, cover: pickImage(state.images, 300),
    duration: Math.round(state.duration), position: Math.round(positionNow(state)),
  });
}

/** The background is made from the cover of the current song. */
async function followCover(url) {
  if (url === coverUrl) return;
  coverUrl = url;
  await backdrop.setCover(url).catch(() => backdrop.setCover(''));
  if (url === coverUrl) paint(true);
}

function setRange(input, value) {
  input.value = value;
  input.style.setProperty('--fill', `${(100 * input.value) / input.max}%`);
}

function showVolume(volume) {
  setIcon($('mute'), volume <= 0 ? 'muted' : volume < 0.5 ? 'volumeLow' : 'volume');
  $('mute').ariaLabel = volume <= 0 ? 'Unmute' : 'Mute';
}

let seeking = false;

function showPosition() {
  const { state } = player;
  const position = positionNow(state);
  $('line').style.setProperty('--share', state.duration ? position / state.duration : 0);
  $('total').textContent = clock(state.duration);
  if (seeking) return;
  $('elapsed').textContent = clock(position);
  $('seek').ariaValueText = `${clock(position)} of ${clock(state.duration)}`;
  setRange($('seek'), state.duration ? (1000 * position) / state.duration : 0);
}
setInterval(() => { if (player.state.playing && platform.visible) showPosition(); }, 500);

for (const button of document.querySelectorAll('[data-do]')) button.onclick = attempt(() => player[button.dataset.do]());
$('shuffle').onclick = attempt(() => player.toggleShuffle());
$('repeat').onclick = attempt(() => player.cycleRepeat());
$('seek').oninput = () => {
  seeking = true;
  setRange($('seek'), $('seek').value);
  $('elapsed').textContent = clock((player.state.duration * $('seek').value) / 1000);
};
$('seek').onchange = attempt(() => {
  seeking = false;
  return player.seek((player.state.duration * $('seek').value) / 1000);
});
$('volume').oninput = () => {
  setRange($('volume'), $('volume').value);
  showVolume($('volume').value / 100);
};
$('volume').onchange = attempt(() => player.setVolume($('volume').value / 100));
let beforeMute = 0.5;
$('mute').onclick = attempt(() => {
  const { volume } = player.state;
  if (volume > 0) beforeMute = volume;
  return player.setVolume(volume > 0 ? 0 : beforeMute);
});
$('open-song').onclick = () => {
  const link = songLink(player.state.uri);
  if (link) platform.browse(link);
};

// Outside Pebble: the media notification of the Android app.
platform.on('do', attempt(({ what, ms }) => (what === 'seek' ? player.seek(ms) : player[what]())));

document.addEventListener('keydown', (event) => {
  if ($('app').hidden || event.target.closest('input, button, .row')) return;
  if (event.key === ' ') player.toggle().catch(report);
  else if (event.key === 'ArrowRight' && event.ctrlKey) player.next().catch(report);
  else if (event.key === 'ArrowLeft' && event.ctrlKey) player.previous().catch(report);
  else return;
  event.preventDefault();
});

// ------------------------------------------------- the full player, devices

$('open-sheet').onclick = () => openView('sheet');
$('close-sheet').onclick = () => closeView('sheet');

/** Pulling the full player down closes it. */
{
  const sheet = $('sheet');
  let from = null;
  sheet.addEventListener('pointerdown', (event) => {
    if (!event.target.closest('button, input')) from = { y: event.clientY, time: event.timeStamp, id: event.pointerId };
  });
  sheet.addEventListener('pointermove', (event) => {
    if (event.pointerId !== from?.id) return;
    sheet.classList.add('dragged');
    sheet.style.transform = `translateY(${Math.max(event.clientY - from.y, 0)}px)`;
  });
  const end = (event) => {
    if (event.pointerId !== from?.id) return;
    const distance = event.clientY - from.y;
    const speed = distance / Math.max(event.timeStamp - from.time, 1);
    from = null;
    sheet.classList.remove('dragged');
    sheet.style.transform = '';
    if (event.type === 'pointerup' && (distance > 140 || (distance > 40 && speed > 0.5))) closeView('sheet');
  };
  sheet.addEventListener('pointerup', end);
  sheet.addEventListener('pointercancel', end);
}

$('open-devices').onclick = attempt(async () => {
  $('device-list').replaceChildren();
  $('sign-out').classList.remove('primary');
  $('sign-out').textContent = 'Sign out';
  say(''); // It would cover the list, which gives the reason too.
  openView('devices');
  const show = (devices) => $('device-list').replaceChildren(...devices.map((device) => {
    const row = Object.assign(document.createElement('button'), { className: 'row', disabled: Boolean(device.trouble) });
    const words = Object.assign(document.createElement('span'), { className: 'words' });
    words.append(Object.assign(document.createElement('b'), { textContent: device.name }));
    if (device.trouble) words.append(Object.assign(document.createElement('small'), { textContent: device.trouble }));
    row.append(icon(DEVICE_ICONS[device.type] ?? 'speaker'), words);
    if (device.active) row.append(icon('check'));
    row.ariaPressed = String(device.active);
    row.onclick = attempt(async () => {
      closeView('devices');
      await player.choose(device);
    });
    return row;
  }));
  show(await player.devices());
});
$('close-devices').onclick = () => closeView('devices');
$('devices').onclick = (event) => { if (event.target === $('devices')) closeView('devices'); };
$('open-spotify').onclick = () => platform.browse('https://open.spotify.com/');

/** The first tap only asks. */
$('sign-out').onclick = () => {
  const button = $('sign-out');
  if (!button.classList.toggle('primary')) return signOut();
  button.textContent = 'Really sign out?';
};

// ----------------------------------------------------------------- sign-in

let latestSignIn = 0;

function showSetup() {
  if (views.length) history.go(-views.length);
  $('app').hidden = true;
  $('setup').hidden = false;
  $('client-id').value ||= session.clientId;
  $('redirect').textContent = platform.redirectHint;
}

function signOut() {
  // Nothing on the way may still arrive.
  latestList++;
  latestPlaylists++;
  loading = false;
  list = { ...LIKED };
  lastList = null;
  session.signOut();
  const forgotten = api.forget();
  player.stop();
  playlists.replace([]);
  songs.replace([]);
  clearSearch();
  showSetup();
  say('');
  forgotten.catch(report);
}

function showApp() {
  $('setup').hidden = true;
  $('app').hidden = false;
  say('');
  showViews();
  showHead();
  loadPlaylists();
  // Not seen on a narrow screen until it is opened.
  if (wide.matches) openList(LIKED, false);
  player.start();
}

$('sign-in').onsubmit = async (event) => {
  event.preventDefault();
  const clientId = $('client-id').value.trim();
  if (!validClientId(clientId)) return say('That is not a Client ID. It has 32 letters and digits.');
  const number = ++latestSignIn;
  const current = () => number === latestSignIn;
  $('sign-in-button').textContent = 'Open the browser again';
  say('Finish signing in in your browser.');
  try {
    const [state, verifier] = [randomText(), randomText()];
    const redirect = await platform.redirect(state);
    const url = await authorizeUrl({ clientId, redirect, state, verifier });
    if (!current()) return;
    const query = await platform.authorize(url, { clientId, redirect, state, verifier });
    if (current()) await finishSignIn({ clientId, redirect, state, verifier }, query);
  } catch (error) {
    if (current()) report(error);
  }
  if (current()) $('sign-in-button').textContent = 'Sign in with Spotify';
};
$('dashboard').onclick = () => platform.browse('https://developer.spotify.com/dashboard');

async function finishSignIn({ clientId, redirect, state, verifier }, query) {
  const code = readRedirect(query, state);
  await session.finishSignIn({ clientId, code, redirect, verifier });
  await api.welcome();
  showApp();
}

// ------------------------------------------------------------------- start

for (const element of document.querySelectorAll('[data-icon]')) setIcon(element, element.dataset.icon);
history.replaceState({ depth: 0 }, '');

platform.on('insets', (insets) => {
  for (const side of ['top', 'bottom', 'left', 'right']) root.style.setProperty(`--${side}`, `${insets[side]}px`);
  paint(false);
});
addEventListener('resize', () => paint(false));
wide.addEventListener('change', () => {
  if (wide.matches && !$('app').hidden && !songs.items.length && !loading) openList(lastList ?? LIKED, false);
  paint(false);
});

/** Not at the top level: the Android app first waits for the page to finish loading. */
async function start() {
  await platform.start();
  setTheme(platform.load('theme') === 'light' ? 'light' : 'dark');
  showState(player.state);
  const returned = platform.returned();
  if (session.signedIn) {
    showApp();
  } else {
    showSetup();
  }
  if (returned) {
    if (returned.attempt) await finishSignIn(returned.attempt, returned.query).catch(report);
    else report(new Problem('That sign-in was not started here. Try again.'));
  }

  if (!platform.inApp && 'serviceWorker' in navigator && location.protocol === 'https:') {
    navigator.serviceWorker.register('sw.js').catch(() => {});
  }
  await store.clean();
}
start().catch(report);
