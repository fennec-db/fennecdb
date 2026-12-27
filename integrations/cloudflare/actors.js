// What runs Durable Objects, stood in for, for object.test.js: an object made
// when it is first called, over the storage fakes.js stands for; its answers
// held until what it stored is confirmed (the output gate); its alarm; and a
// reset, which throws at every caller it had, ends the instance where it
// stands, and takes back what was stored and not yet confirmed, or does not.
// `wrangler dev` has all of it and no way to hold any of it in place.

import { constants, copyFileSync } from 'node:fs';
import { Rows } from './fakes.js';

/**
 * A SQLite-backed object's storage that confirms what it is given when it is
 * told to (`confirm`), and can lose what it had not (`lose`), as a commit
 * that no one was told of may be gone after a reset. In two files: the
 * storage as it is, and as it was last confirmed.
 */
export class Disk extends Rows {
  commits = 0;
  confirmed = 0;
  /** Whether what waits is confirmed only by a `confirm`: at once, where it is not. */
  held = false;
  #waiting = [];

  constructor(DatabaseSync, file) {
    super(DatabaseSync, file);
    this.open = () => {
      const db = new DatabaseSync(file);
      // A commit is whole in the one file, and none waits for the disk.
      db.exec('PRAGMA journal_mode = MEMORY; PRAGMA synchronous = OFF');
      return db;
    };
    this.file = file;
    this.db.close();
    this.db = this.open();
    this.confirm();
  }

  transactionSync(fn) {
    const out = super.transactionSync(fn);
    this.commits++;
    return out;
  }

  /** Everything committed so far is kept for good, and whoever waited for it goes on. */
  confirm() {
    copyFileSync(this.file, `${this.file}.kept`, constants.COPYFILE_FICLONE);
    this.confirmed = this.commits;
    this.#waiting = this.#waiting.filter(({ at, go }) => (at <= this.confirmed ? go() : true));
  }

  /** What was not confirmed, gone. */
  lose() {
    this.db.close();
    copyFileSync(`${this.file}.kept`, this.file);
    this.db = this.open();
    this.commits = this.confirmed;
  }

  /** Resolves once everything committed by now is confirmed. */
  settled() {
    if (!this.held && this.awaited) this.confirm();
    if (!this.awaited) return Promise.resolve();
    return new Promise((done) => this.#waiting.push({ at: this.commits, go: () => (done(), false) }));
  }

  /** Whether anything committed is not confirmed. */
  get awaited() {
    return this.confirmed < this.commits;
  }
}

/** A promise nothing settles: what an instance that was reset goes on waiting for. */
const never = () => new Promise(() => {});

/**
 * One object: `Class` over `disk`, its instance made by the first call that
 * finds none. `faults` makes the storage fail: `commit`, `sync` and `read`,
 * each a count of operations to fail from the next on.
 */
export class Actor {
  live = null;
  faults = { commit: 0, sync: 0, read: 0 };
  /** The instances made, and the promises each handed to `waitUntil`. */
  made = 0;

  constructor(Class, disk, name = 'acme', env = {}) {
    Object.assign(this, { Class, disk, name, env });
  }

  #failing(what) {
    if (!this.faults[what]) return false;
    this.faults[what]--;
    return true;
  }

  #start() {
    const live = { gate: null, waits: [], dead: false };
    live.death = new Promise((_, die) => {
      live.die = (e) => {
        live.dead = true;
        die(e);
      };
    });
    live.death.catch(() => {});
    const { disk } = this;
    const alive = () => {
      if (live.dead) throw new Error('an instance that was reset ran on');
    };
    const storage = {
      sql: {
        exec: (query, ...bindings) => {
          alive();
          if (/^\s*SELECT\b/i.test(query) && this.#failing('read')) throw new Error('the storage could not be read');
          return disk.sql.exec(query, ...bindings);
        },
      },
      transactionSync: (fn) => {
        alive();
        return disk.transactionSync(() => {
          const out = fn();
          if (this.#failing('commit')) throw new Error('the storage took nothing');
          return out;
        });
      },
      sync: async () => {
        if (live.dead) return never();
        if (this.#failing('sync')) throw new Error('the storage does not answer');
        await disk.settled();
        if (live.dead) return never();
      },
      getAlarm: async () => (live.dead ? never() : disk.getAlarm()),
      setAlarm: async (at) => (live.dead ? never() : disk.setAlarm(at)),
    };
    const ctx = {
      id: { name: this.name, toString: () => this.name },
      storage,
      waitUntil: (p) => {
        live.waits.push(p);
        // As Cloudflare has it: logged, and no failure of the request.
        p.catch(() => {});
      },
      blockConcurrencyWhile: (fn) => {
        if (live.dead) return never();
        const run = (async () => fn())();
        const gate = run.then(
          () => {
            if (live.gate === gate) live.gate = null;
          },
          (e) => this.reset(e),
        );
        live.gate = gate;
        return run;
      },
    };
    this.made++;
    live.object = new this.Class(ctx, this.env);
    return live;
  }

  /** `run(object)` as one event: held while a `blockConcurrencyWhile` runs, answered past the output gate, thrown at by a reset. */
  call(run) {
    const live = (this.live ??= this.#start());
    const answered = (async () => {
      while (live.gate) await live.gate;
      if (live.dead) return never();
      const out = await run(live.object);
      await this.disk.settled();
      return live.dead ? never() : out;
    })();
    answered.catch(() => {});
    return Promise.race([answered, live.death]);
  }

  /** The object reset with `error`: its callers thrown at, and what was not confirmed gone where `lost`. */
  reset(error, { lost = false } = {}) {
    this.live?.die(error);
    this.live = null;
    if (lost) this.disk.lose();
    // What it stored and nobody was told of is confirmed all the same.
    else this.disk.confirm();
  }

  /** The alarm rung, where it is due by `now`: tried again two seconds later where its handler throws. */
  async ring(now) {
    const { alarm } = this.disk;
    if (alarm === null || alarm > now) return false;
    this.disk.alarm = null;
    try {
      await this.call((o) => o.alarm());
    } catch {
      this.disk.alarm ??= now + 2000;
    }
    return true;
  }
}

/**
 * A namespace's stubs over `actors`, a map from a name to its {@link Actor}:
 * one that threw throws from then on, as Cloudflare's does. `unsent` is asked
 * before each call for an error that says it never reached the object.
 */
export function namespace(actorOf, unsent = () => null) {
  return {
    idFromName: (name) => ({ name }),
    get({ name }) {
      let broken = null;
      return {
        async fetch(url, init) {
          if (broken) throw broken;
          try {
            const refused = unsent();
            if (refused) throw refused;
            return await actorOf(name).call((o) => o.fetch(new Request(url, init)));
          } catch (e) {
            broken = e;
            throw e;
          }
        },
      };
    },
  };
}

/**
 * The timers and clocks the clients, the Worker and the object read, held:
 * time passes only as `next` runs the timer due first, or `pass` says so.
 */
export class Clock {
  now = Date.UTC(2026, 11, 25);
  #timers = new Map();
  #n = 0;
  #was = null;

  install() {
    const { setTimeout, clearTimeout } = globalThis;
    this.#was = { setTimeout, clearTimeout, date: Date.now, perf: performance.now };
    globalThis.setTimeout = (fn, ms = 0, ...args) => {
      const id = ++this.#n;
      this.#timers.set(id, { at: this.now + Math.max(0, Number(ms) || 0), id, run: () => fn(...args) });
      return id;
    };
    globalThis.clearTimeout = (id) => this.#timers.delete(id);
    Date.now = () => this.now;
    performance.now = () => this.now;
  }

  restore() {
    const { setTimeout, clearTimeout, date, perf } = this.#was;
    Object.assign(globalThis, { setTimeout, clearTimeout });
    Date.now = date;
    performance.now = perf;
  }

  pass(ms) {
    this.now += ms;
  }

  /** The timer due first, run at its time; false where there is none. */
  next() {
    const [first] = [...this.#timers.values()].sort((a, b) => a.at - b.at || a.id - b.id);
    if (!first) return false;
    this.#timers.delete(first.id);
    this.now = Math.max(this.now, first.at);
    first.run();
    return true;
  }
}
