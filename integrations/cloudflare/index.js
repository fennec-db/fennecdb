// fennecdb in a Cloudflare Durable Object: the database in the object's
// memory, kept in its storage as a file would hold it -- an image, then the
// writes since -- so the object comes back with it after an eviction or a
// deploy.
//
//   import { DurableObject } from 'cloudflare:workers';
//   import { Fennec } from '@fennecdb/web';
//   import { maintain, persist, release, restore, schedule } from '@fennecdb/cloudflare';
//   import wasm from '@fennecdb/web/fennec.wasm';
//
//   export class Tenant extends DurableObject {
//     db() {
//       // Opened with every other event held back, once.
//       return (this.fennec ??= this.ctx.blockConcurrencyWhile(async () => {
//         const db = await Fennec.open(wasm);
//         await restore(db, this.ctx.storage);
//         return db;
//       }));
//     }
//     async query(sql, params) {
//       const db = await this.db();
//       const out = db.run(sql, params);
//       if (await persist(db, this.ctx.storage)) {
//         // Stored either way: the next write sets an alarm not set.
//         await schedule(db, this.ctx.storage).catch(() => {});
//       }
//       return out;
//     }
//     async alarm() {
//       // Rows past their time deleted, an image when one is worth it, the
//       // alarm set again for what comes due -- or none.
//       const db = await this.db();
//       const done = await maintain(db, this.ctx.storage).catch(async (e) => {
//         await release(db); // nothing more of it stored: the retry restores
//         this.fennec = null;
//         throw e;
//       });
//       if (done.error) throw done.error; // stored, the alarm not set: tried again
//     }
//   }
//
// README.md lets a database whose writes were not stored go too, and
// example/worker.js opens it again when `maintain` asks for a reload.
//
// One object is one database, as a tenant is one file on a fennec-server node:
// the object's single thread is the single writer. Nothing here imports the
// engine; `fennec` is a `Fennec` from `@fennecdb/web`, opened by the caller.
//
// Two layouts, by what the storage has. A SQLite-backed object -- the only
// kind a new account makes -- has `storage.sql`, and a generation is a table
// of its own, `<key>:<gen>`: the image's rows, then a row a flush of the
// writes since. An object is billed by the row written, $1 a million, so a
// write is one row and nothing more; a new image is written and the table
// before dropped in one transaction, which workerd counts as the image's
// rows and two for the table, and none for the rows dropped -- a `DELETE`
// counts each. A key-value backed object has no `sql`: there the image and
// the writes are cut into values under its 128 KiB, and a record written
// after them names the whole generation.

/**
 * The largest value of a key-value backed object's image or writes: it
 * takes 128 KiB with the key.
 */
export const PIECE = 128 * 1024 - 512;

/**
 * The largest row of a SQLite-backed object's image or writes: under the 2
 * MB it took a row of, the BLOB in it too, with room for the row's other
 * columns. Cut at PIECE, an image took 16 times the rows.
 *
 * It takes one of 8 MB now, and that is not worth using. An image of 10 MB
 * would be two rows for six, $0.000004 less, and due after 100 rows of writes
 * for 134: a cent a month at 10 000 writes a day, 3 % of what they cost. For
 * it, a row is cut in JavaScript and read back in one buffer, 8 MB for 2, in
 * an isolate whose 128 the module and the objects beside it share.
 */
export const ROW = 2_000_000 - 1024;

/** Once the writes since the image outgrow this share of it, a new image replaces them. */
const FOLD = 0.5;

/**
 * And this share, in a request, once the object keeps its database from
 * an alarm (`schedule`): there `maintain` writes the image at `FOLD`, and
 * the request folds only should the writes get this far before the alarm
 * rings. Folded in the request, a 27.6 MB image is 16 rows written before
 * the answer goes.
 */
const BACKSTOP = 1;

/**
 * Nor before the writes since reach this, and a checkpoint not before
 * either: a small database folded every few writes otherwise, each fold
 * its image's rows again, and a checkpoint of a 30 MB image for one
 * write is 16 rows where the write was one.
 */
const FLOOR = 64 * 1024;

/**
 * What a row written costs in rows read: $1.00 a million against $0.001.
 *
 * A new image is worth its price once the openings since the last one have
 * paid as much for the writes kept after it: rent, then buy. An opening
 * reads a row for each flush of them, and links each vector they hold into
 * its graph anew, 0.5 to 0.7 ms of 128 dimensions on Cloudflare, which the
 * object's memory for as long, at $12.50 a million GB-seconds, makes a row
 * read as well. An image is its rows, two for its table and one for the
 * alarm that writes it. Where the object sleeps between its writes, the
 * opening after the n-th pays n, and all of them so far n²/2, so the image
 * is due at (`worth`)
 *
 *     n = sqrt(2 x 1000 x (its rows + 3)): 89, 110 and 134 at 1, 5 and 10 MB,
 *
 * where the two halves of the bill are equal and their sum the least it can
 * be for an opening a write: a tenth of what the writes cost. Only what the
 * present opening read is counted, not what those before it did: a database
 * opened far more often than it is written to reads its writes at every one
 * and pays more, at 10 MB and 100 updates a day $0.025 a month for 100
 * openings an update and 0.22 for 1 000, where the best moment would cost
 * 0.009 and 0.03. Waited for until one opening alone
 * cost as much as an image, 4 000 to 9 000 rows, the writes had outgrown half
 * of it first (`FOLD`), and the openings were most of the bill.
 *
 * Only what an opening paid counts, so a database awake all day, whose rows
 * nobody reads, writes no image for them: one stops it for 25 ms a megabyte,
 * and the writes since still fold at `FOLD` whatever they cost. A month of
 * updates of a kilobyte, each a flush, folded at half alone and now
 * (`rows.mjs`; the updates' own rows are $0.0003, 0.003, 0.03 and 0.30 of it):
 *
 *     updates a day              10            100          1 000        10 000
 *     asleep between,  1 MB  0.0005 0.0003  0.004 0.003  0.04 0.03    0.45 0.33
 *                      5 MB  0.0010 0.0003  0.010 0.003  0.10 0.03    0.99 0.33
 *                     10 MB  0.0016 0.0003  0.016 0.003  0.16 0.03    1.64 0.34
 *     awake all day          0.0003 0.0003  0.003 0.003  0.03 0.03    0.30 0.30
 *
 * and an opening of 10 MB, which read up to 5 000 rows of writes, twice each
 * then, some 30 ms on Cloudflare, reads 134 at most. The images are two or
 * three a month at 10 updates a day; at 10 000, 108 a day of 1 MB and 75 of 10,
 * which stop the database for 3 and 19 s of it. Awake all day, opened once
 * each morning, one a day at most is owed for its price.
 *
 * The vectors the object linked itself count too: an opening that has
 * thousands to link takes seconds, before it can say what it paid. Images
 * owed for their price alone are `every` apart, a minute.
 */
const WRITTEN = 1000;

/**
 * What the calls here read of their options: one list, since an object
 * hands the same set to `persist`, `schedule` and `maintain`.
 */
const OPTIONS = ['key', 'piece', 'min', 'every', 'quiet', 'grace', 'sweep', 'rebuild'];

/**
 * The options, refused before anything is stored or read where a call
 * would have passed over them: a `{ name: 'b' }`, or the key as text -- as
 * the browser's own `persist` takes it -- kept the database under the
 * default key, over the one there, and a `piece` of `'x'` stored what no
 * restore reads. So did a Map, a promise and a function, which show no
 * option to one who asks an object for its names.
 */
function given(options) {
  const none = Object(options) !== options;
  const proto = none ? undefined : Object.getPrototypeOf(options);
  const plain = proto === null || (proto && Object.getPrototypeOf(proto) === null);
  if (none || typeof options !== 'object' || Array.isArray(options) || !(plain || Object.keys(options).length)) {
    const kind = none ? JSON.stringify(options) : `a ${Array.isArray(options) ? 'list' : typeof options !== 'object' ? typeof options : (options.constructor?.name ?? 'object')}`;
    throw new Error(`fennecdb: the options are an object, { key: 'mine' }: ${kind}`);
  }
  const stray = Object.keys(options).find((k) => !OPTIONS.includes(k) && options[k] !== undefined);
  if (stray !== undefined) {
    const known = OPTIONS.map((k) => `\`${k}\``);
    throw new Error(`fennecdb: the options are ${known.slice(0, -1).join(', ')} and ${known.at(-1)}, not \`${stray}\``);
  }
  const { piece } = options;
  if (piece !== undefined && !(Number.isSafeInteger(piece) && piece > 0)) {
    throw new Error(`fennecdb: piece is a whole number of bytes from 1: ${typeof piece === 'number' ? piece : JSON.stringify(piece)}`);
  }
  return options;
}

/**
 * Per database, where it stands in storage and what waits to go there:
 * `image` and `log` its bytes (`pieces` their rows or values), `next`
 * the flush the writes drained since go out with, `flushing` the one under
 * way, `failed` what stopped one.
 */
const kept = new WeakMap();

/**
 * The databases let go of (`release`), whatever state they had: one never
 * kept, or restored from empty storage, had none to mark, and a `persist`
 * after made one afresh and wrote an image over the generation stored; a
 * `restore` into one made a state anew, and stored again.
 */
const released = new WeakSet();

/**
 * Writes the database into `storage` -- a Durable Object's `ctx.storage`
 * -- under `key`: the image the first time, then only the writes since.
 * Resolves once they are durable (`storage.sync()`), to the bytes the
 * flush carrying them wrote; to 0 when the call had none, after waiting
 * for writes of others still on their way, which it may have read.
 *
 * The writes go out at once, unless a flush before them is still waiting
 * to be durable: then they wait for it, and every request whose writes
 * land meanwhile -- a Durable Object takes in the next while one waits --
 * goes out with them, in one row. A request answers no later than the
 * object's output gate would have let it anyway.
 *
 * A flush that fails leaves the storage as it was, and the database ahead
 * of it: every call after rejects, and the database has to be opened
 * again and restored, as the writes since the last flush were never kept.
 * Where the storage had taken the writes before it failed, they may be kept
 * or not, and the error says so, `outcome: 'unknown'` (`past`); any other
 * comes before the commit, and nothing of the writes the call brought is
 * kept, whatever storage it was handed.
 * An image the module has no room to make (a vector graph's record past
 * its memory) fails none: the writes go out after the generation stored,
 * as they would have without the image, and the next flush past `FOLD`
 * tries it again -- but for the first image, and the one a write a crash
 * cut owes, which nothing can follow.
 */
export function persist(fennec, storage, options = {}) {
  const [s, fresh] = stateOf(fennec, storage, options);
  if (s.failed) return refused(s);
  if (take(fennec, s) || fresh) {
    const { done } = s.next;
    kick(s);
    return done;
  }
  return settled(s).then(() => 0);
}

/**
 * Writes a new image, the graphs in it, once the writes kept since the last
 * one reach `min` bytes (64 KiB by default): a restore then takes the graphs
 * as they were rather than link every vector written since, one after
 * another. A Durable Object can call it from an alarm, when no request
 * waits. Resolves to the bytes written, 0 when it wrote no image -- as
 * where the module had no room for it, the writes since stored as they are.
 */
export function checkpoint(fennec, storage, options = {}) {
  const [s, fresh] = stateOf(fennec, storage, options);
  const { min = FLOOR } = options;
  if (s.failed) return refused(s);
  take(fennec, s);
  const log = s.log + (s.next?.logBytes ?? 0);
  // Nothing since the image, or too little to pay for writing it again.
  if (!fresh && !s.next?.image && (log === 0 || log < min)) {
    kick(s);
    return settled(s).then(() => 0);
  }
  const b = batch(s);
  whole(b);
  kick(s);
  // The writes alone, where the module had no room for the image.
  return b.done.then((n) => (b.image ? n : 0));
}

/**
 * Loads the database `persist` keeps under `key` into `fennec`, and has
 * later `persist` calls go on from it. Resolves to false when there is none.
 * Each row or value is copied into the module's memory as it is read and
 * let go of (`loadParts`), never joined into one array first.
 */
export async function restore(fennec, storage, options = {}) {
  const { key = 'fennec' } = given(options);
  if (released.has(fennec)) throw failure({ key, released: true });
  const at = await loaded(fennec, storage, key);
  if (!at) return false;
  kept.set(fennec, Object.assign(state(fennec, storage, key), at));
  return true;
}

/** Loads what `persist` keeps under `key`, its journal started; resolves to where it stands in storage, or to null when there is none. */
async function loaded(fennec, storage, key) {
  const found = storage.sql ? keptRows(storage.sql, key) : await keptValues(storage, key);
  if (!found) return null;
  const taken = await load(fennec, found.length, found.parts);
  fennec.journal();
  const { at } = found;
  // Vectors linked anew: those no graph of the image holds, or, written over
  // ones it does, as many as the writes since could be.
  const { vectors, within } = held(fennec, at.log);
  const paid = at.pieces[1] + Math.max(vectors - at.graphs, within);
  // A last write cut short is cut off by the load: appended after, a write
  // would be read back as the rest of it, so the next flush is an image.
  return { ...at, torn: taken < found.length, deadAtImage: 0, vectors, paid };
}

/**
 * Lets the database go: nothing it holds goes to storage after this, and
 * every `persist`, `checkpoint`, `maintain` and `restore` on it rejects,
 * under any key, whether or not it was ever kept. Resolves once
 * a flush under way has settled, so a database restored after it reads
 * all this one stored and is the only one writing. An object calls it
 * before it opens the database again -- a reload, a failure -- since two
 * databases appending to one storage lose writes: the second, restored
 * while the first still held a flush waiting, was answered for a write
 * whose id the first then stored again over it, its own write lost on the
 * next restore.
 */
export async function release(fennec) {
  released.add(fennec);
  const s = kept.get(fennec);
  if (!s) return;
  s.released = true;
  s.failed ??= new Error('released');
  await quiet(s);
}

// ------------------------------------------------------------- maintenance
//
// A server keeps its files on threads: the `@ttl` sweep, the compact once
// half a file is dead, the graphs saved into its tail. An object has no
// thread but its alarm, and a single one, which costs a row written each
// time it is set and a wake-up each time it rings -- an evicted object
// opened again, its database restored. So `maintain` does all of it in one
// call an alarm makes, and sets the alarm again only for what will be due:
// the next row's time, or more of a sweep cut short. `schedule`, after a
// write, sets it once something comes due. An object with nothing due sets
// none and costs nothing.

/**
 * How long past its time a row stays before `maintain` deletes it: a
 * server's sweep period (`fennec_http::sweep::GRACE`), so a reaper reading
 * `expired()` as often finds every row past its time before it goes -- a
 * hold's money, a reservation's stock -- and gives it back.
 */
const GRACE = 60_000;

/**
 * The least time between two sweeps' alarms. Each costs two rows -- the
 * deletes and the alarm set again -- and wakes the object, restored if it
 * was evicted, so rows expiring a few a second cost two rows a minute
 * rather than two a row: the server's period too.
 */
const EVERY = 60_000;

/**
 * Rows a call deletes at most. The object answers nothing while its alarm
 * runs, and 1 000 rows of a collection of 100 000, half past their time,
 * took 0.46 ms to delete in the module (1.02 at most), so 10 000 hold a
 * request about 5 ms: far inside an alarm's 30 s of CPU and 15 minutes.
 * The rest goes on at once, in the next alarm.
 */
const SWEEP = 10_000;

/** Rows a statement of the sweep deletes: the server's batch. */
const BATCH = 1_000;

/**
 * The share of the image the writes kept after it reach before `maintain`
 * writes a new one: the share `persist` folds them at (`FOLD`), so the
 * images are as many as they were, written by the alarm rather than in
 * the request that crossed it (`BACKSTOP`). Relative, where the alarm
 * checkpointed past 64 KiB: a 27.6 MB image was 16 rows for writes that
 * were one or two. At a quarter, rewrites of 1 000 rows of 128 dimensions
 * a request, a row each, brought an 11 MB image -- 8 rows -- every 6.
 */
const LOG_SHARE = FOLD;

/**
 * Or once this share of what storage holds is dead -- the versions
 * updates and deletes left, the rows a sweep took -- which the log's size
 * alone does not see: deletes write little. A server's auto-compact ratio,
 * and like its floor, one of its own: below a mebibyte, the dead bytes cost
 * a restore nothing to speak of, and an image is three rows where the
 * deletes are one -- 2 000 sessions expiring a second, each sweep wrote an
 * image of the 70 KB left.
 */
const DEAD_SHARE = 0.5;
const DEAD_MIN = 1 << 20;

/**
 * The module never gives memory back, and holds every version of a
 * record written since it was opened: 20 000 rows of 128 dimensions
 * restored held 18 MB, and 74 after their titles were set three times and
 * their vectors once, 42 MB of it dead. Only a new instance gives that
 * back, opened and restored from an image that left them out: 18 MB again.
 * So `maintain` asks for one once the dead record bytes reach half of
 * what the module holds, and at most 16 MiB -- an eighth of an isolate's
 * 128 MB -- but not under 4 MiB, a restore being worth more than that.
 *
 * Less than 16 gives little back: in a database of 10 MB half is reached
 * first. 62 000 rows with four indexes (7 MB), 50 of them written over 3 000
 * times, opened at 31 MB and reached 57 at most, by 16 and by 8 MiB; 56 by 4,
 * for three reloads where there were two, and 54 by 2, for seven. 10 000 rows
 * of a kilobyte reached 40, 39, 38 and 34; 10 000 vectors of 128 dimensions 57
 * by 16 and by 8, 3 000 of 768 76 and 72. The rest is the module's own: 8 MB
 * as a graph takes its first write, 6 to 9 as an image is made. A share of a
 * limit set on the memory would be the same bound: 16 of 128 MB, 8 of 64.
 */
const RELOAD_SHARE = 0.5;
const RELOAD_MIN = 4 << 20;
const RELOAD_MAX = 16 << 20;

/**
 * A vector written over, or its row deleted, stays in its index's graph,
 * searches still going through it, and an image holds the graph with it: no
 * reload gives that back, only the graph built again. A server does so once
 * its retired vectors outnumber the live ones (`Database::rebuild_worn`), on
 * a thread; the module does at a `compact` alone. Never asked, 10 000 rows of
 * 128 dimensions with 32 000 vectors written over had gone from an image of 6
 * MB to 25, from 15 MB opened to 54, and to 112 as one was made: past an
 * isolate's 128 a few thousand later, and no longer to be opened.
 *
 * So `maintain` compacts a collection whose graph is worn, `WORN` retired at
 * least, and asks for a reload. As many are retired as live when the dead
 * records ask for one, so a graph is worn a little before, at three quarters
 * (`WEAR`), and one opening serves both: judged at as many, 10 000 vectors
 * written over once a second had 20 000 retired at the image after, and the
 * module 83 MB; judged so, 57, and 61 at 200 a second.
 *
 * It links each live vector anew, a third more of them at most than the
 * writes since the last did, but at once, the object answering nothing: 4.3 s
 * for 10 000 of 128 dimensions on Cloudflare. One of 768 takes about twice as
 * long, one of 1 536 three times; past `REBUILD` of 128 an alarm's 30 s of CPU
 * come near -- an index over 40 000 was cut off there -- and the graph is left
 * as it is.
 */
const WORN = 1_000;
const WEAR = 0.75;
const REBUILD = 12_000;

/**
 * When `maintain` next has work for the database kept under `key`, in
 * milliseconds since the epoch, or null when it has none: now when an
 * image, a reload or a graph built again is owed -- `every` after the last
 * image where only its price owes one (`WRITTEN`) -- or the time the first
 * row past its time would be swept, `grace` after it and no sooner than `every` after the
 * last sweep. Synchronous, and cheap enough to ask after every write: the
 * module's statistics and, for each collection whose rows expire, a step
 * of its index.
 */
export function due(fennec, storage, options = {}) {
  const { key = 'fennec', rebuild = REBUILD } = given(options);
  const s = kept.get(fennec);
  const ours = s?.key === key;
  if (ours && s.failed) return null;
  const now = clock(fennec);
  let later = null;
  if (ours) {
    const { image, reload, at } = owed(s, held(fennec), now, options);
    if (image || reload || s.worn?.links <= rebuild) return now;
    later = at;
  }
  return sooner(later, sweepAt(fennec, ours ? s : null, now, options));
}

/**
 * Sets the object's alarm once `maintain` comes due (`due`), `quiet` after
 * now at the soonest (5 s by default: writes in a burst are not each
 * followed by a sweep or an image), unless an alarm is already set no
 * later than `every` after that. Resolves to the alarm set, or null when
 * nothing is due. Every `setAlarm` is a row written, so one set is moved
 * only when what is due cannot wait for it.
 *
 * An object calls it after a write, and once after `restore`: an opening
 * that read more writes than an image is worth sets the alarm that writes
 * one, where a database only read would pay for them at every opening.
 *
 * Called, it tells `persist` the object maintains its database from an
 * alarm: a request then folds the writes into an image only once they
 * outgrow the whole image, where it did at half, which `maintain` takes.
 */
export async function schedule(fennec, storage, options = {}) {
  const { key = 'fennec', quiet = 5_000, every = EVERY } = given(options);
  const s = kept.get(fennec);
  if (s?.key === key) s.alarmed = true;
  const now = clock(fennec);
  // An alarm that rings no later than this could set covers whatever is
  // due, and `due` need not be asked: 8 us a write in the module, 29 with
  // a collection of 100 000 rows that expire, against a put's 5.
  const set = alarms.get(storage)?.at;
  if (set != null && set >= now && set <= now + quiet + every) return set;
  const at = due(fennec, storage, options);
  if (at === null) return null;
  return arm(storage, Math.max(at, now + quiet), every, false, now);
}

/**
 * Keeps the database kept under `key`, from an alarm: deletes the rows past
 * their time by `grace` (60 s), `sweep` (10 000) at most, in statements of
 * ordinary deletes; writes a new image when the writes since the last one
 * reach half of it and `min` (64 KiB), half of what storage holds is dead
 * and a mebibyte, or the openings since paid its price (`WRITTEN`); builds
 * a graph again once it holds nearly as many retired vectors as live, of
 * `rebuild` live ones at most (12 000 of 128 dimensions, some 5 s in which
 * the object answers nothing; 0 for never); and sets the alarm again for what
 * comes due next.
 * Stores what it did, then resolves to `{swept, more, image, reload,
 * refused, next, error}`: the rows deleted, whether more are past their
 * time, the image's bytes (0 when none was written), whether the module
 * holds enough dead records to be worth opening again, whether it had no
 * room for the image due, the alarm set (null when none is), and what kept
 * it from being set. That is no failure of the
 * database: what was done is stored, and an alarm's handler can throw it
 * for Cloudflare to try the alarm again, keeping the database.
 *
 * With `reload`, storage holds an image without the dead records, and a
 * new `Fennec` restored from it gives back what the module holds: let this
 * one go once no call uses it, and the next restores (`restore`). The
 * module's memory never shrinks, and a restore into it would not either.
 *
 * Fails as `persist` does: storage that stops part way leaves the last
 * whole database, and this one has to be opened again and restored.
 */
export async function maintain(fennec, storage, options = {}) {
  const [s] = stateOf(fennec, storage, options);
  const { every = EVERY, rebuild = REBUILD } = options;
  if (s.failed) await refused(s);
  const now = clock(fennec);
  const swept = sweep(fennec, now, options);
  if (swept.expiring) s.sweptAt = now;
  take(fennec, s);
  const { image, reload, at } = owed(s, held(fennec), now, options);
  if (image) whole(batch(s));
  let wrote = 0;
  if (s.next) {
    const b = s.next;
    kick(s);
    wrote = await b.done;
    // The writes alone, where the module had no room for the image.
    if (!b.image) wrote = 0;
  } else await settled(s);
  // With an image stored, by this call or before it: an object cut off as it
  // links has nothing owed when it is opened again, so no alarm brings it
  // here in a loop.
  const compacted = s.worn?.links <= rebuild ? await rebuilt(s) : 0;
  // Nothing is given back by an opening from the rows it was opened from: an
  // image the module had no room for asks for none, or every request to come
  // opened the database again, seconds each, for the reload still owed.
  const unmade = image && wrote === 0;
  const again = (reload && !unmade) || compacted > 0;
  if (again) s.reloadAsked = true;
  const next = swept.more ? now : sooner(image ? null : at, sweepAt(fennec, s, now, options));
  const done = { swept: swept.rows, more: swept.more, image: compacted || (image ? wrote : 0), reload: again, refused: unmade, next: null, error: null };
  // Asked even with nothing next: the alarm that rang is forgotten, or
  // `schedule` took it for one still set, and set none again. Its failure
  // -- `getAlarm`, read on every alarm that wakes an evicted object, or
  // `setAlarm` -- is answered, not thrown: thrown, the database was let go
  // of by a handler that took it for storage failing, while requests held
  // it with their writes on their way.
  try {
    done.next = await arm(storage, next === null ? null : Math.max(next, now), every, true, now);
  } catch (e) {
    done.error = e;
  }
  return done;
}

const clock = (fennec) => fennec.now?.() ?? Date.now();

/** The sooner of two times, either of which may be null for never. */
const sooner = (a, b) => (a === null ? b : b === null ? a : Math.min(a, b));

/**
 * A timestamp as the module writes it, in milliseconds; `NaN` past the
 * dates JavaScript has. A year past 9999 is written in five digits or
 * more, `10000-01-01T00:00:00Z`, and one before year 0 with a sign, four
 * wide with it -- `-001-01-01T00:00:00Z`, `-1199-...` -- which `Date.parse`
 * reads as `NaN`; ECMAScript's own form of either is six digits and a sign.
 */
function time(text) {
  const wide = /^([+-]?)(\d+)-/.exec(text);
  if (!wide || (wide[1] === '' && wide[2].length === 4)) return Date.parse(text);
  // `-000000` is no year to ECMAScript: year 0 is `+000000`.
  const sign = wide[1] === '-' && Number(wide[2]) !== 0 ? '-' : '+';
  return Date.parse(`${sign}${wide[2].padStart(6, '0')}${text.slice(wide[0].length - 1)}`);
}

/**
 * The record bytes the module holds, those of versions no read reaches, the
 * vectors in its indexes, and how many of them `log` bytes of writes could
 * be, were they all documents of that index's: how many they are, nothing
 * says.
 */
function held(fennec, log = 0) {
  const mem = { bytes: 0, dead: 0, vectors: 0, within: 0 };
  for (const c of fennec.stats?.() ?? []) {
    mem.bytes += c.bytes;
    mem.dead += c.dead_bytes;
    for (const { count, dim } of c.vector_indexes ?? []) {
      if (count === 0) continue;
      mem.vectors += count;
      mem.within += Math.min(count, Math.floor(log / Math.max(4 * dim, (c.bytes - c.dead_bytes) / c.documents)));
    }
  }
  return mem;
}

/** Each graph's collection, its live vectors and its retired ones, and what building it again links, in vectors of 128 dimensions. */
function graphs(fennec) {
  const out = [];
  const schemas = fennec.schemas();
  for (const { name, vector_indexes } of fennec.stats?.() ?? []) {
    for (const { field, count, dim, arena_bytes, precision } of vector_indexes ?? []) {
      const { index } = schemas.find((c) => c.name === name).fields.find((f) => f.name === field);
      // The bytes the graph keeps of a vector, live or retired. By `quant=bit`
      // they are not a number of its own: such a graph is left as it is.
      const each = /quant=bit/.test(index) ? Infinity : /quant=int8/.test(index) ? dim + 4 : dim * (precision === 'f16' ? 2 : 4);
      out.push({ name, count, retired: arena_bytes / each - count, links: (count * (512 + dim)) / 640 });
    }
  }
  return out;
}

/**
 * A collection with a worn graph (`WEAR`), and what building it again links;
 * null when there is none. Asked as an image is taken, which holds the graph
 * so.
 */
const worn = (fennec) => graphs(fennec).find(({ name, count, retired }) => retired >= WORN && retired > count * WEAR && NAME.test(name)) ?? null;

/** Builds the graph the last image was found to hold worn, and stores the database with it: resolves to the bytes, 0 where the module refused it. */
async function rebuilt(s) {
  const { name } = s.worn;
  // Tried once an image: the next one finds it worn again.
  s.worn = null;
  try {
    s.fennec.run(`compact ${name}`);
  } catch {
    // No room for the new graph beside the old: the database stands as it did.
    return 0;
  }
  take(s.fennec, s);
  const b = s.next;
  kick(s);
  return b.done;
}

/** What an opening pays for the writes after the image, in rows read, for a new one to be worth its price (`WRITTEN`). */
const worth = (s) => Math.sqrt(2 * WRITTEN * (s.sql ? s.pieces[0] + 3 : 2 * s.pieces[0] + 2));

/**
 * Whether an image is owed, and a reload, for what the module holds
 * (`mem`), and when an image will be that only its price owes yet (`at`,
 * null when it does not). What storage holds dead is the module's dead less
 * what the stored image left out: an image holds the live records alone,
 * and every write after it lands in the module and in storage alike.
 */
function owed(s, mem, now, { min = FLOOR, every = EVERY }) {
  const log = s.log + (s.next?.logBytes ?? 0);
  const dead = Math.max(0, mem.dead - s.deadAtImage);
  const reload = mem.dead >= Math.min(Math.max(mem.bytes * RELOAD_SHARE, RELOAD_MIN), RELOAD_MAX);
  const paid = s.paid + Math.max(0, mem.vectors - s.vectors);
  const at = paid >= worth(s) ? Math.max(now, s.imagedAt + every) : null;
  const image =
    !!s.next?.image ||
    s.torn ||
    log >= Math.max(min, s.image * LOG_SHARE) ||
    dead >= Math.max(DEAD_MIN, (s.image + log) * DEAD_SHARE) ||
    at === now ||
    // Restored from an image and the writes after it, a module holds
    // those writes' dead versions again: the reload needs a new image.
    (reload && !s.reloadAsked && log > 0);
  return { image, reload: reload && !s.reloadAsked, at };
}

/**
 * A name FennecQL reads, as its lexer does (`is_alphabetic` or `_`, then
 * `is_alphanumeric` or `_`): the sweep's statements name collections and
 * fields as text. ASCII alone, a collection `müşteri` or a field `zamanı`
 * was never swept nor its rows' times asked, kept for good.
 */
const NAME = /^[\p{Alphabetic}_][\p{Alphabetic}\p{N}_]*$/u;

const UNIT = { ms: 1, s: 1_000, m: 60_000, h: 3_600_000, d: 86_400_000 };

/**
 * The collections whose rows expire: their field and its `@ttl`, from the
 * schemas the module answers. The duration alone is read: a `@ttl` told with an
 * option after it would else be one no alarm is set for, its rows kept for good.
 */
function expiring(fennec) {
  const out = [];
  for (const c of fennec.schemas()) {
    if (!NAME.test(c.name)) continue;
    for (const f of c.fields) {
      const m = /^ttl\(([0-9]+)(ms|s|m|h|d)\b/.exec(f.index);
      if (m && NAME.test(f.name)) out.push({ name: c.name, field: f.name, ttl: Number(m[1]) * UNIT[m[2]] });
    }
  }
  return out;
}

/**
 * The words FennecQL reads as a value or an operator where a field stands:
 * a schema takes each as a field's name, and a statement can only name it
 * after its collection's alias, which no `del` takes.
 */
const VALUE = /^(?:not|null|true|false)$/i;

/**
 * How the sweep's statements name a collection and its field: with the
 * words that may be left out, `from` and `by`, since either name may be a
 * word of the language. `del from`, `order by` and the rest read them so:
 * tried over every word the parser knows, as each name and as both. Without,
 * a collection `from` or a field `by` was never swept, its rows kept for good.
 */
function naming({ name, field }) {
  const apart = VALUE.test(field);
  return {
    at: apart ? `e.${field}` : field,
    get: (what) => (apart ? `select e.${what} from ${name} e` : `get from ${name} select ${what}`),
    apart,
  };
}

/** The databases whose sweep was refused, said once each. */
const refusedSweep = new WeakSet();

/**
 * `fn` over one collection: refused, the others are swept all the same, and
 * the alarm set for them. The storage has no part in it, and a module that
 * stopped says so at the next call.
 */
function apiece(fennec, { name, field }, fn) {
  try {
    fn();
  } catch (e) {
    if (!refusedSweep.has(fennec)) console.error(`fennecdb: the rows of ${name} past their time (${field}) are not swept: ${e?.message ?? e}`);
    refusedSweep.add(fennec);
  }
}

/**
 * Deletes the rows past their time by `grace`, `sweep` at most, a batch a
 * statement: `expired()` reads the rows a `del` otherwise leaves out, and
 * `order` on the field walks its index to the batch and stops, where the
 * range alone gathered every row past its time again for each batch. No
 * new export of the module: the server's `Database::expired` and `sweep`
 * are native, and FennecQL says the same in the module as it is.
 *
 * Where a `del` cannot name the field (`VALUE`) the rows are read first and
 * deleted by id: 2.2 ms for 1 000 of 100 000 where the one statement took 1.0.
 *
 * A time goes in as its milliseconds: written as a text, one before year 0
 * -- a `@ttl` of 800 000 days before now -- names none and is refused.
 */
function sweep(fennec, now, { grace = GRACE, sweep: most = SWEEP } = {}) {
  const collections = expiring(fennec);
  let rows = 0;
  let more = false;
  for (const c of collections) {
    apiece(fennec, c, () => {
      const { at, get, apart } = naming(c);
      const cut = [now - c.ttl - grace];
      const stale = `where expired() and ${at} <= $1`;
      for (;;) {
        const n = Math.min(BATCH, most - rows);
        if (n <= 0) {
          more ||= fennec.rows(`${get('id')} ${stale} limit 1`, cut).length > 0;
          break;
        }
        const { count } = apart
          ? fennec.run(`del from ${c.name} where expired() and id in $1`, [fennec.rows(`${get('id')} ${stale} order by ${at} limit $2`, [...cut, n]).map((r) => r.id)])
          : fennec.run(`del from ${c.name} ${stale} order by ${at} limit $2`, [...cut, n]);
        rows += count;
        if (count < n) break;
      }
    });
  }
  return { rows, more, expiring: collections.length > 0 };
}

/**
 * When the first row not yet deleted would be swept, `every` after the
 * last sweep at the soonest; null when no row will be. The rows past their
 * time come first in their field's order, the living after them: a step of
 * the index each, the nulls -- which never expire -- left out by `>`.
 */
function sweepAt(fennec, s, now, { grace = GRACE, every = EVERY } = {}) {
  let next = null;
  for (const c of expiring(fennec)) {
    apiece(fennec, c, () => {
      const { at: field, get } = naming(c);
      const [row] = fennec.rows(`${get(c.field)} where expired() order by ${field} limit 1`);
      const first = row ?? fennec.rows(`${get(c.field)} where ${field} > $1 order by ${field} limit 1`, [now - c.ttl])[0];
      if (!first) return;
      let at = time(first[c.field]) + c.ttl + grace;
      // A time JavaScript has no date for: once `NaN`, every collection's
      // next time after it compared false, and the alarm was set at `NaN`.
      // Past its time, such a row is due now: passed over, the rows past
      // their time after it were never swept. A living one is millennia off.
      if (!Number.isFinite(at)) {
        if (!row) return;
        at = now;
      }
      if (next === null || at < next) next = at;
    });
  }
  if (next === null) return null;
  return Math.max(next, (s?.sweptAt ?? -Infinity) + every);
}

/**
 * The alarm each storage has set, as far as this module knows: read once
 * (`getAlarm`, a read, not a row written), then kept, and set one call at
 * a time, so requests that come due together set it once.
 */
const alarms = new WeakMap();

/**
 * Sets the alarm at `at` unless one is set no later than `slack` after it;
 * resolves to the alarm set, null with `at` null. From `maintain`
 * (`ringing`), one set at or before `now` is the one that rang: an alarm's
 * handler reads none (`getAlarm` answers null while it runs, until one is
 * set again). Elsewhere one past is read again: it may be about to ring,
 * or gone, its handler having failed every retry.
 */
function arm(storage, at, slack, ringing, now) {
  let a = alarms.get(storage);
  if (!a) alarms.set(storage, (a = { at: undefined, turn: Promise.resolve() }));
  const run = a.turn.then(async () => {
    if (!storage.setAlarm) return null;
    if (ringing && a.at != null && a.at <= now) a.at = null;
    if (a.at === undefined || (a.at !== null && a.at < now)) a.at = (await storage.getAlarm?.()) ?? null;
    if (at === null || !Number.isFinite(at)) return null;
    if (a.at !== null && a.at <= at + slack) return a.at;
    await storage.setAlarm(at);
    a.at = at;
    return at;
  });
  a.turn = run.catch(() => {});
  return run;
}

/** For object.js alone, whose net sets an alarm of its own: one no later than `at`, kept in the record the library's own are. */
export const alarmBy = (storage, at) => arm(storage, at, 0, false, Date.now());

/** The alarm that rang is set no more: what is, is read again. For a handler that sets the next without `maintain`. */
export function rang(storage) {
  const a = alarms.get(storage);
  if (a) a.at = undefined;
}

// ------------------------------------------- a database its memory is short of
//
// For object.js alone (`#restored`), and in no .d.ts. A module takes a write
// only where what is stored would open again in its memory (`opens_again`,
// crates/fennec-wasm/src/object.rs), but a database may be larger than that: a
// class's memory lowered, a shape the count is short of. 3 000 vectors of 768
// dimensions, 60 MB of them stored and 9.4 alive, open in no 64 MiB; opened in a larger one and compacted, they do.

/**
 * What the database just opened holds that is not alive: null for nothing, or
 * `links`, what linking its graphs without their retired vectors takes, in
 * vectors of 128 dimensions, 0 where they hold none and an image alone leaves
 * the rest out; and `linked`, at most what the opening linked.
 */
export function loose(fennec) {
  const { log } = kept.get(fennec);
  const all = graphs(fennec);
  const worn = all.some(({ retired }) => retired >= 1);
  if (log === 0 && held(fennec).dead === 0 && !worn) return null;
  const links = all.reduce((n, g) => n + g.links, 0);
  return { links: worn ? links : 0, linked: log ? links : 0 };
}

/** An image of the database as it stands, stored whatever is owed: resolves to its bytes, 0 where the module had no room for it. */
export async function imageNow(fennec) {
  const s = kept.get(fennec);
  // As `stateOf` sets it, which nothing called yet.
  s.piece ||= s.sql ? ROW : PIECE;
  const b = batch(s);
  whole(b);
  kick(s);
  return b.done.then((n) => (b.image ? n : 0));
}

/**
 * Every collection compacted and the database stored so: resolves to its
 * bytes. Its journal is off meanwhile, what it held taken first: the compact's
 * own image was handed over whole, in the module and in the isolate at once,
 * where one asked for after comes a mebibyte at a time.
 */
export async function compacted(fennec) {
  take(fennec, kept.get(fennec));
  fennec.journal(false);
  try {
    fennec.run('compact');
  } finally {
    fennec.journal();
  }
  return imageNow(fennec);
}

/**
 * Whether the bytes stored now were refused the memory their database is held
 * to, as `setShort` said: null, or `tried`, how often a compact of them was
 * begun, and `at`, when the last was. Kept in storage, since the event that finds
 * out may be ended for its processor time before it is done: the next goes on
 * from there. By their number, so that whatever is stored after is tried afresh.
 */
export function shortOf({ sql }, key = 'fennec') {
  const t = `${key}:short`;
  if (![...sql.exec("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?", t).raw()].length) return null;
  const [[stored, tried, at]] = [...sql.exec(`SELECT stored, tried, at FROM ${table(key, 'short')}`).raw()];
  return stored === (keptRows(sql, key)?.length ?? 0) ? { tried, at } : null;
}

/** Says so of the bytes stored now, or, `tried` null, no more of any; durable once it resolves. */
export async function setShort(storage, tried, key = 'fennec') {
  const { sql } = storage;
  const t = table(key, 'short');
  storage.transactionSync(() => {
    sql.exec(`CREATE TABLE IF NOT EXISTS ${t} (id INTEGER PRIMARY KEY, stored INTEGER NOT NULL, tried INTEGER NOT NULL, at INTEGER NOT NULL)`);
    sql.exec(`INSERT OR REPLACE INTO ${t} (id, stored, tried, at) VALUES (1, ?, ?, ?)`, tried === null ? -1 : (keptRows(sql, key)?.length ?? 0), tried ?? 0, Date.now());
  });
  await storage.sync();
}

// ------------------------------------------------------------------ copies
//
// The rows storage holds are, end to end, the bytes a `.fennec` file holds:
// an image, then the writes since. So a copy of the database is those rows
// as one object in an R2 bucket, which `fennec` and `fennec-server` open as
// any file, and which an object takes in as its own: another one, or the
// same once its class was deleted and its storage with it.

/** How often `copyTo` begins at most, a new image having dropped the rows it was reading. */
const TRIES = 4;

/**
 * Copies the database `persist` keeps in `storage` into `bucket`, an R2
 * bucket's binding, as the object `object`: every write made before the
 * call, in the bytes a `.fennec` file holds. Resolves to what the bucket's
 * `put` does, its `size` and `etag` among it. An object of that name stands
 * as it was until the whole copy is in its place.
 *
 * Requests run on meanwhile: the rows are read one at a time, each once the
 * bucket took the one before, and a write stored after the copy began is no
 * part of it. A new image drops the rows it replaces, and the copy then
 * begins again from the new ones.
 */
export async function copyTo(fennec, storage, bucket, object, options = {}) {
  const stored = persist(fennec, storage, options);
  const s = kept.get(fennec);
  await stored;
  for (let tries = 1; ; tries++) {
    const copy = s.sql ? standingRows(s) : await keptValues(storage, s.key);
    try {
      return await send(bucket, object, copy.length, copy.parts());
    } catch (e) {
      // The bucket's own failure, but where the generation read is no
      // longer the one stored.
      if (tries === TRIES || s.failed || s.gen === copy.at.gen) throw e;
    }
  }
}

/** Puts `parts`, `length` bytes in all, into `bucket` as `object`; resolves to what its `put` does. */
async function send(bucket, object, length, parts) {
  // R2 takes a stream only where it is told the length first.
  const { readable, writable } = new FixedLengthStream(length);
  const writer = writable.getWriter();
  let failed = null;
  const sent = (async () => {
    for await (const part of parts) await writer.write(part);
    await writer.close();
  })().catch((e) => {
    failed ??= e;
    return writer.abort(e).catch(() => {});
  });
  try {
    return await bucket.put(object, readable);
  } catch (e) {
    // What stopped the rows, where that is what failed the put; and none of
    // them is read on for a put that failed by itself.
    const why = (failed ??= e);
    await writer.abort(why).catch(() => {});
    await sent;
    throw why;
  }
}

/**
 * Takes the copy `object` of `bucket` in as this object's database, kept
 * under `key` of `storage`: what `copyTo` put there, or any `.fennec` file,
 * a server's among them. Resolves to false where the bucket holds none, and
 * to true once the database is stored; later `persist` calls go on from it.
 *
 * Into an empty object alone, as the copy would replace what is there:
 * `fennec` just opened with nothing written into it, and nothing kept under
 * `key` but an empty database. A copy that is no database, or is cut short,
 * stores nothing and leaves `fennec` empty.
 *
 * The database has a history of its own from here on, as a backup a server
 * restores has (`fennec_core::history`). One copy may be taken into two
 * objects, or into one while the object it was made of writes on, and both
 * then give their next writes the same change numbers: only the history
 * tells a replica of the one, or a cursor into it, from the other's.
 *
 * Every other call on `fennec` is refused meanwhile, so an object calls this
 * with every other event held back (`blockConcurrencyWhile`), as it does
 * `restore`, and catches a rejection in there: one thrown out of that
 * callback resets the object.
 */
export async function takeFrom(fennec, storage, bucket, object, options = {}) {
  const { key = 'fennec', piece } = given(options);
  const was = kept.get(fennec);
  if (released.has(fennec) || was?.failed) return refused(was ?? { key, released: true });
  if (was) await settled(was);
  // An empty database may be kept already: `persist`, called after a read
  // of an object just made, stores one.
  const holds =
    was?.key === key ? false : storage.sql ? generations(storage.sql, key).length > 0 : (await storage.get(meta(key))) != null;
  const written = () => new Error(`fennecdb: ${object} is taken into an empty object, and this one holds a database under ${key}`);
  if (holds || fennec.changeSeq !== 0 || kept.get(fennec) !== was) throw written();
  const s = Object.assign(state(fennec, storage, key), { taking: object, failed: new Error('taking a copy in') });
  kept.set(fennec, s);
  try {
    const found = await bucket.get(object);
    let body = found?.body;
    const parts = async function* () {
      // Read again where the load needs collation data the module has to be
      // handed first: the same copy, not one put over it since.
      const from = body ?? (await bucket.get(object, { onlyIf: { etagMatches: found.etag } }))?.body;
      body = null;
      if (!from) throw new Error(`fennecdb: ${object} was replaced while it was taken in`);
      yield* from;
      // A statement run meanwhile, whose write the load would take away.
      if (fennec.changeSeq !== 0) throw written();
    };
    if (found) await load(fennec, found.size, parts);
    if (s.released) throw failure(s);
    if (!found) {
      if (was) kept.set(fennec, was);
      else kept.delete(fennec);
      return false;
    }
  } catch (e) {
    // The next `persist` stores an image of whatever the database is then.
    if (!s.released) kept.delete(fennec);
    throw e;
  }
  fennec.journal();
  const [fresh] = crypto.getRandomValues(new BigUint64Array(1));
  Object.assign(s, { taking: null, failed: null, fork: { fresh: fresh || 1n, from: fennec.changeSeq }, piece: piece ?? (s.sql ? ROW : PIECE) });
  const b = batch(s);
  whole(b);
  kick(s);
  await b.done;
  // A replica's file: the module takes no write into a database that
  // follows a primary, and the image stored, which follows none, is what
  // tells it that this one no longer does.
  if (s.fork.followed) Object.assign(s, await loaded(fennec, storage, key), { fork: null });
  return true;
}

/**
 * An image's head: its signature, then the counter's record -- its kind,
 * the counter, the length of the records after it, in 1, 8 and 8 bytes.
 */
const HEAD = 8 + 17;

/**
 * The file's records met here, `[kind][collection][length]` and a body, by
 * kind (`REC_*` in crates/fennec-core/src/engine.rs): an index made over a
 * collection already there, the history a database's writes are of, a block
 * of other records. A kind's high bit says its record carries a checksum,
 * four bytes after a claim of one to four, by the two bits under it, which
 * the length counts.
 */
const INDEXED = 5;
const HISTORY = 8;
const BLOCK = 9;
const CHECKED = 0x80;
const kindOf = (b) => (b & CHECKED ? b & 0x1f : b);
const claimOf = (b) => (b & CHECKED ? 5 + ((b >> 5) & 3) : 0);

/**
 * Whether a write among `bytes`, records as the module drained them, made an
 * index over rows already there, by itself or in a block. Asked at every
 * flush, so it reads the records' heads with nothing made for them: 10 ns a
 * record, where a function that answered each number and where it ends took
 * 500. Of drained writes alone, never of a stored row: that one may begin
 * inside a record, whose bytes read as heads -- tabs, say, blocks in blocks --
 * overflowed the stack. A block holds no other, and nothing past its end is
 * read as its.
 */
function indexes(bytes, at = 0, end = bytes.length, inBlock = false) {
  while (at < end) {
    const kind = bytes[at++];
    // The collection, passed over, then the length: seven bits a byte, the
    // last byte under 128.
    while (bytes[at++] >= 128);
    let length = 0;
    for (let m = 1, b = 128; b >= 128; m *= 128) length += ((b = bytes[at++]) & 127) * m;
    const body = at;
    at += length;
    if (kindOf(kind) === INDEXED) return true;
    if (kindOf(kind) === BLOCK && !inBlock && indexes(bytes, body, Math.min(end, at - claimOf(kind)), true)) return true;
  }
  return false;
}

/**
 * An image's parts with the fork the database took as it was taken in: the
 * module has no call to take one, so until it is opened from an image that
 * holds the fork, each image it makes is given it here.
 */
function* forked(parts, fork) {
  let first = true;
  for (const part of parts) {
    if (first) yield* withFork(part, fork);
    else yield part;
    first = false;
  }
}

/**
 * The first part of an image, in two: its head and the history it says,
 * with a history of its own after `from` added to the lineage, then the
 * records after them. The same bytes each time for one fork. An id keeps the
 * top half of the lineage's first, which names the database it was made as,
 * over the bottom half of `fresh`, and is `fresh` whole where there is none
 * (`History::fork_id`, `History::forked`). `fork.followed` is set where the
 * image says it follows a primary: a replica's.
 */
function withFork(part, fork) {
  const { fresh, from } = fork;
  const view = new DataView(part.buffer, part.byteOffset, part.byteLength);
  const sums = (part[HEAD] & CHECKED) !== 0;
  const lineage = [];
  let rest = HEAD;
  if (kindOf(part[HEAD]) === HISTORY) {
    // Of no collection; its body whether the database follows a primary,
    // how many histories, and `[id][from]` for each.
    let at = HEAD + 2;
    const number = () => {
      for (let n = 0, m = 1; ; m *= 128) {
        const b = part[at++];
        n += (b & 127) * m;
        if (b < 128) return n;
      }
    };
    const length = number();
    rest = at + length;
    if (part[at++] !== 0) fork.followed = true;
    for (let left = number(); left > 0; left--) {
      at += 8;
      lineage.push([view.getBigUint64(at - 8, true), number()]);
    }
  }
  let id = fresh;
  if (lineage.length > 0) {
    const top = (lineage[0][0] >> 32n) << 32n;
    let low = (fresh & 0xffffffffn) || 1n;
    while (lineage.some(([held]) => held === (top | low))) low = (low % 0xffffffffn) + 1n;
    id = top | low;
  }
  lineage.push([id, from]);
  const body = [0, ...uvarint(lineage.length)];
  for (const [id, from] of lineage) body.push(...littleEndian(id, 8), ...uvarint(from));
  // Framed as the module framed the records after it: with a checksum, and
  // a claim of 0 before it, but by a module from before there were any.
  const record = sums ? [HISTORY | CHECKED, 0, ...uvarint(body.length + 5), ...body, 0] : [HISTORY, 0, ...uvarint(body.length), ...body];
  if (sums) record.push(...littleEndian(BigInt(crc32c(record)), 4));
  const head = new Uint8Array(HEAD + record.length);
  head.set(part.subarray(0, HEAD));
  head.set(record, HEAD);
  const length = view.getBigUint64(HEAD - 8, true) + BigInt(record.length - (rest - HEAD));
  new DataView(head.buffer).setBigUint64(HEAD - 8, length, true);
  return [head, part.subarray(rest)];
}

/** `n` as the file writes a number: seven bits a byte, the lowest first. */
function uvarint(n) {
  const out = [];
  for (; n >= 128; n = Math.floor(n / 128)) out.push((n % 128) | 128);
  return [...out, n];
}

const littleEndian = (n, bytes) => Array.from({ length: bytes }, (_, i) => Number((n >> BigInt(8 * i)) & 0xffn));

/** CRC-32C, a record's checksum, a bit at a time: over the tens of bytes of a history alone. */
function crc32c(bytes) {
  let c = -1;
  for (const b of bytes) {
    c ^= b;
    for (let k = 0; k < 8; k++) c = (c >>> 1) ^ (c & 1 ? 0x82f63b78 : 0);
  }
  return ~c >>> 0;
}

// ------------------------------------------------------------- the flushes

function state(fennec, storage, key) {
  return {
    fennec, storage, key, sql: !!storage.sql, piece: 0,
    gen: null, image: 0, log: 0, pieces: [0, 0], torn: false,
    next: null, flushing: null, failed: null,
    // Let go of (`release`): it refuses everything, as a failed one does.
    released: false,
    // For `takeFrom`: the copy on its way into the database, refused
    // everything meanwhile; and the fork it took once in, which every
    // image is given till the database is opened from one.
    taking: null, fork: null,
    // For `maintain`: the dead record bytes the module held when the
    // stored image was taken, which the image left out (`deadAtImage`);
    // when it last swept; whether it has asked for a reload; whether the
    // object sets an alarm for it (`schedule`), which moves the fold out
    // of requests.
    deadAtImage: 0, sweptAt: -Infinity, reloadAsked: false, alarmed: false,
    // And whether the next one's price is paid (`worth`): the rows and vectors
    // of writes after the image the opening read and linked, the vectors in
    // the indexes at that opening or as the image was taken, those in the
    // image's graphs, and when this object wrote it; and a graph found worn
    // as it did (`worn`), for `maintain` to build again.
    paid: 0, vectors: 0, graphs: 0, imagedAt: -Infinity, worn: null,
  };
}

/** The database's state, made -- its journal started, an image due -- when new to `key`. */
function stateOf(fennec, storage, options) {
  const { key = 'fennec', piece } = given(options);
  let s = kept.get(fennec);
  // A database let go of stays so, under any key and if it had no state:
  // a state made afresh would have written an image.
  if (released.has(fennec)) {
    s ??= Object.assign(state(fennec, storage, key), { released: true, failed: new Error('released') });
    return [s, false];
  }
  // One taking a copy in is refused under any key too: a state made afresh
  // would have stored the database the copy then replaces.
  if (s?.taking) return [s, false];
  const fresh = s?.key !== key;
  if (fresh) {
    fennec.journal();
    s = state(fennec, storage, key);
    kept.set(fennec, s);
    whole(batch(s));
  }
  s.piece = piece ?? (s.sql ? ROW : PIECE);
  return [s, fresh];
}

const failure = (s) =>
  s.released
    ? new Error(`fennecdb: ${s.key} was let go of (release): open it again and restore`)
    : s.taking
      ? new Error(`fennecdb: ${s.key} is taking ${s.taking} in (takeFrom): nothing else runs on it until it has`)
      : new Error(`fennecdb: ${s.key} was not stored, and the database holds writes its storage does not: open it again and restore`, {
          cause: s.failed,
        });

/** Resolves once no flush of `s` is under way; a refused one is let go of at once. */
async function quiet(s) {
  while (s.flushing) await s.flushing;
}

/**
 * The rejection of a call on a failed or released database, once the
 * flush under way has settled: a caller that lets the database go on it
 * and opens another reads all the first one stored, and no write of the
 * first lands after the second's. Refused at once, the call answered while
 * a KV flush still put its pieces, which would have landed after the
 * restore its caller went on to.
 */
const refused = (s) =>
  quiet(s).then(() => {
    throw failure(s);
  });

/**
 * What a flush that failed past its commit throws, `e` its cause: marked
 * here, where that is known, or whoever calls has to infer it. An object
 * that read it off a failed `sync` alone told a client to send again a write
 * it had stored, twice: the module had stopped between the two, and a
 * database taken in from a copy synced a storage it did not watch.
 */
const past = (e) => Object.assign(new Error(e?.message || String(e), { cause: e }), { outcome: 'unknown' });

/** The flush the writes drained now go out with, made when none waits; `committed` once the storage was handed them. */
function batch(s) {
  if (s.next) return s.next;
  const b = { image: null, log: [], logBytes: 0, committed: false };
  b.done = new Promise((res, rej) => Object.assign(b, { res, rej }));
  // Rejected with no call left to wait for it, it is no unhandled error.
  b.done.catch(() => {});
  s.next = b;
  return b;
}

/**
 * An image due in `b`, taken at the flush, unless a `compact`'s waits
 * there: it holds whatever writes `b` holds, which stay beside it for the
 * flush to append should the module have no room for it (`imageOf`).
 */
function whole(b) {
  b.image ??= true;
}

/** The writes since the last drain into the flush `into()` gives; false when there were none. */
function absorb(fennec, into) {
  const { replace, bytes } = fennec.drain();
  if (!replace && bytes.length === 0) return false;
  const b = into();
  // A `compact`'s image, which the writes after it follow.
  if (replace) Object.assign(b, { image: bytes, log: [], logBytes: 0 });
  else {
    b.log.push(bytes);
    b.logBytes += bytes.length;
  }
  return true;
}

const take = (fennec, s) => absorb(fennec, () => batch(s));

/** Resolves once what was drained so far is stored, rejects when it was not. */
function settled(s) {
  if (s.next) return s.next.done;
  if (s.flushing) return s.flushing.then(() => {
    if (s.failed) throw failure(s);
  });
  return Promise.resolve();
}

/**
 * The flush waiting, out now unless the one before is not yet durable:
 * then once it is, with every write drained meanwhile. Waited out with a
 * timer instead, a turn of the event loop for the requests sent to land,
 * a lone write took 3.2 ms under `wrangler dev` against 1.4; waiting for
 * the flush before costs nothing the output gate did not.
 */
function kick(s) {
  if (s.flushing || !s.next) return;
  const b = s.next;
  s.next = null;
  // Synchronous through SQL: the rows are written before `persist`
  // returns, so nothing runs between the drain and them.
  const run = (async () => {
    if (s.failed) throw failure(s);
    absorb(s.fennec, () => b);
    if (s.torn || (b.image === null && folds(s, b))) whole(b);
    // Writes may follow the generation this state stored or restored --
    // none before its first image, and not one a crash cut, whose torn
    // write the next would be read back as the rest of.
    const appendable = s.gen !== null && !s.torn;
    const n = s.sql ? flushRows(s, b, appendable) : await flushValues(s, b, appendable);
    await s.storage.sync?.();
    return n;
  })();
  const done = run.then(b.res, (e) => {
    const why = b.committed ? past(e) : e;
    s.failed ??= why;
    b.rej(why);
  });
  s.flushing = done;
  done.then(() => {
    s.flushing = null;
    kick(s);
  });
}

/**
 * Whether the writes in `b` go out as a new image rather than after the one
 * stored: they outgrow it, by whom the object lets write its images; or the
 * opening paid an image's price, and no alarm writes one; or one of them
 * made a vector index over rows already there. No image holds that index's
 * graph, and until one does each opening links every vector in it again:
 * 4.3 s over 10 000, 16 over 20 000 on Cloudflare, 0.3 once an image was
 * written. So that one waits for no alarm: an object reset before it rang
 * would take as long to say so.
 */
function folds(s, b) {
  if (s.log + b.logBytes > Math.max(s.image * (s.alarmed ? BACKSTOP : FOLD), FLOOR)) return true;
  if (!s.alarmed && s.paid >= worth(s)) return true;
  for (const bytes of b.log) if (indexes(bytes)) return held(s.fennec).vectors - s.vectors >= worth(s);
  return false;
}

/**
 * No image in `b` after all, the module having had no room for it: its price
 * does not ask for it again at every flush, but once an opening has paid it
 * anew. Asked of the module before the writes are stored: one that stopped as
 * it made the image says so here, with nothing of them kept, and not after.
 */
function imageless(s, b) {
  b.image = null;
  Object.assign(s, { paid: 0, vectors: held(s.fennec).vectors });
}

/**
 * The image from now. The module takes it at the first chunk, which is
 * asked for here -- and refused here, where the module has no room for it
 * -- so nothing lands between the caller's drain and it. A later chunk the
 * module refuses, or the image found cut short at its last, is thrown as
 * the flush writes it, and noted in `b.refused`: it is no failure of the
 * storage, which the flush tells it from (`flushRows`, `flushValues`).
 */
function snapshot(fennec, b) {
  if (!fennec.snapshotChunks) return [fennec.snapshot()];
  const it = fennec.snapshotChunks();
  const first = it.next();
  return (function* () {
    if (first.done) return;
    yield first.value;
    try {
      yield* it;
    } catch (e) {
      b.refused = true;
      throw e;
    }
  })();
}

/**
 * The image a flush writes, the writes that follow it, and where the module
 * stands as it is taken (`as`): the dead record bytes the image leaves out,
 * the vectors in the graphs it holds, and one of those worn. An image taken
 * now holds the live records alone, so every dead byte the module holds is
 * one storage no longer does; a `compact`'s has its collections' dead taken
 * out of the module too, and leaves the rest in the image, so storage holds
 * what the module does.
 *
 * Null where the module has no room for the image taken now (no room for
 * a graph's record) and the writes can follow the generation stored
 * (`appendable`): `b` holds them as drained, and the flush appends them, as
 * `persist`'s fold in a page does. Thrown, the writes drained were
 * nowhere, and the flush failed the object: every request after refused
 * until it was opened again. An image taken now holds the writes `b`
 * does, which stay in `b` until it is written whole, for a later chunk the
 * module refuses (`snapshot`).
 */
function imageOf(s, b, appendable) {
  // The writes the image holds, kept beside it until it is taken.
  absorb(s.fennec, () => b);
  const own = (parts) => (s.fork ? forked(parts, s.fork) : parts);
  // Read before the snapshot, which takes the database as it stands.
  const { dead, vectors } = held(s.fennec);
  const as = { deadAtImage: dead, graphs: vectors, worn: worn(s.fennec) };
  if (b.image !== true) {
    // An index made since the `compact`, in what it drained with it or
    // after, is in no graph of that image: none is counted then, which owes
    // the next one.
    const made = indexes(b.image, HEAD) || b.log.some((bytes) => indexes(bytes));
    return [own([b.image]), b.log, b.logBytes, { ...as, deadAtImage: 0, graphs: made ? 0 : vectors }];
  }
  let parts;
  try {
    parts = snapshot(s.fennec, b);
  } catch (e) {
    if (!appendable) throw e;
    imageless(s, b);
    return null;
  }
  return [own(parts), [], 0, as];
}

/** `s` standing at the image just written: `at` where it is in storage, `as` the module as it was taken. */
const imaged = (s, at, as) => Object.assign(s, at, as, { vectors: as.graphs, torn: false, paid: 0, imagedAt: clock(s.fennec) });

/**
 * Cuts what it is handed into pieces of at most `size` -- `hint` bytes in
 * all, when known -- handing `emit` each as it fills, a view of a buffer
 * used again after: a mebibyte chunk of an image is half a row. A piece
 * that lies whole in one part is handed over as a view of it, not copied.
 */
function cutter(size, emit, hint = size) {
  const cap = Math.max(1, Math.min(size, hint));
  let held = null;
  let at = 0;
  let total = 0;
  return {
    add(part) {
      total += part.length;
      for (let i = 0; i < part.length; ) {
        const n = Math.min(cap - at, part.length - i);
        if (at === 0 && n === cap) emit(part.subarray(i, i + n));
        else {
          held ??= new Uint8Array(cap);
          held.set(part.subarray(i, i + n), at);
          at += n;
          if (at === cap) {
            emit(held);
            at = 0;
          }
        }
        i += n;
      }
    },
    end() {
      if (at) emit(held.subarray(0, at));
      at = 0;
      return total;
    },
  };
}

// ---------------------------------------------------- a SQLite-backed object

/** The table of generation `gen`, its name quoted: a key is any text. */
const table = (key, gen) => `"${`${key}:${gen}`.replaceAll('"', '""')}"`;

/** The generations kept under `key`, ascending: one, but for a table a crash left. */
function generations(sql, key) {
  const head = `${key}:`;
  const gens = [];
  for (const [name] of sql.exec("SELECT name FROM sqlite_master WHERE type = 'table' AND substr(name, 1, ?) = ?", head.length, head).raw()) {
    const gen = name.slice(head.length);
    if (/^[1-9][0-9]*$/.test(gen)) gens.push(Number(gen));
  }
  return gens.sort((a, b) => a - b);
}

/**
 * Rows of `parts` into table `t`, after the `at` bytes it holds: the
 * writes' (`image` 0) or the image's, `image` then one more than the vectors
 * in its graphs, by which an opening knows how many it linked itself; a
 * version before this one wrote 1. Returns how many rows, and their bytes.
 *
 * A row's id is where its bytes end, so the last one says how much there is
 * to load (`keptRows`). Asked of the rows themselves, the length read every
 * row once more at each opening: 6 822 rows stored were 13 646 read.
 */
function insert(sql, t, image, parts, size, at, hint) {
  let rows = 0;
  const cut = cutter(size, (bytes) => {
    rows++;
    at += bytes.length;
    sql.exec(`INSERT INTO ${t} (id, image, data) VALUES (?, ?, ?)`, at, image, bytes);
  }, hint);
  for (const p of parts) cut.add(p);
  return [rows, cut.end()];
}

function flushRows(s, b, appendable) {
  const { storage, key } = s;
  const { sql } = storage;
  const taken = b.image && imageOf(s, b, appendable);
  if (taken) {
    try {
      return imageRows(s, b, taken);
    } catch (e) {
      // A later chunk the module refused: the transaction rolled back,
      // and the writes the image held follow the generation stored.
      if (!appendable || !b.refused) throw e;
      imageless(s, b);
    }
  }
  if (b.logBytes === 0) return 0;
  const [rows] = storage.transactionSync(() => insert(sql, table(key, s.gen), 0, b.log, s.piece, s.image + s.log, b.logBytes));
  b.committed = true;
  s.log += b.logBytes;
  s.pieces[1] += rows;
  return b.logBytes;
}

/**
 * A new generation in one transaction: the table made and filled, the
 * ones before dropped. Storage that stops part way holds the one before.
 */
function imageRows(s, b, [parts, after, afterBytes, as]) {
  const { storage, key } = s;
  const { sql } = storage;
  const at = storage.transactionSync(() => {
    const before = generations(sql, key);
    const gen = (before.at(-1) ?? 0) + 1;
    const t = table(key, gen);
    sql.exec(`CREATE TABLE ${t} (id INTEGER PRIMARY KEY, image INTEGER NOT NULL, data BLOB NOT NULL)`);
    const [images, image] = insert(sql, t, 1 + as.graphs, parts, s.piece, 0);
    const [logs, log] = insert(sql, t, 0, after, s.piece, image, afterBytes);
    for (const g of before) sql.exec(`DROP TABLE ${table(key, g)}`);
    return { gen, image, log, pieces: [images, logs] };
  });
  b.committed = true;
  imaged(s, at, as);
  return at.image + at.log;
}

/**
 * The rows kept as they stand now, to read across awaits: one at a time by
 * its id, where a cursor left open across one reads whatever a later write
 * left there. The rows stored after this are no part of it.
 */
function standingRows({ storage: { sql }, key, gen, image, log }) {
  const t = table(key, gen);
  const length = image + log;
  const parts = function* () {
    for (let id = 0, left = length, data; left > 0; left -= data.byteLength) {
      const [row] = [...sql.exec(`SELECT id, data FROM ${t} WHERE id > ? ORDER BY id LIMIT 1`, id).raw()];
      if (!row) throw new Error(`fennecdb: ${key} is missing rows of generation ${gen}`);
      [id, data] = row;
      yield data instanceof ArrayBuffer ? new Uint8Array(data) : data;
    }
  };
  return { length, parts, at: { gen } };
}

/** What `persist` keeps under `key` in SQL, to load: `{length, parts, at}`, or null; `at` counted as `parts` is read. */
function keptRows(sql, key) {
  const gen = generations(sql, key).at(-1);
  if (gen === undefined) return null;
  const t = table(key, gen);
  // Each statement is read to its end, not its first row: left part way, it
  // holds the table, and a new image's `DROP TABLE` of it was refused
  // ("database table is locked") under node:sqlite once a restore came
  // before it.
  const [last, before] = [...sql.exec(`SELECT id, length(data) FROM ${t} ORDER BY id DESC LIMIT 2`).raw()];
  if (!last) return null;
  // The last id is the length where the row before it ends where the last
  // begins. A version before this one gave its rows the next number, 1, 2,
  // 3: its table, or one it wrote on after this one, is summed until two
  // rows of this one's end it. A last row of one byte is where both would
  // have it, one past the row before: summed, which is right for either.
  const [end, size] = last;
  const [[length]] = size > 1 && end - (before?.[0] ?? 0) === size ? [[end]] : [...sql.exec(`SELECT sum(length(data)) FROM ${t}`).raw()];
  const at = { gen };
  // Read a row at a time, each copied into the module as it comes.
  const parts = function* () {
    Object.assign(at, { image: 0, log: 0, pieces: [0, 0], graphs: 0 });
    for (const [image, data] of sql.exec(`SELECT image, data FROM ${t} ORDER BY id`).raw()) {
      at[image ? 'image' : 'log'] += data.byteLength;
      at.pieces[image ? 0 : 1]++;
      if (image) at.graphs = image - 1;
      yield data;
    }
  };
  return { length, parts, at };
}

// ------------------------------------------------ a key-value backed object

const meta = (key) => `${key}:meta`;
const prefix = (key, gen, part) => `${key}:${gen}:${part}:`;
const at = (key, gen, part, n) => prefix(key, gen, part) + String(n).padStart(9, '0');

/**
 * `parts` into pieces of generation `gen`'s `part` from piece `first` on;
 * returns `[next piece, bytes]`. Each part's puts are waited for before the
 * next is taken: a part of an image is made in the module as it is asked
 * for, a mebibyte at a time, and made all at once the image did not fit a
 * Worker's 128 MB past 30 000 rows of 128 dimensions.
 */
async function putAll(storage, key, gen, part, first, parts, size, hint) {
  let n = first;
  let writes = [];
  // A copy each: a view would be cloned whole, and the cutter's buffer
  // is written again.
  const cut = cutter(size, (bytes) => writes.push(storage.put(at(key, gen, part, n++), bytes.slice())), hint);
  for (const p of parts) {
    cut.add(p);
    await Promise.all(writes);
    writes = [];
  }
  const bytes = cut.end();
  await Promise.all(writes);
  return [n, bytes];
}

/**
 * Each image goes under a generation of its own and the record saying
 * which generation is whole is written after it, so storage stopped half
 * way holds the last whole one: a Durable Object combines the puts of a
 * call into one atomic write, and this does not lean on it.
 */
async function flushValues(s, b, appendable) {
  const { storage, key } = s;
  if (s.gen === null) s.gen = (await storage.get(meta(key)))?.gen ?? 0;
  const taken = b.image && imageOf(s, b, appendable);
  if (taken) {
    try {
      return await imageValues(s, b, taken);
    } catch (e) {
      // A later chunk the module refused: no record names the pieces the
      // image put, let go of, and the writes it held follow the
      // generation stored.
      if (!appendable || !b.refused) throw e;
      imageless(s, b);
      await drop(storage, key, s.gen + 1);
    }
  }
  if (b.logBytes === 0) return 0;
  const log = await putAll(storage, key, s.gen, 'l', s.pieces[1], b.log, s.piece, b.logBytes);
  const record = { v: 1, gen: s.gen, image: [s.pieces[0], s.image, s.graphs], log: [log[0], s.log + log[1]] };
  // The record is the commit, and a `put` that rejects may have made it.
  b.committed = true;
  await storage.put(meta(key), record);
  Object.assign(s, { log: record.log[1], pieces: [s.pieces[0], log[0]] });
  return log[1];
}

/** The next generation, its image and the writes after it, then the record naming it. */
async function imageValues(s, b, [parts, after, afterBytes, as]) {
  const { storage, key } = s;
  const gen = s.gen + 1;
  const image = await putAll(storage, key, gen, 'i', 0, parts, s.piece);
  const log = await putAll(storage, key, gen, 'l', 0, after, s.piece, afterBytes);
  // The vectors in the image's graphs beside its pieces and bytes, as a row's
  // `image` says them (`insert`): a version before this one wrote the two.
  b.committed = true;
  await storage.put(meta(key), { v: 1, gen, image: [...image, as.graphs], log });
  const before = s.gen;
  imaged(s, { gen, image: image[1], log: log[1], pieces: [image[0], log[0]] }, as);
  // What the generation before held is nothing now: let it go.
  if (before > 0) await drop(storage, key, before);
  return image[1] + log[1];
}

/** Deletes a generation's pieces, 128 keys a call as a Durable Object takes them. */
async function drop(storage, key, gen) {
  for (const part of ['i', 'l']) {
    const keys = [...(await storage.list({ prefix: prefix(key, gen, part) })).keys()];
    for (let i = 0; i < keys.length; i += 128) await storage.delete(keys.slice(i, i + 128));
  }
}

/** Pieces listed a page at a time, about 2 MB: read whole, they stood in the isolate at once. */
const PAGE = 16;

/** What `persist` keeps under `key` as values, to load: `{length, parts, at}`, or null. */
async function keptValues(storage, key) {
  const record = await storage.get(meta(key));
  if (!record) return null;
  const { gen, image, log } = record;
  const parts = async function* () {
    for (const [part, count] of [['i', image[0]], ['l', log[0]]]) {
      for (let n = 0; n < count; ) {
        const page = await storage.list({ prefix: prefix(key, gen, part), start: at(key, gen, part, n), limit: Math.min(PAGE, count - n) });
        const from = n;
        for (const [k, v] of page) {
          if (k !== at(key, gen, part, n)) break;
          yield v;
          n++;
        }
        if (n === from) throw new Error(`fennecdb: ${key} is missing pieces of generation ${gen} (${part})`);
      }
    }
  };
  return { length: image[1] + log[1], parts, at: { gen, image: image[1], log: log[1], pieces: [image[0], log[0]], graphs: image[2] ?? 0 } };
}

/**
 * `fennec.loadParts` where the module's glue has it, and the parts joined
 * and loaded at once where it is older.
 */
async function load(fennec, length, parts) {
  if (fennec.loadParts) return fennec.loadParts(length, parts);
  const bytes = new Uint8Array(length);
  let off = 0;
  for await (const p of parts()) {
    const v = p instanceof ArrayBuffer ? new Uint8Array(p) : p;
    if (off + v.length > length) break;
    bytes.set(v, off);
    off += v.length;
  }
  if (off !== length) throw new Error(`fennecdb: what is kept holds ${off} bytes where ${length} were written`);
  return fennec.loadAsync(bytes);
}
