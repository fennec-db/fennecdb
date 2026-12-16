# Wickfen: a multiplayer game held by the server alone

Wickfen is a browser game for two or four people at once. The fen is a hex
marsh at night, and each player is a *keeper* who starts with one lantern on
its rim. Every round lasts four seconds, and every keeper moves at the same
time: each kindles the reed beside one of their own lanterns. Where two
keepers reach for the same reed in the same round, the flames smother each
other and the reed fills with smoke. The keeper whose lanterns are worth the
most when the last bell rings wins.

There is no game server. `fennec-server` holds the state and is the only
judge of the rules:

- a move is an optimistic write from the player's own replica of the match,
  drawn at once and put back with the server's reason if refused;
- a statement bound to that write checks the move and records it where no
  other player's token can read it;
- a held call, woken by the server's clock, rings each round's bell, and the
  round is resolved in the bell's own block;
- each match is a tenant of its own behind `fennec-shard`, made when the
  lobby's held quorum claim finds enough keepers, and deleted an hour after
  its points went into the season;
- a spectator in another region watches from a read replica there, placed
  when the first one arrives.

A visitor alone is in a match within seconds: bots wait for no one, and
take the seats a person leaves open.

This is the second of three pull requests: the game, spectators abroad,
seasons, *Live now*, failover, load and the measurements' script. Runs in
real browsers come next (see [Not yet](#not-yet)).

## What it shows of fennecdb

| | Where in Wickfen |
| --- | --- |
| **Statements bound to writes** as a game's rules | `kindle` (after `insert orders`) judges a move in the order's block, each guard's `else '...'` the reason the player sees; `ring` (after `set match`) resolves a round in the block of the bell that ends it |
| **A held call woken by the clock** as a sub-second tick | a bellhouse holds `call bell` with `Fennec-Wait`; its `set` compares `ends_at` (`@sorted`) with `now()`, so the server's clock wakes it, and answers the row it wrote (`returning`). Two bellhouses hold the same call: one group, one run, each bell rung once and told to the one whose call rang it |
| **Fog of war by policy, on live streams** | `heat` and `by` are withheld from every token, so a write that changed only them is told to no stream; an order is its keeper's alone until a rule reading `rounds` lets it into every stream at the bell |
| **A replica as prediction** | the page and the bots `sync()` the match; an order is `insertNew`, local before the server answers, a refusal told to `onRefused` with `e.reason` and put back, a lost answer sent again under its key and replayed |
| **A held quorum claim** | the gate holds `set tickets ... order at limit 4 require 4` until four keepers wait, and takes the four the server stamped first |
| **A tenant per match** | made by `PUT /_shard/tenants/m-<id>` with its schema (statements included) and quota, seeded in one `/batch` under an idempotency key |
| **Named statements with a `call` grant** | `queue` stamps a ticket with the server's `now()` (no player may insert one); `leave`, `standings` |
| **A scheduled statement as a safety net** | `abandon every 1m` ends a match no bell has rung for a minute, and its write wakes `ring`; `expire every 1m` drops tickets left waiting |
| **Read replicas in another region** | spectators abroad read through router E (`--replica-of`, `--near east`): a match's read replica in east is placed (`PUT /_shard/tenants/m-<id>/read-replicas/east`) when the first spectator there arrives, and their marked reads are answered by it, never from before a change named to them |
| **`Fennec-After` carried in data** | the settle's `Fennec-Seq` and `Fennec-History` go into the match row; the result screen reads the season's leaderboard after them, near or home, never from before the player's own points |
| **An idempotency key as the settle's once** | both bellhouses settle each match: one keyed `/batch` of the same bytes, its second send the first's answer replayed, its guard (`require 1 else 'settled already'`) the once where the key has lapsed |
| **A query across tenants, merged in order** | *Live now* is one `/_shard/query` over every `m-*` tenant, `partial`, merged by the rounds left, cached in the lobby every two seconds; a tenant made or deleted mid-query is listed among the failures, never fails it |
| **Tenants that come and go** | a tenant per match, made with its schema at the matchmaker's rate and deleted an hour after its settle; a node killed under live matches fails them over on a lease, and no answered order is lost |

## What it needs

- Node 22 or later;
- release builds of `fennec-server` and `fennec-shard` (`cargo build --release
  -p fennec-server -p fennec-shard` from the repository's root), or
  `FENNEC_SERVER` and `FENNEC_SHARD` naming them;
- the browser module, `web/fennec.wasm` (`make wasm` from the root): the page
  opens its replica with it, and so do the bots in Node.

## Run it

```sh
make wasm                                                 # from the repository's root
cargo build --release -p fennec-server -p fennec-shard
cd examples/wickfen
npm install
npm install --no-save ../../web   # this checkout's client and its module
npm run dev      # three tenant nodes and router W in west, a node and router E in east,
                 # over a new directory under data/; the game on http://127.0.0.1:3000
                 # (PORT moves it), the gate, two bellhouses and three bots
```

Open http://127.0.0.1:3000, give a name, and choose *Duel* or *Fen*: a bot
takes every seat nobody else does. Open a second browser to play a person.
The lobby lists the matches being played (*Live now*) and the season; *Watch*
opens a match as a spectator, and with *watch from east* ticked, through
router E and the match's read replica there, which that first visit places.
`http://127.0.0.1:3000/?near=east` is a page standing in east: its result
screen reads the season from the lobby's read replica there.
`npm run cluster` and `npm start` run the database and the game apart, and
`npm run bell` one more bellhouse beside them, its rings one JSON line each.
`rm -rf data` forgets every match.

```sh
npm test         # every test file starts a cluster of its own, on ports the system picks
npm run lint     # tsc and eslint
npm run bench    # the measurements (below): minutes, on a quiet machine
```

From the repository's root, `examples/run-tests.sh wickfen` runs
`scripts/ci.sh` on this checkout's packages and binaries; CI's
`examples (wickfen)` job runs it against release builds.

## How it plays

| Mode | Keepers | Radius | Hexes | Pools | Wisps | Rounds |
| --- | --- | --- | --- | --- | --- | --- |
| *Duel* | 2 | 4 | 61 | 6 to 9 | 4 | 16 |
| *Fen* | 4 | 5 | 91 | 9 to 12 | 6 | 18 |

- **The fen** is one of three hand-made maps a mode (`maps/`), each the same
  under a half turn and a mirror, so every seat sees the same fen. Pools are
  open water and never lit; a will-o'-wisp is worth 3, reed 1.
- **A round** lasts four seconds, after an eight-second gather. A keeper may
  give one order: kindle an *open* hex -- reed or a wisp, not smoke, water or
  a lantern -- beside one of their own lanterns. An order is never taken back;
  a keeper who gives none passes.
- **Orders are hidden until the bell.** Everyone sees *who* has ordered, a
  mark beside the name; nobody sees *where*. At the bell every order of the
  round is drawn as a trail of light.
- **At the bell** a hex kindled by one keeper becomes their lantern; one
  kindled by two or more fills with smoke, nobody's, and stays closed through
  the next round. Lanterns are never lost.
- **The end.** A keeper's score is the worth of their lanterns; tied keepers
  share a place.
- **Seasons.** Each month is a season. A fen pays 5, 3, 1 and 0 points by
  place, tied keepers each taking the points of the place they share; a
  duel pays 3 to its winner, and 1 to each keeper in a tie.

Two keepers racing for a wisp both lose it to smoke, so the timing of an
order -- the mark appears the moment it lands -- is itself a bluff.

## Architecture

```
 browser                    src/server.ts (node:http)          fennec-shard            fennec-server --dir ×3
 ───────                    ─────────────────────────          ────────────            ──────────────────────
 lobby ── /api/session ───▶ a guest; tokens signed here
       ── /db/t/lobby ────▶ pipe ─────────────────────────────▶ /t/lobby ────────────▶ lobby: tickets, matches
          call queue; a held join
                            src/gate.ts: a held quorum claim ─▶ PUT /_shard/tenants ──▶ m-<id>: match, board,
                            a mode, the match made and seeded                             links, keepers, orders,
 match ── /db/t/m-<id> ───▶ pipe: four SSE shapes, the ───────▶ /t/m-<id> ───────────▶ rounds; kindle, ring,
          sync(), insertNew  replica's writes                                            bell, abandon, standings
                            src/bell.ts ×2: a held call bell ─▶ /t/m-<id>/_call/bell
                            the settle, keyed ───────────────▶ /t/lobby/batch ──────▶ lobby: ratings, results
                            src/gate.ts every 2 s ───────────▶ /_shard/query m-* ───▶ every match; lobby.live
                            src/bots.ts: replicas in Node ────▶ as a page

 spectator ── /api/watch ─▶ the match's read replica placed in east, a spectator's token
 (from east)  /east/t/m-<id> ─▶ pipe ────────────────────────▶ fennec-shard E ─────▶ e1 (region east): read
              marked reads (Fennec-Read: replica)                --replica-of W          replicas of the lobby
                                                                 --near east             and of watched matches
```

| Process | What it does | Token |
| --- | --- | --- |
| `fennec-server --dir` ×3 | the lobby and every match, each a tenant; runs each tenant's schedules | holds the app's public key (`--jwt-keys`) and `policy.txt` |
| `fennec-server --dir` `e1` | region east: read replicas alone -- the lobby's from the start, a match's once a spectator there asks | as above |
| `fennec-shard` W | places tenants on the nodes, region west; each with a failover copy on another node (`--replicas`), a node failed over on a 3-second lease | the router's |
| `fennec-shard` E | a standby of W (`--replica-of`) standing in east (`--near east`): a marked read of a tenant with a replica in east goes to `e1`, every other request home | the router's |
| `src/server.ts` | the page, guest sessions, tokens; `/db/` piped to router W and `/east/` to router E, so the page has one origin and a `connect-src 'self'` CSP; places a match's read replica in east on its first spectator there, the match the lobby lists under that name | signs every token; the router's, for that one call |
| `src/gate.ts` | one held claim a mode; makes, seeds and lists the match, then marks the tickets ready, which wakes each player's held join. Every step can run twice, so a gate stopped half-way -- or whose claim's answer was lost -- is finished by the next (`recover`). Every two seconds, *Live now* from one `/_shard/query`; a settled match's tenant deleted after an hour | `gate`, `seed` a match, the router's |
| `src/bell.ts` ×2 | holds `call bell` for every match the lobby lists, one held request each; settles a match it finds over, into the lobby's season under one key a match, and writes the change the settle landed at into the match row | `bell` a match (a subject a match, so `--request-rate` holds each apart), `settle` |
| `src/bots.ts` | while a person waits in a mode, queues as many bots as fill a match; a bot plays through a `sync()` replica, the browser module read from disk | `bots`, then `player` and `keeper` as a person's |

The tokens are RS256, signed by the app; the nodes hold only the public
half. A token names its tenant, so a keeper of one match is a stranger to
every other and to the lobby:

| Who | Claims | May |
| --- | --- | --- |
| a player | `{sub, name, tenant: lobby, role: player}`, 15 minutes | `queue`, `leave`, read their own ticket, turn their own `ready` ticket `joined` |
| a keeper | `{sub, name, tenant: m-<id>, role: keeper}`, the match and five minutes, minted only for a seat the lobby gave | read the match, the public board, the keepers, their own orders and every rung round's; insert their own orders (waking `kindle`); beat their own presence; `standings` |
| a spectator | `{sub: v-<random>, tenant: m-<id>, role: spectator}`, 30 minutes, for any visitor and any match the lobby lists | the public board, the keepers' names, colours and marks, rung rounds' orders, `standings`; nothing it can write |
| the bell | `{sub: bell:m-<id>, tenant: m-<id>, role: bell}` | `call bell`, waking `ring`; read the match and its keepers; write the settle's position into the match once it is over, and no other field |
| the settle | `{sub: settle, tenant: lobby, role: settle}` | move a playing match to settled once; add to ratings; insert results, which no token rewrites (`append-only`) |
| the gate | `{sub: gate, tenant: lobby, role: gate}`, and `seed` per match | claim tickets, record matches, write *Live now*, mark a settled match deleted; seed a new match |

## The lines that matter

The clock is one statement (`schema/match.fennecql`). While its `set`
writes nothing, `Fennec-Wait` holds the call; the server's clock reaching
`ends_at` wakes it, and only then can it ring. Each `case` reads the row as
it was, so one `set` makes every step -- the gather to round 1, a round to
the next, the last to over:

```
create statement bell() public scans comment 'the round bell' as
  set match {
    phase:   case when phase = 'play' and round >= last then 'over' else 'play' end,
    round:   case when phase = 'gather' then 1 when round < last then round + 1 else round end,
    ends_at: case when phase = 'play' and round >= last then ends_at else now() + len end
  } where phase != 'over' and ends_at <= now()
  returning phase, round, ends_at, last
```

A move is judged in the block of its insert, and recorded where no other
token reads it -- `heat` and `by` are withheld from every role:

```
create statement kindle after insert orders as begin
  get match select phase where phase = 'play' and round = new.round and ends_at > now()
    limit 1 require 1 else 'the bell has rung';
  ...
  get links select a where a = new.src and b = new.dst
    limit 1 require 1 else 'not beside your lantern';
  ...
  set board {heat: heat + 1, by: new.keeper} where hex = new.dst;
  set keepers {ordered: new.round} where sub = new.keeper
end
```

The rule that reveals the orders at the bell reads another collection
(`policy.txt`):

```
orders  read  where keeper = $jwt.sub or round in (get rounds select n)  for keeper
```

The page's replica (`public/app.js`) shapes the board with **no `select`**:
the token's rule does the hiding, and a write that changed only withheld
fields is told to no stream. (A `select` naming only shown fields was told of
it until fennecdb's #900, which landed with this example: finding F1 below.)

```js
shapes: [{ collection: 'match' }, { collection: 'board' }, { collection: 'keepers' }, { collection: 'orders', key: 'key' }],
...
state.replica.from('orders').insertNew({ keeper: me.sub, round, src, dst });
```

A bellhouse tells its ring by what its call wrote, never by the match
moving on: `bell` answers the row its `set` wrote, or none. The bellhouse
that lost the last bell is held to its wait's end, when the server runs it
once more and it finds the match over: a read beside the write would answer
`over`, past what that bellhouse knew, by the other's ring. An answer with
no row is no ring; `src/bell.ts` reads the match unheld before it holds
again.

The settle (`src/settle.ts`) is one block under one key a match, and its
answer's position goes into the match row:

```
set matches {phase: 'settled', ended: now()} where name = $1 and phase = 'playing' require 1 else 'settled already'
put ratings {player: $1, name: $2, season: $3, points: 0, wins: 0, played: 0} if absent      -- a keeper each
set ratings {points: points + $1, wins: wins + $2, played: played + 1} where player = $3 and season = $4 require 1
insert results {match: $1, player: $2, place: $3, score: $4, points: $5, at: now()}
-- then, in the match: set match {settled_seq: $1, settled_history: $2} where phase = 'over'
```

The result screen (`public/app.js`) reads the season after it, marked for a
read replica, which answers once it holds that change:

```js
fetch(`/${NEAR ? 'east' : 'db'}/t/lobby/query`, { method: 'POST', headers: {
  'fennec-read': 'replica', 'fennec-after': String(m.settled_seq), 'fennec-history': m.settled_history, ... } })
```

*Live now* is one query across every match (`src/gate.ts`), merged by the
router:

```js
{ prefix: 'm-', partial: true, merge: { order: ['left'], limit: 20 },
  query: "get match select mode, round, last, last - round as left where phase = 'play'" }
```

## How concurrent writes are settled

Each match is one tenant with one write lock, and the server's order decides.

- **Two keepers kindle one hex.** Each order's `kindle` adds one to `heat`
  under the lock; at the bell `ring` turns `heat = 1` into a lantern and
  `heat >= 2` into smoke. Arrival order never matters, so a keeper 150 ms away
  has the chance of one 20 ms away, as long as both land before the bell.
- **A second order in a round** is refused by the unique index on
  `orders (keeper, round)`, whatever key it carries: a 409, put back.
- **An order racing the bell.** If the bell's block lands first, `kindle`'s
  first guard refuses the order (`the bell has rung`); if the order lands
  first, it counts. The round's end and its resolution are one block.
- **Two bellhouses.** Held requests binding the same values are one group
  with one run, answered to the one held longest; the other stays held and
  rings the next round. Ringing early is impossible: `now()` is the server's.
- **Both bellhouses gone.** Within a minute `abandon` ends the match, and its
  write wakes `ring`, which resolves the round in play.
- **Matchmaking.** `queue` stamps the ticket with the server's clock; a leave
  races the claim on the lock, and either wins whole.
- **A lost answer.** The replica sends the order again under its key, the
  server replays the first answer, and `kindle` ran once. A claim's lost
  answer leaves its tickets matched, which the gate's `recover` finishes; a
  held join's, a ticket joined, which the bot reads back and plays.
- **Settle once.** Both bellhouses settle each match they find over: one
  `/batch` to the lobby under `Idempotency-Key: settle-m-<id>`, the same
  bytes from each (the keepers by seat, the season the last bell's month on
  the server's clock), so the second is the first's answer replayed; with
  the key lapsed, `set matches {phase: 'settled'} ... require 1 else
  'settled already'` refuses it. Two of a keeper's matches settling at once
  both land: `points + n` is read under the lock.
- ***Live now* racing a tenant made or deleted.** The query asks `partial`,
  so such a tenant is listed among the failures -- `404` deleted from the
  directory while the query ran, or `404 collection match` before its
  schema landed -- and the refresh goes on with the others' rows, the
  lobby's cache replaced in one block.
- **A node lost.** Every tenant has a copy on another node, and the router
  fails a node over on its 3-second lease. The nodes sync every write
  (`--sync always`), under which a write is answered once its copy was
  sent it: an answered order is in the copy promoted. The replicas resend
  what was out under their keys, the bellhouses hold again, and the rounds
  around the failover ring late, none lost. Under `--sync 250` an answered
  order can be lost there (`test/failover.test.ts`, below), so a node that
  must lose none syncs always.

## Test matrix

Every test file starts its own cluster over a new directory, every process
on a port the system picks and found by its `listening on:` line, and waits
for events -- an answer, a bellhouse's event, a replica's live query -- never
for a time. Each was run against a change that breaks what it holds:

| File | What it holds | Fails when |
| --- | --- | --- |
| `test/rules.test.ts` | 300 seeded games over the six maps, 70% legal orders and 30% each guard's refusal: every order answered as `src/model.ts` judges it (status and reason), the board, the ready marks and one `rounds` row a bell equal to the model's after every bell, `standings` equal to its scores; smoke from four keepers on one hex, closed a round and lifted after; a keeper boxed in; tied places; `abandon` resolving the round in play | `kindle` judges only `round <= 2` (the policy admits the rest unjudged); any guard's reason changed |
| `test/bell.test.ts` | two bellhouses on 6 matches of 20 rounds of 150 ms: rounds 1..20 rung once each, 21 rings each told to exactly one bellhouse, no answer before its `ends_at`, each bellhouse's rounds only rising, the loser of each last bell answered at its wait's end with no row and reading the match instead; a bellhouse killed with SIGKILL at round 8 and the other ringing to the end | a ring told by the match moving on, not by the row the call wrote (22 rings a match, with #903's answer at a wait's end); the `set` ringing 100 ms early |
| `test/replica.test.ts` | real `sync()` replicas in Node: an order local while its write is held from the server, then the server's the same; each guard's refusal in `onRefused` with its reason and the replica ending where the server is, withheld fields never in it; a second order a 409 put back, and the other keeper's replica told the mark and not the order; an answer lost after the server wrote, replayed (`Idempotent-Replayed: true`) and `heat` 1 | the resend without its key (a 409, refused) |
| `test/security.test.ts` | the role matrix: 36 reads and writes by keepers of two matches, a spectator, the bell, the gate, a player, a lapsed token and none, every refused write checked to have written nothing; another keeper's order nothing by `get`, `count` or `group` before the bell; `heat` and `by` absent and refused by name; **the side channel on a replica's streams**: one board event between an order and the bell, the bell's, and no orders event by the ready mark, the order told at a change past its own; key squatting; 45 kinds of order all judged; a held bell before its moment answered at its wait having written nothing; a flood answered 429 while the other keeper orders; with `kindle wake` taken out, an order is a 403 | `orders insert` without `where keeper = $jwt.sub`; the board shaped with a `select` of the public fields (F1); `orders read` for every keeper |
| `test/spectate.test.ts` | over west and east: a match's read replica in east placed by its first spectator there and by none at home, and never for a tenant the lobby does not list; six bells each read near after its own change (`Fennec-After`, `Fennec-History`) showing that bell's round and board, every marked read answered by the replica or home in its place, a read call (`standings`) near, a marked write refused; a spectator abroad seeing a round's orders only once its bell rang; two bellhouses settling a fen once -- four results, places by score, 5-3-1-0 -- the season read near after the settle's change holding every keeper's points, the settle sent again replayed and under a new key refused `settled already`, the bell's token refused any field but the settle's once over; a settled match's tenant deleted past its retention, its results kept; *Live now* equal to a read of every tenant, and 400 refreshes beside tenants made and deleted meeting one listed, never failing | the lobby's lookup skipped (an unlisted tenant placed); the settle's guard taken out (8 results); `partial: false` (a refresh fails); a read near with no `Fennec-After` (ring 1 read stale) |
| `test/load.test.ts` | 8 four-keeper matches of 12 rounds of 400 ms, 32 replica bots, two bellhouses as processes (one killed with SIGKILL at round 6) and the gate, every request of them through a proxy that cuts 5% of the answers after the node wrote them: each final board the model's, replayed from the server's orders round by round, every order legal when it landed; each bot's orders sent equal to those answered and those refused, every refusal a reason; rounds 1..12 rung once in every match, 96 in all; each match settled once; every replica ending on the server's board | the replica's resend under a new key (a lost answer's order refused 409 though it landed) |
| `test/failover.test.ts` | 8 duels of 14 rounds of 500 ms on three nodes with a copy each, the node holding the most matches killed with SIGKILL once every match rang round 3: its tenants live elsewhere after, and the same holds as under load -- no answered order lost, none twice, every round rung once, every match settled once | the nodes at `--sync 250` (an answered order missing from the copy promoted) |
| `test/match.test.ts` | four `fen` tickets make one match, seated in the order the server stamped them, each held join answered, the fifth waiting; a second ticket a 409, a bad mode a 400, a leave after the claim 412 `already matched`; a leave racing the claim landing whole; `expire` and the re-queue; a gate stopped between claim and `ready`, finished by the next and twice over, each ticket in one match; a visitor alone seated beside a bot, which orders in every round, each held open until its order is in; a bot whose ticket a match left `ready` joining that match, the visitor seated all the same; a bot whose seating join's answer and then its ticket read's were lost (`proxy.ts` cutting those two) playing the match it was seated in; a refused bot trying again a second later | the seats read `order at desc`; a bot's 409 answered by `queue` again (it never queues, the visitor waits unseated); the ticket read given up on its first lost answer (the bot errs and queues again, deleting its seat: the load test's 300 s hang); no pause after a bot's error (tries 114 and 206 ms apart) |
| `test/waits.test.ts` | a test out of time (`fixtures/let-go.ts`, one second) whose wait never comes: the wait rejects on the test's signal, its `finally` runs, and its file exits -- as the load, failover, bell and seasons tests' `finally` stop their bots, gate and bellhouse processes | the wait deaf to the signal (the file never exits, and no file after it runs) |

`scripts/ci.sh` runs `npm run lint` and `npm test`: 36 tests in about 70 s
on an M1.

## Measured

`npm run bench` (`scripts/bench.ts`) runs each measurement over a cluster of
its own -- three west nodes and router W, `e1` and router E -- reached
through the routers as the app reaches them, under `--sync 250` and then
`--sync always`, and writes `bench-results/<time>.json` and a Markdown
table of each, the one-minute load average beside it.
`WICKFEN_BENCH_SIZE=smoke npm run bench` runs it small, in a few
minutes, to prove it works; its figures are no measurement.
`WICKFEN_BENCH_ONLY=M3,M11` runs those measurements alone. The full run
wants a quiet machine; its figures replace the table below once run. A row
that measured nothing fails the run, naming it, and is never printed.

| # | Question | How | Measured |
| --- | --- | --- | --- |
| M1 | What an order costs a keeper | the replica's local apply, then the server's answer (insert + `kindle`), beside 1, 10, 50 and 100 live matches of 16 streams | not yet run |
| M2 | A write against its own match's streams | an order's answer with 8, 16, 32 and 48 streams in the tenant [docs: 0.26 ms with none, 0.94 with 60, 3.1 with 500] | not yet run |
| M3 | Whether tenants stay apart | a quiet match's order while others on its node hold 0, 500 and 1 000 streams, taken from fresh quiet matches as each runs out of legal orders. Each stream is a connection and a thread on the node (`--max-connections 4096`) and on router W (`--max-connections 8192`); macOS holds a process to 2 048 threads, and at 1 000 each holds about 1 024. Closed, they are waited for until both let them go, a keep-alive (`--http-keepalive`, 20 s) or two later | not yet run |
| M4 | How punctual the bell is | each ring's lateness past its round's end on the server's clock (`rounds.at`), 1 and 2 holders, 10, 50 and 100 matches of 1 s rounds | not yet run |
| M5 | What a round costs | `bell` and `ring` in the match tenant's `/_stats/statements` | not yet run |
| M6 | What a match costs to make | `PUT /_shard/tenants/m-<id>` with its schema, the seed `/batch`, the `DELETE`, the directory after 10 000 | not yet run |
| M7 | How long matchmaking takes | the fourth `queue` answered to all four held joins answered | not yet run |
| M8 | What spectators cost | 100, 500 and 1 000 spectators polling the board every 500 ms, home and through router E: reads a second, their latency, the replica's lag and CPU, an order's answer beside them | not yet run |
| M10 | How far one block's events drift apart | a bell's `board` event against its `match` event, on two streams, at 1 and 50 matches | not yet run |
| M11 | Matches per node | threads and RSS of a node holding 25, 50 and 100 matches of 16 streams [docs: a stream is a thread and 45-57 KB] | not yet run |
| M12 | The late-order window | orders sent in a round's last 100 ms refused `the bell has rung`, at round trips of 0 to 200 ms | not yet run |
| M13 | *Live now*'s query | `/_shard/query` over 10, 100 and 500 tenants, quiet and with tenants made and deleted, the share of answers with a failure listed and with one that is not a tenant coming or going [docs: 1.35-1.39 ms over 100 tenants] | not yet run |
| M14 | Schedules in many tenants | `abandon` in 25, 50 and 100 match tenants on one node: its run past its minute where it ended a match, and whether a run that found nothing wrote | not yet run |

M9, the page's connection budget, is measured in real browsers with the
next pull request.

## Not yet

- **In real browsers** (the next pull request): a page reloaded with an
  order queued, two tabs with one leader, the connection pill offline,
  `npm run shots`, and M9, the page's connection budget over HTTP/1.1.
- **The measurements' figures**: `npm run bench` on a quiet machine fills
  the table above.
- **A match ended while every bellhouse was down for over an hour**: the
  bellhouses watch the lobby's matches started in the last hour, so one
  `abandon` ended meanwhile is never settled, nor its tenant deleted; a
  sweep of the lobby's older `playing` rows would settle it.

## Gaps found

Track 0's spike ran every form this game leans on against release builds
before a line of it was written. Its findings, and what the game's pull
requests found:

| # | Finding | Status |
| --- | --- | --- |
| F1 | A scoped stream whose own `select` names only shown fields is told of writes that changed only withheld fields: with the board shaped as a `select`, every keeper learned which hex another kindled, 4 ms after. | Fixed in fennecdb #900, which landed in the same train as this example. Wickfen still shapes the board with no `select`, which never leaked |
| F2 | A held request answered at its wait's end gives its last run's answer, stale by up to the wait, marked by nothing: the bellhouse that lost the last bell is told `play` after the match is over. (A held write with no `require` answers `200` with no rows there; the claim, with one, `412`.) | Fixed in fennecdb #903, in the same train: a wait that runs out after a write runs the request once more, and answers the database as the wait ends. That answer moved the match on for the bellhouse that lost the last bell, so `bell` answers the row its own `set` wrote and `src/bell.ts` tells a ring by that alone, held by `test/bell.test.ts` |
| F3 | A deleted tenant leaves `<t>.fennec.lock` on every node that held it: a tenant per match leaves one file per match | Shown here: the gate deletes each match's tenant an hour after its settle, and its lock file stays on each node that held a copy (three matches made and deleted leave three; the documented behaviour, "for the name made again"). A deployment playing 10 000 matches a day keeps 10 000 empty files a node a day until a fennecdb change lets go of a deleted tenant's lock |
| F4 | A tenant made with its schema logs each statement its policy names as missing, at its creation: 8 lines a match | Partly fixed in fennecdb #904: the lines come once the schema landed, and name only the statements the tenant lacks -- a match still logs the two lines granting the lobby's (`queue`, `leave`): three matches made and deleted logged six, and the lobby six |
| F5 | The router's 400 for a schema a node refused is JSON inside a JSON string | Filed |
| F6 | `limits.html` says a tenant node has no read replicas yet; router tenants have them | Fixed in fennecdb #904's docs; this pull request's spectators abroad read from them |
| F7 | `Fennec-Seq` tells a scoped token *that* its tenant was written, on a write's, a call's and a `/batch`'s answer and every stream event's `seq` (a plain `/query` read carries none) | Documented here in `http-access`; the game makes the fact public as the ready mark |
| F8 | `--http-max-streams` (64 a tenant, a 503) caps a tenant's streams under any higher quota, beside a quarter of `--max-connections` | Fixed in fennecdb #904: a tenant's quota of streams holds it alone. `limits.html` and `server.html` size a `--dir` node for a realtime app with this pull request |
| F9 | A replica's live query opened before its shapes seeded reports `not found: collection` -- to `onError`, or, with none given, as an uncaught error that failed a test here -- and then answers once the shape seeds: an error for what is a wait | Filed (minor). Wickfen awaits `ready()` before its live queries |
| F10 | A tenant's write quota counts a seed block whole: the spike's `writes: 200` refused every write after a fen's 576-row seed for a second | A sizing note: the match quota is `writes: 1000` |
| F11 | An update line's fields are checked only against the rows in the line's scope: the bell's token, granted `update(settled_seq, settled_history) where phase = "over"`, sets `round` on a match in play and is answered `200` having written nothing, where on an over match the same `set` is a `403` | To be filed (minor: nothing is written either way, but the refusal a token meets depends on a row's state). `test/security.test.ts` and `test/spectate.test.ts` hold both answers |
| F12 | No client names a position someone else's write left: `FennecHttp` keeps the furthest position home named to it, and `batch()` answers its `seq` but not the history it is a change of. The settle's position is the bellhouse's, the read after it the player's page's | To be filed (G5). `src/position.ts` and the page send `Fennec-After` and `Fennec-History` with a `fetch` of their own |
| F13 | A read replica answers `201` to its `PUT` before it can answer a read: the first marked reads go home (`fallback`) until its image came and its primary said hello -- a few hundred milliseconds | The documented behaviour ("a replica answers nothing before it has caught up"); never a wrong answer. The cluster waits for router E to count a read the replica answered before a test reads near |
| F14 | Under `--sync 250` a failover can lose an answered write: with the nodes so, `test/failover.test.ts` finds a bot's answered order missing from the copy promoted | The documented trade (`--sync always` "so a failover loses no write the standby was sent"); the failover test runs `--sync always`, the dev cluster `--sync 250` |
| F15 | *Live now*'s query across tenants under churn lists a tenant being made or deleted in about 7% of answers (the spike's 6%), each a `404` of the two kinds | As the spike's C8 found. Q16's fallback criterion counts only the other failures: none in `test/spectate.test.ts` or the bench's smoke run, so the cache stays one `/_shard/query` |
| F16 | Not fennecdb's: on macOS, Node 26.7's `fetch` holds a request on a keep-alive connection idle half a second to four seconds until about four seconds after the one before it -- a read after a 1 s pause took 3 s, so an order sent 300 ms before the bell landed after it. Python's `http.client` against the same server, and Node 22's `fetch` on Linux, took a millisecond | `scripts/bench.ts` sends every timed request through `node:http`; the tests wait for events, and CI runs Node 22 on Linux |

## Files

- `schema/match.fennecql`, `schema/lobby.fennecql`: the collections and every
  rule of the game as statements; `policy.txt`: who may do what.
- `maps/*.json`: the six fens, by their pools' and wisps' seeds.
- `src/`: `server.ts` (the page, sessions, tokens, the pipes, spectators),
  `gate.ts` (matchmaking, *Live now*, the retention sweep), `bell.ts` (the
  clock and the settle), `settle.ts` (places, points and the settle's
  batch), `position.ts` (`Fennec-After` by hand), `bots.ts`, `model.ts` (the
  rules again, for the tests and the bots), `maps.ts`, `cluster.ts`,
  `tokens.ts`, `jwt.ts`, `app.ts`, `main.ts`, `env.ts`.
- `public/`: the page, plain modules with no build step.
- `scripts/`: `dev.ts`, `cluster.ts`, `bell.ts`, `bench.ts`, `ci.sh`.
- `test/`: the nine files above; `harness.ts`, `games.ts` (what load and
  failover hold of every match, and the waits that end with their test),
  `proxy.ts` (the proxy losing answers) and `fixtures/`.

The game, its rules, its maps and its words are its own.
