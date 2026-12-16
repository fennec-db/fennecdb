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
  lobby's held quorum claim finds enough keepers.

A visitor alone is in a match within seconds: bots wait for no one, and
take the seats a person leaves open.

This is the first of three pull requests. This one is the game in one
region; spectators in another region, seasons, *Live now*, failover, load
and measurements come next, and runs in real browsers after (see
[Not yet](#not-yet)).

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
npm run dev      # three tenant nodes and the router over a new directory under data/,
                 # the game on http://127.0.0.1:3000 (PORT moves it), the gate,
                 # two bellhouses and three bots
```

Open http://127.0.0.1:3000, give a name, and choose *Duel* or *Fen*: a bot
takes every seat nobody else does. Open a second browser to play a person.
`npm run cluster` and `npm start` run the database and the game apart, and
`npm run bell` one more bellhouse beside them, its rings one JSON line each.
`rm -rf data` forgets every match.

```sh
npm test         # every test file starts a cluster of its own, on ports the system picks
npm run lint     # tsc and eslint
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
                            src/bots.ts: replicas in Node ────▶ as a page
```

| Process | What it does | Token |
| --- | --- | --- |
| `fennec-server --dir` ×3 | the lobby and every match, each a tenant; runs each tenant's schedules | holds the app's public key (`--jwt-keys`) and `policy.txt` |
| `fennec-shard` | places tenants on the nodes, region west | the router's |
| `src/server.ts` | the page, guest sessions, tokens; `/db/` piped to the router, so the page has one origin and a `connect-src 'self'` CSP | signs every token |
| `src/gate.ts` | one held claim a mode; makes, seeds and lists the match, then marks the tickets ready, which wakes each player's held join. Every step can run twice, so a gate stopped half-way is finished by the next (`recover`) | `gate`, `seed` a match, the router's |
| `src/bell.ts` ×2 | holds `call bell` for every match the lobby lists, one held request each | `bell` a match (a subject a match, so `--request-rate` holds each apart), `settle` |
| `src/bots.ts` | while a person waits in a mode, queues as many bots as fill a match; a bot plays through a `sync()` replica, the browser module read from disk | `bots`, then `player` and `keeper` as a person's |

The tokens are RS256, signed by the app; the nodes hold only the public
half. A token names its tenant, so a keeper of one match is a stranger to
every other and to the lobby:

| Who | Claims | May |
| --- | --- | --- |
| a player | `{sub, name, tenant: lobby, role: player}`, 15 minutes | `queue`, `leave`, read their own ticket, turn their own `ready` ticket `joined` |
| a keeper | `{sub, name, tenant: m-<id>, role: keeper}`, the match and five minutes, minted only for a seat the lobby gave | read the match, the public board, the keepers, their own orders and every rung round's; insert their own orders (waking `kindle`); beat their own presence; `standings` |
| a spectator | `{sub, tenant: m-<id>, role: spectator}` | the public board, the keepers' names and marks, rung rounds' orders (the page that uses it is the next pull request's) |
| the bell | `{sub: bell:m-<id>, tenant: m-<id>, role: bell}` | `call bell`, waking `ring`; read the match |
| the gate | `{sub: gate, tenant: lobby, role: gate}`, and `seed` per match | claim tickets, record matches; seed a new match |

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
  server replays the first answer, and `kindle` ran once.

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
| `test/match.test.ts` | four `fen` tickets make one match, seated in the order the server stamped them, each held join answered, the fifth waiting; a second ticket a 409, a bad mode a 400, a leave after the claim 412 `already matched`; a leave racing the claim landing whole; `expire` and the re-queue; a gate stopped between claim and `ready`, finished by the next and twice over, each ticket in one match; a visitor alone seated beside a bot, which orders in every round, each held open until its order is in; a bot whose ticket a match left `ready` joining that match, the visitor seated all the same; a refused bot trying again a second later | the seats read `order at desc`; a bot's 409 answered by `queue` again (it never queues, the visitor waits unseated); no pause after a bot's error (tries 114 and 206 ms apart) |

`scripts/ci.sh` runs `npm run lint` and `npm test`: 26 tests in about 40 s
on an M1.

## Not yet

The next pull requests, with hooks left for them here:

- **Spectators abroad, seasons, *Live now*, failover, load** (PR 2): a second
  region and a router `--replica-of --near east`, read replicas placed when
  the first spectator there arrives (the `spectator` role is already in the
  policy and the matrix); the settle into the lobby's seasons and the result
  screen read after it (the bellhouse's `settle` token reads the lobby
  today); *Live now* as one `/_shard/query` across matches; a node killed
  under live matches; a load test behind a proxy that drops answers; the
  measurements. Finished matches' tenants are deleted there too, once
  settled: until then a dev cluster keeps every match it played, each match's
  `abandon` still run once a minute and the bellhouse's entry for it kept.
- **In real browsers** (PR 3): a page reloaded with an order queued, two tabs
  with one leader, the connection pill offline, `npm run shots`.

## Gaps found

Track 0's spike ran every form this game leans on against release builds
before a line of it was written. Its findings, and what this pull request
found:

| # | Finding | Status |
| --- | --- | --- |
| F1 | A scoped stream whose own `select` names only shown fields is told of writes that changed only withheld fields: with the board shaped as a `select`, every keeper learned which hex another kindled, 4 ms after. | Fixed in fennecdb #900, which landed in the same train as this example. Wickfen still shapes the board with no `select`, which never leaked |
| F2 | A held request answered at its wait's end gives its last run's answer, stale by up to the wait, marked by nothing: the bellhouse that lost the last bell is told `play` after the match is over. (A held write with no `require` answers `200` with no rows there; the claim, with one, `412`.) | Fixed in fennecdb #903, in the same train: a wait that runs out after a write runs the request once more, and answers the database as the wait ends. That answer moved the match on for the bellhouse that lost the last bell, so `bell` answers the row its own `set` wrote and `src/bell.ts` tells a ring by that alone, held by `test/bell.test.ts` |
| F3 | A deleted tenant leaves `<t>.fennec.lock` on every node that held it: a tenant per match leaves one file per match | Filed. This pull request deletes no match yet; PR 2 will, and will show it |
| F4 | A tenant made with its schema logs each statement its policy names as missing, at its creation: 8 lines a match | Filed (log noise) |
| F5 | The router's 400 for a schema a node refused is JSON inside a JSON string | Filed |
| F6 | `limits.html` says a tenant node has no read replicas yet; router tenants have them | Filed; the docs fix lands with PR 2's spectators |
| F7 | `Fennec-Seq` tells a scoped token *that* its tenant was written, on a write's, a call's and a `/batch`'s answer and every stream event's `seq` (a plain `/query` read carries none) | Documented here in `http-access`; the game makes the fact public as the ready mark |
| F8 | `--http-max-streams` (64 a tenant, a 503) caps a tenant's streams under any higher quota, beside a quarter of `--max-connections` | Filed; the sizing docs land with PR 2 |
| F9 | A replica's live query opened before its shapes seeded reports `not found: collection` -- to `onError`, or, with none given, as an uncaught error that failed a test here -- and then answers once the shape seeds: an error for what is a wait | Filed (minor). Wickfen awaits `ready()` before its live queries |
| F10 | A tenant's write quota counts a seed block whole: the spike's `writes: 200` refused every write after a fen's 576-row seed for a second | A sizing note: the match quota is `writes: 1000` |

## Files

- `schema/match.fennecql`, `schema/lobby.fennecql`: the collections and every
  rule of the game as statements; `policy.txt`: who may do what.
- `maps/*.json`: the six fens, by their pools' and wisps' seeds.
- `src/`: `server.ts` (the page, sessions, tokens, the pipe), `gate.ts`,
  `bell.ts`, `bots.ts`, `model.ts` (the rules again, for the tests and the
  bots), `maps.ts`, `cluster.ts`, `tokens.ts`, `jwt.ts`, `app.ts`, `main.ts`,
  `env.ts`.
- `public/`: the page, plain modules with no build step.
- `scripts/`: `dev.ts`, `cluster.ts`, `bell.ts`, `ci.sh`.
- `test/`: the five files above and `harness.ts`.

The game, its rules, its maps and its words are its own.
