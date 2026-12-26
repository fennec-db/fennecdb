# fennecdb for Dart

fennecdb embedded in a Dart or Flutter app: the database is a file on the
device, the engine the native library (`crates/fennec-ffi`) the server and the
browser module share their code and file format with -- on its own, or a
replica a server keeps in step.
In a Flutter app, depend on `fennecdb_flutter`, which bundles the library for
iOS, Android and macOS; elsewhere, point `Fennec.library` (or
`FENNEC_LIBRARY`) at `libfennec_ffi`.

```dart
import 'package:fennecdb/fennecdb.dart';

final db = await Fennec.open('${dir.path}/app.fennec');
await db.execute('create collection todos (title text, done bool @hash)');
await db.from('todos').insert({'title': 'milk', 'done': false});
final open = await db.from('todos').where('done', false).rows();
final near = await db.query(r'get notes near embed $1 limit 5', [embedding]); // a Float32List

db.live(db.from('todos').where('done', false)).listen((rows) => print(rows));
```

Every call runs on an isolate the database keeps for itself, since a call
may wait for the lock or an fsync and an FFI call blocks its isolate; it
runs them one at a time, so a read waits for the calls before it. A live
query is a Stream, run again after a write to a collection it reads, once a
burst. Every write is fsynced before it returns unless the file is opened
with `flags: Fennec.noSync`, which leaves the writes for `sync()`; `flush()`
hands them to the system, which outlives the app being killed. An open
leaves the hash, text, ordered and sparse indexes for their first read;
`warm(['docs'])` builds them on the database's isolate as the app starts,
so the first search does not (a `@text` index of 100 000 products: 141
ms), and answers how many it built. The builder's `facet(field, ranges:
[0, 25, 50])` counts by ranges of numbers, each value `[from, to]`, and
`disjunctive: true` counts past the filter's own condition on the field.

`insert` writes `put`, over a row holding a document's id; `insertNew`
(`toInsertNew` for the text, `insertNewReturning` for the rows) writes
FennecQL's `insert`, refused whole (409, `FennecCode.duplicate`) where one
does, and on a sync replica refused at once, before anything is sent, where
the replica holds the id. `Param(300)` is one value bound once: each use
writes the same `$1`, where the same value given twice is two parameters, so
the amount a write takes and the amount its filter checks cannot drift
apart. A query is the list of an `in`, run before the one around it and
numbered where it stands; `order` takes an expression or a `distance` as well
as a field; `match(field, text, fuzzy: true)` writes `fuzzy` alone; with
`fuse()`, `match` and `near` are written in the order they were called:

```dart
final amount = Param(300);
await db.from('accounts').where({'name': 'ada', 'balance': {'gte': amount}})
    .update({'balance': Computed.expr('balance - ?', [amount])}, require: 1);
// set accounts {balance: balance - $1} where name = $2 and balance >= $1 require 1

final orders = db.from('orders');
await orders.where('customer', 'in', db.from('customers').select(['id']).where('country', 'TR')).rows();
await orders.order(Computed.expr('n * 2'), 'desc').order('item').limit(10).rows();
await db.from('journal').insertNew({'entry': 'inv-7'});
```

A param goes where a whole value stands: inside a list or a json value it
is refused. `Computed.expr`'s text, and `Cond.raw`'s, is trusted FennecQL, written into the
statement as it is: the code's own, never a value from a user, which goes in
as a `?`'s parameter.

The package's classes gain members in 1.x, and a method may gain an option.
A test's stand-in for one extends `Fake` (`package:test/fake.dart`), or a
mocking package's `Mock`, beside it -- `class FakeReplica extends Fake
implements Replica` -- and goes on when a member is added; one that writes
out every member itself, `implements Replica` alone, stops compiling at the
release that adds one. A stand-in of either kind that writes out a method
which gained an option stops compiling until it takes the option too: the
changelog names each.

## Sync with a server

```dart
final db = await Fennec.openSynced(
  url: 'https://api.example.com', token: jwt,
  shapes: [Shape('todos', where: {'owner': me}, key: 'key')],
  path: '${dir.path}/${account.id}.fennec', // one account's replica
  // A fresh token at every 401, whatever the code: it throws where the
  // issuer refuses -- the session ended, and the app signs out there.
  tokenProvider: (refusal) => refreshToken(force: refusal.expired),
);
await db.replica!.ready();
```

A `401` asks `tokenProvider` for a token, handed a `TokenRefusal`: the
code the server named (`errorCode`, `token_expired` where the token's `exp`
passed), `expired`, whether the refused request carried a token
(`hadToken`) and the asks in a row since the server last took the token
held (`attempt`). The provider asks the issuer for a fresh token at every
one: a 401 alone is never a sign-out, since the server keeps no list of
revoked tokens -- the app signs out where the issuer refuses to issue one.
Where the token handed over is refused too (`attempt` past 1: a key the
server has not fetched yet, an `nbf` its clock has not reached), the sync
asks again after 1 s doubling to 60 s; an expiry of the token the server
took last, or of the first handed over since, starts the count at 1 again.
A provider that fails, or hands over an empty token, leaves the sync
waiting, `replica.status.token` reading `TokenStage.failed` and its error
"the token provider failed: …", and is asked again at `resume()` or
`setOnline(true)` -- never while it is still at work: it is called once at
a time. Nothing bounds its time, since it may wait on a sign-in, so it
must complete: time out its own requests to the issuer and fail. One that
never completes holds the sync, `token` reading `TokenStage.asked`, until
the app hands a token over itself with `setToken`. A file is one account's
-- its path names the account, and it is never opened for another -- and
signing out keeps it, for that account's next sign-in to send its
`pending` writes. The replica holds it to the account of the first token it
was handed (a JWT's `iss` and `sub`, any other token the server's own):
`openSynced` with another account's token fails, the file kept as it
stands, and `setToken` with one sends nothing under it, the status's error
saying so.

While a token is wanted `replica.status.token` says so: its `stage`
(`delayed` while the wait before the next ask runs, `asked`, `failed`) and
the `TokenRefusal` its `refusal`, the error the token's whatever else
failed since -- a stream that ended, as streams end offline. An app that
hands its tokens over with `setToken` rather than a provider does so at
`asked`. A `FennecRemote` refusal names its body's code as
`FennecException.errorCode`.

**Changed before 1.0** (CHANGELOG.md): `tokenProvider` takes the
`TokenRefusal`, and a function of no argument is no longer taken -- Dart
has no overloading to keep the old form beside it. Write
`(_) => refreshToken()` where the provider reads none of it.

The same `Fennec`: reads and live queries are the file's, a write to a
shape's collection shows at once and is sent -- queued in the file while
the server cannot be reached, under an idempotency key so it lands once
while the server keeps the key (a day by default, `--idempotency-ttl`) --
and one the server refuses is put back and comes on `replica.refusals`, a
tenant's quota of bytes or rows among them (its `quota` named) and a
`require` not met (its `reason` named), the writes behind it going on; a
quota's 429 is waited out for the seconds it names.
`replica.status` says `online`, `offline` or `catchingUp`, the writes not
yet answered and the last error, whose `quota` tells a stream the quota of
streams refused from the network gone, and `statuses` streams it; call
`replica.resume()` on `AppLifecycleState.resumed`. `openSynced`, not
`sync`: Dart has no static and instance member of one name, and `sync()` is
the fsync. The requests and the stream are `dart:io`'s `HttpClient`'s, so
a server is reached through TLS. `Fennec.connect(url, token:)` is a server
with no file: every query a request, the same builder. Its `batch([...],
idempotencyKey: id)` runs the builder's `toInsert`/`toUpdate`/`toDelete` as
one block, all or none, answering a `BatchAnswer` (`results`, `seq`,
`replayed`); a `FennecException` that stops it carries `status` (412 and
`unmet` for a `require` not met) and `at`, the statement from 0. A
`require` says why with `reason` -- `update(patch, require: 1, reason:
'insufficient funds')`, a read's `require(1, reason: 'no such account')` --
written into the statement as `require 1 else '...'`, and the exception's
`reason`, the library's and a server's alike, tells one refusal from
another where `at` moves with every statement put in front. On a
tenant node a quota names itself (`FennecCode.quota`, and `quota`):
`"bytes"` and `"rows"` answer 507, and room is made by deleting;
`"streams"`, `"requests"`, `"writes"` and `"write_bytes"` answer 429 with
`retryAfter`, the wait the server asks for, as a tenant being moved or
failed over answers its writes 503.
`withIdempotencyKey(key)` is a copy whose every write -- `run`, the
builder's -- carries the key, so it lands once however often it is sent.
`Fennec.connect(url, token:, reads: Reads.nearest)` sends the builder's
reads, and an `asRead()` copy's, to the tenant's read replica near the app
through a fennec-shard router (`Fennec-Read: replica`), each after the
furthest position an answer from home named to the connection or any copy of
it (`Fennec-After`, `Fennec-History`); writes go home. A request goes again
only where it cannot have run -- a 503, or a 429 naming its wait, after that
wait; a connection refused -- or may run twice: a read the builder made or
sent near, a write under a key, after a dropped connection too. Nothing goes
again after the connection's own `timeout` (to an answer's head and between
the pieces of its body, 30 s unless given) or once a `withAbort(future)`
copy's future completes, which gives its requests up:
`Fennec.connect(url, timeout: ..., retry: RetryPolicy(attempts: ...,
maxWait: ...))` (3 tries, 10 s of waits), `null` for none.

The query builder makes the text the JavaScript builder makes of the same
chain, to the byte: `integrations/builder-golden.json` holds the chains,
and `make dart-test` runs every one. To see the text and parameters a chain
builds, for logging or a test, `toFennecQL()` returns them and runs nothing.

## Named statements

A statement the server holds by name (`create statement transfer(...)`) is
called with `callStatement`, not `call`: a Dart method named `call` makes
its object callable as a function.

```dart
final db = Fennec.connect('https://api.example.com', token: serverToken);
final moved = await db.callStatement('transfer',
    args: {'from': 1, 'to': 2, 'amount': 300}, idempotencyKey: 'transfer-42');
final mine = await db.callStatement('history', claims: {'sub': 'alice'}, read: true);
```

It sends `call transfer $1` over `/query` -- the arguments one parameter, a
map of values by name, and only the name written into the text, checked
against letters, digits and `_` (a letter first, 59 bytes at most) -- and
answers as `run` does: the rows of a `get` or a `returning`, else `affected`
rows. `claims` is the `as`, the values a statement declaring `claims (sub
text)` reads as `$jwt.sub`, which the server's own token alone may name (a
scoped token's are its token's). `idempotencyKey` makes the call once and
`wait` is `withWait`'s, as a copy's would be (`db.withIdempotencyKey(k)
.callStatement(...)` too). `read: true` marks a call that only reads as
`asRead()` marks a text: on `Reads.nearest` it is answered by the read
replica near the app, after the connection's writes; without it a call goes
home, as every text not known to read does, and a call that writes sent
with `read` is refused (403), never landed. A refusal is a `FennecException`
by its `status`: 404 no such statement (or none this token may call), 403 a
claim missing, 400 an argument missing, extra or of another type, 409 a
broken statement or a unique value taken, 412 a `require` not met, with its
`reason`.

`Call('transfer', args: {...}, claims: {...}).toCall()` is the text and
parameters alone, offline -- a `Statement`, as the builder's `toInsert` is, so
a `batch` takes it -- held to the same `builder-golden.json`: `Call` takes
what a query's values take (a `DateTime` as its ISO text, a `Float32List` as
numbers), `args: {}` is still one argument (`call stamp $1`), `null` none, and
anything but a map, or a name that is not a name, is a `FennecException` of
code `builder`.

`statements()` lists them, on the embedded `Fennec` and on `FennecRemote`
alike -- the server's to its own token (a scoped one is refused, 403): each a
`NamedStatement` with its `signature`, `writes`, `comment`, `broken`, a
binding's `after`, and a scheduled statement's clock -- its `schedule`
(`every 1h`, `at '0 3 * * *' in 'Europe/Berlin'`), the `next` slot as a UTC
`DateTime`, the `last` run (a `LastRun`: `slot`, `outcome` `ran` or
`refused`, `status`, `reason`, `skipped`) and a slot the server holds back
(`held`, a `HeldSlot`); and a webhook consumer's `hook` and whether the
server holds its secret (`armed`: `false` answers every event 401).
`callStatement('stripe_paid', args: event)` on `FennecRemote` sends a webhook
consumer a test event, run as a delivery is, keeping no key. Its `version` is
the history and change the definition landed at, the history a signed 64-bit
identity: compiled for the web, one past 2^53 is read rounded, as JavaScript
reads it, so compare the change, not the history. The library runs no
schedule and takes no event: a server's file opened in the app keeps its
schedules and hooks for the server that next opens it.

The embedded `Fennec` has `callStatement(name, args:, claims:)` too: the file's
own statements, called by the app with its signed-in user's `claims`, held to
the declared types as a token's are. It takes no `wait` and no key, those
being a server's, and a replica (`Fennec.openSynced`) refuses it -- it holds
its shapes and none of its server's statements -- as a `FennecException`
(`FennecCode.query`): call the server through `Fennec.connect`, and what the
call wrote reaches the replica through its shapes' streams.
