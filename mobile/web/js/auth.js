// Spotify sign-in: Authorization Code with PKCE through the browser.

import { ACCOUNTS } from './config.js';
import { Problem, SignedOut } from './util.js';

// The last three are for the Web Playback SDK, which plays on the phone itself.
const SCOPES = [
  'playlist-read-private', 'playlist-read-collaborative', 'user-library-read',
  'user-read-playback-state', 'user-modify-playback-state',
  'streaming', 'user-read-email', 'user-read-private',
];

const base64url = (bytes) =>
  btoa(String.fromCharCode(...new Uint8Array(bytes))).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');

export const randomText = () => base64url(crypto.getRandomValues(new Uint8Array(48)));

export async function challenge(verifier) {
  return base64url(await crypto.subtle.digest('SHA-256', new TextEncoder().encode(verifier)));
}

export async function authorizeUrl({ clientId, redirect, state, verifier }) {
  const query = new URLSearchParams({
    client_id: clientId,
    response_type: 'code',
    redirect_uri: redirect,
    state,
    scope: SCOPES.join(' '),
    code_challenge_method: 'S256',
    code_challenge: await challenge(verifier),
  });
  return `${ACCOUNTS}authorize?${query}`;
}

/** Reads the code out of the redirect. Anything without our state is refused. */
export function readRedirect(query, state) {
  const values = new URLSearchParams(query);
  if (!state || values.get('state') !== state) throw new Problem('That sign-in was not started here. Try again.');
  if (values.get('code')) return values.get('code');
  if (values.get('error') === 'access_denied') throw new Problem('You declined the sign-in.');
  throw new Problem(`Spotify reported: ${values.get('error') ?? 'unknown error'}`);
}

/** Keeps the sign-in fresh. The refresh token works like a password. */
export class Session {
  #platform;
  #access = null;
  #expiresAt = 0;
  #refreshing = null;

  constructor(platform) {
    this.#platform = platform;
  }

  get clientId() { return this.#platform.load('client') ?? ''; }
  get signedIn() { return Boolean(this.clientId && this.#platform.load('refresh')); }

  async finishSignIn({ clientId, code, redirect, verifier }) {
    const reply = await this.#request({
      grant_type: 'authorization_code', code, redirect_uri: redirect, client_id: clientId, code_verifier: verifier,
    });
    this.#platform.save('client', clientId);
    this.#keep(reply, '');
  }

  signOut() {
    this.#access = null;
    this.#platform.save('refresh', null);
  }

  /** `rejected` is a token Spotify just refused. Parallel calls share one refresh. */
  async token(rejected = null) {
    if (this.#access && this.#access !== rejected && Date.now() < this.#expiresAt - 60_000) return this.#access;
    this.#refreshing ??= this.#refresh().finally(() => { this.#refreshing = null; });
    return this.#refreshing;
  }

  async #refresh() {
    const old = this.#platform.load('refresh');
    if (!old || !this.clientId) throw new SignedOut();
    // Signing out, or in as somebody else, must not be undone by a late answer.
    const outdated = () => this.#platform.load('refresh') !== old;
    let reply;
    try {
      reply = await this.#request({ grant_type: 'refresh_token', refresh_token: old, client_id: this.clientId });
    } catch (error) {
      if (!error.refused) throw error;
      if (!outdated()) this.signOut();
      throw new SignedOut();
    }
    if (outdated()) throw new SignedOut();
    this.#keep(reply, old);
    return this.#access;
  }

  #keep(reply, oldRefresh) {
    // Spotify may keep the old refresh token instead of sending a new one.
    const refresh = reply.refresh_token || oldRefresh;
    if (!reply.access_token || !refresh) throw new Problem('Spotify sent an incomplete sign-in');
    this.#access = reply.access_token;
    this.#expiresAt = Date.now() + (reply.expires_in ?? 3600) * 1000;
    if (refresh !== oldRefresh) this.#platform.save('refresh', refresh);
  }

  async #request(form) {
    let response;
    try {
      response = await fetch(`${ACCOUNTS}api/token`, { method: 'POST', body: new URLSearchParams(form) });
    } catch {
      throw new Problem('Could not reach Spotify. Check your connection.');
    }
    const reply = await response.json().catch(() => ({}));
    if (response.ok) return reply;
    const reason = reply.error_description ?? 'unknown reason';
    const problem = new Problem(`Spotify refused the sign-in (${response.status}): ${reason}`);
    problem.refused = response.status === 400 || response.status === 401;
    throw problem;
  }
}
