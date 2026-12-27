# Regions and the global entry

The long form of the invariants [crates/fennec-shard/CLAUDE.md](../../crates/fennec-shard/CLAUDE.md) lists under *Regions and the global entry*: regions and zones, a region's own directory, and the global entry. Each section below is a paragraph moved word for word from CLAUDE.md, which keeps its rule in a few sentences and links here; "above" and "below" in them refer to the order the invariants had there, which [README.md](README.md#the-original-order) lists.

## Regions and zones

**A node is in a region and a zone, and a tenant in its node's region**
(`directory::Node`, `Router::replica_node`, `relocate`;
`site/content/docs/sharding-regions.html#regions`). A global service runs nodes in
several regions, each in two datacenters or more, and a tenant has one home:
`PUT /_shard/nodes/<n> {region, zone}` records them -- fields of `nodes`,
added by an `alter` to a directory from before them, whose nodes read the
unnamed region, one region like any other, so a directory naming none places
and fails over as it did; a router from before them reads `name, addr,
token`, ignores the rest and places without regard to regions -- and a
tenant's region is its node's, kept nowhere else, so a move or a failover
changes it with the node and no second record drifts. `PUT
/_shard/tenants/<t> {region}` places on the fewest bytes there, 409 where
no node is and nothing created (`--default-region` where a create names
neither region nor node, otherwise any node as before); a node's region is
fixed while it holds a tenant, a replica or a place in a pair (`holds`).
A replica (`--replicas`) goes to a node of its primary's region only, one of
another zone ranked first -- before a node holding a copy and before the
fewest replicas, since a datacenter lost takes a replica in its primary's
zone with it -- a zone not named between; one placed in its primary's zone
where nothing else was free is logged, answered `"same_zone": true` and
counted (`fennec_router_same_zone_copies{region}`), and a pair's standby must
share its node's region. So a failover, by hand or on a lease, promotes
within the region by construction: nothing placed a copy anywhere else. A
move leaves the region only where the request names the region it goes to
(`{to, region}`, or `{region}` for the fewest bytes there), and the replica
is placed again where it no longer fits (`replica_node(to, [r]) != r`):
kept, a failover would carry the tenant back. The global entry is one router
a region: a standby router already forwarded from its replicated maps and
refused `/_shard/` changes with 409 (not 503: asked again it refuses again),
and added 23.7 us p50 to a request as the primary did (`make shard-bench
ARGS=standby`, the two asked in turns, five runs: 23.0-23.8 and 23.1-23.9);
a move now deletes its source once every standby keeping up has been sent
the flip (`standbys_sent`, `SENT_WAIT` at most), where one in another region
forwarded the tenant's next request to a node that held it no more, 404.
With one directory leases come from the primary router alone: a region cut
off from it stops writing as its leases lapse and cannot be failed over
until it is reached again -- a region keeping its own directory (below) is
leased by its own router. Against main in ABBA turns the router's added p50 stayed
23.65 us (23.3-23.9, 16 runs) against 23.50 (23.0-24.0), and the failovers
as they were, medians of eight runs a side, ABBA and BAAB: a pair's 20
tenants 79 ms against 75.5 (58-111 and 63-81), one node's 10 over their
replicas 49 against 50.5, the repair after it 172 against 173.5, a lease's
tenants writing again 1.29-1.32 s after the cut against 1.26-1.30; a round
on a machine whose load rose to 12 was left out. The gauges by node carry
`region` where the node names one.

## Region directories

**A region may keep its own directory, and leases and fails over inside
itself** (`fennec-shard/src/region.rs`, `--region`, `--global`, `PUT
/_shard/regions/<r>`; `site/content/docs/sharding-regions.html#region-directories`).
With one directory every lease came from the primary router, so every
region's writes hung on the primary's region. A region's router (`--region us --global
<url>`) keeps the region's nodes and tenants in a directory of its own -- the
same collections, its region in `scope` (`settle_scope`: a router opened
over another's, or over the global one, refuses it) -- and alone leases
them: a lease, a failover, a repair, a move between its nodes, a quota and a
node added write that directory alone and go on through a partition. The
global directory keeps every tenant's name, a home for each of such a
region's (`@<region>` as its node, a name no node can have, kept apart in
`Directory::homes` so nothing reading placements meets it) and the regions'
routers (`regions`, the one keeping the directory first). A create takes the
name there and asks the region's router to make it -- given back where it
refuses or is not reached, kept where it says the tenant exists, which takes
in a create whose answer was lost -- a delete asks first and gives the name
back after, and a move across regions (`move_across`) is noted in the global
directory before anything else (`moves`, `Directory::note_move`: the
tenant, the region it leaves, the region it goes to and, where the global
directory keeps that one, the node it goes on), freezes and exports in one
directory, installs and records in the other -- noting, where the global
directory keeps the region it goes to, what its flip records beside the
placement (`move_landed`) -- releases in the first -- whose directory then
places the tenant nowhere, so no lease names it, and a source restarted
takes no write before a grant from there; its frozen source noted as a
file left on its node in the release's block -- and only then flips the
home, the note dropped in the flip's block. Each step before the release
is undone where the next fails, so a region not reached refuses it 503
with `Retry-After` and nothing changed; the release is the one step not
undone: from there the move goes forward. The flip is one block of the
global directory (`Directory::place_with`): the placement or the home and,
beside it, the lineage, quota and hook set where the global directory now
places the tenant, or those records and its replica's dropped -- its frozen
source noted as a file left -- where it leaves a region the global directory
keeps. Written as a placement and then a lineage, each synced -- the third
outside review's finding -- a refused lineage answered 500 for a home
already moved, the tenant's quota, hook set and copies kept in the region
it had left; now the block is refused whole and, where the global
directory keeps the region left, the move is undone as a refused release
is, the copy in `into` deleted and the source thawed
(`a_move_across_regions_whose_flip_the_global_directory_refuses_is_undone`).
Where the region left keeps its own directory, its router has released the
tenant and deleted its copies by then, so a refused flip is not undone:
the move answers 500 saying a repair finishes it, and its note stays. The
release answers whether the source went (`source_removed`), which the move
answers as said -- read as `true` whatever it said, a source its node would
not delete was reported gone -- and the releasing router, as the global
router for a region it keeps, forgets the source's note once its node
deleted it and notes each copy that stays, the source under the identity
its freeze answered, as a file left (`remove_copies`, `left_on`): counted by
`fennec_router_files_left` and taken back by its node at the next repair
(`a_source_that_would_not_go_after_a_move_across_regions_is_said_and_noted`,
its tenant arrived in that region by a move, whose taking in records no
identity: the freeze's is the only one naming the file, and noted with
none, no repair took it back). A standby's copy that stays is noted with
no identity, which no repair takes back: an operator removes it.

**A move noted is finished by the global router at its start and at each
repair** (`finish_moves`): forward where its note says it landed and the
region it goes to holds the tenant -- for a region keeping its own
directory, its router asked as well (`GET /_shard/tenants/<t>`) -- the
region left asked to let it go, 404 taken as let go, then the flip; back
otherwise, its copy there
deleted (204 or 404 taken as gone), the source thawed and the note
dropped. Each under the tenant's claim, by the router leading the global
directory; one whose claim is held is passed over, the move under way its
own. The source a region's router exported is marked moving in its
directory with nothing to undo it by, so that router's look at its own
moves left in their middle ([tenants.md](tenants.md#a-move-left-in-its-middle))
passes it by: whether it takes writes again is the note's to say. It stands
frozen until then over its node's restarts, its export's freeze naming itself
([tenants.md](tenants.md#a-freeze-kept)): requests route to it until the flip,
and the finish goes forward comparing nothing, so what a source started again
took in the meantime was gone with it
(`a_source_started_again_takes_no_write_the_finish_of_its_move_would_drop`). An export
that failed is the exception: refused, it drops the note, and the router that
froze the source thaws it itself, marked with what undoes it where the thaw
went unheard ([tenants.md](tenants.md#a-move-left-in-its-middle)). A move
across regions of a tenant whose noted move never landed takes
that one back first, as a repair would, under its own claim -- so a client
asking again once a region cut off answers finishes what the first try
left -- and any other move or a delete of a tenant whose move is noted is
refused 409 until a repair finishes it. A start with no move noted asks no
region anything. *Found by the third outside review* (finding 25, with the
twentieth's 208.5): nothing recorded a move across regions' intent. A
router stopped -- or a flip refused -- between the release and the flip left
the tenant in `into` alone, which the global directory does not route to:
every request answered 503 as one moving, for good, a move again refused at
the export (404), and no alert; one stopped after the import left it frozen
in `from` with a second, leased copy in `into`, every move again refused
409. Undone from the release on, the move would delete the only copy
left, so the release is where it commits. Rejected: the note written only
before the release, as the review put it -- a router stopped after the
freeze and before the release left the source frozen with nothing naming
it -- and the moves finished by the regions' routers, which each know one
end alone.

A move is noted landed once the region it goes to took its image -- its
router answered the import 201, or the global directory's node the install
(`move_landed`) -- and a landed note names a source frozen since its
export, which a finish takes forward. A move undone unlands its note before
it touches anything else (`move_unlanded`), then deletes the copy the
region it goes to may hold -- one this directory's node keeps noted as left
there under the identity its install answered (`take_back`) -- and thaws
its source, dropping the note once both are done: a source takes writes
again only under no note or an unlanded one, which a finish takes back
alone, deleting whatever that region holds. A note that cannot be unlanded
leaves everything as it is, the source frozen and the copy kept, for the
finish to take forward; a copy that cannot be deleted leaves the note,
unlanded, for the finish to delete it. *Found by the review of the change
that brought the note* (wave DG): the finish went forward wherever the
region's router answered that it held the tenant, which a copy a lost
import answer had left there answered too -- taken forward, the writes the
source took since were lost (`an_import_whose_answer_is_lost_is_taken_back_by_a_finish_never_forward`)
-- and a move undone deleted the copy before it dropped its note, so a note
not dropped, still landed, was finished forward onto a node that held
nothing (`a_move_whose_undoing_cannot_be_noted_is_left_whole_and_finished_forward`).
Rejected: the note dropped before the thaw with the copy left behind, as
before -- the region kept a leased copy no note named, and every move into
it after was refused 409 -- and the source left frozen until the copy is
deleted, which keeps a tenant from its writes for as long as the region it
was going to is cut off.

A step asked of another region's router that went out and was not answered
-- broken off, timed out (`Unmet::MayHaveRun`, told by `call_routers_tried`
from a call no router took before it went out whole, which ran nothing and
is a refusal) -- is not taken for a refusal:
an export is thawed before its note goes, an import's copy deleted before
the source thaws, and a release is not undone at all. Taken for refused, a
release that ran while its answer was lost was undone: the image the tenant
went to deleted after the region it left had let it go and deleted its
source, nothing of the tenant on any node, and the client told nothing was
changed. It answers 503, the note kept landed, and the finish takes the
move forward once that region answers
(`a_release_whose_answer_is_lost_is_not_undone_and_is_finished_forward`).
Any answer the region's router gives is its refusal: its release is one
block, after which it answers 200.

**A client's change relayed is told the same way** (`relay_admin`,
`unanswered_change`). Until then every failure of a relay was told as a
region not reached, "nothing was changed", also where its router had taken
the change whole and its answer was what was lost: a tenant made there was
one the client was told was not, and nothing said where to look. Only a call
no router took whole says so now; any other is 503 that the change may have
been made there, and which `GET` of that router tells: the one that shows the
change, the quota's, the hooks' or the read replicas' own for one of those,
the tenant's for a create, a delete and a move, the tenants' for a failover.
The tenant's was named for every change below it at first, and answers the
same whether the quota was set or not, as the nodes' does of a failover. A
create's name is given back in both cases, since the global directory cannot
tell them apart either: sent again it is answered 409 by the region's router,
``tenant `a1` already exists``, and kept. Those words are the one thing a
global router reads in a refusal's text, and the router that wrote them may be
of another release (`region::EXISTS`): 1.x keeps them. Said otherwise, the
name was given back for good, and the tenant lived where no router but its
region's reached it. They are read with the tenant's name before them
(`its_own`), as every release has written them. `already exists` alone, which
1.0.0-rc.1 read, is how an engine's refusal of anything there already begins
now ([http.md](http.md#a-refusals-words)), and a node's refusal of a create's
schema is relayed as it is, its tenant taken back. The region's router reads
the schema first and refuses most of it itself (400), so it takes a node of
another release to answer one; read by the two words, it would keep the name.
Rejected: a `code` or a header beside them, which 1.0's router would not
read; and the name kept on a lost answer, which would leave one taken for a
tenant never made, its region being out of reach. Held by
`a_create_whose_answer_is_lost_is_told_it_may_have_been_made`,
`a_change_whose_answer_is_lost_names_the_read_that_shows_it`,
`a_create_its_region_was_never_sent_is_told_nothing_was_changed`,
`a_tenant_is_its_regions_by_its_own_name` and the 409's words in
`a_tenant_is_placed_in_the_region_it_names_and_refused_where_none_is`.

What a move costs in directory writes, each a synced block of a few rows:
into a region keeping its own directory, from one the global directory
keeps, the global directory's export mark (`place(.., Moving)`), the note,
its landing, the flip and the forget of the source's note once its
`DELETE` answered -- five where it wrote two; from such a region into
another keeping its own, the note, its landing and the flip, three where it
wrote one; out of one into a region the global directory keeps, the note,
its landing and the flip, three where it wrote one. A region letting a
tenant go writes its directory once more, the forget of its source's note;
a move undone, the global one once more, the note dropped, and once more
again where it had landed, the note unlanded. A move within a region writes
one more, the forget of its source's note. Each is a millisecond or so of
a move whose image's copy takes seconds, and nothing on a request's path
reads `moves`: a move's and a delete's admin request alone (`move_of`).

**A tenant at home nowhere is counted** (`look_at_homes`,
`fennec_router_tenants_unhomed`, `FennecTenantsUnhomed`): at each repair,
and at its start where a move was noted, the global router asks each
region keeping its own directory for its tenants (`GET
/_shard/tenants?region=<r>`) and counts the homes it does not place, each
asked again under its tenant's claim (`placed_nowhere`): a move or a
create under way holds the claim and is passed over, one ended since has
moved the home or placed it, and a move noted is counted only where its
finish failed. Counted from the list alone, a repair beside a move out of a
region -- released there, its home not yet flipped -- or a create named a
tenant that was fine, and the gauge kept it, critical ten minutes on, until
the next look (`a_move_held_between_its_release_and_its_flip_is_noted_there_and_counted_by_no_repair`).
Counted, every
request for one answered 503 as one moving, for good: a move stopped and
not finished yet, a region's directory restored from an older copy -- with
the tenants whose noted move it could not finish, which a region out of
reach would leave uncounted; a repair names each under `failed`. Asked at
every scrape, it would put a call to every region on a path Prometheus
times out; counted from the note alone, it would miss a home a region lost
otherwise. `tests/region_leases.rs` holds each step: a move into us whose
directory refuses to record it, one out of us whose landing the global
directory does not note and one whose release us's directory refuses, each
undone -- the tenant on its node taking writes, nothing of it in the other
region, no note left; an image whose `DELETE` its node refuses as such a
move is undone, noted and taken back by the repair; a flip refused after
the release, named and counted until the disk is back and finished by the
repair after; a release whose answer was lost, an import whose answer was
lost with the region then out of reach, and a move whose undoing the global
directory cannot note, each finished by a repair; and a global router killed at each step of a move each way
(`Router::stop_moves_at`: `noted`, `exported`, `landed`, `released`,
`flipped`) and started again over its directory, which finishes the move --
back before the region it goes to holds the tenant, forward from there --
each asserting which directory places the tenant, that it takes writes and
which nodes keep its files. Each waits for the finish to end -- its note
gone, then its claim let go (`Router::claimed`): the flip drops the note,
and the lease, the copies and the replica follow under the claim, a move
asked meanwhile refused 409 -- and, moved out of us, for eu1's lease to
name the tenant: a router stopped past its flip leaves no note to finish,
the grant is the started router's first round's, and a write before it is
answered 503 with `retry_after`. Waited for by the note alone, the write
came 1.7 ms after the start on CI's arm64 runner, and 4 runs in 60 failed
so beside eight busy loops on an M1, none in 60 once it waited. A router relays a change it does not keep once (`regional_admin`),
a region's to the global router, the global router's to the region's under
`Fennec-Global`, which is carried out and never relayed on; a deployment
whose regions keep none returns before reading a body (`route_global`), as
before. Forwarding relays to the region's routers rather than keep a copy of
every region's directory in every router -- rejected: a follower a region in
each router, re-pointed as authorities move, and a copy that lags a failover
by the partition's length, sending writes to the node failed over away from
-- so the routers holding the placement answer, and after a partition every
router reaches the new one with its first request, for a hop inside the
tenant's region a client of that region never takes; a relayed request is
never relayed again (503). The relaying router names its client -- the
one the global entry named, where it believed one (`--entry-token`) -- in
`Fennec-Router` under an HMAC of the shared `--token` (`relay_mark`, believed
through `audit::request`, `Fennec-Verified` passed back), and moves to the
next router of a region only where the one asked cannot have run the
request (`Pool::send_tried`'s `Tried::Unrun`), passing over one answering
that it follows another. A lease names its holder (`fennec_http::lease::Holder`:
the directory's region, its term -- its history's forks, one more at each
promotion -- and its history): a node takes a grant from the directory it
holds at a term no lower and none from another while that lease runs,
refuses a superseded router's (409 `held_by`, which a router from before
reads as a node taking no lease and so fails over never) and its promotions
and follows (`Fennec-Lease-Holder`, `Lease::admits`). So a router promoted
over one still running fences it at every node it reaches; a node only the
old one reaches is beyond that, and a router is promoted once the one before
is gone, as before. A region's router fails over no node that took a grant
without echoing its term (`Answer::Unfenced`, a node from before terms); the
global directory leases one as before, and its nodes, once they hold a term,
refuse a router from before terms put back in front of them until they
restart, which forgets it. A router from before regional directories reads
a home as a node it does not know: 404 for the tenant, every change of it
refused, none of the region's nodes leased. A query across tenants asks the
router's own directory's and names each of another's as failed. A tenant
the global directory places is forwarded by the region's router's copy of
it (`Target::Node`), which fails nothing over: what the region's router
had out to a node the global router failed over is ended as the copy
shows the failover, as a standby router's is
([router.md](router.md#failover-cuts)).
`tests/region_leases.rs` cuts a region off from the global router through
proxies and holds it writing past every lease granted before the cut, its
node fenced before the region's router promotes the replica, the move and
the create across refused and nothing changed, then every router -- the
global one, its standby, the region's -- writing on the new placement once
healed, and a promoted region's router fencing the one before at the node,
grant and promotion alike. Cut off
from the global router, a region's node cut off from its router stopped
writing 0.38-0.63 s after the cut (0.67-0.98 when it ran its lease from its
last renewal) and its 10 tenants wrote again on their replicas 1.41-1.70 s
after at a lease of 1 s, ten runs, as the global router's own failover
beside it (1.27-1.36), and 3.9-4.1 and 5.5-6.7 s at 5 s (`make shard-bench
ARGS=regions`); a relayed
request paid 32-42 us p50 over one to the region's router, a router's 24 and
the loopback proxy standing for the link. Against main in ABBA turns the
router's added p50 stayed 23.6 us (15.5-24.0, twelve runs at a load of 2-3)
against 23.75 (16.3-24.3), and the failovers as they were, medians of four
a side: a pair's 20 tenants 64 ms against 67, one node's 10 over their
replicas 43.5 against 45.5, the repair after it 157.5 against 196, a lease's
tenants writing again 1.36 s after the cut against 1.37. Nothing below
`fennec-http`'s lease and admin changed.

## The global entry

**One URL reaches every region: a Worker learns each tenant's home from
the routers** (`integrations/cloudflare/entry`, `region::HOME_HEADER`). A
client had to know its tenant's region, a router of another relaying the
request once, a hop between regions every request. The entry is a plain
Worker -- Workers for Platforms' dispatch, about 17 ms, stays out of the
path -- sending `/t/<tenant>/...` to the routers of the tenant's home, and
asking nobody where that is: every request carries `Fennec-Home: 1`, and the
router forwarding it to the tenant's node -- from its directory, or from
its copy of the global one (`Target::Node` carries the node's region now)
-- answers `Fennec-Home: <region>`, the node's; a relaying router names
nothing and passes the home router's through, and the entry takes it off
the answer. A router names it, a 401's too, only to a caller it can vouch
for -- the entry naming its client under `--entry-token`, another router
relaying under the `--token` both hold -- and a request for a tenant it
does not place, from anyone else, goes to a node of its own in the
tenant's place, which asks the token first ([router.md](router.md#tenants-it-does-not-place);
the G14 review, finding 2): named to anyone, it told a caller holding
nothing which names were tenants and where. So an entry without
`ENTRY_TOKEN`, which names no client, learns no home, and each request of
a tenant it has not heard is relayed once by the region it guessed. A
tenant not heard goes to the region of the client's continent
(`REGIONS`' `continents`, `request.cf.continent`) or `DEFAULT_REGION`, is
relayed home once, and its next request goes home; where that region's
routers fail, it goes on to the others (`guesses`), since any router
relays a tenant home and only the home's places it on a node -- a known
home is never left (a 503). A region whose routers failed is asked last:
by a read or a keyed write for 10 s (`DOWN_MS`), by any other write until
one of its routers answers -- a write that may have reached a dead guess is
not resent, and dropped from the end after 10 s it was a 502 for an unrun
write every 10 s an isolate while the default region stayed down. A
guessed region's router answering 5xx naming no home (cut off from the
home's region) sends a read on to the next region, and any request where
its 503 says it never sent it (`Fennec-Unsent`, [router.md](router.md#pooled-connections)).
A write goes on safely there: no router marks a request any hop may have
run -- a relaying router turns another's marked 503 into a 502 once a
router before it took the request whole, or a failover cut it from a node
that had, and drops a node's mark -- so the mark reaching the entry means
the request ran nowhere. The placing router's own answer for a node it could not reach -- a 503
marked so where the request never went out, a 502 where it may have run --
names the home (`region::homed`), and is the answer. A move across leaves the old region's router relaying
the tenant and the answer naming the new home, a hop and never an error.
A read marked for a replica (`Fennec-Read: replica`, the read replicas
below; `marked`, `near`) goes to the region of the client's continent
first whatever the home, then to the home where that region fails or
answers a 5xx naming none: sent to the known home alone, every marked read
went home once one unmarked request had taught the colo the home, and the
replica near the client was never asked. A continent no region names goes
home alone -- through `DEFAULT_REGION`, an Asian client's read of a us
tenant went by eu, where it had no replica. It may go to two -- the mark
has every router and node run a request to a tenant's path read-only, so
`repeatable` takes it there as the routers' `replayable` does, and not on
`/_shard/`, where a marked change of the global router runs as any and a
thrown fetch had it sent to the standby again -- while an unmarked request
never leaves a known home; a region found down is passed over for
`DOWN_MS`, and where it keeps no replica its router relays home, a hop.
`entry.test.js` holds a marked read of a tenant whose home was learned to
eu's router and its replica, us asked none, under `wrangler dev` with the
client's continent pinned (`serve`'s `cf`, `CLOUDFLARE_CF_FETCH_PATH`:
miniflare otherwise gives this machine's), and in Node the home alone from
a continent no region names and a marked `/_shard/` change not sent
again.
Rejected: the global router asked at each miss (its `--token`, which moves
and deletes every tenant, in the Worker, a round trip to its region, and
every unknown name a client tries a question for that one router), and
Workers KV (read eventually consistently, billed a read, and something must
write it). An isolate keeps 50 000 homes (`HOMES`), forgotten first heard
first -- by use it was a delete and a set every request -- and shares each
it learns through the colo's Cache API (`waitUntil`, read only on an
isolate's miss; nothing on `workers.dev`). Asked for, so every other
client is told no home: not asked, the router's added p50 was
23.75 us against origin/main's 23.9 with its mark on every answer
(23.4-24.1 and 23.7-24.0, six runs a side in ABBA turns, `make shard-bench
ARGS=latency`; 24.15 against 24.1 before the mark), and asked, a router
answered in 82-83 us p50 against 81. A path is judged as the router and the node read
it, decoded as fennec-http decodes one (`percentDecode`, `segments`):
WHATWG's URL leaves `%5F` and `%2F` encoded, and `/t/acme/%5Freplication`
with a tenant's replication token was its whole replication stream through
the public entry. A path holding `%2F` the entry refuses (400) before it
judges anything, as fennec-http refuses it before any route (`slashed`;
[http.md](http.md#chunked-bodies)): `/t/acme%2F_replication` was that
stream too, a segment the node cut where the path as sent had none. A request goes on with what the client sent but the
hop-by-hop headers, the routers' marks (`Fennec-Router`, `Fennec-Global`,
`Fennec-Verified`, the last dropped from answers too) and every address a
client claims (`X-Forwarded-For`, `X-Real-IP`, `Forwarded`,
`True-Client-IP`, `cf-*`); `X-Request-Id` is the client's or Cloudflare's
ray id. The client is named in `Fennec-Client: <address> <seconds>
<mark>`, the address `CF-Connecting-IP`, the mark 16 bytes of HMAC-SHA256
of `fennec-client <address> <seconds>` under `ENTRY_TOKEN`, base64url
(`clientMark`): bound to the address and the time, a mark seen names that
address for a minute, where one of the token alone, as `audit::router_mark`
is, would name any address for good -- and not `CF-Connecting-IP` believed
from Cloudflare's ranges, since a Worker sets it and `X-Real-IP` as it
likes towards an origin outside Cloudflare (Cloudflare's HTTP headers page),
so any account's Worker could claim any address. A router started with
the same token (`fennec-shard --entry-token`, `FENNEC_SHARD_ENTRY_TOKEN`, set
and empty being unset) reads it (`audit::entry`, after `audit::request`
and for a request no router relayed): the mark first, in constant time
against its own HMAC of `fennec-client <address> <seconds>` (`EntryKey`, the
key's padded blocks hashed once, a `HmacKey`: 0.73-0.78 us a mark checked
where the HMAC alone took 1.28-1.36 with them hashed each time), then the seconds
within 60 of its clock either way (`CLIENT_WITHIN_SECS`), so a stale header
is one the entry made. The address then stands in for the connection's
peer for that request alone (`audit::NAMED`, cleared by each request's
`audit::request`, a kept-alive connection carrying many clients) -- the
refusal's wait and count (`audit::http`), a verified token's clearing
(`audit::verified`), the audit and slow lines' `peer`, the entry's address
their `via` (`audit::line`), the trace's `client.address` (on a node too,
for the client a router named; the connection's own `network.peer.address`
always), and the `Fennec-Router` the router names to a node, a read
replica's (`forward_near`) or a relay, which names it to the node in turn
-- the router still waiting a refusal out and still relaying a tenant of
another region, where for a relayed request it does neither. A count is
kept by the address made canonical (`counted_as`, and the name the entry
gives): a router on `[::]` saw an IPv4 client as `::ffff:a.b.c.d`, the
entry named it `a.b.c.d`, and one client had two counts. Replayed, a header
names that one address for its minute: what the minute costs against a
mark of the token alone, which named any for good. A header that does not
check, or a router without the flag, leaves the connection's address, and
every router drops the header from what it forwards, flag or not
(`forward`'s list, `forwarded_headers`), so a node never reads a client's
claim: relays, held requests, streams and a read replica's reads go out
through those lists, and `/_shard/`'s relays and a fan-out write headers of
their own. What each came to is counted
(`fennec_router_entry_clients_total{outcome}`: `named`, `bad_mark`,
`stale`, and `absent` for a tenant's request carrying none -- every one,
behind an entry whose `ENTRY_TOKEN` is unset, which names nobody and
otherwise shows nothing -- in the thread's metrics shard as a request is),
one not believed said in the log a minute apart at most a kind -- once a
process, a router running for weeks said it once -- and none is an audit
event: each audit line costs its sender a refusal's wait, a token or a
write, and such a header costs nothing, so a line each would grow the log
at the router's request rate, and a mistyped token write one for every
request through the entry. On a router only the entry reaches, all but
`named` is worth an alert (monitoring.html). The entry's token is refused
where the router holds it for anything else (`main.rs`, `set_node`): empty,
equal to `--token` (moves and deletes every tenant), to
`--replication-token` (the directory's stream carries every node's admin
token) or to a node's admin token in its directories, at the start and as
a node is added; the nodes' data and replication tokens it never sees.
One token at a time: rotated by starting the routers with the new one and
then the Worker, every request served in between and its client counted by
Cloudflare's address (`bad_mark`) -- a second accepted token was not worth
its flag against minutes of the counting there was before. Nodes read none
of it: the entry reaches routers alone (`REGIONS`, `ADMIN`). A forwarded
request compares each header once more, to drop it: the router's added p50
stayed 20.4 us against main's 20.4 (20.1-21.0 and 20.0-22.9, ten runs a
side in ABBA turns at loads of 1.7-2.3, `make shard-bench ARGS=latency`).
With the flag, in the bench's `entry` part (each request through a router
with it and one without, in ABBA turns, eight runs at loads of 2.2-2.9):
one without the header -- a look among its headers, an `absent` count --
took 42.0 us p50 against 42.05 (the runs' differences -0.2 to +0.1), and
one the entry named its client in 41.7 against 42.1 (-0.8 to +0.1, one run
+2.8): the mark's 0.75 us is not seen in a round trip. The router without
the flag was timed first in every run before, an order no turns of whole
runs undo; it takes turns inside each run now.
`tests/entry.rs` holds two named clients' counts apart and a good token
clearing its own alone, the router's own refusals and the node's; a bad
mark, a moved address, a stale time either way and a router without the
flag to the connection's address, and a request carrying no name counted
`absent`; one kept-alive connection named, then not, then named again; the
header at no node, through a forward, a held request and a stream; the
audit lines; a relay carrying the client to the home router's and the
node's lines and spans; a read a read replica answers naming it to the
replica's node; and the entry's token refused as each other token, at the
start and as a node is added, an empty environment's taken as unset --
each failing with its part taken out -- and `entry.test.js` a token
refused through the Worker in front of real routers waiting by
`CF-Connecting-IP`'s address, never cleared by another client's good
token. The routers' CORS headers pass unchanged; with `CORS`
(their `--http-cors`) the entry answers a preflight itself and puts the
same headers on its own answers alone, which the test holds to a router's
preflight, and an isolate seeing a router's `Access-Control-Allow-Origin`
with no `CORS` logs it once: its own 503s would read as the network
failing. Only `/t/<tenant>/` is served: `/_shard/` where `ADMIN` names the
global router, everything else and a tenant's `/_replication` a 404. A
region's routers are tried from the one that answered last; every answer a
router writes carries its mark (`Fennec-Shard: 1`, `region::SHARD_HEADER`,
written by `Router::cors` and `forward`, a relayed answer's the relaying
router's alone), and one without it is not the router's (`judged`) -- not
`X-Request-Id`, which a load balancer may write on its own 502, so that a
dead router behind one looked like the router's answer and its standby was
never tried. Cloudflare's 521/523/525/526/530 never reached one, so
any request goes on, and so does one a router answered 503 marked
`Fennec-Unserved` -- written as it took the connection, past its ceiling or
at its thread limit, before it read the request
([http.md](http.md#connections-without-a-thread)) -- that router not taken
for the one that answered last, its 503 the client's where every router
gives one: taken for the router's answer, a router at its thread limit kept
every request from its standby. A standby's 409 refusing a `/_shard/`
change is passed over the same way, marked `Fennec-Follows`
(`region::FOLLOWS_HEADER`, which `call_routers_by` reads too, beside the
words a router from before the mark refuses in), the busy primary's 503
the answer before it: taken for the router's answer, a change meeting the
busy primary went on to the standby, was told to promote it, and every
change after from that isolate went to the standby first, refused, the
primary never asked again (the review's stand-ins, `[409, 409, 409]`
where the primary answered `[200, 200, 200]`). One that may have -- a thrown fetch (workerd says
`Network connection lost.` of a connection refused and of one reset after
the request alike, probed), Cloudflare's 520/522/524 (its 522 page counts a
request unacknowledged for 90 s on a connection made), a tunnel's connector
answering 502 for a router it cannot reach (Cloudflare's tunnel
troubleshooting: 530 means no connector, the 502 a connector up and its
origin not) -- goes on only for a `GET`, `HEAD`, `OPTIONS` or a keyed
request, the router's own rule towards a node, any other a 502 saying it
may have run; a router's own 502 is its answer, and so is its 503 for a
request it never sent (`Fennec-Unsent`), passed on with its mark, the
router still the one asked first: the next router dials the same node. A body up to a mebibyte is
read whole for a retry, a longer one streamed to one router (`request.body`
handed on keeps its length, probed; a router refuses a chunked body, 411),
and one sent with no length is read up to a mebibyte and refused past it
(411): read whole, it was as large as a client sent, in isolates sharing
128 MB. An answer goes back as its body arrives; `request.signal` (the
`enable_request_signal` flag) cancels the fetch with the client. Waiting
on a fetch is not CPU time and an HTTP-triggered Worker has no duration
limit while its client is connected (Cloudflare's Workers limits), so a
held write or a stream is not cut; a proxied hostname's answer must start
within the proxy read timeout (100 s below Enterprise), past
`Fennec-Wait`'s 30. Under `wrangler dev` a client gone before its answer's
head never reaches the Worker -- workerd notices a client only as it writes
to it, past wrangler's own proxy Worker too -- so that case is held in Node,
the handler over Node's `fetch`; a stream is let go of at a stand-in router
2 s after its client, at a node through a router in 4 to 8. And a router
waiting on a node's held answer watches its client and passes its end on
to the node (`upstream::answered_or_gone`, below): blocked in the head's
`read_line`, it had a claim whose client went through it take the next
job, leased to nobody, where asked of the node itself the claim passed it
on -- so cancellation reaches the node from the entry through every
router on the way. `entry.test.js`
runs the Worker under `wrangler dev` in front of real routers and nodes
(`entry/cluster.mjs`: a global router, us with a standby, eu, each on port
0) and of stand-ins (a tunnel's connector, Cloudflare's 522 and 530), each
fix held by a test that fails without it. Under `wrangler dev`, a read by
id took 81 us p50 of us's router, 1.18-1.22 ms through the entry with its
home heard -- 0.66-0.68 past wrangler's proxy -- and 1.23-1.24 with the
client named besides (an HMAC a request), 1.29-1.31 never heard (eu
relaying, 114-115 us asked directly) and 1.60-1.61 heard through
miniflare's cache, two runs at loads of 3.4 to 5 (`make entry-bench`):
loopback and workerd, not a colo and a region away.
