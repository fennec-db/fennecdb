# @fennecdb/cloudflare

fennecdb in a Cloudflare Durable Object. The database lives in the object's
memory and is kept in its storage the way a file would hold it: an image,
then the writes since. After an eviction or a deploy, the object comes back
with its database.

The shortest way to one is [a whole database behind
HTTP](#a-whole-database-behind-http): a class to export and the Worker in
front of it, which every official client calls as it calls a
`fennec-server`. Under it is a library, for an object that keeps its database
in a way of its own:

```js
import { DurableObject } from 'cloudflare:workers';
import { Fennec } from '@fennecdb/web';
import { maintain, persist, release, restore, schedule } from '@fennecdb/cloudflare';
import wasm from '@fennecdb/web/fennec.wasm';

export class Tenant extends DurableObject {
  #db = null;

  db(ringing = false) {
    // Opened once, with every other event held back while it restores. One
    // that read more writes than an image is worth sets the alarm that
    // writes it -- the alarm itself sees to it below.
    return (this.#db ??= this.ctx.blockConcurrencyWhile(async () => {
      const db = await Fennec.open(wasm);
      const kept = await restore(db, this.ctx.storage);
      if (kept && !ringing) await schedule(db, this.ctx.storage).catch((e) => console.error(e));
      return db;
    }));
  }

  async query(sql, params) {
    const opened = this.db();
    const db = await opened;
    try {
      return db.run(sql, params);
    } finally {
      // Kept before the answer goes -- a statement that failed may follow
      // ones in the same text that wrote -- or let go of: not stored, the
      // database is ahead of its storage, and the next request restores.
      // Refused once nothing of it is on its way to storage, so the next
      // database reads all this one stored.
      const wrote = await persist(db, this.ctx.storage).catch((e) => {
        if (this.#db === opened) this.#db = null;
        throw e;
      });
      // The alarm, once something is due: a row that will expire, an
      // image owed. Nothing else sets it: `setAlarm` is a row written. The
      // write is stored either way, and the next write sets an alarm not
      // set: an error here would have the client send it again.
      if (wrote > 0) await schedule(db, this.ctx.storage).catch((e) => console.error(e));
    }
  }

  async alarm() {
    const opened = this.db(true);
    const db = await opened;
    // Rows past their time deleted, an image when one is worth it, the
    // alarm set again for what comes due next -- or none.
    const done = await maintain(db, this.ctx.storage).catch(async (e) => {
      // Storage failed under it, or its sweep did: let go of, for the try
      // Cloudflare makes next to restore another -- once nothing of this
      // one is on its way to storage, and nothing more will be.
      await release(db);
      if (this.#db === opened) this.#db = null;
      throw e;
    });
    // Stored, but the alarm not set again: thrown, it is tried again.
    if (done.error) throw done.error;
  }
}
```

One object is one database, as a tenant is one file on a fennec-server node:
the object's single thread is the single writer.

- `persist(fennec, storage, { key, piece })` writes the image the first
  time and only the writes since after that, until they outgrow half the
  image (and 64 KiB) and a new image replaces them. It resolves once they
  are durable.
- `restore(fennec, storage, { key })` loads what `persist` kept, and later
  `persist` calls go on from it.
- `schedule(fennec, storage, { quiet, every })`, after a write and once
  after `restore`, sets the object's alarm when maintenance has come due,
  and `maintain(fennec, storage, { grace, every, sweep, min, rebuild })` is
  the alarm's work ([Maintenance](#maintenance)). `due(fennec, storage)`
  says when it next has any, for an object that sets its alarm itself.
- `release(fennec)` lets a database go before the object opens it again:
  nothing it holds is stored after -- one never kept, too, and a `restore`
  into it is refused -- and it resolves once a flush under way has
  settled. A refused `persist`, `checkpoint` or `maintain` likewise
  answers once none is, so the database restored next reads all the first
  stored and is the only one writing.
- `checkpoint(fennec, storage, { key, min })` writes a new image now, the
  graphs in it, when the writes since the last one reach `min` bytes (64
  KiB by default). A start then restores the graph rather than link every
  vector written since -- 0.15 s against 4.1 for the first `near` over 15 000
  rows of 128 dimensions, 5 500 of them written since, on Cloudflare -- and
  reads the image's rows alone.
- `copyTo(fennec, storage, bucket, object)` keeps the stored database as
  one object in R2, and `takeFrom(fennec, storage, bucket, object)` takes
  one into an empty object ([Copies in R2](#copies-in-r2)).

## A whole database behind HTTP

`@fennecdb/cloudflare/object` is an object that is a whole database, and the
Worker in front of a namespace of them. Each name is a database of its own, in
an object of its own, at the path a `fennec-server` that holds many gives it,
`https://<host>/t/<name>`. This is all of `worker.js`:

```js
import { FennecObject, front } from '@fennecdb/cloudflare/object';

export class Tenant extends FennecObject {}

export default front({ object: 'TENANT', token: (env) => env.FENNEC_HTTP_TOKEN });
```

and of `wrangler.jsonc`:

```jsonc
{
  "name": "my-fennec",
  "main": "worker.js",
  "compatibility_date": "2026-09-01",
  "durable_objects": {
    "bindings": [{ "name": "TENANT", "class_name": "Tenant" }]
  },
  "migrations": [{ "tag": "v1", "new_sqlite_classes": ["Tenant"] }]
}
```

```sh
npm install @fennecdb/web @fennecdb/cloudflare    # both of one version
npm install -D wrangler
echo "FENNEC_HTTP_TOKEN=$(openssl rand -hex 32)" > .dev.vars    # for wrangler dev; keep it out of git
npx wrangler dev
```

A client is given its URL and its token, and nothing tells it from a server:

```js
import { connect } from '@fennecdb/web/client';

const db = connect('http://localhost:8787/t/acme', { token });
await db.run('create collection notes (title text @text, n int)');
await db.from('notes').insert({ title: 'a first note', n: 1 });
await db.rows('get notes match title "note"');
```

It answers `/query`, `/batch`, `/_schema`, `/_schema/plan` (`?mode=follow`
too), `/_schema/apply` and `/_health` with the statuses, bodies and headers a
server answers them with; the tests send each request to both and compare. An
`Idempotency-Key` makes a write once, as there, and is kept a day. What a
request wrote is in the object's storage before its answer goes, and so is any
other's write it read. The object's alarm sweeps and keeps the database as
[Maintenance](#maintenance) says.

What else a server does is refused in words (501), never passed over: the
paths of the REST API and `/_call` (a `call` is a statement, sent to
`/query`), change streams (`live(query, cb, { poll: 30000 })` asks again
instead, and each asking is a request: 2 880 a day of a page left open) and
with them a replica in a page or an app that syncs, a write held until it can
be made (`Fennec-Wait`), and the headers of a server with read replicas
(`Fennec-After`, `Fennec-Read`), of which an object has none. A statement run by
the clock, by another's writes or by a webhook is refused as it is defined
(400). [The whole list](https://fennecdb.com/docs/serverless#http-not) says
what to do instead of each.

### Who may ask

`token(env, name)` is the token that may do everything to the database `name`:
one for all, as above, or one for each. It is compared in constant time, and
one that is missing, empty or under 32 bytes lets nobody in, which the Worker's
log says.

`claims(token, name, env)` is asked about any other token. It checks it and
returns the claims of the user it was made for, or `null`. A user may call the
database's named statements with those claims, and nothing else:

```js
import { createRemoteJWKSet, jwtVerify } from 'jose';

const keys = createRemoteJWKSet(new URL('https://auth.example.com/.well-known/jwks.json'));

export default front({
  object: 'TENANT',
  token: (env) => env.FENNEC_HTTP_TOKEN,
  claims: async (token, name) => {
    const { payload } = await jwtVerify(token, keys, {
      issuer: 'https://auth.example.com',
      audience: 'my-app',
      requiredClaims: ['sub', 'exp'],
    });
    // Of this tenant, or nobody here: the signature says who, not where.
    return payload.org_id === name ? payload : null;
  },
  origins: ['https://app.example.com'],
});
```

```js
// Once, with the database's own token:
await db.run(`create statement my_notes($n int = 20) claims (sub text)
  as get notes select id, body where owner = $jwt.sub order by id limit $n`);

// In the page, with the user's:
const { rows } = await connect('https://my-fennec.example.workers.dev/t/acme', { token: session.token }).call('my_notes', { n: 10 });
```

An object has no policy that grants a statement by name, as a server's
`--http-policy` does, so **a user may call every statement the database
holds**. A statement says for itself whom it answers, by `where owner =
$jwt.sub` or `check $jwt.role = 'admin'`; one that reads no claim answers every
user alike. A question only the token's holder may ask is not given a name. Nor
does an object count a user's requests, which a server holds to
`--request-rate`: where that matters, `claims` is the place to ask Cloudflare's
rate limiting binding.

`origins` are the pages that may call, none unless named. Whoever holds the
Durable Object's binding is asked for no token: `front` is the door.

### Limits

| `limits` | unless set | past it |
| --- | ---: | --- |
| `memory` | 64 MiB | what the module's memory may grow to, 24 MiB at least: a write it has no room for is a 507, 8 MiB short of the end, so that the database opens again in it and is read by each of its indexes; reads and deletes go on. One that does not open in it all the same [is compacted in a larger one](#a-database-its-memory-no-longer-opens) |
| `data` | 10 000 000 bytes of live records, a collection counted 1 KiB and 128 bytes a field, a statement 1 KiB and its text five times | a write that adds is a 507; reads, deletes and drops go on |
| a quarter of `data`, beside it | 2 500 000 bytes of `Idempotency-Key`s, each kept a day with its answer: half the token's own, some 15 600, half its users', some 9 300, of which one user has a tenth, some 1 000 | a write under a key is a 507 for whoever is past their share; without a key it is made |
| `answer`, a read's, or in a batch all its reads' together | 1 000 000 bytes | 413; what the batch wrote is kept, and the refusal says so |
| `body` | 1 000 000 bytes | 413; `front` passes on 16 MiB at most, whatever is set |
| `rows` | 1 000 000 examined by one request | 400; a `call` examines 100 000 at most, whatever is set |

```js
export class Tenant extends FennecObject {
  static limits = { data: 40_000_000, memory: 100 << 20 };   // undefined is no limit, for `memory` the isolate's 128 MB
}
```

A 507 says that something is full, and its `quota` says what. With one
(`bytes`: in the body, in `Fennec-Quota` and on an official client's error) it is
`data` or the keys' share of it; with none it is the module's memory, as at a
server past its `--max-memory`.

- With a `quota`: delete rows, or raise `data`. Where its words name
  `Idempotency-Key`s, send the write without one, or raise `data`: the keys
  have a quarter as much.
- With none: delete rows, or raise `memory`. What is deleted may give its room
  back only as the object opens its database again, which it does after a
  sleep. A read refused so asks for less of it.

Cloudflare puts objects of one class into one isolate as it sees fit, and they
share its 128 MB; past it, all of them are reset. An object answers one
request at a time, so `rows` bounds how long the others wait: a million rows
examined were 0.3 to 0.6 s of CPU on an M1, by the filter.

### A database its memory no longer opens

A write is refused before what is stored outgrows `memory`, so this is for a
database that came to its object larger: a class whose `memory` was lowered, a
shape the count is short of. The object then opens it in 112
MiB, held to `memory` as before, compacts it, stores the image and opens that in
its own memory again. Past some 20 s of linking, two thirds of what an event may take,
it answers from the larger memory and leaves the compact to its alarm. One cut off
half way is begun again an hour later, four times at most. What is
alive may be more than `memory` holds: the object then goes on in the larger
one, where reads, deletes and drops are answered and a write that adds is a
507, until enough is deleted. Each is one line in the Worker's log, with the
sizes. A copy `takeFrom` has no room to load is refused and nothing of it
stored: it needs a class with more `memory`.

The memory is the isolate's, which other objects of the class may share, so a
line of it in the log says to delete, or to give the class a larger `memory`.
3 000 rows of 768 dimensions written over to 60 MB of storage took 11 s of CPU on
an M1, 94 MiB at the most, and were 9.4 MB after; 18 000 of 128, 18 s to the
first answer and 107 MiB.

### An object reset under a request

A deploy, a machine that goes, a memory or a CPU limit passed: each resets an
object with requests in it, and Cloudflare tells the Worker in front only that
no answer came. A write may have been stored by then. So:

- a read, and a write under an `Idempotency-Key`, `front` sends again itself,
  three times in all, and the client sees nothing of it -- but for one that
  ran for all the CPU time a request may take, which would take it again;
- any other write is a 500 with `"outcome": "unknown"`, which no official
  client sends again by itself, so none is made twice;
- a 503 with its `Retry-After` is said only where nothing of the request was
  kept, and a client may send it again whatever it is.

A write that has to be made goes under a key, `db.run(text, params, {
idempotencyKey })`, and is made once however often it is sent.

### Asking it over its binding

A Worker that holds the binding, whose class may be another script's, asks a
database with the client an app has, and no `front` between:

```js
import { connect } from '@fennecdb/web/client';

/** The database `name`, whose object asks for no token. */
export const database = (env, name) =>
  // Any host: an object does not look at it.
  connect('https://fennec', {
    // A stub each time, since one that threw is broken for good.
    fetch: (url, init) => env.TENANT.getByName(name).fetch(url, init),
  });

/** A note, made once however often `id` is sent, and the latest of them. */
export async function note(env, name, id, title) {
  const db = database(env, name);
  await db.run('insert notes {title: $1}', [title], { idempotencyKey: id });
  return db.from('notes').order('id', 'desc').limit(20).rows();
}
```

An object may be reset under a request, and no `front` is there to send it
again. The client does, three times in all, where it knows that a request may
run twice: a read of its builder, and a write under an `Idempotency-Key`.
Nothing else goes again after a reset, not even a text under `{ read: true }`, a
word nothing checks. What the client then throws is the runtime's own error,
such as `Network connection lost.`, with no `status` and no `outcome`: the
request may have run. Send a read again, and read a write back, or give it a key
before. A 503 is the object's own answer, said only where it kept nothing of the
request: the client sends that again whatever it was.

### A method of its own

`use(fn)` hands a method of the class the database as a request holds it, and
resolves once what `fn` wrote is stored:

```js
export class Tenant extends FennecObject {
  /** From the Worker: `env.TENANT.getByName('acme').signup(email)`. */
  signup(email) {
    return this.use((db) => db.run('insert users {email: $1} returning id', [email]).rows[0].id);
  }
}
```

`fn` may await, but not on the object's own `use` or `fetch`. `memory` and
`data` hold what it writes; `answer`, `body` and `rows` are a request's alone.
A subclass that sets its own `alarm` or `fetch` calls `super`'s.

`front` alone, for a Worker whose objects are another script's, is
`@fennecdb/cloudflare/front`: no module comes with it. `object` may be a
function there, `(env, name) => stub`, for a jurisdiction or a list of the
names there are; `null` is a 404. `example-object/` is the Worker above, and
`object.worker.test.js` runs it under `wrangler dev`.

The options are an object, and one set may go to every call: each passes
over the ones another reads. A name none of them reads (`{ name: 'b' }`),
the key as a text, or a `piece` that is no whole number of bytes from 1 is
refused before anything is stored: passed over, the database went under the
default key, over the one kept there.

## Where it is kept

A SQLite-backed object -- the only kind a new account can make -- has
`ctx.storage.sql`, and `persist` keeps the database in a table a
generation, `<key>:<gen>` (`fennec:1`, `fennec:2`, ...): the image's rows,
then a row each time it stores writes. An object is billed by the row
written ($1.00 a million past the 50 million a month included), so a write
costs one row and nothing more: no record beside it naming where the
database stands, which the rows themselves say. Rows are cut under the 2
MB a row takes (`ROW`), a 27.6 MB image in 14. A new image is written,
and the table before it dropped, in one `transactionSync`: storage that
stops part way holds the generation before, whole. workerd counts a
dropped table as no rows written where a `DELETE` counts each, so a new
image costs its rows and two for the table: 16 for that image, where its
values took 479 with the deletes of the ones before. Cloudflare takes a
row of 8 MB now, and rows that size are not worth their buffers: an image
of 10 MB would be two of them for six, $0.000004 less.

An object is billed by the row read too, a thousandth as much, and an
opening reads each stored row once: a row's `id` is where its bytes end,
so the last one says how much there is to load. By workerd's count a
database of 1 005 rows is opened with 1 009 read, where summing their
lengths first took 2 012. A table an earlier version wrote, its rows
numbered 1, 2, 3, is summed until its next image.

Requests that land while a flush is on its way to being durable go out
together, in one row, after it: a Durable Object takes the next request in
while one waits. Under `wrangler dev`, single-row writes from 8 writers at
once cost 0.52 rows each and from 32 0.15, one writer one (3.4 each
before: a value, a record naming it and the example's alarm). Each `persist`
still resolves only once its own writes are durable, so the object's
output gate covers every answer, and a lone write goes out at once.

A key-value backed object (one made with `new_classes` before SQLite)
has no `sql`, and `persist` keeps the database in values under its 128
KiB (`PIECE`), with a record written last naming the whole generation.

The SQL layout came with 0.1.11, and a database kept by an earlier version
on a SQLite-backed object is in values, which `restore` does not look
at there. To move one, restore through the key-value methods alone and
persist through the storage as it is:

```js
const s = this.ctx.storage;
const values = { get: (k) => s.get(k), put: (k, v) => s.put(k, v), delete: (k) => s.delete(k), list: (o) => s.list(o) };
await restore(db, values);
await persist(db, s);
```

## When storing fails

A `persist` that fails leaves the storage as it was and the database in
memory ahead of it, holding writes nobody kept. Every `persist` on it after
rejects, and the request is answered with the error: drop the database,
and the next request opens it again and restores what storage holds --
answered from memory, it would have shown writes that were never stored.

A new image the module has no memory to make -- a vector graph's record
past it -- fails none: the writes go out after the image stored, as they
would have without the new one, and the next flush tries the image again
(`checkpoint` resolves to 0 meanwhile). Only a database's first image,
which nothing stored can be followed by, is refused so.

An error whose `outcome` is `'unknown'` came once the storage had taken the
rows: the writes may be there when the database opens again, and made again
they may be made twice. Any other error kept nothing.

## Maintenance

A server sweeps the rows past their `@ttl`, compacts its file and keeps
its graphs on threads of its own. An object has an alarm, one, which is a
row written each time it is set and wakes the object -- restored, if it
was evicted -- each time it rings. So the work is one call the alarm makes,
`maintain`, and the alarm is set only when there is some:

- `schedule(fennec, storage)`, after a write, sets it once something has
  come due -- a row that will expire, an image owed -- `quiet` (5 s) after
  the write at the soonest, and not when one is set no later than `every`
  (60 s) after that. A write that brings nothing due sets none, and nor
  does a read: an idle object costs nothing. Called once after `restore`
  too, it has the image written that a database only read would otherwise
  pay for at every opening.
- `maintain(fennec, storage)` deletes the rows a minute (`grace`) past their
  time, 10 000 a call (`sweep`), as ordinary deletes stored as any write
  is; until then `expired()` reads them, as on a server, for a reaper to
  give back what they held. Past the bound, the alarm rings again at once:
  10 000 deletes held the object about 5 ms in the module.
- It writes a new image when the writes since the last reach half of it
  (and 64 KiB, `min`) -- where `persist` folds them, in a request -- or
  half of what storage holds is dead and a mebibyte: what a sweep or
  deletes leave, which the writes' size alone does not see. Woken to sweep
  and nothing more, it stores the deletes, one row, and no image.
- Or once an opening read as many rows of writes as an image is worth
  ([below](#what-an-image-is-worth)), a minute (`every`) after the last at
  the soonest.
- It builds a vector index's graph again once the vectors written over or
  deleted since have worn it: they stay in the graph, and in every image,
  until then. A server does this on a thread; here the object answers
  nothing while each live vector is linked anew, about 4 s for 10 000 of
  128 dimensions on Cloudflare, once three quarters as many have been
  written over at the soonest. `rebuild` bounds it (12 000 vectors of 128
  dimensions, one of 768 counting for two; 0 for never): past it, the graph
  grows until you run `compact`.
- Once `schedule` has been called, a request folds the writes into an
  image only past the whole image, not half: the alarm takes that image,
  and no request waits for it.
- It sets the alarm again for the next row's time and `grace`, no sooner
  than `every` after this sweep, or sets none.

Each sweep is at most two rows -- its deletes and the alarm set again --
and one a minute at most (`every`), so rows expiring a few a second cost
two rows a minute rather than two a row.

| rows written (rows.mjs, `wrangler dev`) | an alarm after every write, a checkpoint past 64 KiB | maintenance |
| --- | ---: | ---: |
| 30 bursts of 20 single-row writes over 10 000 × 128, a second's quiet after each | 651-652 (1.085-1.087 a write) | **600** (1.000) |
| 12 bursts of 500 rows over the same | 100 (8.3 a burst) | **19** (1.6) |
| 20 000 rows past their time, swept 10 000 an alarm | never deleted | **2**, and 2 alarms |

The rows a burst writes are the same either way; the difference is the
alarm set after each, and the image it wrote once 64 KiB had been written
since the last, 5 to 7 rows of a 5.7 MB image and up each time. With
`every` shortened to a second, 2 000 rows expiring a second for ten took 10
alarms, and 34 rows with their writes'.

### What an image is worth

An object that sleeps between its writes opens its database for each, and
reads every row of writes since the image again: after a thousand writes,
the thousand-and-first reads a thousand rows. A row read costs a thousandth
of a row written, and an image is its own rows, two for its table and one
for the alarm; so it is written once an opening reads
`sqrt(2000 x (its rows + 3))` rows of writes, where the openings since the
last one have cost what it does: 89 for a database of 1 MB, 110 at 5 and
134 at 10. A vector among them counts for a row, as linking it into its graph
costs about that. And a vector index made over rows already there has its
image in the same flush: without it, each opening links them all again, 4.3
s for 10 000 of 128 dimensions.

A month of updates of a kilobyte each, in dollars, with images written at
half their size alone and by this rule (`node rows.mjs prices`):

| updates a day | 10 | 100 | 1 000 | 10 000 |
| --- | ---: | ---: | ---: | ---: |
| 1 MB, asleep between them | 0.0005 -> **0.0003** | 0.004 -> **0.003** | 0.04 -> **0.03** | 0.45 -> **0.33** |
| 5 MB | 0.0010 -> **0.0003** | 0.010 -> **0.003** | 0.10 -> **0.03** | 0.99 -> **0.33** |
| 10 MB | 0.0016 -> **0.0003** | 0.016 -> **0.003** | 0.16 -> **0.03** | 1.64 -> **0.34** |
| any of them, awake all day | 0.0003 | 0.003 | 0.03 | 0.30 |

The updates' own rows are the last line. A database that stays awake reads
its rows once, however many it writes, so it is asked for no image but by
their size: one stops it for about 25 ms a megabyte.

### Opening it again

The module's memory never shrinks, and holds every version of a record
written since it was opened: what only a new instance gives back. Once the
dead versions reach half of what the module holds (between 4 and 16 MiB),
`maintain` writes an image without them if storage has none and answers
`reload: true`: let the database go, and restore a new one. The example
does, as it lets one go on any failure (`#retire`): calls arriving wait
while those holding it finish -- a write on its way to storage among them
-- then it is released and closed and a new one restored. Let go of at once,
an alarm whose `getAlarm` failed dropped a database while one request's
write waited to be durable and another's waited behind it: the next
request restored a second database and wrote, the first then stored the
waiting write under the same id, and the second's answered write was gone
on the next restore. An alarm that cannot be set is `maintain`'s `error`,
no failure: what it did is stored. Where the module has no room for that
image, `maintain` answers `refused: true` and no reload, which would give
nothing back. In Node
(memory.mjs), 25 000 rows of 128 dimensions with three in five past their
time opened at 44.5 MB of module; a sweep of 10 000 and the image due after
it left it at 66.3, the last 5 000 and theirs at 68.5, the JavaScript 8 MB
above at the most, and asked for a reload: the module restored from it held
14.9 MB. The 10 000 rows left, written over a request at a time, came to
40.8 MB at the next image and the reload after it, 15.1 from there.

## Memory

Keep a database in an object to about 10 MB: 10 000 rows with a vector of 128
dimensions, 3 000 of 768, or 60 000 of an application's table with four
indexes. The limits above hold more, filled until a write was refused: 19 200
rows of 128 dimensions, 3 240 of 768, 89 000 of an application's table with four
indexes, 32 200 texts of 60 words under `@text`, each the 10 MB of `data`, and
314 000 rows of two integers and a word under a `@hash` and a `@sorted`, 6.5 MB,
which the memory ends. The first write after an opening may build a text index,
1.3 s at 10 MB of text.

`near` needs its field declared `@hnsw`, but at this size not the graph's
quality: `near e $1 exact limit 10` reads every vector, in the module 0.9 ms over
18 000 x 128 and 0.7 over 3 000 x 768 on a laptop, against 0.3 and 0.7 by the graph,
which may miss some. Asked so, declare the least graph, `@hnsw(cosine, m=4,
ef_construction=8)`: 18 000 vectors were written in 1.0 s of the module's time for
20, and opened from their writes in 0.6 s for 16.

An isolate has 128 MB, the module's memory in it, and objects of one
class share one: 2.4 on average on Cloudflare with 1 000 awake, nine at most.
Where it overflows, every database in it is opened again, no answered write
lost. The module's memory grows and never gives back, so what counts is the
most a database reaches while it is written. In MB, in Node (`node
--expose-gc memory.mjs held`), 100 rows a request:

| rows | the image | restored | written, then a checkpoint | every row written over, the most |
| --- | ---: | ---: | ---: | ---: |
| 10 000 x 128 | 6 | 14 | 33 | 46 |
| 20 000 x 128 | 12 | 32 | 55 | 83 |
| 3 000 x 768 | 9 | 25 | 43 | 86 |
| 5 000 x 768 | 16 | 37 | 63 | 103 |
| 10 000 of a kilobyte | 10 | 16 | 32 | 38 |
| 30 000 of a kilobyte | 30 | 37 | 77 | 90 |
| 60 000 of an application's, four indexes | 6 | 19 | 39 | 48 |

It leaves out the JavaScript beside the module, the answers it makes -- one
statement reading a table of 20 MB whole took it from 28 to 118 MB on
Cloudflare -- and the databases next to it. On Cloudflare 20 000 rows of 128
dimensions, written over for four minutes, came to 138 MB, before a worn
graph was built again; plain rows are safe up to about 30 MB where nothing
else shares the isolate.

A restore copies each row or value into the module's memory as it reads it
(`loadParts`): read whole and joined first, a 27.6 MB image held 60 MB of
JavaScript beside the module's 42 at the peak, and holds 4. See [Serverless
and Cloudflare](https://fennecdb.com/docs/serverless#limits).

## Copies in R2

The rows storage holds are, end to end, the bytes of a `.fennec` file. So a
copy of the database is one object in an R2 bucket, which `fennec` and
`fennec-server` open as any file, and which an object takes in as its own.
Storage goes with its class: a copy outlives both.

```js
// wrangler.jsonc: "r2_buckets": [{ "binding": "COPIES", "bucket_name": "copies" }]
import { copyTo, takeFrom } from '@fennecdb/cloudflare';

  // In the class above.
  async copy(object) {
    const db = await this.db();
    return (await copyTo(db, this.ctx.storage, this.env.COPIES, object)).size;
  }

  async take(object) {
    const db = await this.db();
    // Every other event held back. Caught in there: a rejection thrown out
    // of the callback resets the object.
    const took = await this.ctx.blockConcurrencyWhile(() =>
      takeFrom(db, this.ctx.storage, this.env.COPIES, object).catch((e) => e));
    if (took instanceof Error) throw took;
    return took; // false: the bucket holds no such object
  }
```

- A copy holds every write made before the call. Requests run on while it
  goes, the rows read one at a time as the bucket takes them; one a new
  image drops from under it begins again. An object of that name in the
  bucket stands until the whole copy is in its place. Copying 9 MB took 0.3 s
  under `wrangler dev`.
- `takeFrom` takes a copy into an empty object alone: a database just opened
  with nothing written into it, nothing kept under its key. Any `.fennec`
  file will do, a server's too. One that is no database, or is cut short, is
  refused with nothing stored.
- The database taken in has a history of its own from there on, as a backup
  a server restores has: of two objects that took one copy in, or one that
  did while the first writes on, a replica or a cursor of the one is refused
  by the other instead of going on with the wrong writes.

## The example

`example/` is a Worker giving each tenant a database of its own:
`POST /t/<tenant>/query` with `{sql, params}`. `npx wrangler dev --config
example/wrangler.jsonc` serves it locally, and `worker.test.js` runs it
under workerd, stopping and starting it over the same storage. It calls
`schedule` after a write and `maintain` from its alarm, and lets the
database go when `maintain` asks for a reload; `QUIET`, `GRACE`, `EVERY`
and `SWEEP` in its environment set the times and the bound, which the
test shortens to see an idle object set no alarm, 350 rows swept over four
alarms and kept across a restart, an image written by the rule and none
without it, and a reload.

## The global entry

`entry/` is a different Worker, for a fennecdb run in several regions with
`fennec-shard` routers (`--region`): one URL for every tenant.
`https://<host>/t/<tenant>/...` goes to the routers of the region the
tenant lives in, and their answer comes back as it arrives -- a
subscription event by event, a held write for as long as it is held. A
plain Worker: not a Workers for Platforms dispatch, which would sit in
every database request's path.

```sh
# REGIONS in entry/wrangler.jsonc: each region's routers, the one keeping
# its directory first, each an HTTPS hostname (a Cloudflare Tunnel to it)
npx wrangler secret put ENTRY_TOKEN --config entry/wrangler.jsonc
# a Cloudflare Access service token, where Access guards the tunnels' hostnames
npx wrangler secret put ACCESS_CLIENT_ID --config entry/wrangler.jsonc
npx wrangler secret put ACCESS_CLIENT_SECRET --config entry/wrangler.jsonc
npx wrangler deploy --config entry/wrangler.jsonc
```

A tunnel's hostname is public: anyone may ask it, not the entry alone. Put
a Cloudflare Access application on each, admitting a service token, and
hand the token to the entry (`ACCESS_CLIENT_ID` and
`ACCESS_CLIENT_SECRET`, both or neither): it sends them as
`CF-Access-Client-Id` and `CF-Access-Client-Secret` with every request to
a router, a client's own copies dropped, and the router drops every
`Cf-Access-*` header before a node. Turn on strict service token
authentication: without it Access answers with a `CF_Authorization` cookie
for the hostname, a session past Access -- the entry drops every
`Set-Cookie` of a router's answer, but Access should make none. The entry
refuses a token beside a router named `http://`, and an expired token is
every region down: `deploy/RUNBOOK.md` says how to renew and rotate it. The
tunnel's own rules (`deploy/cloudflared/config.yml`) let only a tenant's
paths through, a tenant's replication stream not among them.

- **Where a tenant lives** is learnt from the routers, not asked of
  anyone: each request carries `Fennec-Home: 1`, and the router that
  forwards it to the tenant's node answers `Fennec-Home: <region>`, which
  the entry takes off the answer -- where the router can vouch for the
  entry: one with `--token` names a home only to an entry naming its client
  under `ENTRY_TOKEN` (below) or another router relaying, so an entry
  without it learns none, and each request outside the region it guessed
  is relayed. A tenant not heard goes to the region of
  the client's continent (`continents`) or `DEFAULT_REGION`, whose router
  relays it home once -- and on to the other regions in turn where that
  one's routers do not answer, or answer a read 5xx naming no home, since
  any router relays a tenant home. A region whose routers failed is asked
  last by a write until one answers again. A
  tenant moved to another region is relayed by the router of the one it
  left, and the answer names the new home: a stale home costs a hop, not
  an error. An isolate keeps 50 000 homes (`HOMES`) and shares each it
  learns with the colo through the Cache API (`HOMES_CACHE=off` not to),
  which needs a custom domain.
- **Headers**: what a client sends goes on, but hop-by-hop headers, the
  routers' marks (`Fennec-Router`, `Fennec-Global`, `Fennec-Verified`) and
  any address a client claims (`X-Forwarded-For`, `X-Real-IP`,
  `Forwarded`, `True-Client-IP`, `CF-*`). The client is named in
  `Fennec-Client: <address> <seconds> <mark>`, the mark an HMAC of
  `fennec-client <address> <seconds>` under `ENTRY_TOKEN` (`entry.js`),
  which the routers believe from the entry alone: started with the same
  token (`fennec-shard --entry-token`, or `FENNEC_SHARD_ENTRY_TOKEN`; one of
  its own, which a router refuses equal to its `--token`, its
  `--replication-token` or a node's admin token), a
  router takes the address for the request's -- a refused token waits by
  it and a good one clears its count alone, its audit line and trace name
  it, and it is the client the router names to a node or another region's
  router -- where every client would otherwise be Cloudflare's address. A
  mark is believed for a minute either side of the router's clock. A
  router without the flag, or a header that does not check, counts the
  connection's address, and `fennec_router_entry_clients_total` counts
  each (`absent` too: an entry with no `ENTRY_TOKEN` names nobody). To
  change the token, start the routers with the new one, then put it here;
  in between, requests are served and counted by Cloudflare's address.
  `X-Request-Id` is the client's, or Cloudflare's ray id.
- **CORS**: the routers' answers pass unchanged. With `CORS` set to the
  routers' `--http-cors`, the entry answers preflights itself and puts the
  same headers on its own answers. Set it wherever the routers have
  `--http-cors`: without it a page reads the entry's own answers -- a region
  down, a path refused -- as the network failing. The entry logs a warning
  once it sees the routers send CORS headers and has none.
- **Paths**: only `/t/<tenant>/...`, judged decoded as the routers decode
  them (`/t/acme/%5Freplication` is a tenant's replication stream to them);
  `/_shard/` goes to the routers `ADMIN` names where it is set, and
  everything else is a 404.
- **Failure**: a region's routers are tried from the one that answered
  last. An answer without the router's mark (`Fennec-Shard: 1`) is not the
  router's.
  One Cloudflare could not reach (521, 523, 525, 526, 530) is passed over
  for any request; one that may have reached it -- a failed fetch,
  Cloudflare's 520, 522 and 524, a tunnel connector's 502 -- only for a
  `GET`, `HEAD`, `OPTIONS` or a request with an `Idempotency-Key`, any
  other being a 502 saying it may have run. A known home's routers all
  failing is a 503 with `Retry-After` and `retry_after`, never a request
  to another region. A body with no length past 1 MiB is refused, 411.
- **Cancellation**: a stream lets go of its router when its client goes;
  a held write lets go of the router, which does not yet let go of it at
  the node.

`entry.test.js` runs it under `wrangler dev` in front of real routers and
nodes (`entry/cluster.mjs`: a global router, us with a standby router, eu)
and in front of stand-ins; `make entry-bench` measures it
(`entry/bench.mjs`). See [One URL for every
region](https://fennecdb.com/docs/sharding-entry#global-entry).
