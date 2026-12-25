# AGENTS.md

The router's invariants -- tenants and leases, regions and the global entry, read replicas and its own -- for code in `crates/fennec-shard/` and the tenant registry it drives in `crates/fennec-http/`. The rules every change meets, and where every other area's are, are in the root's [AGENTS.md](../../AGENTS.md). It is written from CLAUDE.md by `make agents-md`: edit that one.

## Invariants

### Tenants and leases

**[Scaling out is by tenant, one file
each.](../../docs/design/tenants.md#scaling-out-by-tenant)** The tenant comes from
the path, never the query; the router forwards bytes, parsing none; the
registry opens a file under its lock and closes it on its last `Arc` alone,
never while its follower or anything beside it holds the database, looked
at again just before the tenant goes (`close_with`): no two `Database`s
share a file. A release, a close and the shutdown let the database go
first (`held::let_go`), before any ask for its lock, where a rebuild
waiting to place its graph holds readers back -- a follow, and a refused
copy's delete, before they look at the copy, a close once its look found
no holder, each taking it back where the tenant stays open: a rebuild of a
worn graph beside it, and a compact rebuilding its graphs, give up rather
than hold the file's lock past it, one picked up before a take-back at its
next step all the same (`held::stops_since`). A copy a failover may promote stays open once
opened, its follower running or not, and the node's scrape counts it
(`fennec_copies_disconnected`); a promotion and a follow keeping the copy
open steer its follower one at a time (`Tenant::steering`), the last
whole, never a primary with its follower running. A tenant's role is its file's, not the node's
`--replica-of`; a move is `freeze` (an exclusive gate, held shared by
whatever writes rows -- a request, a scheduled run, a sweep's batch
(`Fence`): no write lands after the export), copy (relayed as it comes, never held:
`Pool::call_streamed`), install, the two copies' digests compared
(`Router::compared`, waited for as the image takes to walk: the same rows
at one change, or the move undone as a failed install is, both named; a
node predating the route not compared, the move going on), the flip --
one block with the target's identity, the hook set it holds and the frozen
source noted as a file left on its node (`Beside::left`), forgotten once
its `DELETE` answers 204 or 404 -- the source deleted once the standbys
were sent it (`standbys_sent`). A move left before its flip -- its router
stopped, its source never hearing its thaw -- is undone by the router
leading the directory, never left to an operator, as its nodes answer
(`undo_moves`: at its start, each look on a thread of its own, each repair),
under the tenant's claim, so never one under way: the placement stays marked moving,
`moving_to` naming the move and its target (`place_moving`, `OwnMove`),
until the source says it is thawed (a 404 too, but where its target holds
the image: the only copy, or the live primary), its image then taken back
by its identity, an older file's noted there kept beside it (`image_left`).
A move across regions marks none (`place` clears it): its source is that
move's to thaw. One refused at its export keeps no note, so there a thaw
unheard is marked, with no target, by the router that froze the source, once
the export failed and never before (`export_held`); beside a move noted landed
out of this region (`left_region`) an export is refused and such a mark left. A
freeze and a thaw name their move (`Fennec-Instance`, its image's identity;
`freeze_as`, `thaw_as`), so one landing late ends or makes no other's. A
freeze naming its move outlives its node's process, one naming none does not:
kept beside the file (`<t>.frozen`, `tenants::frozen`,
[why](../../docs/design/tenants.md#a-freeze-kept)), synced before it is
answered, met before anything writes the file opened again, gone, synced,
before its thaw takes a write and after its file at a delete. It is the
file's, by its identity -- by its inode where that is gone, noted as it
stands before anything puts it away or may tear it (`rebind`) -- and its
change: never another's at the name, a following copy's, nor one a release
keeping no freeze wrote on. Whatever writes a tenant or beside it, an admin's
route too, asks its fence, opening first one a freeze is kept for
(`open_kept_frozen`). A mark on another history -- its router promoted since,
maybe behind the flip -- is undone only where the target holds none of the
image or the source's very rows (`never_flipped`), an operator's otherwise:
never two copies taking writes, nor the image, failed over off its source,
noted by its identity, the live file's own. Its source, frozen in a 0.2.0 or
1.0.0-rc.1 node's memory alone, is frozen again where a look finds it taking
writes after one found it frozen, or the move is an operator's; frozen, it is
asked for nothing (`hold_source`). Only the file the directory names, by the
identity its freeze answered (`note_source`, before the image goes), over no
other's freeze (`hold_as`), never beside the thaw that ends the move, nor by a
router superseded. A move is an operator's on its nodes' answers alone
(`JUDGED`), by its id: a call unanswered is asked again at the next look. A
directory change is one block: a placement with what goes beside it, its
file's identity, lineage, quota and hook set -- a promotion's too
(`place_promoted`), a create dropping what its name kept -- and a tenant
forgotten with all of them (`Directory::place_with`, `remove_tenant`),
never a statement synced apart, after which a crash or a refusal leaves a
placement without its records or a name with another's. A delete has every
node `files` names take its file back by the identity there, an old
primary's too, before that block, which notes each that stayed
(`take_back_placed`): the row dropped with it is all that names the file.
A create or an install answers once the file and its name in the directory are durable
(`made_durable`, `fs::sync_dir`); either failing is a 500 that takes the
file back under `<file>.lock` (`take_back_made`), never one its open took
in (`Swept::taken`): a create, an install and a promotion meet a name gone
with a swap's image beside it before they put anything away or make
anything, the swap finished -- 409 at a create or an install, the copy
promoted -- or refused as the open is, 500 in its words, what it kept kept
(`half_swapped`), a promotion taking the tenant's lock for it only where
something is beside the name (`fs::anything_beside`), so one of a name the
node never held leaves no lock file, which nothing removes -- as `fennec
backup`, `restore` (`--tenants` too) and `import` (`--follow` too) into a
name with nothing at it ask their source first, `--force` or not
(`held::anything_at`, `Archive::plan`, `follow::ask`), a file made
meanwhile refused -- where an install
refused as it takes its image keeps its own, the lock holding
`.importing` from its first byte; a router has
no `--force` for it -- a move fails, a
failover leaves the tenant where it is placed, each saying the node's
words, and an operator renames or removes what the node kept. An install's image goes
beside the tenant's file under that lock and its claim of the name, held
through the rename: a second install, a create or a reclaim of the name
is refused at once, a 503 naming its wait (`Tenants::claim`), never the
409 that says a file is there, and the router asks again after the wait,
within `--upstream-timeout` (`ComeBack`). A node
is failed over on its own only under a lease, run on the boot clock
(`lease::Moment`) from the grant the router acknowledged, never a grant's
reading (`grant_from`); the router counts a node by the directory's
`leasing` record until the node ran one of its leases (`Leases::inherited`,
`Leases::entry`), granting one at a time, never with a list older than the
last it sent (`Leases::turn`, `lease::round_due`). Every write path meets
the engine's fence (`Database::set_fence`), every route answering a write
asks `answered_under_lease` (500 `outcome: unknown` once lapsed), and a node
promotes only a copy of the tenant's lineage and history
(`tenants::Expected`, 409) unless `force`d, and through its admin alone
(`replication::handle_tenant`: `/t/<t>/_replication/promote` is 404),
answering what the copy knew of its primary (`replication::Heard`), which
the router logs and counts (`fennec_router_promotions_total`), its line
saying what the copy was not sent is lost unless it was connected, nothing
behind and heard from within two keep-alives (`STALE_MS`). A pair recorded
sends its standby each tenant's follow under the tenant's claim, which a
failover promotes under (`set_node`), by the identity recorded for the file
there, a frozen one following by no other (`follow_copy_on_standby`): one
another operation holds is named `unreplicated` and followed once let go
(`follow_once_free`), and one placed elsewhere since is sent none, so no
follow answered within `--upstream-timeout` lands after its copy's promotion;
one not answered in time is named `unreplicated` and may where it named no
file, until a node refuses a follow older than its promotion. A node's words
reach the router's log and errors escaped, a refusal whole (`words`). A standby
router's directory is compared with its primary's at one change
(`--replica-compare`, `compare::start_one`; fennec-server's rule): its
file's rows, never the maps it forwards by, which
`catching_up_gives_the_maps_a_reading_gives` holds to a reading.

**[A failed attach is tried again, a file left taken back by
identity.](../../docs/design/tenants.md#replicas-tried-again)** `try_again`
repairs a failed attach under the claim;
`fennec_router_tenants_unreplicated` counts uncopied. A file left is a
`leftovers` row (`fennec_router_files_left`) with its ids
(`fennec_http::instance`, bound to the file by its inode and birth time,
never by a Unix device number, which a restart may change); the node deletes
it, or follows over it at an attach's 409, only while it holds the id
recorded (`Tenants::reclaim`, `files`), under its slot, a follow by its id
over a frozen file too; no id, never. A kill
leaves a copy's file an id its router knows at every point: each image is
named beside the file before it is renamed over it (`Sink::on_swap`,
`instance::swapping`), a follow turns the id in one rename just before
`.follows`' (`instance::turn`), never put away first, and a create names its
file before the file has the tenant's name (`stamp_beside`). Left: an old
primary's, or a copy's not following yet, between those two renames, and an
install's until its stamp. `<t>.instance` of an open tenant is read and
written under `Tenant::bound`'s lock, which a swap holds without the slot,
and of one let go only once `<file>.lock` is had, which a compact beside may
hold past the tenant. A row noted under an id is forgotten on its node's
word alone, never on a listing that lacks it (`look_at_leftovers`), and a
`files` row as its node says the file is gone (`forget_placed`). Its
tenant living, a copy its replica was moved off goes at a repair only while
the primary's file is the one it was made to follow (`files.follows`,
`take_back_copies`), and never on the directory's word: the primary's node
says it holds that file, the replica's that it holds its history (`copied`).
An old primary's, or a copy from before a failover or a move, may hold writes
no other file does, and stays.

**[A tenant's hook secrets are its file's, relayed by the router and kept
by none of its records.](../../docs/design/named-statements.md#where-the-secret-lives)**
`<t>.hooks` is bound to its file as `.instance` is (`tenant_hooks::Store`,
`fennec_http::instance`): its inode, its birth time only where the node
that wrote it and the one reading it both read one (a Linux release binary
reads none), and on a Unix never its device, a boot's number
(`instance::same`). Put away, synced, before every create, install,
follow, delete, reclaim and restore (`Tenants::put_away`,
`put_away_beside`), never adopted by another file -- an open sets aside one
naming another than it opened, and an event verified against a set no
longer the tenant's is the one 401 (`Store::opened`, `is_current`) -- and
kept by a promotion. Its open's own renames alone carry it, and a node
dying at any moment of one loses none: each image is named beside the
file, synced, before it is renamed over it (`Store::swapping`, told as
`.instance` is), one that could not be written then at the first tick that
can (`rebind_swapped`), and the file before is named no more once the image
has its place (`rebind`). A change of an open tenant's set holds
`Tenant::bound`'s lock, as a swap does to tell of its image, and binds it
to the file the open holds, never another put there (`replace`). One that
does not read, names another file or none, or whose file an error hides, is
set aside (`Store::set_aside`, `<t>.hooks.unread`), never removed nor
written over: no router keeps a secret; one naming another file or none is
logged as set again only onto a file that is the tenant's own (`ASKED`),
which no node can tell from another owner's of the name, and the runbook
and `webhooks.html` say so. A set 0.2.0 kept with `key delivery` reads,
written back as kept (`Hook::delivery`), so a move carries it.
`hook-secrets` answers a set to the node's admin token alone, never logged
or traced. The router's `PUT` is refused (409) while the
tenant moves -- its claim, its moving mark (`unmoving`), the frozen source
-- as a quota's is, and is answered once the primary and every copy a
failover could promote hold its version, a copy behind named and counted
(`fennec_router_tenants_hooks_behind`), every one where the set is not read
back, until `repair_hooks`, asking each copy its version, copies it; a
copy that lacks it -- attached, following, a move's target before the flip,
across regions (`Fennec-Hook-Secrets`, router to router) -- is sent it
(`send_hooks`), a standby its quota and its set each whatever the other
answered (`sidecars_on_standby`). Its directory holds names and versions,
never a secret.

**[A tenant node runs its tenants' schedules from one thread, by name, a
run no use of a tenant.](../../docs/design/named-statements.md#where-a-run-happens-and-once)**
`schedule::Node` keeps each scheduled tenant by its name, never an `Arc`,
and opens it through the registry as its slot comes (`Tenants::for_run`),
closing it after unless a request used it: a run never counts as a use nor
evicts a tenant a client used. `schedules.hint` never misses a tenant
holding a schedule: it is named, synced, before any scheduled definition
or installed file is written (`Node::note`), its look queued only once the
file is in place (`Node::installed`), and it leaves only once its last drop
is durable or as a frozen move's source leaves the node (`Node::left`). One
tenant's look panicking holds that tenant back, never the node. A new way a
tenant opens, closes, comes onto or leaves a node owes the scheduler's hooks
(`opened`, `closed`, `installed`, `forget`).

### Regions and the global entry

**[A node is in a region and a zone, and a tenant in its node's region.](../../docs/design/regions.md#regions-and-zones)**
Its region is its node's, kept nowhere else and fixed while the node holds
a tenant, a replica or a place in a pair (`holds`); a `--replicas` copy
and a pair's standby stay in the primary's region, another zone first
(`Router::replica_node`).

**[A region may keep its own directory, and leases and fails over inside itself.](../../docs/design/regions.md#region-directories)**
A request is relayed once, never again (`regional_admin`). A move across
regions is noted in the global directory before its source is frozen
(`note_move`), noted landed once the region it goes to took its image
(`move_landed`), and undoes each step before the release where the next
fails (`move_across`): the note unlanded first (`move_unlanded`) -- or
nothing touched -- then the copy deleted, or noted left (`take_back`), and
the source thawed, the note dropped once both are done -- at once where the
export was refused, its source that router's own to thaw. A source takes
writes again only under no note or an unlanded one. The release is the one
step not undone, one whose answer was lost too (`Unmet::MayHaveRun`, 503),
and the global router finishes a move it finds noted at its start and at
each repair -- forward where it landed and the region it goes to holds the
tenant, back otherwise (`finish_moves`) -- a move across regions taking back
one that never landed first, any other move or a delete of it refused
meanwhile (409). Its
flip is one block of the global directory, the note dropped in it -- a
refusal undoing the move where that directory keeps the region left -- its
answer's `source_removed` the releasing router's, its source noted in the
block letting it go and each copy that stayed noted (`remove_copies`); a
home whose region's directory does not place it, asked again under its
claim, is counted (`fennec_router_tenants_unhomed`, `placed_nowhere`). A
node refuses a router its lease's holder superseded (409 `held_by`,
`Lease::admits`), and another directory's grant while its lease runs.

**[One URL reaches every region: the Worker learns homes from the routers.](../../docs/design/regions.md#the-global-entry)**
It serves `/t/<tenant>/`, and `/_shard/` where `ADMIN` is set, never a
tenant's `/_replication`, decoding a path as fennec-http does
(`percentDecode`) and refusing one holding `%2F` as it does (`slashed`). It drops every address a client claims and names the
client (`CF-Connecting-IP`) in `Fennec-Client`, an HMAC under `ENTRY_TOKEN` a
router believes only with `--entry-token` and within 60 s (`audit::entry`),
and drops from all it forwards (`forwarded_headers`); a router refuses an
entry token empty or equal to another it holds, at the start and as a node
is added (`set_node`). A home is named, and a tenant not placed told of,
to a caller the router vouches for alone (`vouches_for`: the entry's mark,
a relay, its `--token`), anyone else's request going to a node in the
tenant's place (`stand_in`), which asks the token first and opens no
file, the tenant named past `~` (`tenants::STAND_IN`)
([router.md](../../docs/design/router.md#tenants-it-does-not-place)). Every
router answer carries `Fennec-Shard: 1`; a request that may have reached
one goes again only as a `GET`, `HEAD`, `OPTIONS` or keyed
-- a tenant's hook event among them (`hooked`) -- or, any request, after a
guessed region's router's 503 marked
`Fennec-Unsent`, which ran nowhere.

### Read replicas

**[Read replicas in other regions answer only marked reads.](../../docs/design/read-replicas.md#marked-reads)**
Only `Fennec-Read: replica` goes near, and
every server runs a marked request read-only on every route (`marked`, read
in `serve_connection` alone); a failover never promotes a read replica. One
is recorded once its node follows, its copy told it is one (`"reader":
true`, `Reader::marked`: its stream no standby); taken off, its record goes
first, sent to the standbys, then its file; no name is made again while a
directory keeps a trace of one (`reader_traces`). A copy answers only once its primary said
hello since it opened (`Tenant::ready`, else 503); a read replica is bound
to its tenant's lineage, which every promotion and restore keeps
(`fork_id`), and deletes itself rather than take another's
(`Follower::expect_lineage`). `Fennec-History` goes beside `Fennec-Seq`, and
`after` waits for that change of that history (`History::continues`). SDKs
send home's furthest position with each marked read, whose answer moves
none; home's 504 sets it, lower or not, only over the position that read was
sent after, never to an earlier term of its lineage. No lock is held across
a call to a node, and a refused hold makes none (`then`, never `then_some`).

### The router

**[The router tells a page one CORS rule, its
own.](../../docs/design/router.md#cors)** With `--http-cors` it answers
preflights and puts its own CORS headers in place of a node's
(`cors::is_cors_header`), never both. A forward carries no `Origin` it
answers for, `--http-cors`'s or its own under this machine's name
(`cors::vouched`), any other left for the node to judge, and names the
`Host` its client reached it by in `X-Forwarded-Host`, in place of any the
client sent -- a relaying router's kept, under its mark alone
(`forwarded_headers`) -- for an open node to ask as its own: never judged
at the router from a client's headers, which a rebound page sets as it
likes. Without `--token` the router is an open server, held to
fennec-http's rule, a forward without `--http-cors` to its `Host` alone,
the node judging its `Origin`. Listening past loopback, it forwards nothing
to a node asking no token (`open_node`, 403) but under `--insecure`, nor
to one not known to ask one (503), a node from before asked its
`/_whoami`, one ask out a node at a time that no request waits for
(`ask_now`, 503 meanwhile), and marks every forward by its listener's class (`mark_of`), a relayed or
entry-named one as past loopback, for the node to hold the same line.

**[The router looks at a pooled connection first, and resends only what
cannot have run or may run twice.](../../docs/design/router.md#pooled-connections)**
A request not sent whole goes again, one sent whole only if `replayable`
(a `GET`, `HEAD`, `OPTIONS`, keyed or marked read, or a `POST` to
`/t/<t>/_hooks/`, keyed by its event: the entry's rule alike), judged by
`Stage`, not errno; head and body are one `writev`. One never sent whole, the retry
spent, is the router's 503 marked `Fennec-Unsent` (`region::unsent`),
never a 502, and never once a try went whole (`Stage::Retried`); a node's
mark is dropped (`answer_out`), a relayed router's too once a hop before
went whole (`relay_send`, `after_cut`'s `ran`): a 502. Every dial goes
through `dial::resolve`, caching nothing; every body read allocates through
`zeroed` and refuses an answer with no length, and a forwarded one past
`--http-max-answer-bytes` is copied as it comes, never held whole nor
refused (`copy_out`, [held whole](../../docs/design/router.md#an-answer-held-whole)). A held request watches its
client for the head, over TLS through its session (`answered_or_gone`,
`Conn::peer`; `relay_send` at a relay): an end, a `close_notify` too, goes
on to the node, never taken for gone; a reset lets the node's connection
go.

**[A failover ends what the router has out to the node for the tenants it
moved.](../../docs/design/router.md#failover-cuts)** `promote_on` has `Pool::cut`
shut what is out to the node under the tenant's keyed mark (`mark_of`),
one word with the connection's state, never an answer begun (`ANSWERING`)
nor a descriptor reused (`CLOSED` before the close); a cut request follows
`replayable`'s rule, and a forward reads `Pool::moved` before the directory
and before its first byte. Only a failover cuts, granting the nodes it
moved tenants to as it ends (`granted_after`). A router following the
directory cuts too, as a write lands (`Arrived`) naming the node failed
over off (`failed_from`, cleared by every other: a move cuts nothing),
every bucket moved first (`cut_all`); it grants nothing, asking a copy
refusing a replay unrun again while its client stays, for the sooner of two
thirds of the recorded lease and `--upstream-timeout` (`copy_pause`).

**[A query across tenants is the router's admin's, merged as the request
says.](../../docs/design/router.md#queries-across-tenants)** Nodes run it
read-only; the router fails and names a tenant its merge cannot hold
exactly, and refuses (413) past its bounds, never cuts. It is one audit
`admin` line, the router's: each `/_shard/` arm marks its route
(`audit::admin_route`), and a node's read takes the mark back in its own
arm (`audit::admin_read`). Each arm has its line in `read_whole`, which
refuses (400) what it does not read.
