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
npm run lint     # tsc and eslint
```

From the repository's root, `examples/run-tests.sh collab` runs
`scripts/ci.sh` on this checkout's packages and binaries; CI's
`examples (collab)` job runs it against release builds of `fennec-server`
and `fennec-shard`.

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

Each test was run against a mutation it must catch; the pull request lists
them. Real browsers, a tenant moved and a node killed under replicas, and
load are the next pull request's.

## Measured

Not yet: the measurements (drop to visible by room size, cursor rates, the
writer's busy share, a reveal at size, the return of a long offline queue)
come with the next pull request, on a quiet machine.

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
    answers were lost took 5 s to resend (test 14).
12. **A stream row overrides a pending write whole** (G13). Here: the
    canvas draws a card from the pending store while an edit waits.
13. **A refusal of a closed tab's write is told to no tab** (G14), read in
    fennec.js; the next pull request's browser test shows it. The pending
    store is shared by an account's tabs, so the next tab's reconcile takes
    it.
14. **The JS client has no row read with its tag and no write with
    `If-Match`** (G15). Here: `fetch` for the settings dialog.
15. **limits.html said there were no conditional requests** (G16).
    Fixed in this pull request.
16. **A write to a collection a rule reads re-answers every scoped stream's
    rules** (G17): a write to `members` cost 2.7 ms of node CPU at 50
    streams against 0.77 ms for `allowances`. Here: dots in `allowances`.
17. **Once-only ends at `--idempotency-ttl`** (G18). Here: 7 days, the
    length of offline pre-work; past it, a resent +1 counts twice.
18. **A named statement's body has no branch and no `put`** (G19):
    membership is two writes.
19. **A room's `streams` quota above the node's `--http-max-streams` is
    taken but cannot be reached** (F1): the 65th stream was refused 503,
    not the quota's 429. Here: `--http-max-streams 0`.
20. **A write that no update rule admits answers 200 with nothing written**
    rather than 403 where the token may read the row (F8): an editor's
    `PATCH` of the board, a non-author's edit of a draft, a removed
    member's queued move. The replica resolves such a write, and the next
    seed puts the row right.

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
```
