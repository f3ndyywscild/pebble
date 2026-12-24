// What differs between the Android app and a browser: where the sign-in is
// kept, how Spotify's sign-in page comes back, and the controls outside Pebble.

import { Problem, sleep } from './util.js';

/** In the Android app, MainActivity.java answers over a private message port. */
class AndroidPlatform {
  inApp = true;
  visible = true;
  redirectHint = 'http://127.0.0.1:8990/login';
  #port = null;
  #saved = {};
  #handlers = {};
  #listening = null;
  #answer = null;
  #waits = new Map();

  start() {
    return new Promise((ready) => {
      this.on('init', ({ saved }) => {
        this.#saved = saved;
        ready();
      });
      const connect = (event) => {
        if (event.data !== 'pebble' || !event.ports[0]) return;
        // Taken once, before any page of Spotify is loaded next to this one.
        removeEventListener('message', connect);
        this.#port = event.ports[0];
        this.#port.onmessage = ({ data }) => this.#receive(JSON.parse(data));
      };
      addEventListener('message', connect);
      this.on('listening', (reply) => this.#listening?.(reply));
      this.on('redirect', ({ query }) => this.#answer?.(query));
      this.on('visible', ({ on }) => { this.visible = on; });
      this.on('limited', ({ url, seconds }) => this.#waits.set(url, seconds));
    });
  }

  #receive(message) {
    for (const handler of this.#handlers[message.t] ?? []) handler(message);
  }

  #send(message) { this.#port?.postMessage(JSON.stringify(message)); }

  on(type, handler) { (this.#handlers[type] ??= []).push(handler); }
  load(key) { return this.#saved[key] ?? null; }

  save(key, value) {
    this.#saved[key] = value;
    this.#send({ t: 'save', key, value });
  }

  /** Waits for Spotify's answer on this phone and returns the address for it. */
  async redirect(state) {
    const { port, error } = await new Promise((done) => {
      this.#listening = done;
      this.#send({ t: 'listen', state });
    });
    if (!port) throw new Problem(`Could not wait for the browser: ${error}`);
    return `http://127.0.0.1:${port}/login`;
  }

  authorize(url) {
    return new Promise((answer) => {
      this.#answer = answer;
      this.browse(url);
    });
  }

  /**
   * How many seconds Spotify wants to be left alone after it refused this
   * request. The app hears of it on its own way, maybe a little later.
   */
  async retryAfter(url) {
    for (let i = 0; i < 20 && !this.#waits.has(url); i++) await sleep(50);
    const seconds = this.#waits.get(url) ?? null;
    this.#waits.delete(url);
    return seconds;
  }

  returned() { return null; }
  browse(url) { this.#send({ t: 'browse', url }); }
  /** Feeds the media notification. */
  now(state) { this.#send({ t: 'now', ...state }); }
  bars(light) { this.#send({ t: 'bars', light }); }
  leave() { this.#send({ t: 'leave' }); }
}

class WebPlatform {
  inApp = false;
  #handlers = {};

  get visible() { return !document.hidden; }

  get redirectHint() {
    // The address the Windows version registers already works for local use.
    if (location.hostname === '127.0.0.1') return `${location.origin}/login`;
    return new URL('.', location.href).href;
  }

  async start() {
    document.addEventListener('visibilitychange', () => {
      for (const handler of this.#handlers.visible ?? []) handler({ on: this.visible });
    });
  }

  on(type, handler) { (this.#handlers[type] ??= []).push(handler); }
  load(key) { return localStorage.getItem(`pebble.${key}`); }

  save(key, value) {
    if (value == null) localStorage.removeItem(`pebble.${key}`);
    else localStorage.setItem(`pebble.${key}`, value);
  }

  async redirect() { return this.redirectHint; }

  /** Leaves this page; `returned` picks the sign-in up when Spotify comes back. */
  authorize(url, attempt) {
    this.save('attempt', JSON.stringify(attempt));
    location.assign(url);
    return new Promise(() => {});
  }

  /** Browsers do not tell. */
  async retryAfter() { return null; }

  returned() {
    const query = location.search;
    if (!/[?&](code|error)=/.test(query)) return null;
    const attempt = JSON.parse(this.load('attempt') ?? 'null');
    this.save('attempt', null);
    history.replaceState(null, '', new URL('.', location.href));
    return { attempt, query };
  }

  browse(url) { open(url, '_blank', 'noopener'); }
  now() {}
  bars() {}
  leave() {}
}

export const platform = new URLSearchParams(location.search).get('app') === 'android' ? new AndroidPlatform() : new WebPlatform();
