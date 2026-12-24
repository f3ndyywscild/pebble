// Lists that were loaded before, saved on the device. Spotify only answers a
// limited number of requests, so Pebble asks again only for what may have changed.

import { Problem } from './util.js';

/** Changes when older versions can no longer be read. */
const FORMAT = 1;
/** Lists that were not compared with Spotify's for this long are deleted. */
const KEEP = 30 * 24 * 3600_000;
/** The lists, when each was last compared with Spotify's, and whose they are. */
const TABLES = ['lists', 'checked', 'about'];

/** The browser's own database. */
export class Database {
  #open = null;

  #connect() {
    this.#open ??= new Promise((done, failed) => {
      const request = indexedDB.open('pebble', 1);
      request.onupgradeneeded = () => { for (const name of TABLES) request.result.createObjectStore(name); };
      request.onsuccess = () => {
        // The browser may close it, for example to free space. The next use opens it again.
        request.result.onclose = () => { this.#open = null; };
        done(request.result);
      };
      request.onerror = () => failed(request.error);
    }).catch((error) => {
      this.#open = null;
      throw error;
    });
    return this.#open;
  }

  /** Whether anything can be saved here at all. */
  usable() { return this.#connect().then(() => true, () => false); }

  /**
   * Hands the tables to `work` as soon as nothing has to be waited for any more,
   * and returns the results of the requests that `work` returns.
   */
  async run(mode, work) {
    const database = await this.#connect();
    return new Promise((done, failed) => {
      const all = database.transaction(TABLES, mode);
      const requests = work(Object.fromEntries(TABLES.map((name) => [name, all.objectStore(name)]))) ?? [];
      all.oncomplete = () => done(requests.map((request) => request.result));
      all.onabort = () => failed(all.error);
    });
  }
}

/**
 * A saved list has `rows`, the `version` that Spotify gave this state of a
 * playlist, how many entries it has in `total`, and how many of them were loaded
 * in `seen`. Both count entries that Pebble cannot show.
 */
export const complete = (list) => list.seen >= list.total;

export class Store {
  #database;
  /**
   * Counts how often everything was forgotten, so that work which started before
   * that does not bring it back.
   */
  age = 0;

  constructor(database = new Database()) {
    this.#database = database;
  }

  async #get(table, name) {
    const [value] = await this.#database.run('readonly', (tables) => [tables[table].get(name)]).catch(() => []);
    return value;
  }

  /** Losing a list only costs a few requests, so nobody hears of failures. */
  async #change(age, work) {
    await this.#database.run('readwrite', (tables) => { if (age === this.age) work(tables); }).catch(() => {});
  }

  async read(name) {
    const list = await this.#get('lists', name);
    return list?.format === FORMAT ? list : null;
  }

  write(name, age, { version = '', total = 0, seen = 0, rows }) {
    return this.#change(age, ({ lists, checked }) => {
      lists.put({ format: FORMAT, version, total, seen, rows }, name);
      checked.put(Date.now(), name);
    });
  }

  /** Notes that the list is as Spotify has it. */
  touch(name, age) { return this.#change(age, ({ checked }) => { checked.put(Date.now(), name); }); }

  /** Whether the list was compared with Spotify's less than `limit` ago. */
  async isFresh(name, limit) {
    const past = Date.now() - (await this.#get('checked', name));
    return past >= 0 && past < limit;
  }

  /** The Spotify account that the lists belong to. */
  async owner() { return (await this.#get('about', 'owner')) ?? null; }
  setOwner(age, id) { return this.#change(age, ({ about }) => { about.put(id, 'owner'); }); }

  async forget() {
    this.age++;
    // Where nothing can be saved, there is nothing to delete.
    if (!(await this.#database.usable())) return;
    await this.#database.run('readwrite', (tables) => { for (const table of Object.values(tables)) table.clear(); })
      .catch(() => { throw new Problem('Could not delete the saved lists.'); });
  }

  /** Deletes what nobody opened for a long time. */
  async clean() {
    const { age } = this;
    const [names = [], times] = await this.#database.run('readonly', ({ checked }) => [checked.getAllKeys(), checked.getAll()]).catch(() => []);
    const old = names.filter((_, i) => Date.now() - times[i] > KEEP);
    if (old.length) await this.#change(age, ({ lists, checked }) => { for (const name of old) { lists.delete(name); checked.delete(name); } });
  }
}
