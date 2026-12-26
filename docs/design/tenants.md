# Tenants and leases

The long form of the invariants [crates/fennec-shard/CLAUDE.md](../../crates/fennec-shard/CLAUDE.md) lists under *Tenants and leases*: scaling out by tenant, the router's directory, moves, failovers and leases. Each section below is a paragraph moved word for word from CLAUDE.md, which keeps its rule in a few sentences and links here; "above" and "below" in them refer to the order the invariants had there, which [README.md](README.md#the-original-order) lists.

## Scaling out by tenant

**Scaling out is by tenant, one file each** (`fennec-server --dir`, `fennec-shard`,
whose directory replicates to a standby router like any other file, the
standby's maps catching up from the change ring -- 4 us a change at 100 000
tenants against 38 ms reading them all again under the router's write lock,
as the primary's writes land, and ending what the standby had out to a node
a failover took a tenant off ([router.md](router.md#failover-cuts)) --
reading `failed_from` beside each placement took a change that moves a
tenant to 4.1 us and one a failover made to 4.3, from 3.9;
`site/content/docs/sharding-design.html`). The tenant comes from the path
(`/t/<tenant>/`, looked up again per request, so a move, an idle close or
a delete between two of them is seen), never from the query, so tenants
cannot share a file -- they
would read each other's rows. A file each also keeps ids, the change sequence,
BM25 statistics and `lookup` per tenant, which is why the router forwards bytes
and never parses a query. The registry (`fennec-http/src/tenants.rs`) opens a
file only under its lock after checking the open map, and closes one only when
the map holds the last `Arc` -- a second `Database` over one file corrupts it
exactly as a second process would. `freeze` takes a per-tenant gate
exclusively so a write that passed the frozen check cannot land after the final
export; whatever writes rows holds it shared and looks at the flag under
it -- a request for its handling, a scheduled run, and each batch of the
`@ttl` sweep (`tenants::Fence`, `sweep::pass_held`), which before held neither and
deleted rows past their time on a frozen source after its export. A move is freeze, copy the image, install, flip the directory in one
block ([below](#a-directory-change-is-one-block)), delete the source; the change sequence travels in the image, so a
caught-up subscriber resumes on the target without a reseed. A tenant's
file is on disk with its name before a create or an install answers that
it is there, as every file renamed into a database's place is
(`durability.md`, *The sync log*): an install writes the image beside,
fsyncs it, forgets the old sync log durably, renames it into place and then
fsyncs the directory -- the last step missing until the #495 review found
it, so a power loss after the answer could take the name back, and a
move's flip pointed the router at a node with no file. A create's open
writes the magic alone with no fsync (`fs::open`), so the registry runs
the database's first durability before anything else can write it, which
fsyncs what the sink inherited (`Disk::inherited`; on a primary its `Tee`
waits for no stream, none attached yet), and then fsyncs the directory
(`made_durable`, for an open that found the file missing or empty -- a
`stat` that failed otherwise says nothing of the open having made it, and
is not taken for it). Either step failing takes the file back -- the
install's renamed file, the create's made one -- and answers 500: kept, it
was a file at the place that no router placed and none could take back by
its identity, unstamped, which every install after it met as there (409).
Each is removed under `<file>.lock`: the install's under the hold it took
before it made its image's file beside the tenant's, with its claim of the
name, held through the rename -- so that the file is the install's own, a
second install, a create or a reclaim of the name refused at once, a 503
naming its wait ([below](#an-install-under-way-is-no-file-there);
[replication.md](replication.md#an-image-taken-as-it-arrives), the move's
image) -- the create's -- whose hold went with its database's sink --
under the lock taken again once the database is let go
(`Tenants::take_back_made`, as `delete_unfrozen` removes a file), the file
left where another process took the lock meanwhile. The #497 review found
the create's removed after the drop with no lock held, where a shell or an
app that took the lock in between wrote on into a file gone; removing it
before the drop, under the database's own hold, was the other way, which
Windows refuses for a file a process has open. A file opened that was
there takes neither, and nor does one the open renamed in, a swap's image
a power cut left beside a name gone ([durability.md](durability.md#a-swap-half-done)):
judged by the `stat` before the open, a failed sync took that file back,
every write of it with it (the #778 review). A create meets such a name
first, under the tenant's lock and before it puts the name's identity and
hook secrets away (`half_swapped_held`): the swap finished, the
tenant there -- 409 "already exists", which a router takes as the tenant
placed -- or what an open refuses kept and the create refused, 500 in
the open's words; taken by the create's open, the image answered as a
new tenant with the old one's rows, its identity and hook secrets put
away first. `a_create_meets_a_tenant_a_cut_left_half_swapped_as_there`
and `an_open_that_took_an_image_in_takes_nothing_back` hold both. An
install meets it the same way, under the lock it holds from before its
image is taken (`half_swapped_held`), before a byte of the image is
written: checked by `path.exists()` alone, it put its file beside what a
refusal had kept "for a person to decide", and the tenant's next open
removed it, an image among it (#778's edges). A promotion of a copy whose
file is gone meets it too, where it answered 404: a whole image is the
copy, finished and promoted; what an open refuses refuses the promotion,
500 in the open's words. It asks first with no lock, the six `lstat`s
alone (`fs::anything_beside`), and takes the tenant's lock to look again
only where something is beside the name. Taken at every 404, as #782 had
it, the lock made `<t>.fennec.lock` beside each name a node was asked to
promote and never held -- a failover onto a node its copy never reached,
an admin's call naming the wrong node -- and kept it, as every lock file
is kept ([engine.md](engine.md#single-writer): removed, a process that
opened it before and locked it after would hold a lock no later opener
sees). With nothing beside the name there is nothing to finish, and the
answer is 404, as before #782, whoever holds the lock: one another process
holds with no file there yet -- a shell's open the moment before it makes
its file -- was 500 "open in another process" under #782's look.
`a_promotion_of_a_name_never_held_leaves_no_lock_file` holds the node's
directory byte for byte across promotions of a name never held, of a
deleted tenant's (its lock file there) and of one whose lock is held.
`fennec backup`, `restore` -- a tenant's in `restore --tenants` too -- and
`import` (`--follow` too) into a name with nothing at it ask their source
the same way, `--force` or not,
before the lock ([engine.md](engine.md#single-writer), *What a lock file is
left beside*). An install cannot: the lock holds `<t>.fennec.importing`
from its first byte against another process's install of the name and a
node's sweep as it starts, and what refuses an image is found as it is
taken, so an install refused there keeps the lock file it made, the name's
for the next try. A
router's move to such a target fails --
"`n2` holds a file of `acme` this router did not leave there" where the
install finished a swap, the node's refusal where it did not -- and the
tenant stays on its source, answered; a failover onto it leaves the
tenant placed where it was, its newest copy -- on the node failed over --
untouched, the node's words in the failover's line and its `failed`
list. The router has no `--force` here: it never writes
over a file it cannot account for (`clear_target`), and an operator
renames the image that is the tenant into place, or removes what the
node kept, then moves or fails over again.
`an_install_meets_a_tenant_a_cut_left_half_swapped` (a whole image, a
part, two images, and a node's start after keeping both),
`a_promotion_meets_a_copy_a_cut_left_half_swapped` and fennec-shard's
`a_move_meets_a_target_a_cut_left_half_swapped` hold them. `tenants::tests`'s
`a_tenants_file_is_durable_in_its_directory_before_it_is_answered` holds
the steps' order, on a node with a feed and one without, and
`a_tenants_file_the_disk_would_not_keep_is_taken_back` the failure path --
each fsync failed where it is made, a test build's `FAILS` turning that
step's call into the disk's error: 500, the file gone, the name free for a
create or an install again. That each fsync reaches the disk is
fennec-core's, and nothing a process sees of its own short of a power
loss. A node's tenants
are replicated to its standby, each through its own feed at
`/t/<tenant>/_replication`, and `POST /_shard/nodes/<n>/failover` promotes
them there one at a time -- separate databases, nothing to make atomic
between them. A tenant's role is its file's, not the node's `--replica-of`:
a replica's file follows, a primary's stays one, and a file new to a replica
node follows (the standby copy the router made). Every file on a replica
node was made to follow once, so an idle close or a restart undid a
promotion and the old primary's image wiped the writes since. A rejoining
node's tenants follow when the router records the pair
(`POST /_admin/tenants/<t>/follow`, each: the file says so on disk before
the follow is answered, [replication.md](replication.md#replication)), a
failover that moved every
tenant ends the pair, and no tenant is placed on or moved to a standby.
The router sends each of those follows under the tenant's claim
(`set_node`), which a failover promotes under (`failover`,
`fail_over_held`, `failover_replicas`) and a move holds from its freeze to
its flip. Sent under none, a pair recorded again -- a token changed, the
node added again -- beside a failover of the node had the standby told to
follow after the failover had promoted the same copy: forced in that
order, `acme`'s follow held on its way to the standby, the failover run,
then the follow let go, the promoted copy followed its old primary again,
and the tenant, placed on it, answered every write 403, a replica's, until
an operator promoted it by hand
(`a_standbys_follow_never_lands_after_a_failovers_promotion`). A tenant
another operation holds -- a failover, a move, a quota or a hook secret
being set, a repair, each under the claim -- is logged, named in the
answer's `unreplicated`, and followed by a thread once that operation lets
it go, if it is still the node's, waited for as `fail_over_held` waits and
given up after `HELD_WAIT` (`follow_once_free`,
`a_tenant_held_as_its_pair_is_recorded_is_followed_once_let_go`). Left to
the pair recorded again, as first built, a tenant a quota set held as an
operator recorded the pair stayed its old primary's file, no copy a failover
could promote, while `fennec_router_tenants_unreplicated` counted the
standby as its copy (`Directory::uncopied`), and nothing tried again: the
repair gives replicas, and leaves a pair's nodes alone. Under the claim the
placement is read again: the loop reads its list once, and a tenant a
failover or a move took off the node before its turn is no copy of the
pair's to follow -- a failover that left a tenant behind keeps the pair
recorded, so the standby was still found and told. While the loop or that
thread holds a tenant, through its calls to the standby -- the create, the
follow, the quota and hook secrets, each bounded by `--upstream-timeout`
(60 s by default) -- a failover on a lease meeting it waits for it
(`fail_over_held`), one by hand names it `failed` (502), and a move is
refused (409). Rejected: waiting for the claim inside the operator's `PUT`,
which a move holds through its whole copy; and leaving the order to the
node, which keeps the later of the two whole at best (#938's
`Tenant::steer`): the later is the follow, the wrong one for a directory
that placed the tenant on the copy. It costs about 120 ns a tenant -- a
claim taken and let go and the placement read, a release build's stand-in
of the three, best of 5 x 2 000 000 at a load of 2 on 8 cores -- beside the
two calls each tenant makes to the standby, and a thread only where a
tenant was held, on an operator's path no request or write runs.

The order holds for a follow the standby answers within
`--upstream-timeout`. One it does not is named `unreplicated` as the claim
is let go, and may still be on its way: a failover promoting the copy then
has it land after the promotion, and the tenant answers writes 403 as
before. #942's review forced it so -- the follow held past the test
router's 10 s, the failover run, then the follow let go: the standby
answered `PUT 409, promote 200, follow 200`, and the write through the
router 403 -- and the router cannot close it: it cannot call back a
request it gave up on, and taking the claim for longer narrows the window
without closing it. A follow the router gave up on is named, and its later
landing shown
(`a_follow_not_answered_in_time_is_named_unreplicated_and_may_land_later`);
only the node can refuse a follow older than a promotion, the follow
carrying what the node compares with its promotion's, which is
fennec-http's (`tenants.rs`). Until it does, a tenant named `unreplicated`
for a follow not answered whose writes answer 403 after a failover is
promoted by hand (`POST /_admin/tenants/<t>/promote` on its node).

A tenant whose follower runs is never closed as idle: the follower holds the
database rather than the tenant, and a close left it writing the file under
the next instance. Nor is one whose database anything else holds beside the
queries -- a compact or a warm-up for its whole run (`Tenant::db_in_use`):
the database holds the file's `<file>.lock`, let go only as it drops, and a
close meanwhile had every request's open wait 5 s for it and answer 500
(`docs/design/engine.md`, single writer). A rebuild of a worn graph puts
off a close as a compact does, but a release -- a delete, a follow, a
take-back -- and the shutdown let the database go first (`held::let_go`),
and the rebuild gives up at its next step rather than hold the file's lock
through a build of up to a minute, where the delete waited the 5 s for the
lock and answered 500, and a create of the name after it with it
([hnsw.md](hnsw.md#worn-graphs)). So does the node's own compact while it
rebuilds its graphs, every one with a tombstone, before it writes the
file: it then writes nothing; one writing the file finishes, as before.
First means before any ask for the
database's lock: a rebuild that has built its graph waits for the write
lock to place it, and each platform's lock -- Rust's `std` builds its
futex lock on Linux and on Windows, over `WaitOnAddress` there, and its
queue lock on macOS -- holds a reader asking after a waiting writer back
behind it. A follow looked under the read lock at
whether its copy followed that node already, and let go only after: it
waited out the place, and the rebuild, never told, placed a graph into a
database going. Where a read held the lock until the let-go, as the test
does, the follow and the rebuild waited for good: on a Windows runner the
test gave up after 30 s and the rebuild placed its graph as it did (run
50498927387, 19 December 2026; the one failure of the test in two weeks
of CI, the stop begun mid-build winning the race on every other run).
A follow now lets go before it looks and takes the word back where the
tenant stays open, following that node already, or frozen where the follow
names no identity (below) -- a rebuild told meanwhile gives up and is begun again at the next look, as at a
release refused (`a_follow_that_keeps_its_tenant_open_takes_its_let_go_back`).
A copy's delete for refusing a primary of another lineage
(`delete_refused`) read whether the copy still followed the same way,
under the read lock before its release, and lets go before it reads now
too, taking the word back where the copy was promoted meanwhile; what it
looks at first takes no lock of the database. The tests of a delete, a
refused copy's delete, a follow, a take-back and the shutdown begin each
stop once the rebuild waits to place its graph, the order that failed,
which failed the follow's and the refused copy's delete on every run
before. A follow stops the compacter's compact in its graph
phase as a delete does, each begun with the compact waiting to place
(`a_follow_stops_the_compacters_compact_in_its_graph_phase`): nothing
before the place takes the write lock (`link::compact`, the compact's
graph phase), so that order is the one to begin a stop in -- a delete
asking the lock before its let-go passes the test begun mid-build, as it
was, and fails it begun there.

A close let nothing go (`close_with`: an idle close's, the memory
ceiling's, a scheduled run's). It looked at what held the database
(`db_in_use`) once, before its syncs and checkpoint, and the compacter,
which picks each database up as it looks (`held::beside`), could pick it
up after that look: its compact or its rebuild then ran on, never told,
past the close, holding the file's lock, and the next request's open
waited `RELEASE_WAIT` for it and answered 500. Forced in that order -- a
compact begun once the close had looked, in its graph phase -- the close
closed, the compact rewrote the closed tenant's file, and the open
answered 500 after 5.01 s. A close now lets go once its look finds no
holder and its follower not running, both read without the database's
lock, and looks again just before the tenant goes, after its syncs and
checkpoint, before its feed is detached: a holder there keeps the tenant
open, its let-go taken back, until the next close
(`an_idle_close_stops_a_compact_begun_after_its_look`). A compact or a
rebuild that picks the database up after that second look is told and
gives up at its first step; the graph keeper's save, the sweeper's pass,
a warm-up and a linking slice read no stop and run to their end, the next
open waiting for them -- a window of an instant, the second look to the
drop. What it costs: a push to the let-go list and a second look a close,
100 ns where nothing else is let go and 17 us beside 1 000 databases let
go and still held (a debug build, timed over 100 000 pairs at a load of
2.8 on 8 cores), against a close's 3.1 ms at the median, its syncs. A
close refused once it has let go -- a copy a failover may promote, a feed
not sent, a holder at the second look -- takes it back, each refusal held
by a test (`a_close_refused_after_its_let_go_takes_it_back` the first
two), and a rebuild or a compact picked up before the take-back gives up
at its next look all the same, begun again at the next look 5 s on.

That word was first read as it stood at each look, so it reached a holder
only through a look between the let-go and its take-back: a compact or a
rebuild whose next look came after the close had taken it back -- between
two looks, a graph's build, a round's chunk, 1 024 documents apart, or
waiting for the lock -- ran on to its end, the tenant held open through
its graph phase and its rewrite. CI met that order on a Windows runner
(job 156008874281, 20 December 2026, the train of #938 with #939, #940
and #942): `an_idle_close_stops_a_compact_begun_after_its_look` holds a
read lock until the compact waits for the write lock to place its graph,
lets the close go, and drops its read once it sees the let-go. The
close's read of what its copy follows, and then its checkpoint's write,
took the lock ahead of the compact; the close found the compact at its
second look and took its let-go back; and the compact, looking under the
write lock after, placed its graph and rewrote the file (its log line:
`put in place 103.6µs`, a swap of 35.7 ms), the test failing at `the file
was compacted`. Rust's `std` lock on Windows is the futex lock Linux's
is, but `WakeByAddressSingle` does not say whether it woke a thread
(`sys/sync/futex/windows.rs`, `futex_wake` answering `false`), so an
unlock with a writer and a reader waiting wakes both
(`sys/sync/rwlock/futex.rs`, `wake_writer_or_readers`) and either may
take the lock; each unlock after clears the waiting bits, and the close's
next ask takes the lock while the compact, woken, waits to run. On Linux
the writer is woken alone and the close's read waits behind it, and the
test passed 400 runs of 400 beside three busy loops in `docker run
--cpus=3`, and on macOS's queue lock #938's 40 of 40. A holder
now marks where it picked the database up (`held::mark`, the compacter's
before `held::beside`), and its stop is a let-go said at any instant
since, taken back or not (`held::stops_since`): each word on a let-go is
numbered, and a database's last word is kept beside it for as long as it
lives, one entry for each database let go of at least once. A holder
picked up after the take-back runs, as before. Forced on every system --
the compact held between two of its looks (a `cfg(test)` hold in
`link::compact`) while the close lets go, finds it at its second look and
takes its let-go back
(`an_idle_close_stops_a_compact_that_looks_after_its_take_back`) -- the
compact placed its graph and rewrote the file on every run before, 20 of
20 in Linux beside the busy loops and the one on macOS, and gives up on
every run now, 100 of 100 in each, and the test CI failed passes 400 of
400 in Linux and 100 of 100 on macOS. What it costs: a word's number, and a
database's entry kept past its take-back. In a release build of the same
code (`rustc -O`, a stand-in for the database, three runs steady to a
few nanoseconds at a load of 3.1 on 8 cores), a let-go and its take-back
took 22 ns before and 24 now with nothing else let go, and a look 9 ns
and 8; beside 1 000 entries -- databases let go and still held before,
let go once and taken back now, the entries the change keeps -- the pair
took 1.15 us and 1.93, and a look walking them all 0.68 us and 0.47. A
node whose 1 000 open tenants were each let go once pays about 2 us more
at a close, against its 3.1 ms, and half a microsecond at a look, which
comes once every 1 024 documents a rebuild links.

The integration test of an idle close
(`an_idle_tenant_closes_and_reopens_with_its_data`, `tests/tenants.rs`)
failed once on a Windows runner: its client read nothing for 5 s, its
bound, and gave up (`response head`). Two orders give that. A stall of
the runner across the read, which #936 read in that run's log, every test
beside it held about 5.4 s; and a holder of the closed tenant's database,
whose reopen waits `RELEASE_WAIT`, 5 s, and answers 500 just after the
client gave up (#936 forced it: the client gone at 5.0014 s, the 500 at
5.0086 s). The test's tenants are in reach of the process's compacter,
graph keeper and sweeper -- the integration build keeps no registry apart
-- so the second order could run there; nothing shows that it did. Nor
does this change remove the failure under that reading: a holder still
there at the second look keeps the tenant open, and the test fails at its
close (`close_idle` answering 0) rather than at its GET. Its window was
the close's syncs, and is the instant after the second look now.

A follow under way as the node shuts down ends, and the copy it opens is
kept to the exit: the shutdown passes the slot the follow holds over as it
lets go and keeps the free ones, then waits for it (`held_at_the_end`) and
keeps the tenant the follow left in it, whose reopen does not ask whether
the node is shutting down
(`a_shutdown_keeps_the_copy_a_follow_under_way_opens`).

A follow and a promotion of one tenant steer its follower one at a time
(`Tenant::steering`). The follow holds the tenant's slot, the promotion
only the tenant it took (`promote_held`), and a follow to the node the
copy follows already keeps it open, halting, recording and starting its
follower: a promotion that took the tenant before it, its fork landing
between the follow's look at what the copy follows and its follower
started again, left a primary with `.follows` recorded and its follower
running. Forced in that order -- the promotion held once it took the
tenant, the follow once it looked, then the promotion let through -- it
did (`a_promotion_crossing_a_follow_waits_for_it_and_wins_whole`). The
promotion now holds the steer from its judgement of the copy to its
`.follows` removed, and that follow from its look to its follower started
again: the second is judged and run on what the first left, and ends
whole. A follow to another node lets the steer go before its release,
which waits for the tenant's holders, a promotion waiting for the steer
among them, and wins. What it costs: an uncontended lock at a promotion
and at such a follow, 9.3 ns taken and let go (a release build, best of
5 x 10 000 000 at a load of 3.8 on 8 cores), against their fsyncs; where
the two cross, the follow waits out the promotion's halt of the follower
under the slot, and requests to the tenant with it, as they wait out a
release's halt. The whole promotion under the slot was rejected: every
request to the copy waited out the follower's halt at every promotion,
minutes where an image is being loaded.
The router promotes under the tenant's claim (`failover`,
`fail_over_held`, `failover_replicas`) and places a replica under it, but
recording a pair sends the standby's follows under none (`set_node`):
recorded while its node fails over, the two still come in either order,
and the node keeps the last whole; the claim taken in `set_node`'s loop
would order them at the router. The router cannot tell a node that is gone from one it cannot reach,
and guessing makes two primaries, so it promotes on its own only under a
lease (`fennec-shard --auto-failover`, nodes `fennec-server --dir --lease`;
`fennec-shard/src/lease.rs`, `fennec-http/src/lease.rs`): a node stops
writing as its lease lapses by its own clock -- measured from a moment the
router acknowledged, where the router measures from when that answer came
back, and waits a tenth more -- and only then are its tenants promoted.
Each grant is numbered (`grant`, per node from a random start a router
process, `Leases::number`) and names the newest grant whose answer came
back within the pool's third of a lease (`acked`); the node keeps when it
answered each of its last 16 (`State::answered`, cleared as the holder
changes) and runs its lease from the one acknowledged, never from a
grant's reading (`fennec_http::lease::Numbered`, `grant_from`). Run from the
reading, a grant the router gave up on (`Answer::Silent`) and the node read
late -- held on its way, or left unread by a node stopped or slow -- was a
whole lease after the router had failed the node over, both copies
answering writes 200 (the review of #340's `late_grant.rs`), however late
it came. Read late now, a grant acknowledges what the router had counted
by its sending, a lease the failover outlasted; an answer that came back
late is acknowledged by no grant; a number the node never answered, or
answered for another holder, runs nothing; and a router's restart numbers
afresh, so a grant of the one before, read late, names no number this one
acknowledges. A grant is newer than the one the lease came from
(`State::basis`) by the answer it acknowledges, then by its own number --
one router process's, counted on as it sent them, the only grants that
name one answer -- and taken whole where it is newer, its list with the
lease `ms` from that answer, which may cut the lease held short; its list
alone where the lease has lapsed; not at all otherwise. The list replaced
on its own, as the design first had it, a late grant's list from before a
failover named the tenant again beside the lease a newer grant ran
(`late_grants.rs`'s `a_grant_read_late_takes_no_list_beside_a_newer_lease`);
judged by the lease it would run, as this branch first had it, a router
restarted or promoted with a shorter `--auto-failover` never cut a longer
lease short, failed the node over by its own and left it writing beside
the new primary, and a grant sent before another acknowledging the same
answer, read after it, put its older list back (the review of #343,
`a_router_restarted_with_a_shorter_lease_...`,
`a_late_grant_acknowledging_the_same_answer_takes_nothing`). The node says
whether it took a grant (`"took"`, which a node from before never says and
which means taken), and one it answered and did not take -- the first of a
router restarted or promoted, whose predecessor's lease runs -- is
`Answer::Kept`: the grant acknowledging it goes at once, with the list, and
is newer. Counted taken, the router believed the node held its list, and a
create right after a restart had its schema refused (503) and was taken
back. Two grants make a lease besides, so a grant whose answer says the
lease is short -- none, or under half a lease, what a node new, restarted
or back from a failover holds -- is followed at once by the one
acknowledging it too (`Leases::short`): left to the next round, a tenant
created with its schema was refused it (503), and so was the first write
after every create in the lease tests. A router from before numbers sends
none and its grant runs from the reading, as before, and a node from
before them ignores them (`Leases::unnumbered`, said once): leased the old
way rather than refused or failed over never, so a rolling upgrade in
either order keeps every node writing and failed over on its own, the late
grant open where either side is old. The node's lease runs on the boot
clock (`lease::Moment`: `CLOCK_BOOTTIME` on Linux, `mach_continuous_time` on
Apple's systems through `clock_gettime_nsec_np(CLOCK_MONOTONIC_RAW)`,
declared by hand; interrupt time on Windows, `QueryInterruptTimePrecise`
looked up at run time, `lease/windows.rs`, [windows.md](windows.md#7-what-else-windows-differs-in)
7i), which counts a suspend: on `Instant`'s
(`CLOCK_MONOTONIC`, `CLOCK_UPTIME_RAW`) a node suspended past its lease
woke with the lease left as it was and wrote beside its tenants' new
primaries. It fails closed, as std's `Instant::now` does: a boot clock that
stops answering panics, Linux decides once whether it has one (before
2.6.39, `Instant` throughout) -- a failure read past from call to call mixed
two clocks' moments, and a timebase guessed at 1 / 1 made an Apple silicon
lease 41.7 times as long. The router counts on `Instant`, which a suspend
of its own machine stops: it fails over later, never sooner. It cost a
write nothing: a fenced put 555-560 -> 548-552 ns on an M1, about 7 ns
saved, eight runs a side in ABBA turns (`make fence-bench`), and in
Docker's Linux VM (musl), where `CLOCK_BOOTTIME` is read through the vDSO as
`CLOCK_MONOTONIC` is, 1 488-1 677 against 1 472-1 720, quartet by quartet
the same at loads of 34-46 from other work; the clock as it stands, read
again at loads of 50-88, lower in every M1 quartet (804-880 against
821-1 114) and the same on Linux. No runner suspends, so the
clock's test reads it between two reads of a boot clock the system vouches
for -- `/proc/uptime`, `mach_continuous_time` -- which CI runs in a time
namespace whose boot clock is a day ahead of its monotonic one (`unshare
--time --boottime`, the test named whole and its one pass asked for):
reading `CLOCK_MONOTONIC` it fails there, and reading `CLOCK_UPTIME_RAW` on
a Mac that has slept. And a write landed under the lease is not answered as
a success once the lease has lapsed by the time it is answered
(`answered_under_lease`, from `handle_admitted`, the admin schema's route
and a `/_changes` consumer's commit): a process stopped between the fence
and the append, a suspend, or a durability that outlasted the lease -- a
cut stream waits out `SENT_WAIT`, a second, where a lease's tenth is half
of one at the default -- had it answered 200 and lost in the failover. It
is answered 500 with `"outcome": "unknown"`, and `seq` and `history` in the
body rather than in `Fennec-Seq`, which a client would take as its own (Go's
and .NET's code `outcome_unknown`, JavaScript's and Python's `outcome`); a
keyed one is told to send it again with its key, which the lapsed node
refuses before the key is looked up and the tenant settled replays or
makes once, and one with none that a read-back means something only a
lease and a tenth after the answer, the node answering reads with the
write in them until its tenant settles. What wrote is a statement that
writes (`metrics::writing`, a keyed replay's too) or a block landed in the
request (`metrics::landed`, set by `Hub::landed` on the committing thread):
a `/batch` holding a compact, a put landed and a later statement fenced,
was told 503 to come back as if nothing had. Both flags are cleared as each
request begins (`metrics::begin_request`): cleared by `record` alone, they
outlived the admin schema's answer, which records none, and the next read
on its keep-alive connection was answered as a write once its lease
lapsed under it (`tests/lease_answers.rs`, each failing with its part taken
out). A replayed `Idempotency-Key` found by a call whose statement reads
(`read_call`) is a write's answer too: the key was kept by the call when its
statement wrote, since made to read, and a reading call keeps none. Run
read-only under a freeze or a lapsed lease, that branch of
`handle_admitted` handed back every answer but a 403 as it was, and the
read path never set `metrics::wrote`, so a lapsed node's kept 200 went out
where it is `outcome: unknown` -- the #495 review's find. The replay sets
it (counted in `/_metrics` as the write it answers, as every other replay
is), and the branch asks `answered_under_lease` of every answer but the 403
it turns into a 503; under a freeze alone, the lease holding, the kept
answer goes out, its block landed before the freeze and so in the export
(`a_write_replayed_by_a_call_made_to_read_is_asked_of_the_lease`, failing
with either part out). A read-only request -- a read its client marked
(`Fennec-Read: replica`), as an SDK reading near sends a call -- passes the
freeze and the lease unasked and is answered as it ran, so the same key
sent marked to a home node whose lease lapsed still went out as the kept
200 (the #497 review). That branch asks `answered_under_lease` too of an
answer that wrote (`metrics::writing`, which only the replay sets there),
never of its 403, a marked write's own refusal, and a read answering no
write pays no look at the lease; the test sends the key marked as well.
On a copy the router places elsewhere, which the lease names as no
primary of it, such a replay is `outcome: unknown` likewise, as the
unmarked one there is. What
leases do not cover: a VM stopped by its host is no suspend to the guest --
under QEMU/KVM's defaults a `stop` and `cont` (QEMU sets the kvmclock back,
on arm64 the virtual counter), and under any of its settings a save and
restore or a live migration's blackout, leave every clock in the guest
where it stopped, the boot clock too, as do Hyper-V's saved state, VMware's
suspend, Firecracker's snapshot restore and a container's CRIU restore,
whose time namespace keeps the clocks going on from where they were -- so a
node paused so wakes with lease left and writes beside the new primary
until it runs out or it reads
the router's first grant after the failover. Every signal inside the guest
comes once it runs again and none is sound -- KVM's `PVCLOCK_GUEST_STOPPED`
is the soft-lockup watchdog's, in no interface userspace has; the TSC
against the monotonic clock hangs on the VMM's settings and misses a
migration; the wall clock is set by an agent after, or slewed -- so none is
built; a cloud's notice comes ahead (Azure's Scheduled Events `Freeze`,
GCE's `maintenance-event`), and the RUNBOOK's known gaps say which pauses
count; an answer that passed the second check goes out
whenever the process runs again; a stall of 16 rounds or more can push the
acknowledgement out of `answered`, the node holding no lease until the
grant after, sent at once; two directories leasing one node -- a
misconfiguration -- can take it in turns as each other's lease lapses,
neither holding one for long. A router started with a shorter lease than
the one before it -- restarted, or a standby promoted -- counted a node it
never reached by its own: cut off across the change, the node held the
longer lease and wrote while its tenants were failed over. The directory
records the longest lease a router leasing from it may have granted
(`leasing`, one row, written before a router's first grant where its own
is longer -- `Router::grant_term`, once a process; no block is written at
every start to ride in -- and sent to the standbys before any grant, as a
move's flip is, `SENT_WAIT` at most); a router counts a node by that record
(`Leases::inherited`, read as it leads) until the node has run a lease from
one of its grants (`Held::own`, set by `Leases::ran` on the node's
`"ran":true`, never by `Kept`, never by a take of the list alone -- the
answer read as the object it is, `Granted`: looked for as bytes,
`"ran":true` was sought in windows a byte too long and never found, so
every node was counted by the record until it came down, and a router
restarted at 3 s over a record of 10 s failed a node it had cut off over
11 s after it led, not 3.3 s after the node's last answer --
`late_grants.rs`'
`a_node_that_ran_the_router_s_lease_is_counted_by_it_not_the_record`;
#343's tests held only the other side), and
lowers it to its own once it has led a lease and a tenth of it
(`Leases::lowerable`): every lease granted before it led has run out, and
one started after it counts by what may still run. Never lowered, one 20 s
lease would have every router after it wait 22 s for a node it never
reached. Set by any `Taken`, a grant taken for its list alone -- a
restarted router's first, acknowledging nothing, on a node whose lease had
lapsed -- had the node counted by the router's own lease while a held grant
of the router before, acknowledging an answer the node's ring kept (a
restart keeps the holder), ran the longer one again: two primaries (the
review of #343's probe, `a_take_of_the_list_alone_...`). The node says
`ran` as it says `took`, and a node from before says neither, so it stays
counted by the record. A raise that cannot be written grants no longer than
the record, or this router's own where there is none: refused, every
node's lease lapsed and every node was failed over by a router whose
directory then refused the failovers too. The leasing thread's rounds come
a third of the lease granted apart (`Leases::granting`, the thread woken
as a grant finds it shorter, `grants_short`), and its first at once: a
third of its own apart, a 20 s router over a 1 s record granted a second
every 6.7 s and the node held no lease in 158 of 187 samples, and the
first round a third of its own lease after the start left a node without
a lease from the end of a shorter one before it -- a router whose lease
the record was raised to as well (`late_grants.rs`'
`a_router_that_cannot_record_its_lease_renews_at_the_lease_it_grants`, 84
of 113 samples without on e5b8413e). Each round after the first is due a
third after the last was due, not after the last woke
(`lease::round_due`), and one woken more than a third late counts from its
wake, so at most two rounds come together -- one woken just under a third
late, followed at once by the next, due as it starts -- and never the run
of rounds a stopped process missed: counted from the wake, every wake's
lateness put the rounds after it as late, and at background QoS, where a
park of a second wakes up to 0.2 s late, the rounds of a 3 s lease came
1.18 s apart on average and two of them up to 2.40 s, a node's next grant
left 0.6 s to be late in before its lease lapsed; 1.00 s and 2.04-2.18 s
now (a stand-in node timing the grants it was sent, four runs a side in
ABBA turns, the same beside six busy loops). `lease_stalls.rs`'
`the_leasing_thread_s_rounds_are_due_from_when_the_last_was_due` holds the
leasing thread to it by what it works each round's due out as, not by a
clock (`Router::rounds_on_schedule`). A thread finding the record raised
by another of this router's waits for the standbys too before its grant
(`standbys_sent`, at once once sent): each node's grant is a thread, and
the second node's went while the first waited. What it does not cover: the first
start after upgrading from a router without the record finds none and
counts by its own lease, and a record is a directory's, so a node moved from
the global router's leasing to a region's is counted by the region's alone
(the RUNBOOK says how to lower a lease and move a node). A router from
before the record writes and reads none (`late_grants.rs`'
`..._waits_out_a_node_it_never_reaches`, a restart and a standby promoted
at 3 s after 10 s, each failing with the record ignored or never written,
and `a_router_that_cannot_record_its_lease_grants_no_longer_than_the_record`).
Those tests' shorter lease is 3 s, as the other lease tests' is: at 1 s,
once a node that ran it was counted by it, the healthy nodes beside the one
cut off -- each grant bounded by a third of the lease, 333 ms -- went
unrenewed past 1.1 s at background QoS and were failed over, the replica
their failover dropped leaving the cut-off node's tenant nowhere to go.
Cut off, a node
stops about a round sooner, its lease run from the grant before the last it
read: at a lease of a second it stopped 386-406 ms after the cut against
main's 714-777, its 10 tenants writing again on their replicas 1.27-1.36 s
after against 1.26-1.42, four runs a side in ABBA turns; in a region keeping
its own directory 0.38-0.63 s and 1.41-1.70 against 0.67-0.98 and 1.35-1.73,
ten a side (at 5 s the bench cuts before the first round, so the node's
lease runs from its tenants' creates' grants: 3.9-4.1 s against 3.9-4.3). A
node's first create with a schema, its second grant sent at once, took 8.8
ms either way, eight a side; the router's added p50 stayed 20.5 and 20.6 us
against 20.5 in two sets of sixteen ABBA rounds (per round -0.3 to +0.4,
one +1.3; nothing on the path changed), and `fennec-shard`'s `__text` grew 64
bytes, `fennec-server`'s 2.3 KB. The fence is
the engine's (`Database::set_fence`), asked in `commit` as a block lands and
in `may_write` before a schema change or a maintenance, so every write path
honours it; asked as a lone write started too, it took a `put` from 827 to
898 ns, once 822 to 846. The lease names
the node's primaries, not the node: a node back from a failover writes none
of its stale copies before the repair its answer triggers has them follow.
The list rides only when its epoch (FNV of the sorted names) changed, and a
node that does not hold it answers 412; a create or a move grants the new
list at once. Grants go out each on a thread of its own over a pool
bounded by a third of the lease, and a round waits for none of them
(`Router::round`): it waited for every grant before it looked for a lapse,
and in V5's drill a grant to a node gone, recorded by a name its resolver
was slow to refuse -- the lookup bounded by nothing -- held the round up
until the region's healthy nodes stopped writing (18 s in CI) and were
failed over themselves, the dead node's tenants writing again 30 s after
the kill. To one node a grant goes one at a time, a round sending none
while one of its own is under way (`Leases::begin_grant`; sent anyway,
one that took its whole bound had another queued behind it every round),
and never with a list read before the last one it was sent
(`Leases::turn`, each reading of the directory numbered): a round reads
every list as it starts, and its grant, landing after the one a create
sent at once, put the list from before the create back, the new tenant
refused on its node (503) until the next round. A lapse a round suspects
(`Leases::suspects`) is judged again in the node's turn by a failover on a
thread of its own (`fail_over_lapsed`, `Leases::confirm_lapse`): no grant
to the node that the router still waits on is in flight then -- an answer
that comes back says the node is there, which the leasing thread had
because it ran the failover between rounds; one the router gave up on runs
nothing -- and the turn is held
until the node was sent the list the failover left, so no grant over a
list read before it lands after; it is let go of before the other nodes'
grants are waited for, or two nodes failed over at once waited on each
other's turns for good. A repair runs on a thread of its own, one at a
time (`repair_soon`): on the leasing thread, a node back from a failover
had it call a node gone, 5 s a call for its name's lookup alone, 20 s with
no lease renewed, and the healthy node it ran for failed over at its end;
run in the grant that heard the node back, it held that node's renewals
and had it failed over again. A tenant whose claim another operation held
as its node failed over -- a repair, which runs beside the failovers now,
a quota being set, a move -- is failed over once let go of
(`fail_over_held`, waiting on the claims' condvar), in the node's turn and
only while the node has answered nothing since: left, as a failover by hand
leaves it to be asked again, it stayed on a node gone for good. It goes to
the copy it had as the failover ran and to no other (`HeldTenant`, pinned
then, and only while that copy is still its own): read again once let go
of, the copy was the one the repair holding it had just attached,
following the node gone, and the tenant went onto a file holding none of
it, its rows wiped from its old node once that came back and followed it
(the review's repro). It is out of the node's grants from the failover on
(`Leases::withhold`), which would hand it back to the node as it answered
again, and promoted no sooner than a lease and a tenth past the node's last
answer -- at once, the failover's lapse being that; for a node from before
numbered grants, which runs a lease from any grant it reads, past the
router's last grant to it, answered or given up (`settled`), as before
them, the late-grant hole's window a grant naming it stretched to the
whole wait. The wait ends at `HELD_WAIT` (an hour), the node gone from the
directory or this router demoted -- `promote_on` asks `following()` before
every promotion -- the tenant left where it is and named again; and a pair
ends once its node holds no tenant, promoted, moved or deleted alike. Two
guards besides, older than all of it. A node refuses to promote a copy that
is not its tenant as the router knows it (`tenants::Expected`, the
promote's body: 409, the tenant left where its rows are until its node is
back): of another lineage than the directory's -- a copy that never took
its primary's image is of its own, a new file's or none on a standby, and
so is a file put in its place by hand -- or lacking the history the
tenant's primary forked at its last failover, which the router records from
each promotion's answer (`lineages`' `history`, added as an alter, cleared
where the lineage is succeeded) and not heard from the node it follows
since it was last told to follow it: an old primary's copy a repair made
follow the new primary, promoted before it heard from it, took back every
write since that failover -- its lineage the tenant's and its change past
0, so neither caught it. The hello is the copy's own word, kept in
`.follows` (`heard`, written at the first hello after each `follow`, which
halts the follower before it writes the file again: `mark_heard`,
`heard_since_told`; renamed and removed durably, `fs::sync_dir`, or a power
loss could bring back the file before), since the history alone goes stale: a primary's file
restored in place to before that failover (`DELETE` and `PUT .../file`,
`fennec restore --tenants`) keeps its lineage and lacks the fork, so does
every copy that took it, and every failover after was refused, on a lease
for good (the review's `restore_trap.rs`). Kept across a restart, where
`ready` is not: a node restarted between a follow and its hello still
refuses the copy, one restarted after it still promotes it. A copy never
told to follow -- a standby's, made with its node -- keeps no word, and is
held to the history alone. A tenant whose lineage the directory never learnt, or a
call naming none, is held to the one copy known to hold nothing (no write
and no hello since it opened or since it was told to follow). A file of
another lineage put in its primary's place by hand still leaves every
failover refused until the directory learns it (a read replica's look) or an
operator forces one. Refused at change 0 as this first stood, a
tenant not yet written could not fail over at all, its copy ready and of
its lineage (the review's `empty_refused.rs`). `{"force": true}` on `POST
/_admin/tenants/<t>/promote` or `POST /_shard/nodes/<n>/failover` promotes
whatever the copy holds, an audit event on each (`promote_forced`,
`failover_forced`), and `promoted()` then records the other file's lineage
as the tenant's, the one before among those it was. Every promotion goes
through that route (`Tenants::promote_as`). A copy's own replication route,
`/t/<t>/_replication/promote`, forked it with the replication token alone --
every node of a `--replicas` region holds that token, so does every
archiver, and a stand-in at a primary's address read it off a follow over
plain HTTP -- past the lease's fence (`admin::superseded`), the lineage and
history it is held to (`refusal`), `forget_following`, the identity, the
node's stream and the audit: a standby forked unknown to the router, which
counted it a standby still, and on a node without `--lease` took writes
beside its primary. No router called it. A tenant node answers it 404, as
any path it does not serve (`replication::handle_tenant`, G14's review,
area D, a break before 1.0: [compatibility.md](compatibility.md)); a
file's server and a router's directory keep theirs, which read nothing past
the path and refuse a request that says more (400, `replication::promoting`):
`?dry_run=1`, or the `lineage` this route is held to, was a promotion there,
and nothing takes one back. Nor does a copy stop
following any other way and stay promotable as though current: its
follower ends for good only where its database failed -- its disk, or a
panic that may have left it part way ([replication.md](replication.md#replication),
`Changing`) -- whose fork every promotion is refused with, forced or not
(500, named among a failover's `failed`), until the file is opened again;
where its primary was of another lineage, the copy deleting itself; and at
a halt, which a promotion forks after and a release closes the tenant or
starts the follower again behind (`reopen_streams`). A copy whose follower
runs but is behind -- its primary slow, or its images refused -- or is not
connected -- reconnecting, its primary unreachable from it, or a stand-in
on a plain-HTTP hop cutting its stream at will -- is promoted where it
stands, the trade a failover makes; the router asks no position. So
`--sync always` loses no write the copy was sent, and nothing more is
promised: a durable write waits a `SENT_WAIT` at most for the streams
keeping up and none for one lagging, reconnecting or failed, and what such
a copy was not sent is lost with its primary, a write the primary answered
among it (G14's review, area D, second round: the site said a failover
under `--sync always` lost none, from 0.1.5 on). It is seen before it
matters: a copy's status names `connected`, `behind` and
`last_contact_ms`, and a node counts its copies a failover may promote --
a standby's and a tenant's replica of its own, never a read replica's --
not connected or with no follower running, and the most writes one is
behind (`fennec_copies_disconnected`,
`fennec_copies_behind`, `Tenants::stats`' `Copies`, never by tenant),
which the kit's `FennecTenantCopiesDisconnected` (two minutes) and
`FennecTenantCopiesBehind` (more than 1 000 writes for five) alert on --
`FennecTenantCopiesLagging` too, on the longest one trails in time
(`fennec_copies_lag_seconds`, more than 5 s for two minutes), writes in
the sockets between them counted
([replication.md](replication.md#a-copys-lag)) --
with promtool's tests in `deploy/alerts/fennecdb.rules.test.yml` and a
RUNBOOK section of their own ("A copy not following"). A copy a failover
may promote stays open whether its follower runs or not
(`Tenants::promotable`, asked by `close` and the scrape alike): one whose
follower ended -- its database failed -- was closed as idle after
`--idle-close`, and one nothing follows for -- a standby's file on a node
started without `--replica-of` -- once a request had opened it; closed,
nothing opened either again but a request or the failover, and the
scrape, which reads open tenants alone (a closed one's role is in its
file), counted it no more, `FennecTenantCopiesDisconnected` resolving while
it followed nothing (the review's third round). Counting closed copies
instead would have the scrape open files, or the registry keep a list of
closed copies by name beside the files that every install, follow and
delete would have to keep right; kept open, such a copy costs its
memory, as a copy whose follower runs does, until a follow, a release or
a delete. A restart opens only the tenants a `.follows` names or a freeze is
kept for ([below](#a-freeze-kept)), or every
tenant on a standby (`Tenants::resume_following`), so after one a copy
nothing follows for is counted once something opens it -- a request, the
failover: only an open reads whether a file follows, its history a record
in it, and looking at every tenant at a start would open each file --
mapped, its index of frames adopted, a few milliseconds a tenant
([storage.md](storage.md)) and its pages after -- on a node of thousands
for the few copies a node started without `--replica-of` holds. Its
`behind` counts from a keep-alive a stream
sends every `ALIVE` behind as caught up ([replication.md](replication.md#replication)):
sent only once a stream had caught up, a copy as far behind as its
primary's buffer read 0 until the third round. And it is seen as
it happens: the admin's promotion answers what its copy knew as the
promotion began and its follower stopped (`replication::Heard`, by the
status's names, `Follower::promote_heard`, `Tenants::promote_heard`), the
router's failover logs them in its line for the tenant (`promote_on`) and
counts the copy by them, `fennec_router_promotions_total{copy="connected"
| "not_connected" | "unknown"}` (unknown: a node before the fields). A
node whose process is killed ends its copies' streams with it, so its
failover counts them not connected too; `last_contact_ms` against when the
node stopped answering tells a copy cut off long before from one its
node's end cut off. A node whose machine is lost or cut off leaves them
connected: `connected` holds until a read fails, `SILENCE` (10 s) on, past
a 5 s lease's lapse. So the router's line says what the copy was not sent
is lost unless it was connected, nothing behind and heard from within two
keep-alives (`STALE_MS`, 4 s; the review's third round), while the count
stays by `connected`, as the node said it. And a repair gives no
tenant a copy while its primary does not answer its `GET /_admin/tenants`
-- one that ran between a node's death and its lapse attached a copy
following nothing, which the failover promoted and the node's return wiped
the tenant into, on main -- and runs again for those it passed over
(`repair_later`, 2 s doubling to 60, eight times): a repair runs only when
a node failed over answers again or an operator asks, so a primary slow at
the one look left its tenant with no replica until then. A name is
looked up within the call's own bound (`fennec_http::dial`, the
router's connections below). In deploy-kit's drill at a lease of 2 s, the
routers' unknown names sent to a resolver that never answers, us-a's
failover was done 2.7-2.8 s after its kill in three runs against main's
5.3, 5.8 and 15.7 s, the region's other tenants' longest gap 17-19 ms
against 8.0-18.0 s, and no healthy node failed over against one or two in
each of main's runs (us-a's tenants writing again 21-26 s after the kill,
one run failing its repair); with every container's unknown names so, the
follower's lookup of the dead primary hanging too, 2.1-3.3 s in three
against 5.7; by names that resolve, 2.0-2.6 s either way. What the drill's writers
waited past that is the router's `--upstream-timeout` on a request to the
dead node, cut by their own 5 s: at `--upstream-timeout 2` they wrote
again 1.96 s after the kill on both builds -- a wait the failover now ends
itself (what a failover ends, below the router's pool). `make shard-bench`'s failovers
as they were, twelve runs a side in ABBA turns at loads under 3 with all
of the above in, the lineage and history sent and recorded among it: a
lease's last tenant writing again 1.28 s after the cut against 1.29
(1.23-1.57 either way, the round's phase), a region's at a lease of 1 s
1.59 against 1.60 and at 5 s 6.20 against 6.21, a pair's 20 tenants 63.5 ms
either way, one node's 10 over their replicas 52 either way, the repair
after it 241.5 against 238, the router's added p50 20.6 us against 20.4. A
standby router forgets
its leases while it follows and counts from its first round once promoted
(`Leases::leading`): it counted from its last round while it followed, up
to a third of a lease before the promotion, and a grant its primary sent
after that round could still run as it failed the node over. `following`
starts set, so one promoted before a round of its own counts from its first
round too, and a router primary from its start from its first round, a
third of a lease after it at most. A node added since counts from its
addition (`Leases::entry`), which no lease of the directory's can have
named before: counted from the router's start, a node added a lease and a
tenth into the router's life was lapsed before its first grant came back,
and with that grant given up on -- a second at a 3 s lease, at background
QoS beside busy loops -- it was failed over at once, every replica it kept
dropped, as `lease_stalls.rs`' traces showed; the count moves on only with
an answer heard, either way, so it never comes sooner than before. A node without
`--lease` is never failed over on its own. A lease of a second: a node cut
off stopped writing 386-406 ms after (697 when it ran its lease from its
last renewal), its 10 tenants took writes again 1.27 to 1.36 s after. A
write is on the standby 0.089 ms after the primary answered it (p99 0.448),
and 20 tenants failed over in 63.5 to 79 ms, the medians of three rounds
(`make shard-bench`). A standby waits
idle and takes all of a node at once, so with `fennec-shard --replicas` a
tenant on a node in no pair gets a replica of its own instead (the
`replicas` collection): on the node holding the fewest replicas of its node,
then the fewest in all -- the fewest in all alone had every tenant of a node
follow on the same other, ties going by name. The node is told
(`POST /_admin/tenants/<t>/follow {from}`) and keeps the URL in
`<t>.follows` beside the file for its restarts (`resume_following`); a file
made to follow ends what it served first (`release`, as a delete does), or
the old primary's feed held it. A failover of a node in no pair promotes each
tenant on its own replica, `POST /_shard/replicas` gives replicas back -- on
a node holding a copy first, so a returning node's old primaries follow --
and a move re-points the replica or, onto its node, places another. Three
nodes, 10 tenants each: one node's failover took 57 ms, 5 onto each other.

A standby router's directory is compared with its primary's at one change,
as a file's replica is (`--replica-compare`, `compare::start_one`;
[replication.md](replication.md#a-replica-compares-itself), *A router's
directory*): the file a failover routes every tenant by holds the
primary's rows, or an error line says it does not. Not the maps the
standby forwards by, which the file does not hold and the digest does not
cover; `catching_up_gives_the_maps_a_reading_gives` holds them to a
reading of the file.

### A directory change is one block

**A placement and what goes beside it land in one block, and a tenant is
forgotten in one** (`Directory::place_with`, `Directory::remove_tenant`,
`Beside`, `Directory::place_promoted`). A create writes its file's
identity, its placement, its lineage and its quota, and drops what its
name kept of a tenant before it -- a quota, a hook set, a replica; a
promotion its placement, the identity it minted, the lineage its node
names where it is another and the history it forked (`Promoted`); a move's
flip the target's identity, the placement and the hook set the target
holds, and its frozen source noted as a file left on its node (`Left`,
below); a tenant taken in from another region its
placement, lineage, quota and hook set; a move across regions' flip the
placement or the home and the same records, or their drop where the
tenant leaves the global directory's region ([regions.md](regions.md#region-directories));
a removal the placement, the files' identities, lineage, quota, hook set
and replica, and a release into another region its source noted beside
them (`remove_tenant_with`). Each is one `execute_block` and one sync: the engine's block
is one record ([engine.md](engine.md#blocks)), so a crash leaves all of it
or none, a refusal of any statement puts back the rest, and a router
following the directory reads it whole. `files` and `hook_sets`, made on
demand, are made first, apart, as `note_placed` and `set_hook_set` made
them; a lineage replaced is its delete and its put in one block
(`put_lineage`), two syncs before.

*Found by the third outside review* (findings 20, 23 and 29, with 22 and
26 in the same writes). Each record was a statement synced on its own. A
removal was up to six writes -- identities unsynced, the placement, then
lineage, quota, hook set and replica each synced -- so a crash after the placement
left the rest under the name, and a tenant made again there was sent the
old quota at its standby, counted its hooks behind for good and listed an
old copy among those a failover could promote. A move across regions
flipped the home, then dropped the lineage apart: refused there, it
answered 500 for a move that had happened, its copies and records kept in
the region it left. A move within one recorded its target's hook set after
the flip, a refusal logged and the move answered 200: a tenant no record
named before then sent no set to the standby and the replica made after
it. A create wrote its lineage after its placement: refused, the file was
taken back and the placement stayed, on a node holding no file. Its
review found two more: a create recorded its quota after its placement,
and a promotion of another lineage synced the lineage before its
placement, so a router stopped between the two left a tenant placed with
no quota on a node never sent one -- the create sent again refused 409 --
or a lineage naming the promoted file and a placement naming the node it
was promoted off. A removal in one block leaves no new records under a
name; a create dropping its name's in its own block -- no sync more, a
quota's and a replica's row dropped only where the maps, read from the
file, know one, as `set_quota` and `set_replica` drop them -- clears those a
router from before left. Clearing at a create alone was not taken: a
router following the directory would read a removed tenant's quota and
replica until its name was made again.

*Held by* `a_tenant_is_forgotten_whole_or_not_at_all`,
`a_placement_lands_with_what_goes_beside_it_or_not_at_all` and
`a_promotion_lands_with_its_lineage_or_not_at_all` (the directory, a
plugin refusing one of the block's statements: every row in place and the
maps read again saying what they said), and through the router by
`a_create_whose_lineage_the_directory_refuses_places_nothing`,
`a_create_whose_quota_the_directory_refuses_places_nothing` (every write
refused from the quota's on, as a disk gone stops them),
`a_create_clears_what_its_name_kept_of_a_tenant_before_it`,
`a_move_whose_hook_set_the_directory_does_not_take_is_undone` and
`a_move_across_regions_whose_flip_the_global_directory_refuses_is_undone`;
each fails with its records written a block apiece. Not yet whole: a
move's source is noted as left only once its `DELETE` failed, not in the
flip's block, so a router stopped between the two leaves it unnoted; and a
move across regions whose flip the global directory refuses after a
region keeping its own released the tenant is not undone. Both are
planned before 1.0.

*Cost.* Fewer syncs on the router's admin paths, none on a request's
path: a create's three (the placement, then the lineage's delete and its
put) are one, a move's flip one or two (the placement, the hook set) one,
a removal two to five (the placement, the lineage, then the quota, the
hook set and the replica where each is) one, a tenant taken in from
another region three to five one, and a move across regions' flip two to
five one. A sync that finds nothing appended since the last costs nothing,
so a create's lineage delete of no row was free and a create paid two. On a
directory file alone (`m1-air`, APFS: one sync about 3.7 ms), the
router's writes as each tree writes them, 200 each, five ABAB turns a side
at loads of 2.6-3.0, medians: a create 7.37 -> 3.79 ms, a move's flip with
its hook set 7.69 -> 3.83, a removal 16.0 -> 3.65 (half the tenants with a
quota and a replica). Through the router over HTTP, one node, 100 each and
four turns a side at loads of 2.2-3.0, a delete went 10.7 -> 5.7 ms the
median, every run of this tree below every run of the base; a create
(25.4 against 26.6) and a move (31.5 against 34.1, the same one sync each
side with no hook set) moved inside their runs' spread of 7-9 ms, the
node's own fsyncs and the image's copy most of what they cost.
`fennec-shard`'s stripped release binary grew 16 528 bytes (6 068.3 ->
6 084.4 KB, aarch64-apple-darwin, `make size-report BIN=fennec-shard`), its
code 10 624: `place_with` 5.3 KB, the lineage's statements, `copies` and the
notes of what a move across regions left, less `note_placed`,
`set_hook_set` and `put_lineage`, which build their statements by the same
helpers now. The review's two more, on the same machine and file, 100
each, five ABAB turns a side at loads of 2.0-2.8, medians: a create with a
quota 8.93 -> 4.00 ms and a promotion of another lineage 8.97 -> 4.00, one
sync each where there were two; a create without one and a promotion of
the same lineage stayed at the fsync's 4-5 ms. In process over an
in-memory directory, which no sync hides, 2 000 each: a create 7.6 -> 8.7
us -- the hook set's delete, where `hook_sets` is made; a quota's and a
replica's cost nothing where the maps know none -- one with a quota 9.0 ->
10.0, a promotion of another lineage 12.0 -> 9.8 and of the same 8.5 ->
8.3.

### A move's copies compared

**A move compares its two copies before its flip** (`Router::compared`).
The install checks every record's sum as the image streams in, so the
target holds the source's bytes; nothing said it reads them into the
source's rows. Once the target's install answers 201, before the quota,
the hook secrets or the flip, the router asks the frozen source and the
target for their digests ([replication.md](replication.md#a-state-digest)),
`GET /_admin/tenants/<t>/digest`, both at once -- the target's on a thread
of its own, asked after the source's where none can be made. They must be
at the same change and hold, collection by collection, the same rows and
digest, and of the source's lineage where it has one: an image of none
takes a lineage of its own at its open on a node keeping replicas
(`Tenants::open_as`, `fork`), which says nothing of its rows. Any
difference, and any answer but a digest, fails the move (502) as a failed
install is undone -- the target's copy taken back (`take_back`), the source
thawed, the directory placing the tenant on it, active -- the error and the
log naming each difference, both digests of a collection that differs.
The move's answer says `"compared": true`; `tests/digests.rs` has a target
read its image into another row at the same change (a setup adopting
another image at the install's open), the move refused with both digests,
the source written again, no copy left on the target, and the move then
going compared; it fails with the comparison skipped, the collections left
out of it, or the take-back left out.

**A node from before the route is not compared, and the move goes on.**
0.2.0 answers a path below `/_admin/` it does not know 404, `no such admin
endpoint`; the router reads that as a node predating the digest, logs the
copies as not compared and moves the tenant as it did before
(`"compared": false`), as it does for two answers of different
`version`s. Routers upgrade before nodes ([compatibility.md](compatibility.md#upgrade-order)),
so a fleet half upgraded has a new router over old nodes, and refusing
there would refuse every move until the last node ran 1.x;
`compat-matrix.sh`'s d2, a new router over 0.2.0's nodes, moves a tenant
so, and `a_digest_is_read_and_a_node_from_before_it_is_none` holds the
reading. Any other 404 -- the target holding no such tenant after its 201
-- fails the move.

**What it costs: the tenant walked twice more while it is frozen.** A
tenant of 100 000 rows moved six times between two nodes of one process
(a scratch example beside the router's tests, the router's log timing
the comparison): rows of 540 bytes (`title text, n int, v vector<128>`, a
54 MB image) moved in 199-275 ms, of which the comparison took 89-128 ms,
so 110-150 ms without it; rows of 20 bytes (2 MB) in 38-51 ms, the
comparison 11-17 ms of it. The load was 6 on 8 cores, other builds
beside, both nodes walking at once on one machine; on two machines each
walks its own. Writes are refused with `Retry-After` for that long more,
as for the copy. The walk is the hash's: 560 MB a second, a word a
MurmurHash3 finalizer.

**Nothing writes a frozen source, nor the target before its digest.**
The two must stand at one change, so a write landing on either between
the export and the digests fails the move. Requests and scheduled runs
hold the tenant's gate and pass over a frozen one; the `@ttl` sweep did
not, and the once-a-minute sweeper's pass finding a row to delete on the
source while its image went across set it a change past its copy and
undid the move: every move of a tenant whose rows kept expiring and whose
copy took a minute (the review's run, a pass between the export and the
digests: `change 4 on n1, 3 on n2`, 502). Each batch of a tenant's sweep
now holds the gate as a request does and passes over a frozen tenant, a
freeze waiting out a batch under way (`sweep::pass_held`). The target is
opened by its digest -- an install opens nothing -- and its walk pinned a
moment after, so the sweeper first sweeps a database a period after it
was given it (`sweep::due`), not at its next look; a scheduled run waits
`ARRIVING` on the target already ([named-statements.md](named-statements.md#scheduled-statements-f3)).
`tests/digests.rs`'s `a_frozen_source_is_not_swept_under_its_move` has
n2's open of the copy sweep the frozen source as the sweeper would, and
the move go compared, the row swept by its new home after; with the
frozen check left out the sweep deletes the row. `sweep::tests` holds
the first look.

**A copy's digest is waited for as long as its image takes to walk.** A
node writes nothing of its answer until its walk is done, so the pool's
timeout alone (`--upstream-timeout`, 60 s, the deploy kit's 10) bounded
the walk: a 1 GiB image, the most an install takes (`max_import`), read
cold off a cloud volume's baseline 125 MiB a second takes about 8 of the
kit's 10 s, and a node under load past them would have failed every move
of the tenant. Each answer is waited for the timeout and the image's
bytes at 32 MiB a second (`DIGEST_WALKED`, `Pool::send_held`): a
seventeenth of the walk's rate over a cached file and a quarter of that
volume's, 32 s more for 1 GiB, which is also what a node that hangs holds
the frozen source past the timeout. Rejected: answering the head before
the walk and spaces while it runs, which an answer written in one write
does not do and the router's read of the body would still time out on;
a flag of its own, which no operator could set better than the image's
size does. `a_digest_is_waited_for_as_long_as_its_image_takes_to_walk`
has two nodes answer three pool timeouts late: an image of 20 times the
rate goes compared, one of no bytes fails `did not answer`.

**`move_across`, a move between two regions' directories, does not
compare yet.** Its source is frozen and exported by another region's
router (`/_shard/tenants/<t>/export`), the image in the router's memory,
and its target is installed by another router again where `into` keeps
its own directory: comparing needs those routes to carry each side's
digest, which is for a change of its own.

### A move left in its middle

**A move inside a directory left before its flip is undone by the router
that keeps the directory, with nobody asking** (`Router::undo_moves`,
`undo_move`, `directory::OwnMove`). *Found by the chaos drill* (run
50463722477, 19 December 2026, seeds 8001, 8006 and 8011). A move froze its
source, its install was refused, and the thaw went to a source cut off a
moment before: the router dropped the answer it never got and recorded the
tenant active where it was. A freeze has no end of its own, and a frozen
tenant is never closed as idle. Healed before its lease lapsed, the node
answered every write of the tenant 503, for good, the directory naming
nothing wrong. Failed over, it came back and refused the follow that would
have made its file the tenant's replica (409, `a move is under way`) at
every repair; with the third node holding a file of its own, the tenant had
no copy until an operator came. A router stopped in the middle of a move
said at its next start that moving the tenant again cleared the state, and
that move failed on the image the first had left on its target, which no
row named.

**What is recorded.** A move inside a directory marks its tenant's placement
moving in one statement before it freezes anything, as before, and names
beside it, in `moving_to`, what undoes it: the identity proposed for its
image, which is the move's name, the history the directory stood on, and
its target. The mark stays until the source said it takes writes -- 200, or
404, a node holding nothing to thaw, but as below -- and a move the router
undid whose
thaw went unheard is marked again with no target, the target seen to
already. Every other placement clears the field, an export's `moving` for a
move across regions among them, so what the mark names is this router's own
to thaw and what it does not is [region.rs's](regions.md#region-directories),
under its note's rule. `state` reads `moving` as it always did: a router of
0.2.0 over the file serves the tenant from its source, gives it no replica
and leaves it for an operator to move again, as its own moves left so, and
its placements leave the field standing, read only beside `moving`. A row a
router from before the field left moving names nothing, and is said at the
start as before. Rejected: a state of its own -- a router from before reads
one it does not know as active -- and a collection beside `moves`, a row
more in every placement's block for what one field in its statement says.

**When.** A thread looks at the router's start and `CHECK_EVERY` (10 s) after
each look ended, and so does each repair, which names what it could not undo
under `failed`. For a minute after a move of the router's own failed with its
source's thaw unheard, or after the router started, the looks come a second
apart while such a move is left (`next_look`): its source is as a rule a node
on its way back from a restart, the tenant's one copy, and kept over the
restart the freeze refused its writes for the 7 to 10 s to the next look,
where a restart had ended it. The thread is the moves' alone: on the one that
checks the read replicas, as this was first written, a look waited out each
of their nodes that said nothing, 20.0 s between two of them beside one. A
standby router leads from its promotion and its next look finds the moves of
the router it took over from. Each node is asked its health before the
tenant's claim is taken:
held through a call to a node cut off, the claim would keep a failover from
the tenant. One that answers its health is asked for the thaw under it, and
an operation asked for in those milliseconds waits the look out, 5 s at most
(`claim`, `LOOK_HELD`): nobody asked for the look, and at one a second it met
the failover by hand its own move's failure had called for, which answered
502 and left the tenant on the node cut off -- once in CI, in
`a_pairs_source_left_frozen_and_failed_over_is_its_standbys_copy_again`,
held by `a_failover_by_hand_waits_for_the_look_holding_its_tenant`. A
failover on a lease does not wait: its node's other tenants are down with
this one, and it comes back to it as to any held (`fail_over_held`). A claim
held is a move under way, passed over. A move, or an
export, of a tenant left so undoes it first, and so does the thaw a global
router asks of a region's (`thaw_held`), which sent past it opened the source
by no rule and left the image unnamed; a delete and a failover, which
leave no source to thaw, note the image as left on its target in its place.
Rejected: a repair scheduled for it, which on a router without `--replicas`
gives every tenant in no pair a replica nobody asked for (below), and
gives up after eight tries. A move that takes the tenant's replica off its
target first and is then undone has a repair give it another, under
`--replicas`: before, the tenant was left with none and nothing due.

**The source first, then the image.** The block that records the tenant
active notes the image as a file left on the target under the identity it
was proposed, and the target takes it back at once where it answered, at a
repair where it did not: a target cut off keeps no tenant from its writes.
The identities of a file already noted there stay in the note
(`image_left`): a move stopped before it cleared its target leaves that file
where it was, and noted under the new identity alone, the reclaim was refused
and the file an operator's, every later move onto the node with it.

**A freeze and a thaw are their move's** (`Tenants::freeze_as`,
`thaw_as`; the move named in `Fennec-Instance`). A request a node cut off
did not answer is not gone: its connection sends the bytes again for a
minute or two, closed at the router or not. A freeze left unanswered so may
land after the thaw that undid its move -- a look comes within ten seconds
of the heal, the bytes up to as long again as the cut lasted -- and froze
the tenant with no move under way; a thaw landing so in the
tenant's next move had its source take writes its image held none of, lost
at the flip. A thaw now ends the freeze of the move it names, answering
`"frozen": true` where another's stands, and the node refuses (409) a
freeze of one of the last 1 024 moves so ended, a move ended by a hand's thaw
or with its source's file among them. One naming none, a hand's or
an export's, freezes and thaws whatever stands, as before. So a freeze naming
none under a standing mark -- a hand's, or that of a router of 0.2.0 that
moved the tenant meanwhile, which leaves `moving_to` as it found it -- is
said by the repair and left to an operator: nothing tells it from an
export's, whose source another region may already serve. A node of 0.2.0
reads neither name, and there a late one still lands. Rejected: a deadline
on the freeze, which would end it under a move still copying, and the two
clocks a router and a node would have to agree on.

**A frozen file follows by its identity.** The old primary above is taken
back as any is ([below](#replicas-tried-again)): the follow names the
identity the router recorded for the file, the node judges it under the
slot, and what is frozen no longer refuses it -- the router names it only
as the tenant's copy, never while a move of its own holds the claim, and a
live primary another router placed carries another. It is never thawed first,
which would open its writes beside the tenant's primary. A node from before
refuses it still, in the same words, until it restarts. A pair's standby is
sent the same (`follow_copy_on_standby`): recorded with none, the old primary
back as the standby was refused for as long as its freeze was kept, the pair
answered the tenant `unreplicated`, and the next failover had nothing to
promote, the tenant down with a file of it on both nodes. The identity the
follow gives the file is recorded as an attach's is, or the pair recorded
again named one the file no longer had. Where the file carries another than
the recorded -- routers from before recorded none of a pair's follow -- it
follows as found, as it did, and a frozen one is refused that.

**A router promoted behind the flip opens no second primary**
(`never_flipped`). A standby router's directory may lack the last changes of
the one it takes over from. Where that was a move's flip, the mark still
says moving while the target takes the tenant's writes: thawed, the source
would take them too, and the target's copy would go as the move's image. So
a mark made on another history than the directory's is undone only once the
target answered that it holds no file of the move's image, or a copy with the
source's very rows at its change ([above](#a-moves-copies-compared)), which
took nothing. A target holding more is an operator's: the log and the repair
name both digests, `deploy/RUNBOOK.md` says what to do, and the source stays
frozen, over its node's restarts too ([below](#a-freeze-kept)). That move, by its id, is looked at again by a repair alone, each look
walking both copies; kept by its tenant's name, every later move of the
tenant was passed over too. It is judged on two answers: a digest its node
did not answer is asked again at the next look, where any error taken for a
difference left the source frozen for one connection cut. A file whose
identity the node cannot vouch for may be the image, and is compared as it.
Failed over there, the tenant's image is noted with no identity: the id is
the live file's own, and under it the next repair had the target delete the
writes it had acknowledged, which no copy promoted holds. A delete notes it
under the id all the same: all of the tenant goes.
Rejected: going forward there -- quotas, hook secrets and copies the target
may not have been sent, for a window of the milliseconds between a flip and
its standby's hearing of it. A router killed and started again over its own
file is no such router, though its open forks the history
([replication.md](replication.md)): the flip was on disk before a request
went by it, so a mark on the history that open forked from is the file's
own (`Directory::begun_here`). Taken for a promotion, as first written, a
router killed in a move whose target went down with it left the tenant
frozen until the target answered; one killed twice over the same move still
asks it.

**A source that holds nothing leaves the image alone** (`thaw_source`,
`holds_image`). Its 404 says the thaw is done, and nothing of the move: it may
have lost its disk, the image then the tenant's only copy; or the directory
is a copy of the router's file -- a backup, a machine's snapshot -- taken
while the move was under way, which its open forks as a killed router's own,
the move done since, its source deleted and the target live. Recorded
active with the image to be taken back, either had the target delete the
tenant within seconds of the router's start, and no node held it. So the
target is asked what it holds before the mark goes: nothing of the move, and
it is undone; the image, and the mark stays, for an operator, whose steps put
the target's copy in the source's place. A failover then notes it with no
identity, as above. Rejected: pointing the tenant at the target, which is the
flip gone forward that a promoted router does not make either. Not covered:
such a copy opened while the source still stands, its delete refused and no
repair come since. The source is thawed there as a killed router's is, and
the target's file, with what it took after the flip, goes as the image.

*Held by* `tests/replica_retries.rs`, each failing before:
`a_source_that_never_heard_its_thaw_is_thawed_as_it_answers`,
`a_source_whose_node_is_back_is_thawed_in_seconds`,
`a_look_at_the_moves_waits_for_no_read_replicas_node`,
`a_source_left_frozen_and_failed_over_is_its_tenants_replica_again`,
`a_pairs_source_left_frozen_and_failed_over_is_its_standbys_copy_again`,
`a_copy_an_older_router_misnamed_follows_as_its_pair_is_recorded`,
`a_move_its_router_stopped_in_is_undone_by_the_router_started_after`,
`a_freeze_landing_after_its_moves_thaw_freezes_nothing`,
`a_router_promoted_behind_a_moves_flip_opens_no_second_primary`,
`a_tenant_gone_from_a_stopped_move_leaves_its_image_to_be_taken_back`,
`a_failover_behind_a_moves_flip_keeps_the_targets_writes`,
`an_image_its_source_holds_nothing_beside_is_an_operators`,
`a_digest_unanswered_once_is_asked_again`,
`a_tenant_judged_once_is_looked_at_at_its_next_move`,
`an_older_files_note_outlives_a_move_undone`,
`a_global_routers_thaw_undoes_the_regions_own_move_by_its_rule` and
`a_freeze_of_another_is_said_and_thawed_by_hand`; a
move under way kept by `a_move_under_way_is_not_undone`, and an exported
source left to the global router in `tests/region_leases.rs`'s moves out of a
region.

**An export that failed is undone by the router that made it**
(`Router::export_held`). A move across regions has its source frozen by the
router keeping the source's directory -- the region's, or the global one for
a region it keeps -- which marks nothing: the source is
[the note's](regions.md#region-directories) to thaw. Where that export
failed, the router sent the thaw, dropped its answer and recorded the tenant
active, and the global router, told of the refusal, dropped its note: a
source cut off at that moment stayed frozen for good, as the source above,
with nothing to ask again. (An export *unanswered* keeps the note, and the
finish asks for the thaw.) So a thaw unheard leaves the mark a move leaves,
with no target, and the look above thaws the source once it answers.

The mark is written only once the export failed: its image went nowhere, so
no note of that move says it landed. Rejected: written before the freeze, as
a move's is, and cleared as the image is answered. A standby router promoted
with the mark and not its clearing would thaw a source whose tenant another
region had taken by then, and no node of this one could tell it so. The
export names its freeze, as a move does, so a freeze landing late freezes
nothing, and a mark a standby kept past the next export thaws none of it --
on a node that reads the name. A node of 0.2.0 reads none and thaws whatever
froze the tenant, so the look leaves such a mark, a tenant's with no target,
while a move of the tenant out of this region is noted landed (`left_region`),
and a repair says so. What is left open: a standby promoted with the mark over
nodes of 0.2.0, whose copy of the global directory has not the landing yet.

An export of a tenant whose move landed -- asked by hand, as the global router
asks none -- is refused (409) by the same test: failing, it thawed the source
beside the copy already taken for it (`Landed`, read from the region's copy of
the global directory). Only a move *out of* the region the tenant is placed in
leaves its source frozen there. A note of the tenant's arrival, landed, stands
in that copy for as long as the region is cut off from the global router, which
finished the move and dropped it; read as well, it refused every move of a
tenant at home and taking writes, asking for a repair that had nothing to
finish. A tenant that left and came back within one cut is refused still, until
the cut ends: nothing in the directory tells that note from a landing not
finished, and the refusal loses nothing.

Left to a repair: a move that failed past its export, its source's thaw
unheard, keeps its note, and the global router asks again at its start and
at each repair, not by itself in between.

*Held by* `an_export_that_failed_has_its_source_thawed_as_it_answers`,
`an_exports_freeze_landing_after_its_thaw_freezes_nothing`,
`an_export_beside_a_move_that_landed_thaws_nothing` and
`a_failed_exports_mark_beside_a_move_that_landed_thaws_nothing`
(`tests/replica_retries.rs`), and through both routers
`a_source_of_a_failed_export_is_thawed_by_the_router_that_froze_it` and
`an_arrival_noted_landed_in_a_stale_copy_refuses_no_export`
(`tests/region_leases.rs`), each failing before;
`a_noted_moves_source_that_never_heard_its_thaw_is_thawed_by_a_repair` holds
the note's own way, as it was.

### A freeze kept

**A freeze naming its move outlives its node's process** (`tenants::frozen`,
`Tenants::freeze_as`, `Router::hold_source`). A freeze was a flag on the
tenant's open instance, so its node's end -- an upgrade's restart, a crash --
ended it, whatever became of the move it held the source still for. *Found by
two reviews of 1.0.0's candidate*, over nodes of 0.2.0: a router promoted
from a standby that never heard its primary finish a move leaves that move to
an operator, the source frozen ([above](#a-move-left-in-its-middle)); the
source's node restarts, the tenant opens for writes, the router sends them
there, and they are answered 200 beside the target's: two copies, each with
acknowledged writes the other lacks. `deploy/RUNBOOK.md` could only warn of
it.

Where a freeze has to outlive its node's process, and what a restart did:

- *A move left to an operator*: the case above.
- *A move across regions stopped between its export and its flip*. Until the
  flip the tenant is placed on its source, whose lease names it, and the
  finish goes forward comparing nothing ([regions.md](regions.md#region-directories)):
  what a source restarted took meanwhile went with it.
- *A move under way*. Restarted between the export and the digests, the two
  copies differ and the move is undone, nothing lost; between the digests and
  the source's `DELETE`, what reached the source -- a router behind the flip, a
  client asking the node itself -- went with it.
- *A source noted as a file left*, its `DELETE` refused or unanswered: the
  same, until a repair took it back; and on a node with no lease its schedules
  ran there ([named-statements.md](named-statements.md#where-a-run-happens-and-once)).
- *A move undone late* by the router that marked it loses nothing: its target
  was never flipped to, so the source takes writes early as its only copy. A
  router promoted since found the two copies to differ, though, and left to an
  operator what it would have undone.

**The note.** `<t>.frozen` beside the tenant's file, a line: `1`, the move,
the file's identity, its device, inode and birth time, and the change it
stands at. Written beside and synced, with `<t>.instance`, whose own writes
sync nothing, then renamed in and the directory synced before the freeze is
answered. A node reads its notes as it starts, in the pass that sweeps what a
crash left (`sweep_left`), and an open asks the map: read there, a side file
cost 15-20 us of the 67 an empty tenant's open takes. A node that cannot list
its directory does not start: its tenants' files open by name all the same,
and each whose note went unread took writes. The note is met before
the sweeper, the scheduler or a request holds the opened tenant, and the node
opens each tenant it keeps a freeze for as it starts, so that `GET
/_admin/open` lists it and the log says it, naming the move and the way out.
Another move's freeze takes its place in one rename; the same one asked again
writes nothing, and waits for no request, what was in flight as it was made
having ended (`Fence::still`).

**It is one file's, at one change.** The note names the file by the identity
it carried frozen (`instance::whose`): a tenant made again, installed, told to
follow or promoted carries another, and one a hand or a restore put there is
not the file the sidecar names. A file may lose its identity and stay: a
delete or a `fennec restore --force` puts it away before it touches the file
and may be stopped or refused between the two, and a power loss may tear the
sidecar, which a compact's swap and the node's stop write over in place.
There the note holds the file by its inode and birth time. A compact runs
beside a frozen tenant, and each image renamed over the file carries its
identity on, the sidecar synced before the rename where a note is kept
(`Freezes::swapping`), but takes another inode: so each of the four names the
file as it stands in the note first (`Freezes::rebind`, `rebind_beside`). And
nothing writes a frozen tenant, so a file further on was written by a server
that keeps no freeze: the note is let go. A file that follows is held by none,
a copy taking no write but its primary's: a failover would have promoted it
frozen.

**It goes with what ended the freeze.** A thaw unlinks it and syncs the
directory before the tenant takes a write, and is refused (500), the tenant
frozen still, where that failed: the router asks again. A delete removes it
after the file -- before it, a delete cut short left the source to take
writes -- and syncs nothing, since a note beside no file goes at the next
start; a create and an install remove it before theirs has the name. `fennec
restore` and `fennec backup --force` remove it once their file is in place
(`instance::replaced_beside`): taken with the identity, before the rename, it
was gone where that failed and the source stayed. A move that a hand's thaw
ended, or that ended with its source's file, is remembered as one a named thaw
did, so a router that looks after it still freezes nothing by it, and an
operator's file put in the source's place takes its hook secrets.

**What goes beside a tenant's file asks its freeze first**
(`open_kept_frozen`). A quota, a hook and a follow naming no file were refused
on an open tenant's freeze alone; on a source whose node had started again
they landed. And the admin's `schema` asked the node's lease and no freeze, a
write landing on a source after its export: it asks both.

**Only a freeze naming its move is kept.** Whoever names one is bound to end
it. One naming none -- a hand's, a 0.2.0 router's -- has nobody, and a restart
stays the way out of one that came late, one laid over a kept freeze too: the
move's own thaw takes its note and leaves the other standing. (Leaving both,
as this was first written, a restart ended the hand's and had the tenant
frozen for a move undone.) A freeze the disk would not keep is answered all
the same, the log saying it is memory's: a node whose disk is full is one
tenants are moved off, and a refusal would keep them there.

**The router looks whether it stands** (`hold_source`), since a node of 0.2.0
or 1.0.0-rc.1 keeps no freeze whoever asks. At every look, before anything is
judged and whether or not the target answers, the node of the source of a move
marked on another history is asked whom it has frozen (`GET /_admin/open`,
which every release answers, and which lists every frozen tenant, none being
closed). Frozen, the source is asked for nothing. Found taking writes, it is
frozen by the move's name, and the log says so, where an earlier look of this
router found it frozen, or the move is an operator's to judge. A look is ten
seconds after the last ended, so over such a node started again the source
takes writes for about as long at most from when it answers: 32 in 2.0 s and
27 in 1.8 s at sixteen a second over 1.0.0-rc.1's, one started again on itself
and one upgraded, 160 in 9.8 s over 0.2.0's, started right after a look, and
none over this release's.

*Asked to freeze at every look*, as this was first written, a source was
harmed twice. A node waits out the tenant's requests in flight at each freeze,
the reads too, and whatever comes after waits behind it: at every look each
read of the tenant waited for the longest one running, one of a millisecond
1.2 to 3.0 s on a 0.2.0 node beside reports of three, and 21.9 s on a debug
build of this one beside one of 26. And a source nothing had frozen was
frozen: the freeze had not reached it as its router stopped, or that router
had undone the move and this one's directory was behind that. The tenant had
taken its writes throughout, and was refused them from 9.7 s on, 327 of 412,
for as long as the move's target was down, where a router of 1.0.0-rc.1
refused none (`a_source_no_look_found_frozen_takes_writes`).

Four rules keep the freeze safe. It is sent only where the file there is the
one the directory names: a node says which in its `lineage`, one of 0.2.0
where it is asked to take back a file of an identity none has. A file a
`fennec restore` or a hand put there has no identity until its move's freeze
gives it one, so the move records the freeze's answer, synced, before the
image goes (`note_source`): recorded with the flip alone, a router promoted
before the flip never found the file it named, and an older node's source took
writes for good, 399 in 45 s. It leaves another's freeze as it is (`{"hold":
true}`, `Tenants::hold_as`), a hand's or that of a move another router makes,
come since the question: taken over by this move's name, as a freeze takes one
over, it ended with this move's thaw, the tenant an operator held taking
writes. It never crosses the thaw that ends the move (`Router::holding`): a
0.2.0 node takes a freeze that lands after it, with nobody to end it. And a
node refuses one from a router another superseded (`admin::superseded`), as it
refuses its promotion: a stale directory would otherwise hold a tenant its
successor gave back. A move of the router's own is not looked after so: its
target never took a write.

Rejected:

- *The freeze in `<t>.instance`, or in the database.* An open would read the
  sidecar, or 0.2.0 would refuse the file; and a record is sent to every copy.
- *Refusing a freeze that cannot be kept*, above.
- *Leaving the tenant out of the source's lease* while its move is an
  operator's. A node under a lease takes no write from its start until a
  grant names the tenant, so there would be no window; but a node with none
  would hold nothing, and the list every lease runs on would hang on what a
  router thinks of one move.
- *The router refusing the tenant's requests itself.* It parses none, and
  cannot tell a write from a read.
- *`frozen` in the `lineage` answer*, one tenant's word where `/_admin/open`
  takes every open tenant's read lock and lists the directory, as a scrape of
  the node does: a member more of a frozen surface, for a question asked only
  while such a move is left, and one an older node does not answer.
- *Freezing a source no look found frozen while the target is silent*, for the
  node of 0.2.0 or 1.0.0-rc.1 that started again before the first look: nothing
  tells it from one that never was, below.

What is left open:

- A node of 0.2.0 or 1.0.0-rc.1 restarted, for the window above. Restarted
  before the router promoted first looked, with the move's target silent, it is
  told from one never frozen by nothing, and takes writes until the target
  answers: the move may have been done, and the two then differ and the source
  is held for an operator. As the source of a move across regions it takes them
  for as long as the finish waits, since the name its freeze carried is in no
  directory. No such node is restarted with a move left
  (`fennec_router_tenants_moving`, `deploy/RUNBOOK.md`).
- A move undone by the router before, its image still on the target and the
  source writing since, on a directory behind that: the two copies differ, as
  where the target took the writes, and the source is held for an operator who
  finds it the only one that did.
- A source failed over while its move is an operator's, by hand or as its node
  is down past the lease: the tenant's replica holds no freeze and takes its
  writes, the target's copy kept and named
  (`a_failover_behind_a_moves_flip_keeps_the_targets_writes`). A node lost is
  what its copies are for, and a lease tells it from one started again by the
  time alone.
- A router promoted behind even the mark knows of no move, and the freeze that
  a restart ended is kept: an operator thaws the tenant or moves it again, as
  the log says at each start of its node.
- A node rolled back to 0.2.0 or 1.0.0-rc.1 passes over the note and lets its
  tenant take writes. Upgraded again, one it wrote is let go; one it did not
  reads as it did, and is frozen until thawed, its move ended meanwhile or not.
- A frozen old primary told to follow, its node killed between the identity
  turned and `.follows` written, opens as any old primary there does.

**What it costs** is the syncs, on routes a move alone asks. On an M1, whose
sync is a flush of the drive (4.5 to 5 ms), a freeze by name went from 0.2 to
9-15 ms, the tenant's writes refused that much longer, a thaw from 0.1 to 5,
and a move of two rows through the router from 29-33 to 44-51; a create and a
delete, whose one more unlink finds nothing, stayed at 13-17 and 0.6 (release
builds, three runs of four turns a side at loads of 2.5 to 4.8, medians of 60
and 40, the last run's two noisy turns left out). A tenant's open pays a map's
look, and a request nothing: its fence is asked as before. A move that fails as
its source's node is started again refuses the tenant's writes for a second
more, 1.0 to 1.1 s from the node's answer in four runs, where the restart had
let them go at once. A move whose source's identity the directory did not
have, or had as another, pays one sync more, the directory's. While a move is
left for a router promoted since, its source's node answers one `GET
/_admin/open` a look. `fennec-server`'s release binary grew 33 088 bytes
(7 954.5 -> 7 987.6 KB, aarch64-apple-darwin), its code 23.2 KB;
`fennec-shard`'s 16 544 (6 511.5 -> 6 528.0 KB), its code 16.2 KB. The browser
module and the native library hold none of it.

*Held by* `tenants/frozen.rs`'s tests, a node killed at each step of a freeze,
a thaw and a delete, the note over a stop with a graph, a compact, a sidecar
torn, a directory that does not list, a file put there by hand, a disk that
refuses each step, a rollback, a line that does not read and a freeze laid
over it by a hand or a hold, and a freeze asked again beside a read;
fennec-archive's `a_restore_cut_over_a_frozen_source_leaves_it_frozen`;
`a_move_holds_its_source_over_a_restart_of_the_node`,
`a_superseded_routers_freeze_is_refused` and
`a_frozen_tenant_refuses_the_admins_schema` (`tests/tenants.rs`) and
`a_move_s_source_runs_nothing_once_its_node_started_again`
(`tests/node_scheduled.rs`); and through routers
`a_judged_moves_source_takes_no_write_once_its_node_started_again`, over
nodes of this release and ones that keep no freeze and a file its freeze gave
an identity,
`a_judged_moves_source_is_held_though_its_node_started_again_first`,
`a_source_no_look_found_frozen_takes_writes`,
`a_look_holding_a_source_is_over_before_the_thaw_that_ends_its_move`,
`a_freeze_of_another_is_said_and_thawed_by_hand`,
`a_moves_source_started_again_is_thawed_by_the_router_that_undoes_it`
(`tests/replica_retries.rs`) and
`a_source_started_again_takes_no_write_the_finish_of_its_move_would_drop`
(`tests/region_leases.rs`).

## Replicas tried again

**A replica whose attach failed is tried again, and a file the router left
on a node is taken back by its identity, its node judging, or reported**
(`Router::replicate`, `repair`, `try_again`, `left_on`, `look_at_leftovers`,
`reclaim`, `reclaim_noted`, `clear_target`, `directory::Leftover`,
`fennec_http::instance`, `Tenants::reclaim`). With `fennec-shard --replicas`
a create, a move and a repair each give a tenant its replica on another
node: the file made there (`PUT /_admin/tenants/<t>`) and told to follow
the primary (`POST .../follow`). An attach that failed -- the node refused,
or took the follow past the router's `--upstream-timeout`: a node's rename
of `.follows` took 13.3 s beside eleven other suites, and the deploy kit's
routers wait 10 -- was logged and named in the answer's `unreplicated`, and
nothing tried it again. `repair_later` ran a repair again only for a tenant
whose primary had not answered the repair's look, a repair's own failed
attach went into its `failed`, and a repair runs only when a node failed
over answers again or an operator asks: the tenant had no copy to fail over
to until then, and under `--auto-failover` stayed on its primary as that
died, writing nothing until the node was back. Now an attach that fails, on
a create, a move or a repair, has a repair run again in a while
(`try_again`: 2 s, then doubling to 60, eight in a row, about four
minutes), as a tenant whose primary did not answer had, and so does a
tenant another operation held as the repair came to it; a tenant whose
region has no other node free to keep a replica is not tried again
(`Unplaced::Nowhere`: nothing a while changes gives it one). The try after
places once: the repair asks again under the tenant's claim whether it is
still on that primary, active, in no pair and without a replica -- a
create's own try, a move or a failover may have given it one, or taken it
elsewhere, and two repairs may run at once, an operator's beside the
router's -- and records one replica, as before. And it comes back to what
an earlier try left: where the follow landed after the router gave it up,
a copy follows the primary that no directory names, which the repair's look
sees (`GET /_admin/tenants`) and whose node ranks first among those of the
zone the rule picks (`replica_node`'s `holding`, below the zone). Its `PUT`
finds the file (409), noted as left there by the try that failed, and the
node takes it back, the copy the router left, before the replica is made
anew (`reclaim_noted`, below).

**A file found is followed only where its node finds the identity the
router recorded for it.** The router records the identity each file it
places carries (`files`, keyed `<tenant>/<node>`: the create's, a move's
install, a replica's follow; written unsynced beside the placement's own
synced write, so a crash loses at most a record, and the file is then
reported). An attach finding a file (409) where it recorded one sends a
follow naming it (`"instances"`), and the node follows only where the
file still carries it, judged under its slot as a reclaim is
(`follow_as`'s `named`; 409 naming what it carries otherwise): a node back
from a failover has its old primary follow the tenant's new one, as on
main. A stale router's record never names a live primary: an identity
goes with every change of what a file is -- a follow puts the old one
away, a promotion voids it, an install or a create mints one -- so a
primary a newer router placed carries another or none. Any other file
found goes through a move's judgment (`clear_target`) and is noted for an
operator, never followed over; the repair notes each its look found that
neither record names before it picks (`place_replica`). Only the replica
the directory records there, which a move has follow the tenant's new
node, is followed unjudged, as on main. Followed as found, as this branch
first stood, a router promoted behind its primary -- its directory from
before the primary moved the tenant to n2 and wrote, its source on n1 kept
-- moved the tenant off n1 and gave it its replica on n2, the follow
writing n1's image over the live primary
(`an_attach_keeps_a_live_primary_it_did_not_leave`); reported and never
followed, as the review's first answer had it, an old primary was a copy
lost to every failover, and two nodes stayed without one for good
(`an_old_primary_back_from_a_failover_is_its_tenants_copy_again`). A
promotion mints the primary it makes a fresh identity, unsynced, answered
by the promote and recorded by the promoting router (`promoted`), so the
node back from a second failover is the tenant's copy again too
(`a_tenant_failed_over_twice_has_its_copy_back_each_time`); with none, a
promoted primary was reported and never followed. No router behind the
promoting one learns it. The attach's own follow names the identity its
`PUT` gave, so one landing late is refused too. A node
that did not answer the repair's look is given no replica (`replica_node`'s
`answering`, the repair's alone): it would follow nothing from there, and a
try at it each repair was a call bounded by the upstream timeout, the
tenant without a copy meanwhile; free nodes none of which answered are a
failed try, tried again. The rules a placement keeps are the repair's own,
unchanged: a node of another zone first, never a standby or a node in a
pair, none while the primary does not answer its look, the claim held
across the calls -- so a failover on a lease finding the tenant held pins
the copy it had then (`HeldTenant`), none where it had none -- and the
replica recorded only once it follows.

A repair with nothing to call or record for a tenant takes no claim on it:
no node that answered its look is free to keep the replica, and every copy
the look found is one the directory gives the tenant, none to note
(`repair`'s `idle`, `no_node_for`). It answers the reason a claimed pass
would have, and asks again under no claim whether the tenant still wants a
replica there. Claimed for that look alone, a repair refused whatever
came for the tenant meanwhile -- a delete, a move, a quota, a failover on
a lease, which then waited as a `HeldTenant` -- 409, another operation in
progress, and a node staying silent has the repair run again for minutes.
`region_leases`' cut test met it under one CPU: its delete of a tenant
whose failover left it no copy came during the repair that a move's
failed attach on the silent node had set off 2 s before
(`REPAIR_AGAIN_FIRST`). With the repair held 1.5 s at the tenant and the
delete put off 2.5 s, that test failed 6 runs of 6 before and passed 6 of
6 after; `a_repair_with_no_node_to_place_on_takes_no_claim` holds the
claim as a delete would and asks for the repair's reason, which was
"another operation is in progress" before.

The tries are one count (`Retries`): a fresh failure is due
`REPAIR_AGAIN_FIRST` after it whatever ran before -- counted from the last
wait, an attach failing after a run of silent tries waited out its minute
-- a failure that comes while a repair runs stays due though that repair
left nothing undone, and eight in a row undone are given up on, said in the
log. Only a tenant without its replica is tried again: a file left on a
node schedules nothing (below), so nothing a while changes waits on one,
and a file fails no repair. As this branch first stood, a failed take-back
of such a file scheduled a repair too, which on a router without
`--replicas` gave every tenant in no pair a replica nobody asked for; with
no take-back the router starts no repair of its own on such a router, and
one an operator asked, or a node back from a failover, runs whole as on
main, its own tries after whole too.

A file the router made on a node, or meant to take off one, that no
placement records is noted in the directory (`leftovers`, keyed
`<tenant>/<node>`, with why, the directory's change it was noted at and
the identities its node gave the file, below; replicated with the rest, so
a standby promoted knows them): a create
taken back -- its placement unrecorded, its quota or its schema refused --
whose `DELETE` the node did not take; a create whose `PUT` went unanswered,
which the node may have made all the same; a move undone after its image
was installed on the target (its quota refused there, the flip unrecorded)
whose target kept the copy; a move's frozen source, noted in the flip's
block -- or the release's, leaving a region keeping its own directory --
under the identity its freeze answered, and forgotten once its node's
`DELETE` answered 204 or 404, or noted again with the node's words where
it would not go; a replica whose attach failed once its `PUT` was answered, made
there (201), or a file it found there that neither `files` nor a row
names (409); a copy a repair's look found that neither names; a replica
detached, or a deleted tenant's file, that would not
come off; and an old primary's file on a node that did not answer the
repair's look, the node a failover took the tenant off (`failed_from`),
where the tenant's replica went elsewhere -- answering, the node would
have kept the replica, its file made to follow where it carries the
identity recorded (`note_old_primary`). The `DELETE`s that took a create back ignored their
failure, so the file stayed, unsaid: a create of the name sent again after
the fence's 503 met the node's 409, and so did every create of it there
after.

*Found by the third outside review* (finding 24). A move's source was
noted only once its `DELETE` failed. Between the flip and that `DELETE`
the router sends the standby its copy, attaches the replica and waits for
the standby routers (`standbys_sent`, up to a second), so a router stopped
there left the frozen file on its node unnoted, outside `files_left`, and a
repair reached it only for a tenant with no replica and no standby. Noted
in the flip's block, it costs a move one directory write -- the forget once
the `DELETE` answers; the note rides in the flip's sync -- and a router
started after the stop counts it and its repair takes it back
(`a_move_stopped_after_its_flip_leaves_its_source_noted_and_taken_back`,
the move stopped at the flip by `Router::stop_moves_at`). A copy the
directory gives the source's node by the `DELETE` -- a replica put there
once the source was taken back by its identity -- is no source to delete,
and the `DELETE` is not sent (`records_file`).

**Such a file is taken back by its node where it still carries the
identity the router noted, and reported otherwise.** Every repair lists
each file still noted under `left` (`{tenant, node, why}`, said too where
its node did not answer the look, or kept the file), `fennec_router_files_left`
counts them (no label: a tenant's name is in no label), and
`FennecFilesLeftOnNodes` alerts once the count has held half an hour on the
router keeping the directory; the RUNBOOK says how to look at one and
remove it by hand. A repair's look forgets one it finds gone -- its node
answered the look and lists no such tenant -- or that the directory gives
its tenant now (`records_file`: placed there, its node's standby, its
replica, a read replica), or whose node the directory no longer has
(`look_at_leftovers`). The rows are read before the look, and a row is
forgotten only where it was not noted again since
(`Directory::forget_leftover`'s `noted`): a file noted again after a look
began may be one the look missed. Each other row noted under an identity,
its node answering the look and listing the tenant, is asked of the node
under the tenant's claim -- a create, a move or an attach of it makes and
names files on its nodes meanwhile, and a claim held leaves the file to the
next look -- after the directory is asked again whether it gives the
tenant that file now (`reclaim_noted`). A create of the name on a node
holding such a file is answered 409, as on main, until a repair takes it
back.

**The identity.** A node gives each tenant file 64 random bits
(`fennec_http::instance`, `fresh_id`), kept in `<tenant>.instance` beside it
as `.follows` and `.quota` are: minted as a create (`PUT
/_admin/tenants/<t>`) or an install (`PUT .../file`) makes the file, turned
into another just before a follow's `.follows` is renamed in (*A follow
turns the identity as `.follows` lands*, below), gone with `.follows` as a
promotion removes it and minted anew after it, and answered as `"instance"` by the create, the install, the follow,
the promote and the freeze. A
standby (`--replica-of`) gives its copies none at a create or an install:
they follow by the node's word, with no `.follows`, and no router reads a
standby's answers. A router may propose it
(`Fennec-Instance`) for the file its call makes or changes, and notes the
proposal where the answer does not come: a create's `PUT` and a move's
install unanswered, a follow whose answer was lost. Each row carries the
identities the router's calls in the operation that left the file learned
(`leftovers.instances`, space-separated): the create's for a create taken
back, the install's for a move undone, the freeze's for a move's source
that would not go -- within a region, or across one keeping its own
directory, whose export notes it beside the source's placement for the
release to read (`remove_copies`) -- one is minted at the freeze where the file had none,
made before identities or promoted, known to no router where the move is
thawed -- the `PUT`'s for an attach that failed, which its follow proposes
again, and the recorded one with it where the follow was over a file
found. A follow naming identities (`"instances"`) is made only on a file
carrying one, and given its proposal; one naming none -- a router's from
before, a file whose `PUT` named none -- keeps a proposal only on the file
carrying it as the follow begins, else gives none (`follow_as`): one the router gave up on and
noted may land late, after the router took that file back and made the
replica there again, and given its proposal the live replica took the
identity a stale row names -- a router promoted behind the one that took
the file back -- which a reclaim of that row took
(`a_follow_landing_late_gives_a_later_file_no_identity`); a proposal of
its own for the follow, as this branch first had, was such an identity. A
row whose identities the node
refuses -- it holds another file there now -- is noted again with none,
kept for an operator, and an attach or a move never writes over a file
noted with none: its node is no place for the tenant's replica
(`replica_node`'s `kept`) and a move onto it is refused.

**The judgment is the node's** (`POST /_admin/tenants/<t>/reclaim
{instances}`, `Tenants::reclaim`), under the tenant's slot lock, where
every change of a file's identity is made: first as the file stands, so a
live tenant of another identity is answered 409 with the one it carries
without its streams ended; then, the file named, once the requests and
streams holding it let go (`release`) and it is closed, again, before it
goes. 200 is the file gone -- taken, or not there -- and nothing else is:
409 names what the file carries (`null`, none), and a node from before
identities answers 404 at a route it lacks, which keeps the file, the
router sending no `DELETE` in its place. Such a node names no identity in
its answers either, so the router notes its files under none, never asked
of; a proposal it ignored binds nothing, as no file carries it. The move's
409 and an attach's go through the same judgment (`clear_target`,
`attach`): a file of the tenant on a move's target that this router did not
note is no longer deleted unjudged -- it was the tenant's live file where a
router promoted behind its primary moved the tenant onto the node the
primary had moved it to -- and the move is refused, the tenant left on its
source and the file noted for an operator; a move that died before its
flip leaves such a file, which costs its next move onto that node an
operator's hand. Noting the install before it is sent would take that cost
back and bring the loss back with it: a standby router holding the note
and not the flip took the copy the primary had flipped to and written.

**The identity is the file's, not its rows'.** A file put in place while
the node did not hold it -- made again by a binary from before this one,
which deletes the file and leaves the sidecar; restored by `fennec
restore`; put there by hand -- is another file under an old identity, so
the sidecar names the file it was written for, its device, inode and birth
time (`Metadata::created`), 0 where the file system keeps none, held to the
inode and the birth time and on a Unix no longer to the device (*A device
number is the boot's*, below). On Windows
the device and inode are the file's volume serial and its id there, read
with its creation time through one handle opened for no access
(`fennec_abi::lock::file_id`): bound by its creation time alone, as it was
until windows.md's fourth slice, a file renamed into the place was the one
it replaced, NTFS giving a name made again within 15 s -- a rename over it
too -- the old file's creation time (tunneling), and `windows (http)`
found it (`an_identity_names_its_file_and_no_other_put_there`). The id is
`FileIdInfo`'s 128 bits, as ReFS's file ids are, its 64-bit index of one
not promised unique -- the lock's key, which a second handle only asks,
keeps the index (`fennec_abi::lock`). On FAT32 and exFAT an id is a
directory entry's place, which a file made at the name after a delete may
take with the old creation time: there, as on a Unix file system keeping
no birth time, only the sidecar put away first keeps an identity from a
later file (windows.md, decision 5).

**No birth time, the device and inode, and the sidecar put away before its
file goes.** A review of this branch had a file system keeping no birth
time bind no file, so no file there carried an identity: a later file put
at the name without its sidecar put away could take over the freed inode
and inherit the identity of the file a router left there. The deploy
job's failover drill (`make drill`) then failed: its nodes are musl
binaries, and std asks `statx` for a birth time under glibc alone, so
`Metadata::created` is `Unsupported` in every Linux binary a release ships;
the old primary back from a failover carried no identity, its attach found
it there and reported it (`left: ... its node cannot tell it from a later
one`), and the repair never made it us-t1's replica -- self-healing broken
on every Linux node, and on file systems keeping no birth time (some
overlayfs, NFS) under glibc too. Bound by
its device and inode there, a file is told from a later one as long as no
sidecar outlives its file: an inode is another file's only once the file
holding it is unlinked or renamed over, and every fennec way that does
either puts the sidecar away first -- a create and an install (a binary
from before may have left one), a follow (before `.follows`), a delete and
a reclaim (refused, 500, where the sidecar would not go), and `fennec
restore` and `fennec backup --force` (`instance::put_away_beside`, beside
the path given and, through a link, beside its file). A rename over a file
cannot give the new one the inode it frees, since both exist as it lands;
only the next file made there can. The node's own renames -- a `compact`, a
checkpoint, a follower taking its primary's image -- keep the file what it
was: each is noted in the sidecar before it is made (*A swap names its
image before its rename*, below), and the close binds the identity to what
they made. **The known edge:** a
file replaced outside fennec's ways -- by hand (`rm` and a copy, the
shell's `save`), or by a binary from before this branch -- with the sidecar
kept, where no birth time is read, may be given the inode the
sidecar names and carry the identity of the file a router left. The
operator docs say so (`deploy/RUNBOOK.md`, the sharding page): remove
`<tenant>.instance` when you replace a tenant's file by hand. No birth
marker without the birth time is there to use instead: a file's header is
its magic alone, and its lineage is its history's, which a tenant moved
back brings with it (above); a marker written into the file would be a
record kind a binary before refuses and a replica is sent. The change cost
`fennec-server` nothing measurable (4 838 736 bytes before and after,
aarch64-apple-darwin release): the put-away beside a restored file and a
delete's refusal came to what the once-said log of no birth time left.

**A birth time is held where both sides name one.** A sidecar's binding is
what its writer read, and a node holds it to what it reads now: a Linux
release binary, musl, writes and reads every birth time as 0, where a
glibc build, macOS and Windows read one. Compared as written, a node moved
from one to the other -- a release's Linux binary and a build of its
owner's, either way -- met every tenant's file under a binding naming
another file: each identity was lost, a file a router left reported and
never taken back, an old primary back from a failover followed by none;
and each `<t>.hooks` was put away, its secrets with it, which no router
keeps ([named-statements.md](named-statements.md#where-the-secret-lives)).
`compat.yml`'s first run on main found it: f2, a 0.2.0 musl node's tenant
opened by this tree's glibc build, its hooks answering 401 until every
secret was set again. 0.2.0 has it between its own musl and glibc builds:
the birth time was bound in #454, `<t>.hooks` in #507, both first
released in 0.2.0. So every comparison of two bindings -- the identity's
(`carried`, `held`, `closing`) and the hook set's (`Store::read`,
`opened`, `settle`, `rebind`) -- is `instance::same`: the same inode, and
the same birth time where both name one; where either names none, the
inode alone, not 0 (and the same device, until *A device number is the
boot's* below took it out on a Unix). What that gives up is
the birth time's check where one side has none, the check every Linux
release binary already makes of every sidecar it reads: device and inode,
the sidecar put away before its file goes (above). One written and read
where both name a birth time is held to it as before, and a close or a
rebind finding the same file leaves the sidecar as written, so the binary
that wrote it still reads it. A glibc node so keeps a 0.2.0 sidecar's
birth time of 0 until a write of its own rewrites it -- a hook's `PUT`, a
compact's rebind -- and until then that tenant has the device-and-inode
check alone. Left: a sidecar this tree writes with a
birth time -- a `PUT` of a hook, a compact's rebind, a stamp -- is another
file to 0.2.0's musl binary, which compares as written, after a downgrade.
The tests: `a_binding_naming_no_birth_time_names_its_file_to_a_node_reading_one`
(both ways) and fennec-http's
`a_set_a_linux_0_2_0_node_saved_with_no_birth_time_is_read_by_a_node_reading_one`,
a sidecar and an identity laid out as 0.2.0's writers lay them out.
Rejected: *0 compared as written*, the loss above for a file that is the
tenant's; *a sidecar naming no birth time held to its own mtime*, a file
born after the sidecar was last written being another, which a node
reading no birth time cannot ask and a copy keeping times or a `touch`
moves; *the birth time written into the sidecar as a node first meets the
file*, which makes 0.2.0 put away, after a downgrade, a set it wrote;
*birth times read on musl* (`statx` asked directly), for now: with `same`
an upgrade between two musl releases keeps every set, but 0.2.0 compares
as written, so after a downgrade to it any set a later version wrote with
a birth time is put away -- every musl node's, where today only a glibc
build's. A raw `statx` system call on musl, its birth time read whatever
std asks, is a possible follow-up. Until then this tree's own Linux
release binaries are musl too: they write and read every birth time as 0,
and the guard the birth time gives against a reused inode has never been
on in a shipped Linux binary -- device and inode, the sidecar put away
before its file goes (above), are what a Linux release holds.

**A device number is the boot's, not the file's.** Every comparison of two
bindings held the device too, and a Unix device number names a file
system as this boot mounted it, not the file: a cloud volume attached
again after its node went down, device-mapper minors, NVMe or SCSI probe
order with more than one disk, a dynamic major after a kernel change, and
every file system with anonymous device numbers (btrfs subvolumes, ZFS,
NFS, overlayfs) can give the same file another `st_dev` after a restart.
In Docker Desktop's Linux VM one file kept its inode across four
stop/starts while its device was 62, then 64 once another container
started first, then 62 again. A tenant node started so met every binding
as another file's: it forgot every identity -- a router naming the one it
learned took no file back, and the node's listings carried none -- and
unlinked every `<t>.hooks`, of which no router keeps a copy, a webhook
consumer's every delivery 401 until its secret was set again. Nothing had
been written wrongly. Found on 2026-12-04 by a review of #730 (the sync
log, named since by its inode and a print of the file's bytes, never by
the device), by reading; no report from the field. So on a Unix
`instance::same` holds the inode, and the birth time where both sides name
one, and never the device, which is still written: the layouts stay
`1 <id> <device> <inode> <birth ns> <n|f>` and
`1 <device> <inode> <birth ns>`, which 0.2.0 reads and compares as written
-- on the boot that wrote it, the device it reads.

What that refuses is what it refused. Every later file at the tenant's
place is on the file system the one before was on -- made there, or
renamed in, a rename never crossing one (`EXDEV`) -- so under the one
device number, which never told the two apart. A file renamed over the
tenant's has another inode, both existing as the rename lands; a file made
there once the tenant's went may be given its inode (ext4 gives a freed
inode again), told by its birth time where both name one and otherwise by
the sidecar put away before the file went (above), the device the same
either way. A file made something else -- a follow, a promotion -- is
refused by its role and by the stamp or put-away each makes, never by the
binding. What the list left to the operator gains is a file of another
file system put at the place by hand -- a link at `<t>.fennec` pointed
elsewhere, a mount over it -- given the inode the sidecar names, where one
side reads no birth time: the device refused it only where the two numbers
differed, and it is a file replaced by hand, whose sidecars the operator
removes with it. A tenants directory copied onto another file system
(`cp -a`, a restore) has new inodes and birth times: refused where both
sides name one, and where none is read carried only to a copy given the
very inode, which is the same tenant's file byte for byte; a volume's
snapshot attached elsewhere keeps both, and is the same file, which the
device refused only where its number happened to differ. Carried so, a
hook set verifies the tenant's own sender's events into the tenant's own
copy, which a restore by copy wants, no router being able to give a secret
back; an identity is recorded by the router per tenant and node (`files`,
keyed `<tenant>/<node>`: `placed_instance`, `leftovers`) and named to a
node only as that node's -- a reclaim, a follow over a file found -- so of
two nodes holding one identity each is asked only of what the router
recorded there: the copy's node, recorded under another or none, keeps its
file, reported as any file the router did not note. On Windows the device
is the volume's serial, written into the volume as it is formatted and
read back at each mount, which no boot, disk order or drive letter
changes: still compared.

**A set naming another file is set aside, never removed**
(`Store::set_aside`, `<t>.hooks.unread`): as the node starts, as the
tenant opens, and before an admin route changes or exports it
(`Store::open`, `opened`, `settle`; [named-statements.md](named-statements.md#where-the-secret-lives)).
Unlinking bought no safety: a set arms from memory alone, which only
`<t>.hooks` fills, so one renamed aside arms nothing, a later file of the
name included, as one unlinked did; and a judgment gone wrong -- this one
-- unlinked the only copy. Its log line asks the operator to set it
again only onto a file that is the tenant's own, a restore or a copy, and
to remove it if the file is another owner's of the name, which no node can
tell apart ([named-statements.md](named-statements.md#where-the-secret-lives)).
An identity naming another file is still
forgotten at a close: the router holds it, and one left beside a file it
does not name could be carried by a later file given that inode. A close or
a rebind finding the same file leaves either sidecar as written, so it
keeps the device of the boot that wrote it until a write of its own. Left:
0.2.0 run again after a downgrade, on a boot that numbered its volume
anew, compares the device as written and puts its sets away, its own fault.
Rejected: *`statfs`'s `f_fsid` in the device's place*, derived from the
device number itself on XFS and others, a second call at every open, and a
field 0.2.0 would compare against `st_dev`; *the device written into the
sidecar again as a node meets it*, a write at the close of every tenant
after a renumbering, which buys only that downgrade. The tests:
`instance::tests::a_sidecar_names_its_file_under_another_device_number`
and `tests/tenant_hooks.rs`'s
`a_tenants_identity_and_secrets_survive_a_restart_under_another_device_number`,
the sidecars rewritten to name another device than the one the node reads,
which is what a renumbered volume shows it: the identity and the set held,
a delivery taken, a reclaim naming the identity taking the file, both
sidecars left as written; another tenant's file replaced by hand, under
sidecars naming no birth time, carries neither, its set set aside whole.
What a request runs is the same `stat` at an open and one comparison
fewer; `fennec-server` (aarch64-apple-darwin, release, default features)
is 7 322 608 bytes before and after, its `__text` 896 bytes smaller.

An open notes the file's binding as it takes it, one
`stat` (`Tenant::bound`, moved by a stamp while open); the open file
carries the sidecar's identity only where the sidecar names that binding,
and a close -- `close_with`, `shutdown_with`, a reclaim's own -- forgets an
identity naming another file and binds the one naming this file to what
this process's own renames made of it (a `compact`, a checkpoint, a
follower taking its primary's image). Reading the sidecar at each open to
check it there cost 15-20 us of an empty tenant's 67. The sidecar is
written in place and its bytes never synced -- cut short, the line does
not read, which is no identity, and readers and writers meet under the
slot, an open tenant's under `Tenant::bound`'s lock too -- and never
truncated first, so a kill leaves it whole; written beside
and renamed, as a follow writes it, a create cost 150 us more in process. It names the file's role
as well, `f` where `.follows` was there as it was written and `n` where
not, and an identity holds only in its role. A promotion removes
`.follows`, synced, so the follow's identity goes with it: putting the
identity away by an unlink before it took a pair's failover from 4.0 ms a
tenant to 5.2 (`overhead`'s pair alone, eight runs a side in ABBA turns at
a load of 1.5), synced on its own to 8.3-9.5. It then stamps a fresh one,
unsynced (`Tenants::promote_as`), which the promote answers: a stamp alone
is 46 us, and the pair's failover went from 3.8 ms a tenant to 4.2, the
failover across two nodes from 8.1 to 8.7 (`make shard-bench
ARGS=failovers`, three runs a side with the stamp and without, at a load
of 3; an ABBA of eight a side there read 3.8 against 5.3, noisier) --
against a lapsed lease's seconds. A follow renames the new identity over
the old before `.follows` is renamed in, its directory sync covering both:
written in place, the create's, in role `n`, would hold again once a
promotion removed `.follows` wherever a power loss lost what the follow
wrote over it. A create and an install unlink one a
binary from before left where the file is to be, which a file system that
keeps no birth time could give the new file's inode. A standby's copy made
with its node has no `.follows`, so a promotion would leave what it carried
standing: it is given none. Its first field is its layout, `1`, which a
later one raises and this one reads as no identity. Rows written there, or
into the file, by hand under the file's identity are taken with it: the
identity says which file the router left, not what was written to it
since.

**A swap names its image before its rename.** `Sink::on_swap` has a file's
sink tell of each image it is about to rename over the file, whole at its
place and the file before still there -- at `FileSink::swap_in`, the one
place every compact, checkpoint and image adopted goes through -- and
`instance::swapping` then writes a second line into the sidecar, `next
<device> <inode> <birth ns>`, the first naming the file as it stands. A
kill on either side of the rename so leaves a file the sidecar names, and
the next close drops the second line. Up to then the identity was bound to
what the node's renames made at the close alone, "lost to a crash before
the close, a file kept, never one taken" -- and a kill has no close. A copy
takes its primary's image as it is made, a rename over the empty file its
`PUT` made and its follow stamped, so every replica that lived through no
close carried nothing once its node was killed, and an old primary carried
nothing once it had compacted. The router's attach, naming the identity it
recorded, was answered 409 with none, noted the file for an operator and
never followed over it; its node was then no place for that tenant's
replica. `make chaos`'s run of 2026-12-19 (GitHub's 50463722477, 50 seeds
of 10 minutes on the release's musl binaries) failed seeds 8004 and 8046 of
it, two node deaths apart leaving a tenant with no copy though all three
nodes answered, and 15 of the 17 files its failing seeds' routers listed
under `left` were such; three nodes and a leasing router on a laptop showed
it at every kill, the sidecar naming inode 206387547 beside a file of
206387552.

What it names is no other file than those two: the image by its place while
this process holds the database's lock, the file only where it is the one
the open took or an earlier swap made -- one put there by hand under the
running node is left out, and the rename replaces it. On Windows the image
is named by its volume and id, its birth time left 0: a rename over a file
gives the one renamed that one's creation time (tunneling, above), so the
image's own named no file after it, which `windows (server) arm` met on this
change's first run. A swap comes from the
thread that compacts or follows, not from the slot's holder, so what an
open knows its file as (`Tenant::bound`) is locked through every read and
write of the sidecar: without it, a follow putting the identity away
between a swap's read and its write had the old one back. A compact beside
may outlive the tenant, holding the database past its last request: a
follow and a reclaim, which let the tenant go, take `<file>.lock`, the
database's until it is dropped, before they touch the sidecar, as a delete
did already. Touched first, the follow left a file of none for as long as
it waited for the compact, and the reclaim's close dropped the note of an
image about to be renamed in
(`a_reopen_waits_for_what_still_holds_the_database`,
`a_take_back_judges_the_file_once_a_swap_beside_it_ended`). A swap that
finds no sidecar is kept in memory, and a stamp before its rename names
both. A rename that failed
leaves a line naming a file gone, the database failed until it is opened
again, and only a file put there by hand could be given its inode: the known
edge above. A binary from before reads the first line alone and finds what
it found, no identity where a swap was made and not closed; the line's
number stays 1. A power loss may still take the line, which nothing syncs,
as it may take the whole sidecar: a file kept, reported.

It costs a swap two `stat`s, a read and a write of some 100 bytes, 50 us in
process on an M1 at a load of 6, beside its image's fsync and its
directory's; an open one closure kept in the sink's `Disk`, no request
anything; and `fennec-server` 6.4 KB of code (`__text` 5 808 852 to
5 815 252, aarch64-apple-darwin release, the file 16 bytes larger). A stamp
over an earlier one, no longer truncated first, takes 25 us where it took
57. Rejected: *bound again after the
rename* -- at a follower's hello and at the tick after a compact, as
`<t>.hooks` was until the same announcement named it
([named-statements.md](named-statements.md#where-the-secret-lives), *A swap
names its image in the set too*) -- which leaves the kill between the two, a directory's fsync
wide at an image and a second at a compact, and a drill that kills a node
as it catches up kills it there; *the sidecar synced before the rename*, an
fsync more under the database's write lock at each, for a power loss that
costs a report; *the file's lineage and change*, which recur (below).
Tests: `a_file_keeps_its_identity_whenever_a_swap_is_killed` and
`a_swap_names_no_other_file_and_brings_no_identity_back`
(`instance::tests`), fennec-core's
`a_sink_tells_of_each_image_before_it_renames_it_in`, fennec-server's
`a_tenants_file_keeps_its_identity_through_a_kill` -- the nodes killed with
`SIGKILL`: a copy after its image, an old primary after a compact, and a
file put by hand refused and kept -- and fennec-shard's
`a_replica_whose_node_was_killed_is_its_tenants_copy_again` and
`a_copy_replaced_while_its_node_was_down_is_there_for_the_next_failover`,
through the router; before it, the last three failed at their first follow
(409, 502 and 502).

**A follow turns the identity as `.follows` lands.** With the swaps named, a
copy still lost its identity where its node was killed while it was being
made to follow, a copy taken back after an earlier kill among them: the
follow unlinked the sidecar, wrote and synced `.follows` and its directory,
opened the file, which syncs again, and stamped the new identity last. The
router notes such a copy under both identities it knows, the one the file
had and the one it proposed, and the file carried neither: 14 kills of 14
that cut a follow left it to an operator, and 28 of 29 of a copy just made
(the review of the change above, real nodes under `--sync always`). Under
load the renames alone have taken 13.3 s. Now the new `.follows` is written
beside and synced, the new sidecar, in role `f`, renamed over the old one
(`instance::turn`), `.follows` renamed in, and the one sync of the directory
covers both. Killed before, the file carries what it had; after, what the
router proposed; a copy, `f` on both sides, one of the two at every point.
The follow still stamps the file once it is open, which is all there is
where the turn's file would not be written.

The order before was row 47's (*Four refinements*, below): the identity given
after the change, since a follow that failed half way, renewed first, left
an operator's file under an identity a reclaim would take, rows and all.
What it was for holds otherwise since. A follow keeps a proposal only on a
file carrying an identity the router named, so an operator's file gets none;
the identity's role is the file's, so one whose `.follows` never landed
holds nothing; and a follow that fails once `.follows` is in place, its open
refused, puts it away, so what keeps a file from opening stays an operator's
to see. A kill there leaves the file told to follow, under the follow's
identity, and a reclaim takes it with writes no other copy has, which are
what the follow, the router's word that the tenant is elsewhere, gives up.
A follow that fails before anything changed leaves the identity as it was,
where it left none, so the router's next try is over the same file.

A create gives its file the identity before the file has the tenant's name:
made beside, empty (`<t>.fennec.importing`, an install's name, which a
node's start sweeps), named by the sidecar, then renamed in
(`instance::stamp_beside`). Stamped after the open's fsyncs, 3 kills of 3 in
a `PUT` left a file of none; stamped as soon as the file was made, 33 of the
38 files a killed `PUT` left still had none -- making a file and its sidecar
takes a Mac milliseconds where the machine is busy -- and made beside, none
of 211. Left without: an old primary's file, or a new copy's not told to
follow yet, between the sidecar's rename and `.follows`', in role `n` until
the second lands; and an install's, a move's target, from its rename to its
stamp, its directory's fsync between.

Two release nodes and a router on a Mac, the copy's node killed with `-9`
within 30 ms of the repair that attaches it, 150 rounds each: of a copy
taken back after an earlier kill, 86 of the 101 attaches cut left it to an
operator before, none of 67 now, and none of 159 more with a debug build; of
a copy just made, 135 of 150 before, 2 now, both between the two renames.
The musl binaries in a container, killed within 12 ms, left none of the 55
and none of the 134 cut.
`a_file_keeps_an_identity_wherever_its_follow_is_killed` takes the directory
as a kill at each step leaves it, a `PUT`'s, a primary's follow, a copy's of
another node and of the same again, and
`a_follow_that_fails_leaves_the_identity_it_found_or_none` the two failures
(`tenants::tests`). A create costs what it did, the file and the rename more
against a lock it no longer takes twice (23.6 ms, 23.9 before, over HTTP on
an M1, eight turns of 40, its fsyncs the most of it), a follow too (44.7 and
44.3), and one told again of the node it follows 40.3 against 37.4;
`fennec-server`'s `__text` grows 2.8 KB, its file 16 bytes
(aarch64-apple-darwin release).

Rejected: *the sidecar naming both identities, the old for role `n`*, which
closes the old primary's moment too and has a promotion bring the old one
back wherever a power loss kept that line, a live tenant under an identity a
stale row names; *the sidecar unlinked and written anew*, the moment between
the two for a copy as well.

Taking them back was this branch's first design, and two reviews found it
lost tenants. Judged by the router -- the names a node listed, then a
`DELETE` -- a standby router promoted behind its primary took back a
tenant the primary had since made on the node and written. Judged by the
node -- `POST /_admin/tenants/<t>/take-back {lineage, seq}`, deleting only
a file that follows a node or stands at the lineage and change the router
noted, under the slot's lock -- two losses remained, both reproduced. A
move undone, its `DELETE` refused, noted the target's copy at the image's
lineage and change; the tenant was later moved back onto that node and its
copy elsewhere deleted, so the node held the tenant's one file at exactly
that place, and the promoted standby's repair took it back, the tenant on
neither node. And on nodes without `--replication-token` every lineage is
none, so a tenant deleted and made again there with one row, at change 2,
was taken back against a note of change 7. The node judged before the
holders of an open tenant drained, too, so a write landing at change 2 was
deleted after it was answered, and a take-back the router gave up on at
`reader_timeout` could land after its next attach or create. Neither the
router nor the node can tell the file it left from a later one at the same
place: a lineage is the history's, a change the history's count, and both
recur. Making the take-back safe needed a per-file identity, roadmap row
47, built as above. Both losses hold now: the move back onto the node has
the node take back the copy the move undone left -- the file the router
left, its identity unchanged -- and installs the image as a file of
another, so the promoted standby's reclaim names an identity no file
carries; and the tenant made again carries its own, lineage or none. The
node judges with the holders gone and under the slot; a take-back given up
on and landing after the router's next create or attach meets the identity
that one gave. Two removals predated the branch and removed what a row may
name: a move whose target answered 409 deleted the file there, and a repair
placing a replica on a node holding a reported copy made it follow, which
over a file of another lineage took the primary's image. Both now go
through the node's judgment, as above.

Four refinements of row 47's design, each where the code or a measurement
showed a hole: the router proposes identities, since a create's `PUT` that
went unanswered left a file whose identity no router learned; the follow
put the old identity away before the change and gave a new one after it,
since a follow that failed half way, renewed first, left an operator's
file under the identity of a follow that never took it -- which a reclaim
would have taken, rows and all -- until the identity's role and the names
a follow is given kept such a file out of its reach (*A follow turns the
identity as `.follows` lands*, above); the identity is bound to its file, since a
binary from before deletes a file and leaves its sidecar, and a file made
again under it by that binary carried the identity the router noted; and a
promotion renews nothing, the identity bound to the file's role instead,
since renewing it cost a pair's failover a third of its time.

`fennec_router_tenants_unreplicated{region}`, with `--replicas`, counts the
tenants with no copy a failover could promote -- no replica of their own and
no standby on their node (`Directory::uncopied`, one pass at the scrape, as
`same_zone_copies` is), every region a node names at 0 or not, no tenant
in a label, the unnamed region unlabelled as `same_zone_copies` sends it --
and `FennecTenantsWithoutReplica` reads it, its summary naming the region
where there is one: the rule was the difference of `fennec_router_tenants`
and `fennec_router_replicas` by router, which counted a paired node's
tenants, whose copy is the standby's, as missing theirs. A router without
`--replicas` sends none, its tenants in no pair kept with no copy by design.

`tests/replica_retries.rs`, a binary of its own (in `all` its proxies'
threads took the binary past macOS's threads a process, and other tests'
spawns failed -- as `tests/read_replicas.rs`, apart since #372, would have
again: its tests held up to 1 195 threads at once and the rest of `all`
868, together 2 028 to 2 045 of the 2 048, past them once the repairs its
routers' failed attaches run again went on beside), puts a proxy before a
node that refuses a request (503), holds it, or sends it on and swallows
the answer, the connection ended with nothing said, and holds, each failing
with its part taken out (in parentheses, what it met then): a create whose
follow was refused once given its replica by the repair after, the follow
asked twice in all and the note of the copy forgotten as it is recorded
(the create's try not tried again: never; the look not forgetting a placed
copy: the count stays 1); a repair whose `PUT` was refused, leaving no file
to wait on, tried again (its own failed attach not tried again: its 502 and
nothing after); a follow that landed after the router gave it up adopted --
the copy's node and another of its zone by then, first by name, which a try
blind to the copy picks -- with no second copy (the copy's node not
preferred: one on the other); two repairs at once, the first held at one
tenant's follow while the second gives the next its replica, giving that
one no second (no look again under the claim: a second on the node with
fewer of the primary's replicas, the first left following unrecorded); a
node silent at the repair's look given no replica though first by name (the
silent one given it); and the gauge counting the tenant and clearing as the
try lands (none sent: `datadog.rs`' rules fail on it too). Of the files
left, each noted, reported with its why by the repair after and still on
its node (unnoted: no word of it, the count 0; a take-back put back in the
look: the file gone): a create taken back whose `DELETE` was refused, a
create of the name there then answered 409 and no `DELETE` sent since, and
once removed by hand the look forgetting it and the name made there (the
look not forgetting a file gone: the count stays); a create whose `PUT`
went unanswered; a deleted tenant's replica that would not come off; a move
undone whose target kept the copy; a move's source that would not go; a
copy a failed attach made where the replica then went to a node of a better
zone; a replica detached that stayed; a file put there by hand that an
attach found (409) and failed on, its rows in place; an old primary's file,
its node silent as its tenant's replica went elsewhere (unnoted: no word of
it); and a file on a node silent at the look, removed by hand meanwhile,
reported with its node's silence and forgotten once the node answers (a
silent node read as one without the file: forgotten unseen). The review's
two losses each end with the tenant whole: a tenant moved back onto the
node a move undone had left its copy on, its copy elsewhere deleted, and a
standby router promoted with its directory from before the move back,
whose repair reports the file and leaves it (a take-back: the tenant on
neither node), the primary's own look forgetting the note as the tenant is
placed there; and on nodes without `--replication-token`, a move's source
noted, the tenant deleted and made again there by hand with one row,
reported and kept (a take-back: the row gone). A router without
`--replicas` and one of pairs alone schedule no repair for a file left
(`Router::repair_due`, asked at once; a note scheduling one: a replica
given 2 s after), and place no replica. The lib's tests hold the one count
of tries: a fresh failure due 2 s after it, though the tries before waited
out their minute, one that came while a repair ran still due, eight undone
given up on. `directory::tests` hold the count by region and a pair's
standby as a copy, and the files left noted once by tenant and node, noted
again at a later change, forgotten by a look only where not noted again
since it read them (the change ignored: the later note forgotten), kept
across an open, and made where a directory lacks the collection.

Row 47 turned five of those around: a create taken back, a create whose
`PUT` went unanswered (the proposal the node took), a move undone, a move's
source (the freeze's identity) and a copy a failed attach made (the
`PUT`'s, which the follow that landed kept) are each taken back by the repair after, `left`
empty and the count 0, the create's file by its node's judgment and no
second `DELETE`, the name made there after. Still reported and kept: a
deleted tenant's standby copy, a detached replica, an old
primary, a file on a silent node -- none named by an identity -- and the
file put by hand an attach found, which carries its own (a deleted tenant's
replica was among them until its delete noted its identity, *A deleted
tenant's files*, below). The review's two
losses run as they did, the tenant whole at the end, and now prove the
judgment: the move back has n2 take back the copy the move undone left
(one reclaim, one `DELETE` in all), the standby's repair asks n2 and is
refused -- reported with its node holding another file there now, and asked
no more -- and on plain nodes the repair's reclaim is refused by the tenant
made again; with the node's check taken out both lose the tenant again, the
attach's found file its rows. New: `a_file_of_no_lineage_left_is_taken_back`
(plain nodes); `a_follow_and_a_promotion_change_a_files_identity` (with
the follow's renewal taken out, the same identity before and after; with
the role's check taken out, the promoted file kept the follow's; closed and
opened again, none, and a freeze mints one);
`a_node_from_before_identities_has_no_file_taken_back`, the proxy dropping
every `instance` and `Fennec-Instance` and answering `/reclaim` 404: a
create taken back noted with none and asked of nobody, and a create whose
`PUT` went unanswered asked, refused 404, and kept with no `DELETE`. Its
review's: `an_attach_keeps_a_live_primary_it_did_not_leave` (the attach's
judgment taken out: n2's live primary followed, its writes refused and
taken over); `a_follow_landing_late_gives_a_later_file_no_identity` (the
follow's check taken out: the replica made again took the first follow's
identity, which a reclaim of it took);
`an_old_primary_back_from_a_failover_is_its_tenants_copy_again` (two
nodes: the old primary followed by the identity its create gave, a follow
naming another refused 409 and the file unchanged; noted instead, 502 and
no copy); the failover tests of `regions.rs`, `replicas.rs`, `leases.rs`,
`lease_stalls.rs` and `read_replicas.rs` as on main; and `instance::tests`
(`a_file_system_keeping_no_birth_time_binds_the_inode`), a file
with no birth time bound by its device and inode, another renamed into the
place carrying none, and a sidecar put away beside a file and through a
link never brought back by a close; with the device and inode alone, the
drill (`make drill`) makes the old primary us-t1's replica again. In
`tests/router.rs` a move onto a file it did not note is refused 409, the
tenant reading on its source and the file counted, and goes once the file
is removed. `fennec-http`'s `tests/tenants.rs` holds the node: a reclaim
naming another identity answered with the one the file carries, the file
and its stream kept; the identity across a close; a reclaim of an open file
ending its stream before the file and its sidecar go; one of a file gone
200, and a body naming none 400; a router's proposal taken; a tenant made
again refused by the identity before; and a file put in place by a rename
while closed carrying none, its sidecar forgotten as it closes. The lib's
`instance::tests` hold the binding: a write in place keeps it, a rename
into the place loses it, a close rebinds what the file's holder renamed,
an identity holds only while `.follows` is there as it was (one given
before a follow goes as it comes, one given with it as a promotion removes
it, a `heard` mark changing nothing), and a layout, a role or a line it
does not read is none. `make upgrade-check`
drives a node from before: a create answering no identity, and a reclaim
of its file, noted by hand in this tree's router's directory, answered 404
and kept.

The copy a failed attach made goes in the pass of the try that gives the
tenant its replica elsewhere: once that replica is recorded, the try's
look at the files left has the copy's node take it back, the tenant's
claim held across the call, and a repair meeting the claim leaves the file
to the next look. `a_copy_left_where_the_replica_went_elsewhere_is_taken_back`
asked a repair of its own as soon as the replica read, and met it: `left`
named the copy `not taken back: another operation holds the tenant` in 6
runs of 200, two at a time beside six busy loops in `docker run
--cpus=3`, and in every run that held the try's reclaim at its proxy. It
waits for the take-back now (`fennec_router_files_left` at 0), the event
that must come, and asks after it: none of 200 the same way. The router is
as it was: the claim held was the try's own, taking that very file back,
and a repair that waited on a held claim would wait out a move of any
size.

Nothing of it is on a request's path: the tries run on the repair's
thread, and a create, a move and a delete write a row only where a call
failed.
`make shard-bench ARGS=latency`'s added p50 stayed 20.6 us (20.3-20.9)
against main's 20.75 (20.6-21.8), eight runs a side in ABBA turns at loads
of 1.8-2.05, the quartets' differences -0.65, 0, -0.2 and -0.35 us; a pass
before it at loads of 2.2-2.5, other agents' work beside it, had outliers
on both sides (main 21.8, this 27.7) and medians of 20.75 and 20.7.
`fennec-shard`'s code grew 25.0 KB (`__text`, aarch64-apple-darwin,
`size_report.py --bin`, 2 737.4 -> 2 762.4): the directory's `leftovers`,
`failed_from` and `uncopied` 5.7 and `write_block` out of line now that two
call it 3.5, noting a file 4.2 (`left_on` with the directory's write in it,
`take_back`, `said`), the retries' waiting thread 2.3 net of
`repair_later`'s, the repair's look and the move's notes 5.4 net of where
inlining moved them (`repair` and `relocate` out of line, `admin` and
`promote_on` smaller), the rest the delete's and the attach's notes and
the gauge. `fennec-http`, and so `fennec-server`, is main's to the byte.

Row 47's identities cost no request a thing and a failover nothing
measurable. A pair's failover (`overhead`'s `replicas()` alone, sixteen
runs a side in ABBA turns at loads of 1.9-2.1) took 4.05 ms a tenant
against main's 3.96 (means; medians 4.05 and 4.00), the router's call to
promote 3.86 against 3.76, the spreads of either covering the other's
(3.4-4.6); a failover onto replicas 9.5 against 9.05 (medians, eight runs,
7.8-10.1 against 8.0-9.7), the promotion writing nothing of the
identity's. A create with its replica through the router took 46.0 ms
against 45.5. In process, `Tenants::create` took 330 us against 262
(medians of eight runs, 200 tenants each): the sidecar written, a `stat`
of `.follows` and the unlink of one a binary before left, the one cost a
create pays for the identity a router notes; a reopen 66.3 us against 65.8,
its one `stat`. Code: `fennec-server` grew 19.6 KB (`size_report.py
--bin`, 3 288.2 -> 3 307.8), `fennec_http` 19.4 of it -- the `instance`
module 6.7 (`read`, `write`, `closing`, `parse`), `Tenants::identity` 2.4,
the reclaim's route and judgment and the answers naming an identity the
rest; `fennec-shard` 15.3 (2 936.3 -> 2 951.6): `reclaim_noted` with the
reclaim in it 4.4, `place_replica`'s nodes kept 1.7, `left_on` with its
identities 1.6, the repair's look 1.5, the directory's `leftovers` and
`forget_leftover` 2.2, the move's and the attach's notes the rest.

### An install under way is no file there

**A node refuses a name an install is taking an image for with a 503
naming its wait, and the router waits it out and asks again**
(`Tenants::claim`, `tenants::claimed`, `Tenants::reclaim`'s
`refuse_if_claimed`, `ComeBack`, `named_wait`, `Router::come_back`,
`clear_target`, `look_at_leftovers`). An install claims the tenant's name
in its process and takes `<file>.lock` before it writes a byte of its
image beside the tenant's file, and holds both through the take, the
check and the rename ([replication.md](replication.md#an-image-taken-as-it-arrives)).
The image review's second round refused a second install or a create of
the name meanwhile with 409 -- the status that says a file is there -- and
let a reclaim judge the place: no file yet, so 200, `"taken": false`. The
router reads a 409 from an install or an attach's `PUT` as a file of the
tenant at its target and has the node take it back where it noted one
(`clear_target`). So a move whose own install had gone unanswered -- the
image whole on the node, its check or its sync past the router's
`--upstream-timeout`, or the answer cut -- noted the file under the
identity it proposed, failed, and, tried again while that install went
on, met the 409, had the reclaim judge the place empty, forgot its note,
met the 409 again and failed; the first install then landed, a file under
an identity no row named, which every later move or attach met as one
this router did not leave: an operator's to clear. With no note, the move
noted a file that did not exist.

Now the refusal is 503 with `Retry-After` and `retry_after` (a second),
as every 503 says when to come back: nothing of the request ran, and what
holds the name ends. A create claims the name the same way, in the one
step that looks for another's claim -- only looked for, an install
claiming the name between the look and the open's lock had the create
wait the lock out under the tenant's slot, every request for the name
with it, then answer 500 -- and a reclaim is refused while an install
holds it (a create holds the slot a reclaim waits on). The router asks a
node that answered so again after the wait it named, never sooner, each
wait after twice the one before up to 8 s, while `--upstream-timeout`
from the first lasts (`ComeBack`): a move's install, its source frozen
meanwhile as through the copy; a cross-region install (`region::install`);
the reclaim clearing a move's or an attach's target, its note kept. Past
the bound the last answer stands -- the install's 503 a 502 naming the
node's words, the reclaim's a 409 -- the note kept and the source thawed.
An attach's own `PUT` meeting the 503 fails the attach, which a repair
tries again (`try_again`). And the repair's look, which forgot a noted
file its node's `GET /_admin/tenants` did not list, forgets one noted
under an identity only on the node's word: it asks the reclaim, which
takes it, says it is gone (200) or refuses (503, kept for the next look);
a node from before identities, which cannot judge (404), is taken at the
listing's word as before. A name being installed is never listed -- its
file is not there -- and listing it would have the look note a copy the
router did not place.

The wait costs nothing where no install is under way: one look at the
answer's status. A 503 naming no wait -- none of fennec's -- is not
waited for. Bounded by `--upstream-timeout`, a move holds its source
frozen no longer than one call to a node may take. Rejected: *a body field
on the 409* -- every router before it, and every reader of the status,
still reads a file there; *the router polling the reclaim until the
install ends* -- the install's own `PUT` says the same thing at no more
cost, and a reclaim during an install judges nothing anyway.
`tests/tenants.rs`' `an_install_under_way_holds_its_name_and_another_is_refused`
holds the second install's and the create's refusal and the answer's
`Retry-After` and `retry_after`, and
`a_reclaim_during_an_install_of_its_name_judges_nothing` the reclaim's;
fennec-shard's `replica_retries.rs`,
`a_move_meeting_an_install_of_its_name_under_way_waits_for_it`, a proxy
stalling a move's install half way and cutting the router off: the move
fails noting the file, a repair meanwhile keeps the note, the move tried
again waits, asks again, takes the first install's file back once it
lands and installs its own, nothing left noted. Each fails on the round
before it: the reclaim answered `Ok(false)`, the install's refusal was a
409, and the repair forgot the note.

### A detached copy taken back by its identity

*Built for a failover's copies; a detach's and a silent old primary's still
proposed.* A replica's attach records its copy's identity (`files`,
`note_placed`), which a failover taking the replica off its record leaves
there (`failover_replicas`' `lost`): the repair's look finds it and notes no
file (`place_replica`), and an attach onto that node follows over it, naming
it, however long the tenant's replica was elsewhere meanwhile. What kept it
from working was the node: a copy killed carried no identity after its first
image, until a swap named its image before its rename (above). So in a
region of three nodes, two failed over in turn, no operator removes a file
for a tenant to have its copy
(`a_copy_replaced_while_its_node_was_down_is_there_for_the_next_failover`);
`make chaos`'s first runs stopped on that, and its settle still does as the
runbook's operator where a file is listed
([integrations.md](integrations.md#the-chaos-drill)).

Still noted with no identity, and so never followed over nor taken back
(*The identity* above): a move's `detach` whose `DELETE` failed, and an old
primary whose node did not answer as its tenant's replica went elsewhere
(`note_old_primary`) -- its node no place for that tenant's replica
(`replica_node`'s `kept`) until an operator removes the file or, for the old
primary, whose writes no copy was sent go with it, looks at it first. The
fix for both is the row noted under the identity `files` holds, so the next
look has the node take the file back, the node judging, 409 where it carries
another since.

### A deleted tenant's files

**A delete takes the tenant's file back from every node the directory names
one on, before it forgets what names it** (`Router::delete`,
`take_back_placed`, `Directory::remove_tenant_with`).
*Found by the review of the change that named the swaps.* A tenant on n1 with
its replica on n2, n2 killed, the replica placed on n3, n2 back with its copy:
`DELETE /_shard/tenants/<t>` asked n1 and n3, answered 204 and dropped the
rows of `files`, the one record of n2's copy. The deleted tenant's rows stayed
there, no repair listed them, and a create of the name on n2 was answered 409.
Now each node `files` names is asked to take its file back by the identity
recorded, the node judging, an old primary's with the writes only it holds
among them: all of the tenant goes, which is what was asked. One that does not
answer -- asked its health first, two seconds at most -- or cannot take it is
noted under that identity, and a repair takes it back; one holding another
file there is noted with none, for an operator, and so is a file whose node,
from before identities, gave it none to name. The replica the directory
places, and the pair's standby copy, are deleted as they were, whatever they
carry, and the replica that stayed is noted under its identity now, where it
was an operator's to remove.

The nodes are asked before the block that forgets the tenant, and what stayed
is noted in it. The primary's file goes first, as it did, so a router stopped
in between has the tenant still placed with every row, and the delete asked
again finishes; the block written first and the copies deleted after it, as
they were, a router stopped there forgot the replica's file as well. Rejected:
every file noted in the block and forgotten as it goes, a synced write more a
file for every delete, where this one writes what it wrote. The rows are read
by their keys, a node at a time, as `files` is hashed by no tenant.

A row goes as its node says the file is gone (`forget_placed`): a move's source
or a detached replica whose `DELETE` answered 204 or 404, a file taken back. Kept,
the row of a tenant drained off a node was the delete's to ask after: the node
stopped for its maintenance since, the delete waited for it and noted a file
nobody holds, which `FennecFilesLeftOnNodes` told an operator of. So a delete
costs a call for each node that may hold a file of the tenant still, and none
where every move took its source. A row 0.2.0's router wrote of a source that
went is asked after once, and the next repair the node answers forgets it.

The global router's delete of a tenant at home in a region keeping its own
directory asks the global directory's nodes the same, once that region's router
deleted it: the global `files` keeps its rows as a tenant leaves for such a
region.

**A copy its tenant's replica was moved off is taken back while the tenant
lives, where the router can say it holds nothing of its own**
(`take_back_copies`, `Directory::copy_following`, `files.follows`). n2's copy
above follows the primary again as its node is back, unrecorded, its disk and a
stream spent on it. `files` names it by its identity, and names an old
primary's file the same way, whose last writes may be on no other node. So an
attach records beside a copy's identity the one its primary's file carries, and
a repair has a node take a copy back only while that is still the file the
tenant is served from: a follower takes no write of its own, and is sent none
its primary has not on disk.

The directory's word is not enough for either half, and both nodes are asked
under the tenant's claim before a copy goes (`copied`, `GET
/_admin/tenants/<t>/lineage`). The replica's says it is `ready`, of the
primary's lineage. An attach is recorded as its follow is answered, before a
byte of the image is sent: taken back on that record, n2's copy was the one
whole copy beside the primary while n3 loaded the image, or while a stream that
never came up left n3's file empty, and the primary lost then took every
acknowledged write. The node failed over answering again is what sets that
repair off, so the window is the ordinary one. And the primary's says which file
it holds (`instance`): the row may be of an older one. The global directory
keeps a tenant's rows as it goes to a region keeping its own, and the move
bringing it back recorded none, so a copy from before it left was read as one of
the file it came back as (`flip_across` and `import_held` record the identity
their install answered now, as a move within a region does; a finish, which
knows it no more, records none). And a router promoted behind a failover has the
tenant on the old primary, by the identity that file had before it followed the
new one. A node that does not say -- one of 0.2.0 names no `instance` there -- keeps
the copy where it is, as before. A copy kept waits for the next repair, as a file
left does; none is scheduled for it.

A failover gives the tenant another file, and the
copies of the one before stay, unlisted, as they did -- one ahead of the copy
promoted may hold acknowledged writes that one was never sent -- and so does an
old primary's, until an attach follows over them or the tenant is deleted. A
move does the same, which carries every write and could be told from a
failover, for one rule in place of two. Neither node is asked where the
repair's look did not find the tenant on it: one back from a lost disk lists
none, and this one may be the last. A tenant without a copy keeps it too, as
the attach that comes next takes it. No row is noted for one whose node does
not take it; `files` names it at the next repair still. Not covered: a copy
recorded by a router from before the field, which stays, and a copy left in a
region its tenant is moved out of, whose release drops the rows and notes the
source, the replica and the standby's copy alone.

*Held by* `tests/replica_retries.rs`: `a_deleted_tenants_extra_copy_goes_with_it`,
`a_deleted_tenants_extra_copy_on_a_node_down_is_taken_back_once_it_answers`,
`a_file_put_where_a_deleted_tenants_copy_was_is_an_operators`,
`a_router_killed_in_a_delete_forgets_no_file_a_node_holds`,
`a_deleted_tenants_replica_that_stayed_is_taken_back`,
`a_deleted_tenants_copy_of_no_identity_is_an_operators`,
`a_file_its_node_deleted_is_not_noted_as_left`,
`a_standbys_copy_its_node_deleted_is_not_noted_as_left` and
`a_copy_its_tenants_replica_was_moved_off_is_taken_back`, each failing before;
what must not go, by `a_copy_from_before_a_failover_and_an_old_primary_stay`,
`a_copy_from_before_a_failover_the_router_knows_nothing_of_stays`,
`an_extra_copy_stays_until_the_replica_took_the_tenants_image`,
`an_extra_copy_stays_while_the_replica_is_an_older_one_not_caught_up` and
`an_extra_copy_stays_while_the_replicas_node_holds_another_file`; and in
`tests/region_leases.rs` `a_copy_from_before_a_move_across_regions_stays`,
`a_move_across_regions_records_the_file_it_made` and
`a_homed_tenant_deleted_goes_from_the_global_directorys_nodes_too`.
