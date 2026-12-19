# Rookery: a live workshop wall on fennecdb

Rookery is a wall for workshops. A team's **room** holds **boards**, and a
facilitator takes each board through five phases:

| Phase | What people do | What the database does |
| --- | --- | --- |
| **Gather** | Each person writes cards. Everyone else sees where a card lies and whose it is, never what it says. Gather can start days early, offline. | A field read grant masks a draft's `body` for every token but its author's. Drafts written offline wait in the replica and land face down. |
| **Reveal** | The facilitator turns every card face up at once. | One named statement (`reveal`) flips every draft in one block, with its own authority: the facilitator cannot read the drafts either. |
| **Sort** | Everyone drags cards into frames and draws arrows. Others' cursors and drags show as they happen. | A drop is one replica write to `items`. A drag in progress rides on the person's `cursors` row. |
| **Vote** | Each person sticks N dots on cards before a deadline; anyone gives +1s. | A dot is an `items` row. A statement bound to its insert spends one of the person's `allowances`, or refuses the write. A +1 is `plus + 1`, so +1s from every replica add up. |
| **Decide** | The board is closed and exported. | `close_board` locks it, and every binding checks the lock. The export is one read-only `/batch`: one snapshot at one `Fennec-Seq`. |

The name, the people and the look are invented. Every room, person and
card in the demo is made up.

## What it has

- **A browser replica with keyed, optimistic, offline writes.** The board's
  items are `sync({shapes: [{collection: 'items', key: 'key'}], persist})`.
  A drop shows at once, waits offline, survives a reload, and lands once.
  Inserts use `insertNew`, so a resend after the server forgot its key is a
  409, never a second dot.
- **Every refusal handled to the end.** A binding's guard ("no dots left",
  "voting is closed", "the board is closed", "the cards were revealed"), a
  compare-and-set ("edited by someone else", "moved since"), a policy 403,
  a refusal the replica makes itself (a reason and no status, nothing sent),
  and one after a reload, which carries no values.
- **No typed text lost.** A card edit goes into a pending store in
  `localStorage` before its write. Refused, its words are merged word by
  word into the winner's (`public/merge.js`, over `node-diff3`) and sent
  again; where both changed the same words, a note keeps both. After a
  reload each entry is decided by its own stamp (`public/pending.js`). A
  draft the reveal refused goes up face up with the text typed into it,
  in the session or after a reload, and a card placed before the page has
  heard the board's phase is a draft, so its text never reaches the feed
  during Gather.
- **Drafts masked by a field read grant** and turned face up by one call,
  on every path: a read, a stream, a count, the feed, a card's history, the
  export. A draft its author withdrew stays face down.
- **Undo as compare-and-set** on the change's own stamp: refused if anyone
  changed the thing since, and all or nothing for a group (`require n`).
- **Bindings that derive and bindings that refuse.** The feed and each
  card's history are written in the write's own block; a dot spends an
  allowance or the write is refused. The binding's actor is held honest by
  transition rules (`new.pos_by = $jwt.sub`).
- **Named statements as the facilitator's API**, the role checked inside
  the body, so everyone else is told why (412) rather than nothing.
- **`If-Match` from a page**: the settings dialog writes the board's row
  under the tag it read, and reads again after a 412.
- **Live cursors** through the database, at a rate that keeps a board near
  250 beats a second whatever its size, presence by `@ttl(15s)`.

## The stack, and why

- **fennec-server tenant nodes and fennec-shard.** A room is a tenant: one
  file, one write lock, a standby on the other node, the plan's quota.
- **Node's `http` and TypeScript for the app**, as in saas. The app joins
  people, mints their tokens and provisions rooms. It never reads or writes
  a board, so it cannot leak a draft.
- **One ES module page, no bundler.** It is drawn with DOM and SVG calls,
  never markup from data, under a strict CSP. The import map is its one
  inline script, allowed by its hash. A service worker keeps the shell, so a
  board opened once opens again offline.
- **`@fennecdb/web`**: `sync` for the board, the client for the rest.
  **`node-diff3`**, pinned, for the merge.

## Architecture and tokens

```
browser (public/)                          Rookery (src/)                  fennec-shard           fennec-server --dir n1, n2
-----------------                          --------------                  ------------           --------------------------
lobby -- POST /api/join {room, code} --->  code's SHA-256 (rookery tenant) -> /t/rookery/*         n1: rookery, r-dune, ...
      <- HttpOnly cookie, 10-min token     people (the room's app token)      /t/r-<slug>/*       n2: the standbys
board -- straight to the router, its own origin (CORS): its six connections are the database's
  sync(items, key)            1 stream (the leader tab's) + the queue, one write at a time
  subscribe(cursors)          1 stream while the tab is shown; beats one in flight, latest wins
  live(boards, members, allowances, activity, {poll: 2000})   no stream held, 304 while unchanged
  call(reveal | open_vote | ...)  an Idempotency-Key per click
  fetch PATCH boards/<id> If-Match    the settings dialog
  batch([...])                the export, one snapshot
new room -- POST /api/rooms ---> PUT /_shard/tenants/r-<slug> {schema: room.fennecql, quota} (the router's token)
```

| Who | Token | May |
| --- | --- | --- |
| A person in a room | HS256 JWT `{sub, tenant: "r-<slug>", role: "person", name, exp: 10 min}`; the `sub` kept in an HttpOnly cookie; refreshed by `tokenProvider` | `policy.txt`, over the boards their `members` rows name |
| The app, in a room | HS256, `role: "app"`, 5 min | `people` only |
| The app, in `rookery` | HS256, `role: "app"` | `rooms`; a join code checked against its SHA-256 |
| The app, provisioning | the router's token | `PUT /_shard/tenants/r-<slug>` |
| The operator | the nodes' and the router's own tokens | everything |

A role on a board is a `members` row, not a claim: a change counts at the
next statement, and removing someone rotates no token.

**Every node runs** `--jwt-secret-file --policy policy.txt --sync 250
--max-connections 2000 --http-max-streams 0 --changes 16384 --call-rate 400
--idempotency-ttl 604800 --audit --http-cors <app>` (`src/cluster.ts` says
why for each). `--http-max-streams 0` matters: the node's default of 64
refused the 65th stream 503 under a room quota of 160. The router runs
`--replicas --auto-failover 2 --http-cors <app>`.

**The plan, "workshop"**, for 60 people at two streams each:
`{streams: 160, writes: 2500, bytes: 256 MiB, rows: 200 000}`. `writes`
counts rows a second, and a drop, an edit and a dot are two rows each (the
item and its feed line); a cursor beat is one. Under 600 a reveal of 2 000
drafts left every write in the room 429 for 2.3 s, so it starts at 2 500,
to be measured. The page caps a group move or paste at 100 cards. Seed
anything bigger with the operator's token, in requests of at most 400 (a
scoped one may wake at most 400 binding runs a request).

## Run it

```sh
cargo build --release -p fennec-server -p fennec-shard   # from the repository's root
make wasm                                                # web/fennec.wasm, from the root
cd examples/collab
npm install
npm install --no-save ../../web   # this checkout's client and module
npm run dev      # two nodes and the router over data/dev, Rookery on :3000,
                 # the demo room seeded the first time, twelve bots in it
```

Open http://127.0.0.1:3000/r/dune?code=dune-retro, give a name, and the
board "Q3 retro" is in Sort with the bots at work. Ines, a bot and the
facilitator, puts each newcomer on the board within two seconds. `?lab`
on a board's address shows the offline switch, the queue and the pending
store. `npm run cluster`, `npm run setup` and `npm start` run the database,
the demo room and the app apart; `npm run bots` adds the bots to a running
one. Deployed, `ROOKERY_ORIGIN` names the page's origin; on https the seat
cookie is `Secure` (`ROOKERY_INSECURE_COOKIES=1` or `0` says otherwise).

```sh
npm test         # every test file starts a cluster of its own, on ports the system picks
CHROME_PATH="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" npm test   # with the browser tests
npm run lint     # tsc and eslint
npm run bench    # the measurements, on a quiet machine: data/bench.json and data/bench.md
npm run shots    # screenshots of a running `npm run dev`, into data/shots
```

From the repository's root, `examples/run-tests.sh collab` runs
`scripts/ci.sh` on this checkout's packages and binaries; CI's
`examples (collab)` job runs it against release builds of `fennec-server`
and `fennec-shard`, with the runner's Chrome in `CHROME_PATH`. The
browser tests run only where `CHROME_PATH` names a Chrome, as the shop's
Lighthouse runs do.

## What fennecdb does here

The board is a replica, every write optimistic and queued under its key
(`public/app.js`):

```js
const db = await sync({ url: `${router}/t/${tenant}`, shapes: [{ collection: 'items', key: 'key' }],
  persist: `rookery:${slug}:${sub}`, tokenProvider, onRefused });
db.live(db.from('items').where('board', key).where('gone_at', null), draw);
```

A draft is masked, not hidden: the second read rule admits a face-down card
with every field but `body`, `text_op` and `text_by` (`policy.txt`):

```
items  read                     where board in (get members ...) and (hidden = false or author = $jwt.sub)
items  read(key, board, ..., gone_at, made)   where board in (get members ...) and hidden = true
```

A dot is paid for in its own block, or refused (`schema/room.fennecql`):

```
create statement spend_dot after insert items where new.kind = 'dot' as begin
  get boards select id where key = new.board and phase = 'vote' and (vote_ends is null or vote_ends > now()) limit 1 require 1 else 'voting is closed';
  ...
  set allowances {dots: dots - 1} where board = new.board and member = new.author and dots > 0 require 1 else 'no dots left';
```

The reveal turns every draft face up in one block, a withdrawn one left down:

```
set items {hidden: false} where board = $board and hidden = true and gone_at is null;
```

An edit is a compare-and-set on the stamp it read; a group undo is all or
nothing:

```js
db.from('items').where('key', k).where('text_op', seen).where('gone_at', null)
  .update({ body, text_op: op, text_by: me }, { require: 1, reason: 'edited by someone else' });
db.from('items').where('pos_op', myOp)
  .update({ x: expr('x - ?', dx), y: expr('y - ?', dy), pos_op: undoOp, pos_by: me }, { require: n, reason: 'some of these moved since' });
```

A +1 is `update({plus: inc(1)})`, which the rule `new.plus = plus + 1`
admits from every replica and no other change of `plus`.

## Threat model

- **A draft's text reaches nobody but its author before the reveal**, by
  any path: a read, a frame's cards, a stream's seed and changes, a polled
  live, a count, `match`, `order`, `group` or `facet` over `body` (refused
  403), the feed, a card's history, the export. Its insert's feed line
  carries no text, and an edit is logged only once the card is face up.
- **A person writes only as themselves.** `author` and every `*_by` field
  are pinned to `$jwt.sub` by the rules; a forged one is 403.
- **A dot cannot be dodged**: every dot insert runs `spend_dot`; `kind` is
  pinned to four names; a dot never moves and is never restored; nobody
  writes `allowances`, `members` or the feed directly.
- **Tokens**: HS256 with a 32-byte secret, 10 minutes, bound to the room's
  tenant; `alg: none`, a wrong secret, no `exp`, another tenant and an
  expired token are each refused. The `sub` lives in an HttpOnly,
  `SameSite=Strict` cookie MAC'd by the app.
- **Join codes** are kept as SHA-256 and compared in constant time; ten
  wrong ones a minute from one address, then 429.
- **New rooms** need no account here: five an hour from one address, then
  429. Each is a tenant on the workshop plan, placed with the router's
  token, so a deployment open to everyone puts `POST /api/rooms` behind
  its own sign-in.
- **Accepted**: `--sync 250` may lose a quarter second of a whiteboard at a
  power cut. Someone taken off a board keeps what their device held until
  it next connects; the persisted store is sealed by `cryptoKey` where the
  page passes one. Character-level co-editing is out of scope: the unit is
  a card's text.

## Test matrix

`test/board.test.ts` (29), over browser replicas in Node (`sync()` on the
package's `fennec.wasm`, `persist` over `fake-indexeddb`; Node 22, CI's, has
no `navigator.locks`, and the client holds a reopened replica back without
one):

| # | Holds |
| --- | --- |
| 1 | a drop in the dropper's replica before its answer, in another's at the write's `Fennec-Seq` |
| 2 | two drops of one card: every replica and the server at the later-answered one |
| 3 | eight edits from one stamp: 1 lands, 7 refused, each replica equal to the server |
| 4, 5 | two offline edits merged word by word, 2 feed lines; an overlapping one a note with mine, theirs and base |
| 6 | an edit refused after a reload, merged by the reconcile at `pushed()` over the server's stamp: the reseed held until the page's `fresh` asks, nothing more refused |
| 7 | undo, refused undo, group undo all or none, redo, a removal undone |
| 8 | history: each edit's text before and after; a restore; no line of a draft's text |
| 9, 10 | 16 dots on an allowance of 5: 5 land, 11 refused; 30 people: 150 dots, every allowance 0 |
| 11 | a dot past the deadline refused; one taken back refunded once; never restored |
| 12 | ten offline replicas give 20 +1s each: 200 on the server and every replica |
| 13 | 50 offline writes in order, the 10 conflicting refused and put back, the rest once |
| 14 | ten answers lost: each resent under its key, one row and one feed line each |
| 15 | one feed line per landed write, in the write's own change; none for a refusal |
| 16 | the reveal: 12 drafts face down to each, face up at the call's change; a withdrawn one stays down; a late draft refused and sent face up |
| 17 | ten drafts written offline land face down once each, the token renewed at the 401 |
| 18 | a closed board refuses a move, an edit, an insert and a removal; a +1 lands |
| 19 | two PATCHes under one ETag: 200 and 412; the first resent replays 200 |
| 20 | added: a replica seeds the board at once; removed: its stream drops the rows in that change, its insert is 403 |
| 21 | a deadline already past refuses the next dot; `call end_votes` relabels the board |
| 22 | two beats, one cursor row; it leaves 15 s after its last beat, told to the stream |
| 23 | `match` on the replica finds a card written offline, with its offsets |
| 24 | 6 000 items reseed a replica in parts, the write it held kept |
| 25 | turns: an edit over another's, after one of mine landed, lands as written, no note; so does one over my other tab's newer stamp |
| 26 | G20, the stream held: an older echo of mine rolls the row back; the next edit waits for its own echo, then lands; three feed lines |
| 27 | a draft written offline and edited twice: both land in order, the reconcile raises no note |
| 28 | a card placed before the board is heard lands face down; met by the reveal offline, it goes up face up with its text; an edit on the old key follows |
| 29 | after a reload, a draft the reveal refused goes up face up from the pending store |

`test/security.test.ts` (23): a matrix of 39 operations by six identities
(the facilitator, an editor, a viewer, a room member not on the board,
another room's person, no token), each refused write checked with the
operator's token to have written nothing; forged tokens; the draft-leak
checks by every path; no binding's name told to a scoped token; `plus`
pinned to 0; the settings rules; `--call-rate`; a token expiring under a
stream and a replica; removal while offline; one account per replica; no
HTML sink in the page and its CSP; a style set through CSSOM, never an
attribute the CSP refuses; join codes; five new rooms an hour from one
address; the app's token kept to
`people`; a role change at the next statement; dots never restored, moved
or taken back by another; a viewer's refused writes put back; the
scheduled `end_votes` run by the operator alone; a cursor's name tag and
colour fixed at its insert; another room reached by no route.

`test/operations.test.ts` (4), every node at `--sync always`:

| # | Holds |
| --- | --- |
| 1 | the room moved to a third node under 8 replicas of 200 drops each: the move's install kept back at a relay until every replica has met the frozen room's 503 and its `Retry-After`; each 503'd write lands under its key, 1 600 feed lines for 1 600 answered drops, 8 rows, every replica equal to the server |
| 2 | the room's node killed (SIGKILL, a lease of 1 s) under 8 replicas: writes answered again on the promoted standby, no answered drop missing from the feed, none twice, every replica equal to the server |
| 3 | past `--idempotency-ttl` (2 s), each write's answer lost and its resend held until the server kept no key: a compare-and-set 412 the pending store marks landed, an `insertNew` 409 with one row, a dot 409 with one spent, a +1 counted twice |
| 4 | a `streams` quota of 2: a third replica waits, told `quota: "streams"`, and connects once a closed stream is let go |

`test/browser.test.ts` (8), real Chrome through `puppeteer-core`, run
where `CHROME_PATH` names it; the page reaches the router through a relay
(`test/proxy.ts`) that counts its streams and loses or holds its writes:

| # | Holds |
| --- | --- |
| 1 | a drag in one page drawn in another at its live offset with the dragger's cursor; the drop in both, one feed line |
| 2 | offline (`setOfflineMode`): 20 drops wait, the chip says "Offline · 20 changes waiting"; back online, 20 feed lines |
| 3 | a reload mid-queue, the first write's answer lost: the reopened page sends the ten under their keys, the lost one replayed, ten feed lines |
| 4 | a reload with the network gone: the page from the service worker, the replica and its five waiting drops from IndexedDB; back online, five feed lines |
| 5 | three tabs: one items stream (the leader's) and one cursor stream (the tab shown); the leader closed with a write's answer lost, the next leader sends it under its key: five drops, five lines |
| 6 | the connection budget: three windows with `leader: false` hold six streams, and a write from the third is sent only after a stream closed; with the default, four streams, and it goes at once |
| 7 | G14: a write from a tab that closes before its 412 is told to no tab; the tab left opens the merge note, mine and theirs |
| 8 | a dot past the allowance: the toast names "no dots left", and one dot stays, in the page and on the server |

`test/load.test.ts` (1), sized for CI: 20 people, 4 on full replicas and
16 on the HTTP client, two streams each, cursors at 5 Hz, each making 100
drops, 20 edits (30% on four hot cards), six dots on five and ten +1s,
offline for 20 to 60 of their operations at a seeded point (`LOAD_SEED`).
It holds no typed text lost (each typed word, whole, in an edit the feed
holds or in a note kept), no key twice, every answered drop in the feed
once, one feed line an edit that landed, spent and left dots the allowance,
the +1s held the +1s landed, every replica equal to the server, every 403,
409 and 412 the server answered told to the code that wrote it, and no 5xx.

Each test was run against a mutation it must catch; the pull requests list
them.

## Measured

Measured on 16 December 2026 on an Apple M1 (8 cores, 8 GiB, macOS,
darwin 25.6.0), Node 26.7.0, its one-minute load 1.59 at the start and
2.22 at the end, in 12.7 minutes: this example at 93fca460 against
release binaries of c520498b. Every node ran `--sync 250` but where a row
says, the room's plan lifted, so the database is measured and not the
quota. Each row is a fixed count of operations, p50 and p99 over them. It
is one command, from this directory:

```sh
CHROME_PATH="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" npm run bench
```

It writes `data/bench.json` and `data/bench.md`, the machine, its load
and the flags with them. `BENCH=smoke` runs every row at a cut size in a
minute or two, to see that it works; its figures are not to be quoted.

| Row | What | Measured |
| --- | --- | --- |
| Drop to visible | a drop's write to the last of N people's streams, and to a replica's live query, 200 drops at each N, cursors beating at the adaptive rate (10 Hz at 10 and 25 people, 5 Hz at 50, 3 Hz at 100) | to the last stream p50 57 ms, p99 99 ms at 10 people; 59 and 99 ms at 25; 142 and 187 ms at 50; 136 and 374 ms at 100. The replica's live query p50 107 ms, p99 150 ms at 10; 109 and 150 ms at 25; 191 and 236 ms at 50; 184 and 419 ms at 100 |
| Cursor to visible | a beat to another's stream, N in 10, 25, 50, 100 by 2, 5, 10 Hz, 60 beats each; the node's CPU at that rate (the writer's busy share) | the table below |
| The cursors rule | room-wide `read` against `read where board in (get members ...)`: a beat to the last of 100 scoped streams, 200 beats, and the node's CPU a beat | room-wide p50 501 ms, p99 514 ms, 11.10 ms of CPU a beat; per board p50 501 ms, p99 506 ms, 11.50 ms a beat |
| A write to what the rules read | `members` against `allowances` at 100 scoped streams (G17), 200 writes | `members` p50 1.18 ms, p99 4.71 ms, 7.45 ms of the node's CPU a write; `allowances` p50 0.43 ms, p99 0.53 ms, 1.55 ms a write |
| Bindings | a drop (`log_move`) against a +1 (none), and a group move of 50 cards, 500 writes each under one person's token | a drop p50 0.43 ms, p99 1.94 ms; a +1 p50 0.39 ms, p99 1.06 ms; a group move of 50 p50 3.54 ms, p99 3 592 ms |
| Storm | 16 replicas, 20 edits each on 4 hot cards: refusals a second, merged and sent again, notes opened, time to converge | 930.7 refusals a second; 9 merged and sent again, 229 merge notes; converged in 0.3 s |
| Return | 100 and 500 queued drops sent at 0, 50 and 150 ms added round trip (the relay's delay): time to `pushed()`, one write at a time (G12) | 100 queued: 0.09 s at +0 ms, 5.73 s at +50, 15.98 s at +150; 500 queued: 0.35 s, 28.66 s and 79.78 s. A write each: 0.9 and 0.7 ms at +0, 57.3 ms at +50, 159.8 and 159.6 ms at +150 |
| Seed and resume | 2 000 items: seed to `ready()`, and a persisted reopen (Node, `persist` over fake-indexeddb) | seed to `ready()` 59 ms; a persisted reopen 3.65 ms |
| The page | Chrome's CPU a second and frame times under 50 cursors at 5 Hz and 5 drops a second (with `CHROME_PATH`) | 206 ms of Chrome's CPU a second; frames p50 17 ms, p99 33 ms, 200 cards over 30 s. Run alone (`BENCH_ROWS=page`) on 19 December 2026 on the same machine, its one-minute load 1.31 at the start and 3.21 at the end, against the same binaries: the 16 December run lost the row to `__name is not defined` in the function the bench handed `page.evaluate`. A second run straight after, from a load of 3.03: 215 ms a second, the same frames |
| Memory | the node's RSS a scoped stream, read once every stream has seeded, 200 scoped items streams on one node | 154.6 KB a stream |
| Durability | a cursor beat at `--sync 250` against `always`, 10 people beating as fast as answered | `--sync 250` p50 1.22 ms, p99 4.01 ms; `always` p50 15 ms, p99 21 ms |
| Export | the one `/batch` of 2 000 items and 10 000 feed lines | p50 24 ms, p99 26 ms; 3.09 MB of JSON |
| Wire | bytes a change on a stream over 500 moves of one card, with `--http-gzip 256 --http-gzip-local` (every client here is on loopback, which a node compresses nothing for without the second) and with `--http-gzip off` | 269 B a change with, 450 B without |
| The keys | `_idempotency`'s bytes a key over 5 000 keyed drops, a key's row as JSON, extrapolated to 7 days at 5 drops a second (G18) | about 234 B a key; about 0.71 GB in 7 days |

A cursor beat to another's stream, p50 and p99, and the node's CPU as a
share of one core at the beats a second it took:

| People | 2 Hz | 5 Hz | 10 Hz |
| --- | --- | --- | --- |
| 10 | 4.78 ms, 493 ms; 3% at 20/s | 6.03 ms, 376 ms; 7% at 49/s | 5.09 ms, 396 ms; 14% at 92/s |
| 25 | 9.18 ms, 502 ms; 9% at 50/s | 9.11 ms, 297 ms; 23% at 123/s | 7.14 ms, 15 ms; 48% at 246/s |
| 50 | 10 ms, 38 ms; 24% at 100/s | 9.92 ms, 22 ms; 60% at 248/s | 15 ms, 51 ms; 103% at 489/s |
| 100 | 15 ms, 55 ms; 63% at 199/s | 12 ms, 51 ms; 133% at 492/s | 11 ms, 40 ms; 270% at 969/s |

The six-connection row is browser test 6: with `leader: false` a third
window's write waits until a stream closes, however long that is. The
headline, the largest room in which a drop is visible to everyone within
100 ms p99 on one node, is 25 people: p99 99 ms to the last of 25
streams, cursors at 10 Hz each. At 50, with cursors at 5 Hz, it was
187 ms. A replica's live query sees the drop later, p99 150 ms at 25.

## Gaps found

Each names what shows it and what the example does instead.

1. **Six connections per origin, one stream per shape** (G1). The listener
   speaks HTTP/1.1, and a replica opens a stream per shape. Here: one shape,
   cursors only while the tab is shown, polls for the rest, the router on
   its own origin. [sync.html now says so](https://fennecdb.com/docs/sync#connection-budget).
2. **Every write wakes every stream of the tenant** (G2): a cursor beat
   wakes the items streams too, about 15 µs of node CPU per open stream.
   Here: an adaptive cursor rate and the room's `writes` quota.
3. **Ephemeral state is durable** (G3, G4): a beat goes to the file, the
   standby and the change ring, and shortens every shape's horizon. Here:
   `@ttl(15s)` rows and `--changes 16384`.
4. **A scoped resume reseeds the whole shape** (G5): test 24 shows it, in
   parts.
5. **`--call-rate` counts binding runs a row** (G6): a write of 401 cards
   is refused 400, and the `writes` quota bites first. Here: a cap of 100.
   Its 429 carries no `retry_after_ms`, so a client waits a whole second.
6. **A binding cannot read the writer's claims** (G7). Here: the `*_by`
   fields, pinned by transitions.
7. **A `require` cannot reach a row whose insert is unanswered** (G8),
   nor, in the writer's replica, until the insert's echo came back: the row
   keeps its temporary id until then. Here: an edit of such a card goes
   unguarded and the reconcile decides it; undo says "not yet".
8. **An answered write's row can read older until its own echo** (new,
   G20). Two edits in a row: after the second is answered, the stream's
   echo of the first overwrites the row in the replica, and a third edit
   chained on the second's stamp is refused by the replica itself. Here:
   an edit waits for its own echo (`echoed()` in `public/pending.js`;
   board test 26 holds the stream to make the rollback and fails without
   it). Lacking: the replica keeping an answered
   write's row until the change it was answered at.
9. **A replica's shapes are fixed at `sync()`** (G9), and a scoped one
   cannot be `board in (get members ...)`. Here: the shape is the room.
10. **A refusal after a reload carries no values** (G11). Here: the
    pending store, decided by stamp (test 6); a draft the reveal refused is
    known by its missing row and sent face up from its entry (test 29).
11. **The queue sends one write at a time** (G12): ten writes whose
    answers were lost took 5 s to resend (test 14); the bench's Return row
    measures it at an added round trip.
12. **A stream row overrides a pending write whole** (G13). Here: the
    canvas draws a card from the pending store while an edit waits.
13. **A refusal of a closed tab's write is told to no tab** (G14). Browser
    test 7 shows it: the leader sends the closed tab's write, the 412
    comes, and no tab's `onRefused` hears it. Here: each tab holds a Web
    Lock for its life and marks its pending entries with it; a tab waits
    for another's lock, and once it is let go reconciles that tab's
    entries, so the merge note opens in the tab left. Lacking: the client
    telling the leader's `onRefused`, or every tab's, of a write whose tab
    is gone.
14. **The JS client has no row read with its tag and no write with
    `If-Match`** (G15). Here: `fetch` for the settings dialog.
15. **limits.html said there were no conditional requests** (G16).
    Fixed in this pull request.
16. **A write to a collection a rule reads re-answers every scoped stream's
    rules** (G17): a write to `members` cost 2.7 ms of node CPU at 50
    streams against 0.77 ms for `allowances`. Here: dots in `allowances`.
17. **Once-only ends at `--idempotency-ttl`** (G18). Here: 7 days, the
    length of offline pre-work; past it, a resent +1 counts twice
    (operations test 3, at a TTL of 2 s, with the other writes' edges).
18. **A named statement's body has no branch and no `put`** (G19):
    membership is two writes.
19. **A room's `streams` quota above the node's `--http-max-streams` is
    taken but cannot be reached** (F1): the 65th stream was refused 503,
    not the quota's 429. Here: `--http-max-streams 0`.
20. **A write that no update rule admits answers 200 with nothing written**
    rather than 403 where the token may read the row (F8): an editor's
    `PATCH` of the board, a non-author's edit of a draft, a removed
    member's queued move. The replica resolves such a write, and the next
    seed puts the row right. Documented as intended in fennecdb #917
    (http-access): a 403 there would tell a token which rows its `where`
    reached beyond its rules; `require` makes the count a 412, and a field
    no update rule names is now a 403 whatever the rows.
21. **A closed stream keeps its place in the `streams` quota until the
    server next writes to it** (new). A node finds the connection gone at
    its next keep-alive, 20 s, and through the router the router's write
    comes first: a stream closed with nothing written left the room's
    quota full for 61 s, a third replica told `quota: "streams"` meanwhile
    and backing off to 18.5 s between tries. Here: operations test 4
    writes until the closed stream is let go (about a second). Fixed in
    fennecdb #918: a node and a router each watch a waiting stream's
    client and let the stream go as it closes, the quota's place free
    within a millisecond.
22. **A write made just before a reload can be lost** (new). The replica
    stores its queue in IndexedDB after the write, in the background, and
    nothing tells the page it is stored: a reload right after the tenth
    drop's write sent nine after it (browser test 3, before it waited for
    IndexedDB to go quiet). Lacking: a promise for "stored", or the queue
    stored before the write's promise is handed back. Fixed in fennecdb
    #915: `db.stored()` resolves once every write made so far is in
    IndexedDB, a follower's once the leader stored it ([A
    reload](https://fennecdb.com/docs/sync#stored)); browser tests 3 and 4
    reload once it resolves.
23. **The router has no gauge of a tenant's open streams** (new): the
    design meant to count the page's streams from `/_metrics`, and nothing
    there counts them by tenant (`fennec_node_streams` is a node's
    archivers). Here: the browser tests count them at the relay. Fixed in
    fennecdb #917: a node gauges them never by tenant, together and at the
    most one tenant holds (`fennec_tenants_streams`,
    `fennec_tenants_streams_max`); a tenant's own are its quota report's
    `usage.streams` (`/_shard/tenants/<tenant>/quota`).

## Files

```
schema/room.fennecql     a room's collections, the facilitator's statements, end_votes, the eight bindings
schema/rookery.fennecql  the app's own tenant: rooms and their codes' hashes
policy.txt               the access rules, the same on every node
src/config.ts            settings, the plan's quota, the group cap
src/tokens.ts            HS256 tokens and the seat cookie
src/rooms.ts             provisioning, join codes, people
src/server.ts            the page, its modules and the API; the CSP
src/cluster.ts           two tenant nodes and the router, and why each flag
src/seed.ts              the demo room; insertMany for big boards
src/main.ts              `npm start`
scripts/                 cluster, setup, dev, bots, ci.sh
scripts/bench.ts         `npm run bench`: the measurements, into data/bench.json and data/bench.md
scripts/shots.ts         `npm run shots`: screenshots of a running `npm run dev`
public/app.js            the room picker, the lobby and the board
public/canvas.js         the SVG wall
public/pending.js        the pending store, the edit path, the reveal's resend and the reconcile
public/merge.js          the word-level three-way merge
public/history.js        the feed and a card's history
public/export.js         JSON, SVG and Markdown
public/sw.js             the offline shell
test/harness.ts          a cluster a file, rooms, replicas in Node, raw streams
test/board.test.ts       correctness
test/security.test.ts    the matrix and the rest
test/operations.test.ts  a room moved and a node killed under replicas, past the keys' TTL, the streams quota
test/browser.test.ts     real Chrome, where CHROME_PATH names it
test/load.test.ts        twenty people at once, offline in turns
test/proxy.ts            the relay: a delay, an answer lost, a request held, the streams open counted
```
