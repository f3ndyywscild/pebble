// Plays music. The phone itself is the player, through Spotify's Web Playback
// SDK; it takes the place Soloist has in the Windows version. When something
// already plays on another device, Pebble controls that one instead.

import { PLAYBACK_SDK } from './config.js';
import { NotFound, Problem, SignedOut, clamp, sleep } from './util.js';
import { parseImages } from './api.js';

/** Not "Pebble": the Windows version finds its own player by that name. */
export const DEVICE_NAME = 'Pebble Phone';
const START_LIMIT = 12_000;
/** Spotify limits how much Pebble may ask in a day, so not more often than this. */
const POLL_PLAYING = 5_000;
const POLL_IDLE = 20_000;
/** Spotify needs a moment before it reports the effect of a command. */
const SETTLE = 700;
const REPEATS = ['off', 'context', 'track'];

export const emptyState = () => ({
  /** Something is loaded on some device. */
  active: false,
  /** It plays on this phone. */
  here: false,
  device: null,
  deviceName: '',
  uri: '',
  title: '',
  artist: '',
  images: [],
  playing: false,
  duration: 0,
  position: 0,
  /** When `position` was correct. */
  positionAt: 0,
  volume: 1,
  canSetVolume: true,
  shuffle: false,
  repeat: 'off',
});

export function positionNow(state, now = Date.now()) {
  const position = state.position + (state.playing ? Math.max(now - state.positionAt, 0) : 0);
  return state.duration > 0 ? Math.min(position, state.duration) : position;
}

const names = (artists) => (artists ?? []).map((a) => a?.name).filter(Boolean).join(', ');

/** Reads what the Web API says about another device. */
export function fromWebApi(reply, now = Date.now()) {
  if (!reply?.device || !reply.item) return emptyState();
  return {
    ...emptyState(),
    active: true,
    device: reply.device.id,
    deviceName: reply.device.name ?? '',
    uri: reply.item.uri ?? '',
    title: reply.item.name ?? '',
    artist: names(reply.item.artists) || (reply.item.show?.name ?? ''),
    images: parseImages(reply.item.album?.images ?? reply.item.images),
    playing: Boolean(reply.is_playing),
    duration: reply.item.duration_ms ?? 0,
    position: reply.progress_ms ?? 0,
    positionAt: now,
    volume: (reply.device.volume_percent ?? 100) / 100,
    canSetVolume: reply.device.supports_volume !== false && reply.device.volume_percent != null,
    shuffle: Boolean(reply.shuffle_state),
    repeat: REPEATS.includes(reply.repeat_state) ? reply.repeat_state : 'off',
  };
}

/** Reads what the player on this phone says about itself. */
export function fromSdk(sdk, device, volume, now = Date.now()) {
  const track = sdk.track_window.current_track;
  return {
    ...emptyState(),
    active: true,
    here: true,
    device,
    deviceName: DEVICE_NAME,
    // Spotify may swap a song for an equal one; the list knows the first.
    uri: track?.linked_from?.uri ?? track?.uri ?? '',
    title: track?.name ?? '',
    artist: names(track?.artists),
    images: parseImages(track?.album?.images),
    playing: !sdk.paused,
    duration: sdk.duration ?? track?.duration_ms ?? 0,
    position: sdk.position ?? 0,
    positionAt: now,
    volume,
    shuffle: Boolean(sdk.shuffle),
    repeat: REPEATS[sdk.repeat_mode] ?? 'off',
  };
}

export class Player {
  state = emptyState();
  /** Why this phone cannot play by itself; empty while it can. */
  trouble = '';
  #api;
  #session;
  #platform;
  #report;
  #changed;
  #sdk = null;
  /** This phone's device ID; set while the SDK is connected. */
  #here = null;
  #volume = 1;
  #ready = null;
  #poll = null;
  #pollNumber = 0;
  #latestPlay = 0;

  /** `changed` hears of every new state, `report` of every problem. */
  constructor({ api, session, platform, changed, report }) {
    this.#api = api;
    this.#session = session;
    this.#platform = platform;
    this.#changed = changed;
    this.#report = report;
    platform.on('visible', ({ on }) => { if (on) this.refresh(); });
  }

  start() {
    this.#wake();
    this.refresh();
  }

  /** Ends the music on this phone and forgets what played. */
  stop() {
    clearTimeout(this.#poll);
    this.#pollNumber++;
    this.#latestPlay++;
    this.#sdk?.disconnect();
    this.#sdk = this.#here = this.#ready = null;
    this.trouble = '';
    this.#set(emptyState());
  }

  #wake() {
    this.#ready ??= this.#connect().catch((error) => {
      this.trouble = error instanceof Problem ? error.message : 'This phone could not start its player.';
      this.#changed(this.state);
      // Without an SDK the cause may pass, so the next song tries again.
      if (!this.#sdk) this.#ready = null;
    });
    return this.#ready;
  }

  async #connect() {
    this.trouble = '';
    if (!window.Spotify) await new Promise((done, failed) => {
      window.onSpotifyWebPlaybackSDKReady = done;
      const script = document.createElement('script');
      script.src = PLAYBACK_SDK;
      script.onerror = () => {
        script.remove();
        failed(new Problem('Could not load the player. Check your connection.'));
      };
      document.head.append(script);
    });
    this.#volume = Number(this.#platform.load('volume') ?? 1);
    const sdk = new window.Spotify.Player({
      name: DEVICE_NAME,
      volume: this.#volume,
      enableMediaSession: !this.#platform.inApp,
      getOAuthToken: (give) => {
        // Asked for again only when the last token ran out.
        this.#session.token().then(give, (error) => this.#report(error));
      },
    });
    const started = new Promise((done, failed) => {
      sdk.addListener('ready', ({ device_id }) => {
        this.#here = device_id;
        this.trouble = '';
        done();
        this.#changed(this.state);
      });
      const fail = (message) => () => {
        this.#here = null;
        this.trouble = message;
        failed(new Problem(message));
        this.#changed(this.state);
      };
      sdk.addListener('initialization_error', fail('This phone cannot play protected music here. Pick another device.'));
      sdk.addListener('authentication_error', () => {
        sdk.disconnect();
        this.#sdk = null;
        this.#ready = null;
        fail('Spotify did not let this phone play. Sign in again.')();
      });
      sdk.addListener('account_error', fail('Playing needs Spotify Premium.'));
    });
    started.catch(() => {}); // Also reported below, unless connecting fails first.
    sdk.addListener('not_ready', () => { this.#here = null; });
    sdk.addListener('playback_error', ({ message }) => this.#report(new Problem(`Could not play this: ${message}`)));
    sdk.addListener('autoplay_failed', () => this.#report(new Problem('Tap Play to start the music.')));
    sdk.addListener('player_state_changed', (state) => this.#heard(state));
    this.#sdk = sdk;
    if (!(await sdk.connect())) throw new Problem('This phone could not start its player.');
    await started;
  }

  #heard(sdkState) {
    if (sdkState) {
      this.#set(fromSdk(sdkState, this.#here, this.#volume));
    } else if (this.state.here) {
      // The music moved to another device, or ended.
      this.#set(emptyState());
      this.refresh();
    }
  }

  #set(state) {
    this.state = state;
    this.#changed(state);
  }

  /** Shows the effect of a command at once instead of when Spotify confirms it. */
  #expect(change) {
    this.#set({ ...this.state, position: positionNow(this.state), positionAt: Date.now(), ...change });
  }

  /**
   * Asks what other devices play, now and then again while Pebble is on
   * screen. This phone reports by itself, so nothing is asked then.
   */
  async refresh(delay = 0) {
    clearTimeout(this.#poll);
    const number = ++this.#pollNumber;
    const outdated = () => number !== this.#pollNumber;
    if (delay) await sleep(delay);
    if (outdated() || this.state.here || !this.#session.signedIn || !this.#platform.visible) return;
    try {
      const reply = await this.#api.playback();
      if (outdated() || this.state.here) return;
      // This phone's own news arrives through the SDK, and is newer.
      if (!reply || reply.device?.id !== this.#here) this.#set(fromWebApi(reply));
    } catch (error) {
      if (outdated()) return;
      // Asked in the background, so only a lost sign-in is worth a message.
      if (error instanceof SignedOut) return this.#report(error);
    }
    this.#poll = setTimeout(() => this.refresh(), this.state.playing ? POLL_PLAYING : POLL_IDLE);
  }

  /** The devices to choose from; this phone comes first. */
  async devices() {
    // The player failed to load; the connection may be back.
    if (this.trouble && !this.#ready) await this.#wake();
    const others = (await this.#api.devices())
      .filter((d) => d.id && d.id !== this.#here && !d.is_restricted)
      .map((d) => ({ id: d.id, name: d.name, type: d.type, active: d.id === this.state.device }));
    const phone = {
      id: this.#here, name: 'This phone', type: 'Here', active: !this.trouble && (this.state.here || !this.state.active), trouble: this.trouble,
    };
    return [phone, ...others];
  }

  /** Must be called inside a tap, or browsers keep this phone silent. */
  #unlock() { this.#sdk?.activateElement?.()?.catch?.(() => {}); }

  /** Moves the music to a device from `devices`. */
  async choose(device) {
    this.#unlock();
    if (device.active) return;
    const id = device.type === 'Here' ? await this.#phone() : device.id;
    const { playing, active } = this.state;
    await this.#patiently(id, () => this.#api.transfer(id, playing));
    if (id !== this.#here) this.#set({ ...(active ? this.state : emptyState()), here: false, active: true, device: id, deviceName: device.name });
    this.refresh(SETTLE);
  }

  /** This phone's device ID, once its player is up. */
  async #phone() {
    await Promise.race([this.#wake(), sleep(START_LIMIT)]);
    // The connection may have been lost for a moment.
    for (let i = 0; !this.#here && !this.trouble && i < 10; i++) await sleep(300);
    if (!this.#here) throw new Problem(this.trouble || 'This phone is not connected to Spotify. Try again in a moment.');
    return this.#here;
  }

  /**
   * Where new music goes: the device in use, else this phone, else the Spotify
   * app on it. Music never starts on an idle computer without being asked to.
   */
  async #target() {
    if (this.state.active && !this.state.here && this.state.device) return this.state.device;
    try {
      return await this.#phone();
    } catch (error) {
      const others = (await this.#api.devices()).filter((d) => d.id && !d.is_restricted);
      const other = others.find((d) => d.is_active) ?? others.find((d) => d.type === 'Smartphone');
      if (other) return other.id;
      throw error;
    }
  }

  /** Runs the call again while Spotify does not know a new device yet. */
  async #patiently(device, call) {
    for (let attempt = 0; ; attempt++) {
      try {
        return await call();
      } catch (error) {
        if (!(error instanceof NotFound) || attempt === 3) {
          throw error instanceof NotFound ? new Problem('Spotify does not see this player yet. Try again in a moment.') : error;
        }
        await sleep(500 * (attempt + 1));
        await this.#api.transfer(device, false).catch(() => {});
      }
    }
  }

  /** `start` is `{ context, position }` or `{ uris }`. */
  async play(start, shuffle = false) {
    this.#unlock();
    const number = ++this.#latestPlay;
    const device = await this.#target();
    // Another song was tapped in the meantime.
    if (number !== this.#latestPlay) return;
    const mixed = shuffle && (await this.#api.shuffle(device, true).then(() => true, () => false));
    await this.#patiently(device, () => this.#api.play(device, start));
    // A device that was asleep takes the setting only once it plays.
    if (shuffle && !mixed) await this.#api.shuffle(device, true).catch(() => {});
    this.refresh(SETTLE);
  }

  async toggle() {
    this.#unlock();
    const { here, active, playing, device } = this.state;
    if (here) return playing ? this.#sdk.pause() : this.#sdk.resume();
    if (active) {
      this.#expect({ playing: !playing });
      await (playing ? this.#api.pause(device) : this.#api.play(device));
      return this.refresh(SETTLE);
    }
    const target = await this.#target();
    await this.#patiently(target, () => this.#api.transfer(target, true));
    this.refresh(SETTLE);
  }

  async pause() { if (this.state.playing) await this.toggle(); }
  async resume() { if (!this.state.playing) await this.toggle(); }

  async next() {
    this.#unlock();
    if (this.state.here) return this.#sdk.nextTrack();
    await this.#api.next(this.state.device);
    this.refresh(SETTLE);
  }

  async previous() {
    this.#unlock();
    if (this.state.here) return this.#sdk.previousTrack();
    await this.#api.previous(this.state.device);
    this.refresh(SETTLE);
  }

  async seek(ms) {
    if (!this.state.duration) return;
    const position = clamp(ms, 0, this.state.duration);
    this.#expect({ position });
    if (this.state.here) return this.#sdk.seek(position);
    await this.#api.seek(this.state.device, position);
    this.refresh(SETTLE);
  }

  async setVolume(volume) {
    this.#expect({ volume });
    if (!this.state.here) return this.#api.volume(this.state.device, volume * 100);
    this.#volume = volume;
    this.#platform.save('volume', String(volume));
    await this.#sdk.setVolume(volume);
  }

  async toggleShuffle() {
    const shuffle = !this.state.shuffle;
    this.#expect({ shuffle });
    await this.#api.shuffle(this.state.device, shuffle);
  }

  async cycleRepeat() {
    const repeat = REPEATS[(REPEATS.indexOf(this.state.repeat) + 1) % REPEATS.length];
    this.#expect({ repeat });
    await this.#api.repeat(this.state.device, repeat);
  }
}
