# Indexes

The long form of the invariants [crates/fennec-core/CLAUDE.md](../../crates/fennec-core/CLAUDE.md) lists under *Indexes*: `@unique`, two indexes on a field, hash buckets and tables, `@ttl`, what reaches an index, bound filters, `@sorted`, composite indexes, lazy builds, `--warm` and `@geo`. Each section below is a paragraph moved word for word from CLAUDE.md, which keeps its rule in a few sentences and links here; "above" and "below" in them refer to the order the invariants had there, which [README.md](README.md#the-original-order) lists.

## @unique

**`@unique` is a `@hash` that asks its bucket before a write.**
`IndexKind::Hash { unique }`, written as index kind 8 so a binary from
before refuses the file rather than open it as a plain hash and take the
duplicates. `put`, `insert` and `set` ask `Collection::unique_clash` after
the hooks and before anything is written: the bucket the value would go in
holding another id is `Error::Duplicate` (409), the statement put
back whole -- and the id `put` handed out for the document handed out
again, since nothing of it reached the store for the block's mark. A block's
earlier writes are in the bucket as a write keeps a built index up, so it
may free a value and take it again; `null` is no value; equality is the
hash key's, so `-0.0` meets `0.0`. The index is a `Derived` like any hash,
and the first ask after an open builds it from the documents, which is what
makes the answer exact: an open costs nothing more (19 ms for an image of a
million rows either way), the first write 15 ms over 100 000 rows and 259
ms over a million, and a put after it 940 ns against 850 under `@hash`; a
collection with no unique field writes as before (848 against 852). `create
index ... @unique` over a value held twice is refused naming it and two of
its documents, under the lock or beside the database, where it is asked of
the index once the writes made meanwhile are in. `Database::apply` builds
it and asks nothing: the primary did. The clash names the value as the
row holding it stores it, read from that row (the refusal alone pays it):
under `nocase` the spelling written is not that one, and a sign-up as
`SAMI.lindqvist@...` was told the row held `SAMI...` where it held
`sami...`. A float JSON has no number for -- a `NaN`, an infinity -- is
named `NaN`, `inf` or `-inf` (`json::named`), in a list too: JSON's `null`
had said "document 1 holds null already" of a `NaN`, a value no `@unique`
refuses. A scoped token is told the field alone (`access::told`, in
`within`): the clash names the other row's id and echoes its value, which
told alice that bob's profile existed, where, and what it held. A
`@unique` beside a `@text` ([below](#two-indexes-on-a-field)) is this one:
the field's own index, its bucket asked by every write as above.

## Two indexes on a field

**A field keeps one index, and a text field `@text` beside a `@hash`,
`@unique` or `@sorted`.** `Field::add_index` is the one rule -- for
`create collection`, `alter collection ... add field`, `create index`
(under the lock and beside the database), a description's `"also"` and
`fennec_ql::schema_text` -- and any other second index is refused where it
is declared, never dropped. The text one is `Field::beside`, every place
that looks for a text index reading `Field::text_index`; the field's own
stays `Field::index`, so every check of a hash, an ordered, a unique or an
expiring index reads what it read. A schema writes the text one behind
`TAG_BESIDE` (18) before the field's type, which a binary before it meets
as an unknown type tag and refuses the file for.

The cause. `field_def` took each `@` as `field.indexed(kind)`, which sets
the field's one index: the last annotation won and the others were
dropped without a word. `email text @unique @text` was a text index alone
-- every write took a duplicate, `insert`, `put`, `set`, an upsert and a
`/batch` alike, with `nocase` or without -- and `@text @unique` a unique
index alone, whose `match` was refused for having no text index. Every
other way a field is indexed already refused a second: `create index` on
an indexed field was 409 (`check_index`), a description from statements
said "has two indexes: a field takes one", and the TypeScript declarations
`two indexes: fennecdb takes one a field`. The parser alone dropped one.

Which two, and why. An index answers a kind of question: `@hash` and
`@unique` equality, `@sorted` and `@ttl` equality, ranges and order,
`@text` words, `@hnsw`, `@inverted` and `@geo` each its own type's. Two
of the first four answer one question twice -- `@unique` is a `@hash`,
`@sorted` answers `=` too, `@ttl` is an ordered index -- and a vector, a
sparse vector or a point takes one index its type has. `@text` answers no
question the others do, and none of them answers its: so it is the one
index that stands beside another, and a text field is the one that wants
it -- an email unique and found by a word of it, a title ordered and
searched, a tag looked up and searched. `@unique @sorted` is refused with
the rest, though the two answer different questions: the one-field
unique-and-ordered key has no reader yet, and a field keeping three
indexes, or two of the four, would be a list where every check of the own
index looks today; `@unique(a, b)` over several fields is ordered and
unique already. A path into a json field keeps one, as before.

Rejected: `Field::index` made a list, which every one of some eighty
places that read a field's index would walk, and the schema answers'
`"index"` a list each client parses again, for pairs the rule refuses
anyway; `@unique` beside `@text` written as a one-field unique index over
several fields, which needs the `composite` feature for a check every
build makes, and shows the field as two declarations it was not written
as; and refusing `@unique @text` at definition, which leaves an email
that cannot be both unique and searched.

Kept up. The collection's indexes were already held by kind and field
name (`hashes`, `texts`, `sorted`, ...), and every write keeps each map up
by the name, so a field in two maps needed no write path of its own:
`Collection::new` and `reset_index_structures` put the text one in
`texts` beside the other, `build_index` builds both (`build_kind`, one
kind), and `create index` builds only the one it adds. A block put back
takes off only that one (`Undo::Indexed`'s flag), the field keeping what
it had; a replica applying the schema builds only what changed of the two
(`apply`), as a `create index` on an unindexed field always did. The
declared plan compares the own index and the text one each as an index
(`index_plan` twice), so a `@unique` declared beside a `@text` the
database has is its `create index ... @unique`, and one taken off a
refusal with the rebuild. The schema answers -- `/collections`, the
module's, a description's field -- write `"also"` beside `"index"` only
where there is one, so a schema without stays byte for byte; the sync's
replica DDL (`schema_ddl`, `schemaDDL`) makes the text one too, the
`@unique` a hash as ever, and the server refuses the duplicate.

A file made before. Its schema holds the one index the parser kept, and
nothing of the one it dropped: an open cannot know a `@unique` was meant,
so it serves as it did. The `@unique` is put back by `create index ...
@unique` -- or by a declared schema saying `@unique @text`, which plans
that statement -- and over documents already holding a value twice it is
refused naming the value and two of them, as `create index ... @unique`
over any duplicates is, nothing built until each value is held once:
taking the index and reporting the duplicates would have left a `@unique`
that did not hold, which a write after it could not tell from one that
did.

`create index if not exists` over an index of another kind answers "already
indexed", with nothing done, but for a `@unique` or a `@ttl`
(`schema::rule_kept`, one field's and several fields' alike): those are
rules, not ways to read faster, and told a `@unique` stood over a `@hash`,
or a `@ttl(2h)` over a `@ttl(1h)`, a setup script went on over duplicates,
or rows gone early. Nor over an index that answers other rows than the one
asked for would: `near` by another metric -- over `[1, 0]`, `[3, 0]` and
`[1, 1]` the two nearest `[1, 0]` are the first two by `cosine` and the first
and the last by `l2` -- and `match` over other words, a text index's
`prefix`, `chars` and `accents`. It is the 409 the statement is without `if
not exists`, saying what stands: `an index on field b: it holds @hash, not
the @unique asked for`. SQL goes by the index's name, which fennecdb keeps
none of, so the kind is all there is to go by. A `@hash` over a `@unique` or a
`@sorted` gives what was asked; a tuning that differs -- `m`, a beam,
`quant`, `k1`, `b` -- says how well or how fast the same rows are found, is
shown by `describe`, and refused would stop scripts whose rows are right.

The corpus (`make fennecql-corpus`), 10 095 texts against main: 13 read
as another tree and 2 are refused that parsed, every one this change's
own `@unique @text`, `@hash @text` and `@unique @sorted` texts -- no text
main holds declares two indexes on a field. `Field`'s `Debug`, the form
the corpus compares, writes `beside` only where it holds one: derived, it
changed every field of 1 048 texts.

Size and speed. No write or read path changed: the index upkeep walks the
same maps, `unique_clash` asks the same bucket, and `text()` reads its
spec through `text_index`'s one match; the parser's only new work is in
`create collection`'s annotations. The browser module grew 2 666 bytes,
1 266 gzip, 1 269 brotli (809.4, 333.5, 276.2 KB; the test builds without
the indexes and with no feature 2.1 KB each): `build_kind` 172 net of the
`build_index` it came out of, `Schema::decode`'s tag 316, `undo` 282,
`add_index` and its refusal 265, the plan's second index 253, the rest a
line or two each. Taken back: the plan's two indexes walked in a loop were
224 bytes more than two calls, `undo` taking every index off and putting
the text one back through `Taken` 417 more than removing the one, the
refusal naming both annotations (`IndexKind::word`) 393, and a
normalising `add_index` in `Schema::new` 91.


## Hash buckets

**A `@hash` bucket holds its ids ascending, in runs** (`engine/bucket.rs`),
and so are the ids an id index holds outside its array kept, in order
([storage.md](storage.md#ids-far-apart)).
A bucket was a `Vec` in the order its ids came, and a row left it by
`retain`, a walk of the whole bucket: with a field of a few values -- a
country, a device, an event's name -- every delete walked a fifth of the
collection, and the `@ttl` sweep held the write lock 370 to 500 ms a
thousand rows of an analytics site's 594 000 events, every dashboard read
waiting behind it. Now an id is found by binary search, and past 512 ids a
bucket is runs of at most 512 (`Bucket::Runs`, behind a box so a bucket
is the size of a `Vec`), so a removal moves one run's tail -- the sweep
takes the oldest rows, which one ascending list holds first and would
move all of. A run left a quarter full joins the next where both fit; a
bucket of one run is a list again, so a `@unique` value's costs what it
did. Over 10 000 000 rows with a field of five values the sweep holds the
lock 0.79 ms a thousand rows against 825 (`make ttl-bench`'s `hash`); a
lone `del` among a million rows 1.09 us against 76 to 134, a lone `put`
699 to 708 ns against 708 to 754 (`writes`). Readers take a bucket's ids
in order through one iterator (`Bucket::iter`, `Ids`), so `lookup`'s
children no longer sort them, and the maps a group's or a facet value's
number is kept in are of the index's own type (`Bucket::one`): through
`flatten` and a second map type the change was 1.3 KB brotli of the
browser module. Its buckets stay one sorted list (the runs `cfg`'d out,
a removal a `memmove` of the rest): 390 bytes, 0.4 KB brotli. A Durable
Object's module has the runs, any user's rows sharing a key there
([js-client.md](js-client.md#an-objects-own-module)).

## Sharded tables

**A hash index's table grows a 256th at a time, and a text index's
terms too** (`maps::Sharded`). A `HashMap` that is full moves every key
into a table twice its size in the insert that found it full -- under the
write lock, every request waiting -- and a `@unique` field holds a key a
row: `make recon-bench`'s journal passing 1 835 008 entries held one
transfer and everything behind it 120 to 137 ms in every run, and `make
growth-bench`'s 4 million puts one at a time took 7, 19, 49, 109 and
235-267 ms at each doubling from 229 376 keys. A `@text` index's terms were
the same map, and a field whose rows bring terms of their own -- an id, a
code, a name -- doubled it as often: 9-10, 23-25, 55-59, 125-132 and
276-324 ms over the same doublings (`growth-bench`'s `text`, four new terms
a row to 4 million). Past `SPLIT_AT` (114 688 keys, a table of 2^17
buckets' worth) the map is 256 maps, each growing on its own: the longest
put is the split's, 2.5-3.6 ms for a hash index's keys and 4.9-5.3 for a
text index's terms, against 6.2-8.2 and 8.5-10.6 while the split hashed
every key again. A text index's terms are a table of their own since,
split the same way (below). Each key is kept beside its hash (`Hashed`), which its
table takes as it is (`Pass`): a lookup is one SipHash under the map's own
random keys, and the shard is bits 49 to 56 of it -- below the seven a
table tags its buckets with: by the top byte, every key of a shard had one
tag and a probe read every key it passed. Picked by an `Fx` of the key, the
shard then hashing it again with keys of its own read from the shard, a
lookup in a loop over a million keys took 94-135 ns and over four million
121-144, against 68-87 and 83-93 now, and 33-42 -> 24-34 under the split;
an index built after an open is 15-25% faster, its tables growing with no
key hashed again. The cost is 8 bytes a slot: 48 -> 56 a hash index's, 80
-> 88 a text index's then. A put's p50 is as it was (1.08-1.29 us), and so is
`match` (a new term 1.05-1.29 us against 1.09-1.37, three 1.37-1.65 against
1.41-1.72). Rejected:
one table taken into a new one 4 096 keys at a time, looked up in both
meanwhile -- lookups 163 ns, since a map that stops taking keys never
finishes its steps, and builds a third slower. The browser module keeps
the one map and its `Fx` (`cfg`), byte for byte the size it was.

## @ttl

**`@ttl` is an ordered index whose rows expire, and every read leaves
them out at once.** `IndexKind::Sorted { ttl }`, written as index kind 9
and the milliseconds behind it, so a binary from before refuses the
file rather than hand out rows past their time; a timestamp field's
alone. Every filter over the collection -- each `lookup` level's, an
inner `get`'s, a `set`'s and a `del`'s, `changes_since`'s shape -- has
`not (field <= now - ttl)` ANDed in (`Database::alive`): a `not` so the
planner never takes it for a range, and a row whose field is null, with
no time to expire from, lives. It goes in first, ahead of every term of
the filter -- `answer_filter`, `changes_since`, `changes_held`, and a
stream's expiry step asks its window before its shape: ANDed in after, a
term failing by a field of a row (`1 / n` over `n = 0`) ran over a row
past its time and not yet swept, and told its writer what it held -- a
scoped token without the `expired` grant among them (access.md, *The
rules are asked before the caller's terms*). It is one comparison, which
cannot fail, of a field the filter reads, and no equality, `in` or range,
so no plan is another; `tests/ttl.rs` and fennec-http's
`a_stream_s_shape_never_runs_over_a_row_long_past_its_time` hold it.
`now` is the system's clock natively and
`Database::set_clock`'s where set -- the browser module's, handed
`Date.now()` (`db.now`) as `fennec_query`'s last argument, and refused
without one rather than answered at a time it was not. A server's
`fennec_http::sweep` looks at every database it serves once a minute and
deletes what is past its time at that `now`, a range of the index found
under the read lock (`Database::expired`) and 1 000 rows deleted under the
write lock as a block of ordinary deletes (`Database::sweep`, the filter
written there, since a `del` leaves expired rows out): replicas,
`/_changes`, archives and subscriptions see deletes. A replica, a
following tenant and the browser never sweep. On a node each batch holds
its tenant's gate as a request does, a frozen tenant -- a move's source
-- passed over, and a database is first swept a period after it was
given the sweeper, a move's target being opened by the digest its router
compares ([tenants.md](tenants.md#a-moves-copies-compared)). `expired()` in a filter
reads the rows past their time (`Expr::asks_expired`, answered in
`answer_filter` as `field <= now - ttl`, a range of the index, the alive
test left out; `not expired()` is the default read), in every place a
filter goes, `set` and `del` too: a reaper's, which gives back what a
lapsed hold reserved -- `del holds where expired() and id = $1 require 1`
beside the give-back, one block, the delete the once-only guard -- where
a ledger kept holds `@sorted` and reaped by hand, since a row the sweep
deleted unseen kept its money in `held` for good. The sweeper deletes a
row a sweep's period past its time (`sweep::GRACE`, `pass_after`), so a
reaper as frequent sees every one; at the first pass after its time a row
that lapsed a moment before went unseen whatever the reaper's period. A
scoped token reaches them only by the policy's `expired` grant
(`Scope::reaping`), never through `write` or `*`; a rule's own filter
takes none. A collection without `@ttl` refuses it by name (the registry
has no `expired`, and says so). 100 000 rows past their
time out of 200 000 went in 0.56 s, the lock held 1.06 ms a batch at the
median and 2.3 at most; a read tests each row's time, so a `count` over
a million rows half past their time is a scan, 68.8 ms against 1.1 with
no expiry, and a collection with none reads as it did (`make
ttl-bench`). `create index ... @ttl(d)` gives a timestamp field one, and
`alter collection c alter field f @ttl(d) | @sorted` sets or takes it
off (field change 4, the index kept). `_idempotency`'s `at` is the first
user: its purge on the write path went. A subscriber hears a row reach its
time at that time (`sse::Expiry`): told at the sweep, a minute and its
grace later, a courier whose phone went quiet stayed on a dispatcher's map
73 s after it had gone from every read. A stream of a collection with
`@ttl` works out when its next row expires (`wakes_at` with no filter, a
step of the index, 1.3 us over 100 000 rows, again only after a change to
the collection or a look), sleeps until then if no write comes first --
`Hub::wait`'s timeout, writing no keep-alive for it -- and reads the rows
that reached their time since it last looked: `expired()` and the field's
window, the shape ANDed in, every row of the collection for an unscoped
shape that holds nothing (`FennecHttp.live`'s, told of any write to it),
sent as deletions at the change the stream stands at -- a scoped stream's
held to the ids it was sent, a quiet one's emptied -- and a resumed stream
tells every row past its time not yet swept. The sweep's delete comes
after, a deletion of what is gone. About 10 ms after the row's time in the
test, which holds the row still in the file as `expired()` once heard, and
a scoped stream silent at another user's row's time. The two features cost
the browser module 16.4 KB, 5.7 KB brotli -- 18.7 KB more while a ttl printed back
through a float, which brought the standard library's float formatting.
`expired()` cost it 561 bytes, 98 brotli.

## Index reach

**Only an `and` chain reaches an index** -- equality (`=` or `in [..]`) over a
`@hash` field or over `id`, comparisons over a `@sorted` field, the leading
parts of an index over several fields and a radius or a box over `@geo`
(both below). `in` is a set
of equalities written short, so it is answered as the union of one bucket per
element, and only when *every* element resolves to something the field's type
can express: one it cannot sends the whole list back to the scan, because a
union missing an element's rows is a wrong answer rather than a slow one. A
list that repeats a value reads its bucket once more at the most
([why](quotas.md#a-long-list)). `id`
has no `@hash` and cannot have one -- `Schema::new` reserves the name -- so the
store's id index answers it directly; before that it was a full scan, 383 us
against 0.50 us over 20 000 documents. Everything else -- `!=`, `~`, `has`, a
comparison on a field without `@sorted`, anything under `or` -- is a full scan.
`~` is unranked substring matching; ranked text retrieval is `match` over an
`@text` field, which does reach one. `order` reads every match's key but puts
only `offset + limit` rows in order -- unless it is one key over a `@sorted`
field with a `limit`, which walks the index and stops at the page; with no
`order`, the scan stops at `offset + limit` matches.

## Bound filters

**A filter is bound to its collection once a query.** A scan, the
probe of a filtered `near`, an ordered walk and each `lookup` level test
rows through `Filter` (`engine.rs`): each field compared with a value by
its position, the value worked out once, and a row decoded in one pass for
every field the filter reads (`Store::read_fields`). What it cannot bind --
a field it does not know, a parameter not given, a call, two fields
compared -- stays an `eval` node over the stored row, so every error comes
where and as it came before: at the first row tested, and never over no
rows. What any row would refuse, a name compared that no field has among it,
is asked above the engine, over none too ([below](#between-kinds)). Both take
their comparison from one `query::compare`. Looked up by
name and cloned value by value, a scan of 20 000 rows with two comparisons
and an order took 1.91 ms natively and 2.88 in the browser module; bound,
1.07 and 1.70, and a count over an `in` and an `or` 2.24 -> 0.90 ms. The
positions are kept sorted as they come: sorted after, `usize` was a sort of
its own, 3 KB of the browser module. A row's text lands in the text its
slot held (`Store::read_fields`), a malloc and a free a row less: a count
by text equality 1.49 -> 0.96 ms natively, 1.86 -> 1.42 in the browser;
resized rather than truncated, the row cost numeric filters 7 to 13%.
Reading an `order`'s keys with the filter's own pass, rather than finding
each matched row again (`order_ids`), took 6 to 9% off an ordered scan
natively but made the unordered ones 4 to 6% slower in the browser and the
module 1.9 KB larger, so it is not in.

**The rows an equality's bucket gave are tested without it**
(`Database::candidates_held`, `Filter::without`). The scan's path
(`matching_ids_to`: a `get`, its `count` and page, a `set`, a `del`) tested
the rows a `@hash` bucket or the id index gave with the whole filter, the
equality that chose them among its terms, though every one holds it: the
bucket is that equality's whole answer, as `is_bare_equality` already takes
it to be where the filter is that term alone. Natively the filter is now
bound without it, the other terms laid out as any `and`'s are (`Chain`,
below), so each that may fail is asked of the rows it was and fails where
it failed; a union of buckets (`in`), a range, a
box and an index over several fields are no one term's answer and leave the
filter whole. A scoped token's rules made it a cost: fennec-http asks them
before the statement's own terms (access.md, *The rules are asked before
the caller's terms*), so `owner = $jwt.sub`, whose bucket is a scoped read's
usual rows, was asked again of each. Over 100 000 rows, five owners and the
rule's bucket of 20 000, main's engine with the rule last against this one
with it first (medians of three runs in turns, each of 15 rounds, load under
2 on 8 cores, `Database::query` alone): a count by a term matching one row
711 -> 595 us, where the rule asked first without it took 924; one matching
half 837 -> 617; `like` 1 229 -> 1 066; a page of 20 711 -> 602; where the
statement's own equality gave the rows 8.6 -> 7.1 us, its page 8.8 -> 7.3;
an `in` 20.7 -> 18.6, the rule refusing four rows in five before it; a row
by id the same, 4.84 -> 4.78. Most of it is the field no longer read: a
term left out that no other reads takes its field out of
`Store::read_fields`' pass. The browser module, which holds no token's
rules, binds the filter whole as before: 33 bytes more of it (852 824 ->
852 857, brotli 70), inside the layout's own noise.

Left out so, the equality is the bucket's to answer, and a bucket and the
scan must read its value alike. A `bytes` field's did not: `Value::key_as`
reads a list of numbers from 0 to 255, or a vector of them, as the bytes
it writes -- as the write path takes it and as JSON writes bytes out -- and
so found the bucket of `b = [104, 105]`, while the bound test compared the
row's bytes with the list by kind, never equal. A bare `b = $1` answered
the row through the `@hash` and nothing through the scan before any of
this; with a term beside it, the bucket's rows tested without the
equality, `b = [104, 105] and n >= 0` answered `[1]` where main, the scan
and the browser module answered `[]`. The bound filter now reads the value
beside a `bytes` field as the field's `@hash` does (`as_field`, an `in`'s
items too), so the bucket, the scan and the module all answer the row
(`tests/buckets.rs`, and
`web/fennec.test.js` for the module): 83 bytes of the browser module.

Its review found `eval` still comparing by kind, and `eval` is a stream's
test of a changed row wherever its shape holds no long `in` list
(`changes_since`, fennec-http's `sse.rs`): over a `bytes` field, with a
`@hash` or without, `b = [104, 105]` answered the row in a query and in
`changes_held` and nothing in `changes_since`, so a stream seeded the row
and then told its subscriber it was deleted; `b != [104, 105]` the other
way round, and a select list's `b = [104, 105]` and a `case` disagreed with
the filter too. A comparison now reads a list of numbers from 0 to 255, or
a vector of them, beside bytes as the bytes it writes wherever it meets
them (`Value::cmp_read`'s `bytes_beside`, through `Value::key_as`), `=`,
`<`, `in` and `has` alike, in a list too; a list of anything else still
orders by kind. It is asked in `cmp_kinds`' last arm, where two kinds no
other arm compares fall to their ranks, and out of line, so no comparison
of two kinds that compare pays for it; the bound filter still reads the
list once a query (`as_field`), so a scan's row meets bytes. The order,
`cmp_value`, is untouched. `tests/buckets.rs` holds `changes_since`,
`changes_held` and a select list's item to the query's rows. The browser
module grew 278 bytes (853 535 -> 853 813), 93 gzip and 68 brotli, and
the module with no feature the same 278; comparing through `cmp_value`
after the conversion, rather than the two slices, was 14 bytes more.
Natively a scan of 100 000 rows by a float, a time and an expression
(`make instr-compare PKG=fennec-core EXAMPLE=orders`, eight identities a
build) took 0.38%, 0.44% and 0.25% fewer instructions, two or three a row,
the comparison's code laid out anew; none took more.

**What a read is told once a query: which equality gave its rows, and
whether its filter is needed at all.** The gate's holdout replayed the
change that left the equality out (#593, run 43682293646): it cost every
read by an id or a bucket, scoped or not -- `core-get-id` 11 760 -> 12 525
instructions an op (+6.51%), its allocator calls 31 -> 33 and bytes 807 ->
839, and `core-filter-limit`, `http-get-row`, `http-patch` and
`http-scoped-get` +2.15 to +4.09%, the same two calls and 32 bytes each.
The profiles put it in two places. `candidates_held` told whether the rows
were a bucket's by comparing `explain`'s words for the index that gave them
(`source.0 == "the id index"`), 108 instructions of `memcmp` an op; and
`Filter::without` collected the `and`'s terms into a list to take the
equality out -- a malloc and a free -- even where the filter was that
equality alone, whose answer the bucket is and whose filter no row is
asked. Now the equality is held where its bucket is taken and let go
wherever an `in`, a range, a box or an index over several fields takes the
bucket's place (`given`; `tests/buckets.rs` holds each of the five to the
scan, each case's plan naming the set that answered, and a bucket an index
over several fields and then a range take over in turn). Letting it go is
each set's own line to write, and a set that kept it would have rows no
bucket gave tested without a term, under a token's rules too: a debug build
holds `given` to the words each set says for `explain` (`BY_ID`,
`BY_HASH`), what told it before, so a test reaching a new set that kept it
fails. Bound to the candidates in one type, it could not be kept at all;
but every set would move that type, on the reads this was made cheaper for,
where the check costs a release build nothing and the browser module not a
byte (860 152 either way, on the tree it joined). `Filter::without` walks
the `and` in place, leaving out the first term that is the equality
(`Chain::place_but`), every other term placed and tested as before; and
natively `matching_ids_to` binds no filter where the index's answer is the
filter's -- which before #593 too made one no row asked and freed it: its
table of fields, and each value it bound, a text's copy among them. Every
count from here on is aarch64's (musl, in Docker, five runs a side), where
the out-of-line loop below was tuned -- the holdout's above are x86_64's,
and CI's perf jobs, which count x86_64, are the ones that decide. #593
replayed so cost the five 764 to 846 instructions an op. The first two
parts alone took back 631 of the 768 it added to `core-get-id` (82%), both
its calls and its 32 bytes; binding no filter took the rest and more: the
three take back 1 490 to 2 726 of the gate's figure against the tree they
were made on, 192 to 322% of #593's cost. The gate's figure, the one it
judges, counts the allocator's instructions as its calls at the base's cost
a call: `core-get-id` 11 716 -> 10 183 (-13.09%; allocator calls 33 -> 29,
bytes 839 -> 791), `core-filter-limit` 33 280 -> 30 554 (-8.19%; 81 -> 73,
3 194 -> 3 111), `http-get-row` -8.23%, `http-patch` -7.12% and
`http-scoped-get` -6.15% (each 4 calls and 48 bytes fewer). The plain count
of instructions, the table's *as counted*, moved them -11.72%, -6.51%,
-7.13%, -6.56% and -5.61%: the allocator's own instructions, which a heap's
layout moves, fell less than the calls priced. Beside them `http-put-keyed`
-1.66% and `http-scoped-set` -1.09%; every other workload within 0.02% of
its base but `core-near-filtered`, -0.21%, and `core-lookup`, +0.01%
(below). The browser module binds first and answers after, as it did:
answered before binding there too, it was 8 bytes larger. As it is, each of
the three modules is its base's size to the byte: 859 538, 626 647 and
565 541.

**The scan's loop is a function of its own natively** (`test_each`). It
was inlined so every statement's loop stayed the one it was when calls
came in (named-statements.md, *Size and time*), and inlined it takes its
registers from `matching_ids_to` around it: each of five layouts of the
change above moved `core-lookup`, a scan of some 530 rows a query from an
id floor, by about an instruction a row, +0.12 to +0.35%, its calls and
bytes the same -- two more spills a row in the loop (`objdump` of both
builds). Out of line, its rows cost what they did, and the call 42
instructions a scan: `core-lookup` 457 740 -> 457 782 (+0.01%), and a
candidates' test 25 to 75 instructions a query more than inlined
(`http-scoped-set`, `http-put-keyed`), each still below its base. The
browser module keeps it inlined, its size the same.

**An `and`'s terms are laid out by what may fail** (`Chain`, `Test::rank`).
`Filter::new` and `Filter::without` bind an `and`'s terms in the order
written and lay them out for the test: of those before the first that may
fail -- a `Test::Eval`, the one test that asks what can fail -- each single
test first and then each `or`; from that one on, each where it was
written. So a term that may fail runs over the rows the same terms before
it pass, and fails or not as it did; the rest ask nothing that fails, and
only a row's time is another. It is what lets a scoped token's rules go
first at no cost where they are an `or` no index answers -- the order, the
measurements and why a term that cannot fail stays behind one that may are
in access.md, *The engine keeps the order*. A stream's look binds as
written: the sets it keeps are paired with its lists in the order bound
(`into_held`). `tests/and_terms.rs` holds every layout to the filter
written under `not (not ...)`, which binds as it stands, failures
included.

A stream's look tests the rows written since its cursor through a bound
filter too, where the filter reads another collection and holds a long
`in` list (`Database::changes_held`): an inner `get` answered as 100 000
titles, compared a value at a time by `eval`, made a look over 1 000
changed rows no title named take 3.1 s. Bound once a look, each long
list's set is kept for the next (`Lists`, by the ordinal of its `in`
among the long ones and with the schema it was bound against): the
positions of its values in the filter's own list, by their keys' hashes
(`Positions`, 1.3 MB for 100 000 titles), so a write's look looks its row
up rather than copying and hashing the list again
([fennecql.md](fennecql.md#inner-gets)). Any other stream's filter is
evaluated a row at a time as before (`changes_since`), a long list
written in too, so a plain subscription's look runs what it ran: it
tests the one or two rows a write made.

## @sorted

**`@sorted` must give the scan's answer, row for row.** Its keys order exactly
as `Value::cmp_value` orders the field's values (ints and timestamps through a
sign-bit flip, floats through order-preserving bits with `-0.0` folded onto
`0.0` and every `NaN` onto the last key, past `+inf`'s -- below), and `null`
is held apart below every key. A literal the
key space cannot express exactly (`12.5` against an `int`) is left out of the
range and evaluated per row; an int no float holds against a `float` or a json
path (2^53 + 1) lies between two keys with none between them, and is said by
them (`SortedIndex::beside`, below). One of
another kind than a typed field's, which `cmp_value` orders the field's values
against by kind alone (`level > true`, `level < ""`, `t >= ""` where `""` reads
as no time), is true of every value or of none (`SortedIndex::by_kind`), so it
is no bound or an empty range (`Range::close`) and the range stays exact,
natively -- the browser module, where no scoped rule writes one, evaluates it
row by row as before, 611 bytes smaller: the
edges a scoped token's ordered rule is held to its claim's kind by (`level <= 5
and level > true`, access.md) were evaluated row by row, and a count over 20
001 of 200 000 rows in process went 44 us -> 790 us, +0.35 us with the verdict,
what any second comparison costs (`level > -1` the same; `make policy-bench
ARGS=ranges`). Its unit test holds each verdict to `compare` over values of
every kind, and `tests/sorted.rs` has filters of another kind's literals. The
edge such a rule writes below a text claim that reads as a time is `x >= ""
or x >= "0000-01-01"` (a time and an int order alike against every value
but that text, so no edge ANDed in takes every text and every time), which is
read as the side the field's declared type does: the second for a `timestamp`
field, the first for any other -- the same rows, the `or`'s every row, and a
comparison the range says as a key, where the `or` left a count over the range
to test every row of it. Every edge is read so wherever a filter is bound or
planned (`engine::edges`, natively): beside an order the one each value of the
type passes is gone, a `null` passing neither, and of an `or` the side none
does, so that where no range takes the order no row is asked its edge either.
By reference: folded in a copy of the statement (`fold_kinds`), the time's
`or` cost the copy and its drop, 10 800 instructions of a row read by id.
`an_edge_read_by_its_field_s_type_finds_the_rows_it_is_true_of`
(`tests/edges.rs`) holds the filter as read to the filter written out, every
kind's edges beside every operator, in an `and`, an `or` and under a `not`,
over a field of each type and a json path, whose edges are asked of each
value. Ties come
out in ascending id both ways, since that is the order the scan leaves them in
-- a descending walk reverses each run of equal keys. A walk tests the rest of
the filter row by row and gives up past an eighth of the collection, so a filter
that matches almost nothing costs 1.25x the scan rather than 2x in random reads.
The structure is a sorted `Vec` of chunks of at most 256 entries, not a
`BTreeSet`, which made the browser module 75 KB larger, each chunk found among
`firsts`, the chunks' first entries side by side: searched over the chunks'
own, each probe was a cache miss into a buffer of its own, and a lone put
beside an ordered index over a random int took 1 324 ns, 1 098 now (512 to 256
moved what a write shifts; the reads did not move). `tests/sorted.rs` checks
every filter, order and page against a twin collection without the index. It is
derived data like the hash and text indexes: built when a statement first reads
it after an open (below), never in the file.

**Numbers of two kinds compare by their true values** (`Value::cmp_value`,
`value::tie`), and every index's keys with them. Met as two `f64`s alone, as
they were, the ints 2^60 and 2^60 + 1 each equalled the float 2^60 and not
each other: `n = 1152921504606846976.0` found one row through `@hash` and
`@unique`, which key the int exactly, and through the scan and `@sorted`
every one rounding to it, from 2^60 - 64 to 2^60 + 128; a sort over such
values had no order to keep, and the float 2^63 equalled `i64::MAX`. Rounding to the
nearest float is monotonic, so where two numbers' `f64`s differ they order
the numbers; where they are equal short of 2^53, where every int is a float,
the numbers are equal; and past it a tie of two kinds is told apart as two
ints, 2^63 past every int (`tie`, out of line). A timestamp is its
milliseconds' int, against an int too. So a whole float short of 2^63 either
side is the one int it is, and a key says only that: `Value::key_as` hands a
`@hash` lookup or a `lookup`'s probe the number itself or nothing (-2^63
finds `i64::MIN`, 2^63 nothing, 2^53 + 1 no `float`; a `NaN` its own key,
below), `hash_key` files a whole float under its int up to
2^63 (a path's `@unique` refuses 2^60.0 beside 2^60), `SortedIndex::bound`
and `CompositeIndex::literal` key an int against a `float` only where a
float holds it, and a json index keys every int a float holds as that
float, holding apart only those none holds. The indexes are derived, so no
file changes. Two floats have an arm of their own, and the mixed kinds go
through the last arm, as they did, the tie looked at again there: arms of
their own for the mixed kinds lengthened every comparison's dispatch, an
order of 100 000 rows by a float 2.0% more instructions and by an int 0.6%.
This way, against the build before (in-loop instructions, `proc_pid_rusage`,
seven alternating runs and fifteen more for the orders, the 1-minute load
under 6): an order by a float 1.5% fewer, by an int 0.6% fewer, a filter
scan by an int 0.2% fewer with an int parameter and 0.3% more with a float
one -- the mixed comparison -- a float field's scan 0.5% fewer with a float
parameter and 0.4% more with an int one, an `@sorted` range the same; the
orders' paired cycles moved +0.2%, inside their runs' spread. The browser
module grew 330 bytes, 141 gzip and 55 brotli at `-q 11` -- inside the 0.3
KB brotli moves by with the layout alone -- `tie` 317 of them. `tests/mixed_numbers.rs`
holds every index, `lookup`, `in`, `order`, `min`, `max`, `having` and a
json `@unique` to the scan near 2^53 to 2^63, random ints and literals among
them, and `value::tests` the comparison to one worked out in `i128`.

An int no float holds -- 2^53 + 1 -- has no key in a float's key space, so
the first version of this rule left `xs > 9007199254740993` to be tested row
by row over every row, where `as` had made it 2^53's key before. It lies
between two adjacent floats (`value::floats_beside`), and every comparison
with it is said by one of them as strict or inclusive as it was -- `>` and
`<=` by the one below, `>=` and `<` by the one above, `=` by both, a range
of no key (`Range::narrow_beside`) -- so a `NaN` row, past both, is taken or
left as the literal would take it. A float field's `@sorted`, a
json path's (whose numbers are keyed as floats) and an index over several
fields with a float or json part (`CompositeIndex::beside`, through its
`literal` of each float) answer it so, natively: the browser module tests
such a comparison row by row, as it did, as it does a literal of another
kind (`by_kind`) -- with the bounds it grew 960 bytes more. A facet's
ranges by such an int are counted row by row, as they were: the key above
it would have answered them, for 160 bytes of the module no one asked for.
**A `NaN` equals a `NaN` and is above every other number, `+inf`
included** -- PostgreSQL's order, what a user of a general database
expects. `cmp_value` found a `NaN` equal to every value, the one comparison
left that was no order after the true values above: `NaN = 3`, `NaN = 5` and
`3 < 5` at once. A sort over a float field holding one could panic in the
standard library (Rust 1.81 on: "user-provided comparison function does not
correctly implement a total order"), or put rows in no order; a float
field's `@hash` filed a `NaN` under its bits, where `xh = 5.0` did not look,
and answered 3 rows where the scan took 432; and since #511 a `lookup` by a
`NaN` key found no child, `key_as` making it no key. A `NaN` reaches a
field by the Rust API's values and parameters, the native library's vector
bytes (a `vector<N>` or a `[float]` it fills), a PostgreSQL import's
`'NaN'::float8` (text `COPY` and `--follow`) into a `float` or a `[float]`
-- never a vector field, where `load::adapt` refuses a non-finite
component of a list as of a vector, its row named -- a SQLite text `'NaN'`
read into a float column (`load::adapt` reads a text through
`parse::<f64>()`, which takes `nan`, `inf` and `infinity` in any case;
SQLite stores a `NaN` itself as `NULL`, so no `REAL` holds one), a
`vector` function over an infinity a text reader made of `1e39`
(`put c {x: dot([1e39], [0])}`, `set v = normalize(v)`); JSON cannot carry
one, and writes one as `null`, as it does an infinity. Two floats compare through `value::floats`, which asks the `NaN`
question only where `partial_cmp` finds no order, a mixed pair's last arm
the same, and a vector's or a sparse vector's `f32`s as the `f64`s they
widen to. Every key files every `NaN` as one, whatever its sign or payload
-- `0.0 / 0.0` is `-NaN` on x86, a signalling one reads as written: an
ordered index's and a composite part's `float_key` is `u64::MAX`, past
`+inf`'s (a positive `NaN`'s bits already ordered there, a negative one's
below `-inf`), and `hash_key` and the keys a group, a distinct count, a
facet and a sketch count by take `f64::NAN`'s bytes (`codec::key_number`
now, `-0.0` keyed as the int 0, below) -- inside a list, an object or a vector too
(`codec::encode`'s key copy, the `f32`s as `f32::NAN`'s, which `hash_key`
reaches through `encode_key`): filed by their floats' bits, a
`[float]` field's `@hash` answered `xs = [NaN]` with one of the two rows
the scan took, and `[0.0]` with one against `[-0.0]`, though its plan said
"which is the answer"; a group, a distinct count and a sketch split `[NaN]`
from `[-NaN]` and `[0.0]` from `[-0.0]`; and `@unique` held both. Every
index follows that key, since a rewrite leaves the entries of a value whose
hash key it keeps (`same`): an index over several fields keys a json part apart
so too, where by its bits a `[-0.0]` rewritten as `[0.0]` kept its entry,
the delete after it looked for the other, and the entry left refused a
later row as a duplicate of the row deleted
(`a_zero_rewritten_in_a_list_leaves_no_entry_behind`). So `Value::key_as`
takes a `NaN` as a `float`'s key and no `int`'s, `@unique` holds one
`NaN`, `max` is a `NaN` where one is held and `min` the least number,
`x > 5` takes the `NaN` rows as PostgreSQL's does -- through the ordered
index as a range of keys -- and an ordered index holding a `NaN` is walked
for `order`, where it was passed
over: its `nans` set, `Range::strict`, which decided whether they matched,
and `SortedIndex::has_nan` are gone, the browser module the smaller for it
(below). A facet's ranges count a `NaN` in none: a range ends short of its
bound, and none is past a `NaN`. Rejected: SQLite's way, turning a `NaN`
into `null` as it is written, loses the value a write was given, and every
reader of a file a `NaN` is in would need it; IEEE 754's `totalOrder`
(`f64::total_cmp`) puts `-NaN` below `-inf` and `-0.0` below `0.0`, which
`=` holds equal; refusing a `NaN` refuses PostgreSQL's data on import. A
router merging tenants' rows reads them from JSON, where a `NaN` is `null`
and orders first, so a tenant whose ordered rows end in one is named out of
order, never merged wrong -- as one ending in `+inf` was. A held write's
rank by an expression (`waits::rank`) leaves a non-finite key to the
arrival's order, as before. The `NaN` test is out of line and cold
(`value::nan_order`): inlined, it was folded into the `>` path, and an
order of 100 000 rows by a float took 1.8% more instructions. This way,
against the build before (`make instr-compare PKG=fennec-core
EXAMPLE=orders`, each build under 8 UUIDs, 7 rounds, the 1-minute load at
most 4.2): an order by an int +0.01%, by a float -0.54%, a float field's
scan -0.19%, a group by a float +0.03% -- the key's `NaN` test, under one
instruction a row. The browser module was 1 399 bytes smaller, 507 gzip and
274 brotli (inside the 0.3 KB brotli moves by), 1 081 of them the ordered
index's. The review's round folded a list's floats and named a `NaN` in a
refusal, and `codec::encode` became a copy for a record and one for a key
(`KEY`) -- a second copy kept for its speed, as the vector index's stable
sort is ([one copy of a
generic](browser-module.md#one-copy-of-a-generic)): a record is written by
the code it was, and a key of an int or a text reaches its arm as it did.
One copy cost every key, each measured
against the branch before: the kind tested ahead of the float's took a
group by a float 0.22% more instructions, after it a group by an int
0.30%, and a flag handed down 0.14% to the int's group and two registers
saved to every value a record writes. Against main, each build under 8
UUIDs, 7 rounds, every run started under a 1-minute load of 4 and ending
at most at 4.47 (`MODES=...,group-int,group-list,hash-list`): an order by
an int +0.01%, by a float -0.51%, the scan -0.19%, a group by a float
+0.04% and by an int 0.00% -- the branch before's each -- a group by a
`[float]` pair +0.17%, the fold of two floats a row, and 1 000 lookups in
its `@hash` +0.21%, inside 2 SE. The key's copy is 640 bytes of the
module, `key_f32s` 99 and `json::named` 257: against the branch before
+1 006 bytes, 343 gzip and 342 brotli, against main -393, -164 and +68
(noise). The test build without the indexes is 898 bytes larger than
main's, brotli inside its noise. `tests/nan.rs` holds every index -- `@hash`,
`@sorted`, an index over several fields either way, a json path's, an
int's and a timestamp's against a `NaN` literal -- to the scan and the
scan to PostgreSQL's order over random edges (`NaN`s of four bit patterns,
the infinities, both zeros, floats from 2^53 to 2^63), `between` and `in`
lists too, every `order` path, a page and a descending one, to that order
(`an_order_over_nan_is_a_total_order`; on main its sort put the rows in no
order), and groups, counts, sketches, facets, `max`, `having`, `greatest`,
`@unique` and `lookup` to one `NaN`, a list's and a vector's `NaN`s and
zeros through a `[float]` field's `@hash`, `group`, `count(distinct)`, the
sketches and `@unique` to one value
(`a_list_or_a_vector_holds_one_nan_and_one_zero`), and a refusal to name
a `NaN` as itself (`a_unique_refusal_names_a_nan_as_it_is`);
`value::tests` holds `cmp_value` antisymmetric and transitive over every
triple of 67 edge values of every kind (98 since, below).

*What a file written before meets.* No record changes -- every key is
derived, built at the first read -- but three answers move with the order,
and fennecdb is alpha, so they are said here, not migrated. A `@unique`
field holding a `NaN` and a `-NaN` side by side, or a `[float]` one
`[NaN]` beside `[-NaN]` or `[0.0]` beside `[-0.0]`, holds one value twice
now: every `set` of either row is refused `Duplicate` -- `unique_holders`
asks every `@unique` value of the document the `set` leaves, not only the
fields it changes -- until one of them is changed to another value or
deleted. A sketch `hll_accumulate` stored before hashed a `NaN` of other
bits by those bits, and a list's or a vector's floats unfolded: combined
with one made after, an approximate count may be one more. And a scoped
token's rule compares by the order too: `x <= $jwt.max` admitted a `NaN`
row, equal to every claim, and admits none now, where `x > $jwt.min`
admits every one (`http-access.html` says so).

**Values of two kinds order by kind, but for the numbers, and a text and
bytes; a comparison reads a text beside a time as the time it names**
(`Value::type_rank`, `Value::cmp_read`): `null`, a bool, a number -- an
int, a float and a time, its milliseconds' int, by their true values
(above) -- a text or bytes by their bytes, a vector, a list, a sparse
vector, an object. The last cross-kind equality that was no order went
with #520's review: `cmp_value` read a text beside a time as the time it
named, so `Timestamp(0)` equalled `"1970-01-01T00:00:00Z"`, which the int
0, equal to the time, ranked below as a text. No field holds the three --
a json field never holds a time, `json_value` writing it as ISO text --
but an expression does: `order coalesce(t, j)`, `t` a time field and `j` a
json one holding ints and ISO texts, panicked in the standard library's
sort (`smallsort.rs`, its total-order check) in 3 of 117 runs of 1 191 to
2 530 rows, and otherwise put the rows in no order. A server's connection
unwinds such a panic; the shell, `panic = abort`, died.

Now the order and the comparison are two. The order -- `cmp_value`, which
`order`, `min`, `max`, a sort's keys and every key a group, a distinct
count, a facet or an index files take -- puts a time below every text, as
any two kinds. A comparison -- `=`, `<`, `in`, `has`, a filter's, a
`case`'s, a `having`'s, an aggregate's `filter`, an access rule's, and
`greatest` and `least`'s choice -- reads a text beside a time as the time
it names, whichever side
either came from, as main's `cmp_value` did: `j.at > now() - 86400000` over a
json field's ISO times compares two times. It is `cmp_read`, a copy of
`cmp_value`'s body (`cmp_kinds::<READ>`) whose arms where a time meets a
text parse the text, so no comparison of two other kinds pays for it; a
comparison needs no order, its values met two at a time and never sorted.

`greatest` and `least` choose as a comparison does (`plugin::extreme`):
they pick one of a row's values and sort none, and a statement keeps a
row's latest time with `set q {at: greatest(at, $2)}`, `$2` an ISO text --
`examples/analytics`'s quotes. Chosen by kind, as #529's first build did,
the text always won: `at` went back when a batch came out of order, and
the next batch's `case when at <= $2` took a stale price (CI's `examples
(analytics)`, `kinds.rs`'s `greatest_and_least_read_a_text_beside_a_time`).
Over a time, its ISO text and the int equal to it the choice follows the
arguments' order, as main's did; no sort meets it.

The first try read only a text *written* beside a time -- a literal, a
parameter -- as PostgreSQL types a literal of no type by what it meets,
and left a text read off a row beside a time a text. #529's review found
the answers it moved wrong and silent, through the scan and every index
alike: over a json field whose `at` held ISO times, `j.at > now() - 86400000`
held of a week's rows too (`now() - 86400000` is folded to a time), `j.at <
now() - 86400000` of none, `j.at = $1` and `t = j.at` of none. Nor could `eval`
tell a statement's value from a row's: `aggregate.rs`'s `lift` makes a
group's fields parameters, a binding's `new.x` is one, so `where t = j.at`
answered none where `select t = j.at` answered true, and `count(*) filter
(where j.at > $1)` 2 where `filter (where $1 < j.at)` answered 1.

A `timestamp` field still has a text written beside it read once a query
(`Filter::bind`'s `as_field`: a `timestamp` field, an item of a
`[timestamp]` one), as every index reads it (`Value::key_as`,
`SortedIndex::bound`, `CompositeIndex::literal`): read at every row, as
main read it, a scan of 100 000 times against a text parameter took
172.5 M instructions, 45.1 M so. A text naming no time stays a text, above
every time, as `SortedIndex::by_kind` ranks it. An index answers a time
beside a text as the scan does or leaves it to the scan: a text field's
`@hash` takes no key for a time (`key_as`), whose ISO text found one
spelling where the scan, reading `2026-01-01 00:00:00+00` and `2026-01-01`
as the time too, found every one -- main's own mismatch, which a `lookup`
never meets, `check_key_types` refusing a time key beside a text one; a
json `@hash` and `@sorted` keep no key for a time (`lookup_key`,
`SortedIndex::bound`), nor an index over several fields for a text or
json part (`CompositeIndex::literal`).

What users meet: no answer of a comparison, `greatest` or `least` moved
from main. An `order`
and a `group` over an expression mixing a time with a text go by kind --
`order coalesce(t, j.at)` puts every time before every text, `group` keeps
a time and its ISO text apart -- and `order timestamp(j.at)` orders ISO
texts as the times they name, where every one names one. A keyset page
over such an expression (`where coalesce(t, j.at) > $last order
coalesce(t, j.at)`) reads the texts as times the order put after every
time, skipping or repeating rows: page by `timestamp(...)`. Rejected:
reading in `cmp_value` a text that names a time as that time against
every kind makes it a number -- `"2026-01-01"` below `"10"` and `"abc"`
above, two texts no longer in their bytes' order -- and breaks a text
field's `@sorted`; refusing a time beside a text, as PostgreSQL's
operator lookup does, would refuse every filter over a json field holding
both, which `where j > 5` reads now; a comparison by kind, the literal
read as above or not, the first try's wrong answers.

**A key is equal exactly where `cmp_value` is** (`codec::encode_key`), so
a group, a distinct count, `approx_count_distinct`, a facet, a sketch, a
`@hash` bucket, a `@unique` value and an index over several fields part
only the values the order does -- `=` too, but for a time beside the
text naming it, which no key files together and `lookup_key` leaves to
the scan: a whole float short of 2^63 either side,
`-0.0` among them, and a time are keyed as the int they are
(`key_number`, through `value::exact_int`), bytes that are UTF-8 as that
text, every `NaN` as one, in a list or an object too (the key copy of
`codec::encode`). #511 gave `hash_key` the whole float's fold alone, so a
json field's `3` and `3.0` were one bucket but two groups, two distinct
values, two facet values and two sketched, and `[3]` beside `[3.0]` two
`@unique` values -- `=` finds each pair equal. `hash_key` is `encode_key`
now, one copy of the fold. A key is never read back but where an index
names a value off it: a facet over a `@hash` time field reads its keys'
ints back as times (`Database::facet`), and `create index ... @unique`
names the value as the first holder wrote it, not off the key.
`exact_int` is a cast there and back (`f as i64 as f64 == f`, 2^63 held
out) where it asked `fract`, a `trunc` -- libm's call on x86-64 short of
SSE4.1 -- and a range both ways; the whole int's key is out of line, and
a float's tag and bytes go in one write, so a group by a float field pays
nothing for the test. `value::tests` holds two
keys equal exactly where `cmp_value` is over every pair of the edge values
and every int against every float, `cmp_value` antisymmetric and
transitive over every triple of 98 of them, times about a time's
milliseconds and texts reading as times among them, and `cmp_read`
antisymmetric over every pair, `cmp_value`'s answer but where a time
meets a text (`a_comparison_reads_a_text_beside_a_time`); `tests/kinds.rs`
holds the order over `coalesce(t, j)` to one worked out apart in 60 runs
(on main the sort panicked, or put the rows in no order); a text beside a
time to the time through the scan, a `@hash`, a `@sorted`, an index over
several fields and an expression, `in`, `has`, a long list, a parameter
either side and a json field's ISO text; #529's review's answers over a
json path, with no index, a `@sorted` and a `@hash` on it
(`a_json_time_compares_as_the_time_through_every_index`, main's answers);
one answer from a comparison in `where`, a select list, an aggregate's
`filter` and `having`, either way round
(`a_comparison_answers_alike_wherever_it_stands`); a text field's
spellings of a time through the scan, a `@hash`, a `@sorted` and an index
over several fields (`a_text_field_meets_a_time_alike_through_every_index`,
which main's `@hash` failed); and one group, one distinct value, one
sketch, one facet value and one `@unique` value for `3` and `3.0`, `[3]`
and `[3.0]`, a time and its int, bytes and their text. Against the build
before (`make instr-compare PKG=fennec-core EXAMPLE=orders`, the base the
example's new modes on main, 8 identities a build, 7 rounds, every run
started under a 1-minute load of 4): an order by an int, a float, a time
or a text, a float field's scan, an expression's comparison, a group by a
float or an int and 1 000 lookups of `[float]` pairs in a `@hash`, each
inside 2 SE of 0.00%; a group by a `[float]` pair +0.05%, the
whole-float test of its two floats; a time field's scan by a text
parameter -73.7%, a group by a json number of which a third are whole
floats -15.3%, a group fewer for each. The comparison and the order are
two copies of one body (`cmp_kinds::<READ>`): one copy taking a flag, asked
only where a time meets a text, kept the flag in a register through the
recursion and passed it at every call, and every order took 2.2% more,
a float field's scan 0.8%; a `cmp_read` of the reading arms alone, the
rest sent on to `cmp_value` and `query::compare` sending it those kinds
alone, was 682 bytes of the browser module smaller and took the float
field's scan 1.9% more, the kinds asked before every comparison. The time
and text arms stay in the order's copy, returning the kinds' order: left
to its last arm, the dispatch laid out anew took an order by an int 0.5%
more. The browser module grew 1 676 bytes against main, 379 gzip and 382
brotli at `-q 11`, the second copy 1.1 KB of them; the test build without
the indexes 1 676, 428 and 367. *What a file written before meets*: no record
changes; a `@unique` json field or index over several fields holding
`[3]` beside `[3.0]` holds one value twice now, every `set` of either row
refused until one changes; a sketch `hll_accumulate` stored before hashed
a whole float, a time and UTF-8 bytes by their own kinds, so combined with
one made after an approximate count may count such a value twice.

**A value read back through JSON is the value it was.** `json::num_into`
writes a whole float short of 2^63 either side as every digit of the int it
is, which reads back as that int -- equal to the float -- and JavaScript as
the same double; it wrote the shortest digits from 1e15 up, and 2^60 went
out as `1152921504606847000`, read back as that int: `get` printed digits a
statement or a parameter could not find the row by, and the router, which
reads its tenants' rows back from their JSON and checks their order with
`cmp_value` (`fanout::value_of`), named a tenant holding the float 2^60 and
the int 2^60 + 1 out of order. From 2^63 on the shortest digits are past an
`i64`, so a reader takes them back as the float itself
(`a_whole_float_reads_back_as_itself`). The shell prints such a float so
too. The clients follow: JavaScript's `JSON.stringify` and Go's
`encoding/json` write a whole number from 2^53 on as its shortest digits.
What a server is sent goes through `web/builder.js`'s `jsonOf`
(`FennecHttp`'s bodies, the sync layer's batch lines) and Go's `exactly`,
which write every digit of it instead. `JSON.stringify` cannot write a
number's text from a replacer, so `jsonOf` marks such a number
(`\u0000fennec-int:` and its digits, as a text) and replaces the mark, only
where the value holds one: a request's parameters, every `FennecHttp`
body's, are noted as they are normalized (`bodyOf`, through `counted`, its
own copy of `normalize`'s walk), and a sync layer's line is told by the
replica (below); a line no one told is walked, after a first
`JSON.stringify` has refused a cycle the walk would follow. A text or
a key that already starts with the mark -- written by no one but on purpose
-- leaves the text as `JSON.stringify` writes it, the number with its
shortest digits. The module's parameters go by `JSON.stringify` as they always did: a parameter
there is a JavaScript value, and no JavaScript value is an int no double
holds, so `fennec-wasm` reads such an int as the double it rounds to, the
int that double is (`as_double`), and only for a text whose reading met an
int past 2^53 (`json::wide`). Measured in Node over the module, a `run`
putting 1 000 documents took a look at the page's values first 2.3% longer
(a walk of them), a look for 16 digits in a row in its text 30% longer
(every long fraction, `i / 3`, a match, and the text a quarter of
`JSON.stringify`'s time to scan where none was), and `as_double` over
every parameter 1.5% longer. Counted by the reader, against main
(whole-process instructions, `/usr/bin/time -l`, seven alternating runs,
the 1-minute load under 3): that `run` 40.42M -> 40.44M instructions a put
(+0.06%), its cycles +0.3% (paired -0.4% to +1.2%, as much as without the
reader's count) and its time -1.0% (inside its runs' 2%), the builder's
insert of the documents 72.92M -> 72.95M (+0.03%), a small `get` 780 482
-> 780 548. A note kept by `normalize` itself had cost that insert 0.2%, so
the builder's own parameters are not noted; a request's body of 1 000
documents takes 1% longer to make (`normalizeAll` then, a `WeakMap` telling
`jsonOf` what it had found), where a walk of it after had taken 8.7%. The
client ships as source, so a comment is bytes every page loads: these
reasons are here, and `web/builder.js` keeps a line or three a function.
`bodyOf` hands `jsonOf` its note as an argument instead of the `WeakMap`.
Counted so, a call less a run doing nothing (seven alternating runs, the
load under 3, one run over it discarded), against main: that body 13.68M
-> 13.60M instructions (-0.6%, inside its runs' spread), a sync line of the
same documents 2.21M -> 3.32M (+50%: the walk), the module's `run`, insert
and `get` within 0.4%. A note kept by `normalize` itself, measured again,
cost the insert 0.2% and the body 1.9%; `holdsWide` by `some` cost a line
12% more and by `Object.values` 87%. The client grew 2 633 bytes, 903
gzip, 798 brotli (`web/fennec.js` and its modules, as served), and
`@fennecdb/web/client` in an app's bundle (esbuild, minified) 902, 297 and
265; with these reasons in its comments it had grown 5 074, 1 694 and
1 408, and 1 074, 359 and 339. `as_double` is 159 bytes of the module, which with
it grew 649 bytes in all, 336 gzip, 305 brotli; it leaves an int an int --
changing the kind cost 126 bytes of drop glue -- as no text
`JSON.stringify` writes is an int rounding to 2^63. Natively, by `make
instr-compare` (eight identities a build, seven runs each, the load under
4), `query_json`'s `get` of 1 000 rows of four float columns, half the rows
whole and half with a fraction (`examples/json_numbers.rs`): whole floats
in [1e15, 1e16) 3.820M -> 3.488M instructions (-8.7%), in [2^53, 9e18)
4.046M -> 3.592M (-11.2%), under a million -3.3%, none whole -0.5%, int
columns -14.7%. `int_into` writes its digits and sign with one `push_str`,
as `num::f64_into` does; pushed a `char` at a time, as it had been, the
first two were +2.6% and +1.0% against main. A plain `/query` put
(`replays`): +75 and +22 instructions (22 017 -> 22 092, 22 060 -> 22 081)
in two sets, the second inside two standard errors, and one traced call of
`handle` 4 instructions more of its own code (`Collection::index_scalar`
and `Value::coerce_as` 2 each), the rest the allocator's draw. Python,
.NET, Swift, Kotlin and Dart write such a double with a point or an
exponent, which the server reads as the float it is; a Go struct document goes through `encoding/json` whole,
so there such a number belongs in an `int64`, as the languages page says.
`tests/mixed_numbers.rs` (`a_number_read_back_through_json_finds_its_row`)
reads every kind of field's numbers back from the JSON a server answers and
finds each row by them, the router's `a_json_column_of_large_numbers_merges_in_their_true_order`
merges two tenants' engine-written rows, and `web/fennec.test.js`,
`web/fennec.sync.test.js` and Go's `TestAWholeFloat64From2To53FindsItsRows`
find 2^60's rows by the number each language holds.

**An integer a binding writes is every digit of it, or refused; one it
reads is the type that holds it, or none.** The engine reads a whole number
past an `i64` as the float nearest it (`json.rs`), so a binding sends an
integer past 64 bits nowhere. Kotlin's `Json.write` sent any `Number` but a
`Long`, an `Int`, a `Short`, a `Byte`, a `Float` and a `Double` through
`toDouble()`: a `BigInteger` or a `BigDecimal` of 2^60 + 1 went out as
`1.15292150460684698E18`, another number, which an `int` field kept as
2^60 and a lookup by 2^60 + 1 did not find. It sends a `BigInteger`, a
whole `BigDecimal`, an `AtomicLong` and a `LongAdder` as their digits now,
and refuses one past a `Long` (`FennecException`, `BUILDER`) before
anything is sent; a `BigDecimal` with a fraction goes as the `Double`
nearest it, which is what the server reads its digits as, so that much is
as it was. A `Number` of any other kind -- Guava's `UnsignedLong`, ICU's or
Scala's decimals, a Clojure ratio, a caller's own -- goes by its own text
from 1e15 on, where `number` stops writing a whole double as the integer
it is (`Json.other`): digits are an integer, sent as every digit or
refused, and any other text -- a point, an exponent, a ratio -- goes as
the `Double` nearest it, as before. `toLong()` cannot tell the two apart:
a `DoubleAdder` of 1e19 saturates it, and one of 2^60 would have gone as
an int. Through `toDouble()` an `UnsignedLong` of 2^64 - 1 had gone as
`1.8446744073709552E19`, which a `json` field kept as a float, and an
integer past a double's range as `null`. A builder's refusal that names a
value names one `Json.write` refuses by its text (`Builder.shown`), so it
says what was wrong with the call rather than with the number. A whole `BigDecimal` is held to a `Long` by its digits
(`precision - scale`) before any is made: `1E+999999999` is whole, and
`toBigInteger()` of it would make a billion. Swift's encoder made an
`Int64` of a `UInt64` or a `UInt` with `Int64(_:)`, which traps past
`Int64.max`, so an `Encodable` value holding a hash crashed the app; it
throws `EncodingError.invalidValue` naming the key now, as `JSONEncoder`
throws for a value it cannot write. An unsigned 2^63 is refused too,
although a float holds it exactly: an `int` field refuses that float, and
a `json` one would keep a float where the caller wrote an int. Read back, Kotlin's `Row.long()`
took a whole `Double` with `toLong()`, which saturates -- 1e19, which the
engine writes with every digit and the reader takes as a `Double`, came back
`Long.MAX_VALUE` -- and `int()` took `long()` with `toInt()`, which wraps: a
time of 3 000 000 000 seconds, past 2038, read -1 294 967 296. Each answers
`null` past its type now, as Swift's `Value.int` (`Int(exactly:)`) did;
`double()` and `Value.double` stay any number as the `Double` nearest it.
`NumbersTest.kt` and `NumbersTests.swift` hold each bound, and find 2^60 +
1's row by the `BigInteger` or the `UInt64` it was written from. The new
kinds are tested inside `Number`'s branch of `Json.write`, so a `Long`, a
`Double`, a text, a list and a map take the type tests they took before
(`javap` lists `BigInteger`, `BigDecimal`, `AtomicLong`, `AtomicInteger`,
`LongAdder` and `LongAccumulator` between `Number` and `[F` alone, and
`Json.write` of a request's usual parameters timed 557 ns against 562 in
four alternated pairs, a JVM to a CPU); the getters add a comparison. The
Kotlin jar grew 1 599 bytes (336 250 -> 337 849), the Swift module's
release objects 2 128 (`Encoder.swift.o`, 171 760 -> 173 888).

**A BigInt is every digit of its int, in JavaScript too.** `JSON.stringify`
throws at one, `Do not know how to serialize a BigInt`, so no query took it,
over HTTP or in the page, and an app whose ids pass 2^53 had no way to name
one. A BigInt a number holds is that number, made one where a value is
normalized (`sent`), so all that reads a parameter after goes on as it was;
one from 2^53 on stays a BigInt, whose digits `jsonOf` writes, and one past
an `i64` is refused naming its field, in Kotlin's words. An app that gave
the type a `toJSON`, as MDN's page shows for a text, has said how its
BigInts are written, and is heard as any value's `toJSON` is (`unsent`):
its rows hold what that wrote, in a text or a json field, and are found by
it. Read past it, as the first form of this did, a filter sent the digits to
those rows and found none, and a write beside them made a second row. An
`int` field refuses the text in words. A `run` in the page pays for none:
its `JSON.stringify` is the one it made, tried, and only where that throws
is the text written again, every wide number as its digits, a space ahead of it: the
module, whose `as_double` would have read 2^53 + 1 as 2^53, looks through no
text that begins with one (`fennec-wasm`'s `run`; 17 bytes). A flag beside
the parameters would have been an argument more of an export whose length
says which module it is, and a mark inside them a value of the page's. A
replica finds its rows by the ids and keys the module and the server answer,
which `JSON.parse` reads as numbers, so a write's `id` and its shape's key
are made numbers first (`numbered`), and one no number holds is refused
before anything is applied: left a BigInt, the row stood in the replica when
the undo's `JSON.stringify` threw. What an answer holds is JavaScript's
number still, an int past 2^53 rounded, though the replica it is read from
holds every digit ([js-client.md](js-client.md#every-digit)): a row is asked
for by the BigInt, not by the number a row showed. Counted (a call less a run doing
nothing, `node --predictable`, the median of seven): a request's body of 100
documents of nine fields -0.9%, a small one -1.9%, `sent` asking for a text
before what JSON lacks, the builder's insert of the documents +0.3%, inside
its runs' spread, a `put` of them in the page -1.6% and a `get` by id +0.03%.
`web/fennec.client.test.js`, `web/fennec.test.js` and
`web/fennec.sync.test.js` hold it, each with such a `toJSON` and without.

**A sync line is told by the replica's run of its write.** `FennecSync`
runs a page's write on its replica before it queues the lines, and the
module's reader counts every int past 2^53 it reads (`json::wide`, which
`as_double` already reads): `write` reads the count (`fennec_wide`) before
and after `#apply`, and a write whose path marks it `ran` -- an insert or
an upsert the replica made under its ids, an update, a delete -- hands
`jsonOf` whether it moved, so its lines are never walked. Every value such
a line sends was read by that run: the replica's documents are the line's
with ids put in (temporary ones from 2^52, below the count's 2^53, or ids
the replica holds), an update's or a delete's statement is the line, and
the second line naming rows by their key sends the same patch and the
keys as text. A list of numbers the page's run sent apart as `f32`s
(`vectorsApart`) is not read as JSON, but the server reads it as `f32`s
too unless the statement needs it exact (`exactly`), and there the module
asks for it as JSON first (`res.exact`) and reads it: the count moves
where the server would read the digits. A false move -- an id the replica
holds past 2^53 -- costs the slow path, no more. An insert into a shape
with no key whose documents name no id, and an upsert with neither, are
sent unrun and walked; a module from before the export tells nothing and
every line is walked. When told one is there, `jsonOf` skips its first
`JSON.stringify` and writes the marked text alone. Counted as the table
above (a call less a run doing nothing, whole-process instructions, seven
alternating runs, the 1-minute load under 2.5), a line putting 1 000
documents of two texts, two floats with fractions and a small int: main
1 143 556, walked 1 351 164 (+18.2%), told 1 144 686 (+0.1%, inside the
runs' spread of 0.6% to 1.1%; the two reads of the count included). Every document
holding an int past 2^53: walked 11.01M, told 9.60M (-12.8%; main's
1.44M wrote the wrong digits). `bodyOf` with them 18.42M -> 16.52M
(-10.3%), without them +0.03%; the module's `run`, insert and small `get`
within 0.2%. The narrower look at the text, a whole number of 16 digits
or more neither after a `.` or a digit nor before a `.`, `e` or a digit
(`/(?<![.\d])\d{16,}(?![.\deE])/`), matches no fraction, but scanning the
117 KB line cost 4.17M against `JSON.stringify`'s 1.14M (+265%), its scan
looking at every character. The export is 23 bytes of the
module, 19 gzip, 44 brotli; the client 452 bytes, 139 gzip, 101 brotli.

### Between kinds

**A typed field is compared with its own kind alone**
(`Database::kinds_held`, `engine/kinds.rs`). A comparison that the types of
its sides decide, alike for every row, is refused (400) before a row is read,
over no row as over a million: ``` `a` is int, and $1 is text: `<` between
them holds for every row or for none ```. Until 1.0 it was answered, by the
order between kinds, every number below every text and none equal to one.
`del docs where a < $1` handed `"5"`, as a form or a URL sends a number,
deleted every row of an int `a`, and so did `a != $1`; `get people where id =
$1` handed it scanned them all and was `[]`; `at < 'yesterday'` was each row
holding a time, and a dashboard's panel drew every row or none. A policy's
own comparison had been closed against it already, `level <=
$jwt.clearance` given a text having read every row
([access.md](access.md)); REST's `?a=lt.abc` and a named statement's typed
argument refused the same value.

What is asked is an order and `between`'s two, `=`, `!=`, `in` and what it
lists, `has`, `~`, `like` and `ilike`, by the kinds a side may be of, a set of
them (`Asked::kinds`): a declared field's, `id`'s, the one column's that an `in
(get ...)` answers, a column's that a `having` names, `new.f`'s in
an upsert's pairs, a function's (`ANSWERS`)
-- one kind whatever it is given, `len`, `distance`, the counts, `now()`, or
its arguments', `coalesce`, `max`, `lower`, `bucket`, a `case`'s values -- and
a sum's, a difference's, a product's or a quotient's of such sides as
`query::arith` works it out: `a * 2` a number, `at + 1000` a time, `t + 'x'` a
text. A value written or handed over beside it must be of one of them
(`Asked::held`), and another such side share one (`meet`), by the kinds the
engine compares by what they hold (`NEXT`, `Value::cmp_read`'s own, which
`tests/kinds.rs` holds to it column by column): the numbers and a time, a text
and bytes, bytes and a list of theirs; a text beside a time must name one. A
list, a vector and a sparse vector are three kinds, and a list is asked its
items' too, a vector and a point how long they are (`Asked::list`): `xs =
['5']` over `[int]` and `v = [1]` over `vector<2>` are no row's. Json is json at
every depth: what a json field, a path, or anything one of them may be holds is
of any kind however deep it nests, under every operator, and the fuzz target
`fennecql` holds each value it reads beside one to no refusal. The items of a
json list's items were asked as a list of numbers' at first, and `j = $1` handed
the row's own `[["x", 1], [true]]` was refused.

A list is the `or` of its values, under `in` and where `has` looks into one
handed over: `n in (5, '5')` finds the row of 5, and one no value of which may be
met is refused by its first. Under `not in`, a `not` or a comparison of it, each
is asked: one of another kind keeps no row out, which is not what was written.

Which is refused hangs on where it stands (`At`):

- by itself, or in an `and`, each its types decide is;
- beside another in an `or`, one that finds nothing is let by and the other
  side goes on: `n = $1 or t = $1` is one box searching two columns, `n in $1
  or t in $1` a list of both. Where no side finds anything the `or` is
  refused, by its first. What holds for every row, `n != '5' or t = 'x'`, is
  refused there too, for it lets each by, and so is a `like` over what is no
  text, an error that stops the run at its first row whatever stands beside;
- under a `not`, or compared itself, `(n = $1) = false` and `(n = $1) is
  null`, what finds nothing is what takes every row: refused, an `or` there
  too;
- what a function is handed, a sum's sides and a `case`'s conditions and
  values stand by themselves: `case when n = $1 then .. else ..` would answer
  each row by its `else`.

**What is left of it once the statement's own values are worked out** is what is
asked (`Asked::side`, `Came`): a filter a caller may leave out is written `$1 = ''
or at >= $1`, and asked whole it was refused its own default, `''` naming no
time. A side of an `or` or an `and`, or a `case`'s condition, made of literals,
parameters and functions of them alone (`own`) is one answer over every row. So
each condition says what it comes to -- every row, none, what each row says, or
nothing by its types -- and an `or`, an `and` and a `not` join what their sides
say by one rule (`Asked::both`). What a side that decides leaves unread is taken
back (`Asked::forget`), whichever of the two is written first; a side that does
not leaves the other where the whole stands, so `$1 = '' or n = $1` handed `'x'`
is refused as `n = 'x'` is. An error at a row that comes to it, a `like` over a
number or a function nobody knows, is taken back only behind what decides, as it
is met at the run. `tests/kinds.rs` draws conditions of both sorts of sides and
holds each to the same one with its own sides taken out by hand. A statement that
holds no such side works nothing out: a side is told by its first field, and the
rest by a walk (`Expr::same_every_row`). *Rejected*: the own side worked out where
it stands beside the other alone, the first cut, which refused `n != $1 or ($1 =
'' or at >= $1)`.

**What answers one of several values is asked by each of them** (`Asked::arms`):
a `coalesce`, a `case`, a `greatest`, a `least`, however deep in one another, and
a function that answers what one of those does, `lower(coalesce(..))`. Their
kinds were one set, which a value of any of them met, while a row holds one of
them alone: `coalesce(a, '0') != '5'` over an int `a` took three rows of three
where SQL takes two, and `coalesce(paid, 'false')`, a condition by itself, held
for the row of a null, whose text is not empty. An expression whose arms say two
kinds is marked so (`ARMS`, a bit beside its kinds), and what meets the mark asks
them one by one, out of line; a comparison of any other pays the test of a bit.

- Beside anything, and as a condition by itself, an arm of the statement's own --
  a constant, a parameter, what is made of them -- that another arm can never
  equal is refused, both named and what to write in its place (`Asked::apart`,
  `Asked::mixed`): in an `or` too, since a value beside it meets one arm in one
  row and the other's row not at all. Two fields' arms stay, `coalesce(n, t) <
  5`, as each row's own, and a json arm, of any kind, refuses nothing; nor does it
  hide what stands beside it from a call around the two (`HIDES`), as `coalesce(
  coalesce(j.zz, n), '0')` did, let by where the same in one call was refused. What
  is shown and not compared stays as well, `select coalesce(n, 'none')`.
- A text beside a time is the time it names, and `coalesce(at, '1970-01-01') <
  '1980-01-01'` answers as SQL does. It is compared as it is written though, by a
  run that meets a text there, and a number of milliseconds as a number, below
  every text. Where the operator beside it answers that otherwise than the time it
  says, it is refused (`Asked::misread`): `!= '1970-01-01T00:00:00Z'` took the row
  never seen, one moment in two spellings, and `< $1` handed milliseconds left it
  out. By the operator and no further: whichever way the epoch is read nothing is
  after itself, so `coalesce(at, 0) > $1` handed it, a sync's first cursor, is an
  answer, and `>= $1` is none. Asked whether the two order the same, as at first,
  every sync written so was refused its first call. What is written in its place is
  `timestamp('1970-01-01')`, a time wherever it stands.
- A row's own number beside its time is one kind with it, but beside a text:
  `coalesce(at, ms) > '2026-01-01'` never found the row whose number is later, and
  `del .. where coalesce(at, ms) < '2026-01-01'` took it. Refused there, telling
  `timestamp(ms)`; beside a number, a time or `now()` each answers by what it holds.
- The rows of a source hold a time or a text that names none, as `fennec import
  --where "created != ''"` leaves out (`Asked::unread`), and what stands for a null
  may be such a text: `coalesce(created, '') != ''` leaves out both. An order between
  two texts goes by their letters, and is refused.
- A key of `order`, what `max` and `min` rank and what `first` and `last` go by
  put the rows of one kind before the rows of another, whatever either holds
  (`Value::cmp_value`, where a text is no time): `order coalesce(seen,
  '1970-01-01') desc limit 1` was the row never seen, `max(coalesce(seen,
  '1970-01-01'))` was `'1970-01-01'`, and `delete .. where id in (select id ..
  order by coalesce(seen, '1970-01-01') limit 1)` deleted another row than the
  oldest. Refused, two fields' arms too (`Asked::ranked`). `coalesce(at, 0)` is of
  one, a time being a number there, and `coalesce(at, meta.at)` of any, as the
  reference tells. Where the key is a column with the field's own name, the refusal
  says to name it otherwise and order by the field as well, for what the list shows
  is kept so. A list of numbers written beside an `[int]` or a point is a vector
  whatever is written in it, so it is told to be left out.
- A group's key, and what a `distinct` counts, tell a time from the text naming it:
  `select coalesce(at, '2026-01-05T10:00:00Z') as at, count(*) .. group by 1` had
  two rows whose keys are written alike, the one moment. Refused, telling
  `timestamp(..)`, for the answer could not change in a 1.x. A text that names no
  time is a label and a group of its own, `coalesce(at, 'never')`, and so is
  `coalesce(done, 'false')`: two things shown as two.
- `greatest` and `least` compare what they are handed, so there each two arms are
  asked, wherever the call stands (`Asked::chosen`): `set c {qty: least(qty + 5,
  $1)}` handed `"10"`, as a form sends it, wrote 14 and 17, a cap never applied.
  Of a statement's own values too, where a row's value is worked out with them;
  an `insert`'s are not walked (below).

**A name among them is what the run reads by it** (`Over::column`). In an `order`'s
expression, over rows, it is the rows' field, whatever a list calls something, and
a name alone was read for what its column is worked out of before the walk
(`Select::order_by_items`). In a `having` a name by itself is a group's key where
that is a field, then the list's column, and within an aggregate, and in a key
written out again (`query::Again`), the rows' field (`Over::within`). Read as the
field's and the column's both, as at first, `select id,
coalesce(n, '0') as n .. order by coalesce(n, 0)` was refused for a `'0'` its key
does not hold, and so was what the refusal said to write; and asked as the field's
alone where that stood first, `coalesce(sum(n), '0') as n .. having n >= 100`
answered the group of no `n`, refused under any other name. `tests/kinds.rs` draws
statements whose column has a field's name and holds each to the same one under
another: the same verdict, the same rows, and each refusal's words written and
asked again.

The arms are those the run may come to: a `coalesce` ends at a value handed over
that is no null, and a `case` whose condition is made of the statement's own
values is the one it chooses. In a definition both are asked at the call. A
`greatest` within a `greatest` is worked out for each it stands in, and a `case`
of a thousand texts is compared with each value of a list, both by the square of
the text: 45 KB of the second took 0.15 s under the database's lock, and a
megabyte would have taken a minute. So past `MAX_WORK` values together a
statement is refused (`Asked::spent`; `site/content/docs/limits.html`).

*Rejected*: the arms' kinds asked of a comparison alone, both sides known to be
met by some row -- `coalesce(a, '0') != 5` would then be an answer, and a wrong
one for the row the `'0'` stands for. Letting a text's time be read in the order
as in a comparison: no order ([sorted](#sorted)). Refusing a text beside a time
everywhere: `coalesce(at, '1970-01-01') < $1` is what a program written for SQL
asks, and is answered as SQL answers it.

**A key SQL pairs is of two fields that fold alike** (`Asked::paired`). `=`
between a `nocase` field and a plain text goes by the fold of the one looked in: a
`lookup`'s child, and what stands before an `in (get ...)`. FennecQL's own two say
which that is, on the pages of both. A SQL join says it nowhere, and is read as
the one or the other: `select o.id, u.name from o left join u on u.email =
o.email` found a user for three orders of three, and the same join `where u.id is
null`, or a `not exists`, said two had none. So the list a join or an `exists` is
read as is told from one that was written (`Select::pairs`; the digest passes over
it, a stored definition's being the list's), as a flat `lookup` is by its
`Flat`, and a key of two folds is refused: one `nocase` and one not, and one of
Turkish's fold beside one of Unicode's. A collation alone folds nothing under
`=`, whichever side it is on, and stays. So does a json path, which declares no
fold and has nothing to declare: a join answered flat takes none as its key, and
an `exists` beside a `nocase` field goes by the one looked in.

**What any row refuses is refused over none**, by the same walk and kept with it:
a name a `where` compares that no field has (`Asked::unheld`, 404), a function
nobody knows, and `expired()` where no field is `@ttl` (`Asked::called`, 400), in
the words the first row of a full collection gives. A test over an empty
database passed and the first row broke it, where a `set`'s values, a select
list, a group and an order were held to their names already. A name is asked where
its kind is looked for, at no cost to one that is there. So `where nope is null`,
`where nope` and `len(nope) = 1`, which are compared with nothing, answer over no
rows still: asked, `where deleted_at is null` would be a statement that is
walked, which today it is not. How many arguments a function takes and of what
kinds is the run's to say too, and `like` over a json field each row's, for one
may hold a text. A SQL join's names are held to its tables' fields before a row
is read by a check of their own (`Database::join_names`), whose words show how to
write one and tell a token no other table's: the walk leaves them to it, and a
definition asks it too.

What stays: a `null` on either side; a json field and a path into one, which
hold any kind and need an order between them; what is one of two fields,
`coalesce(n, t)`, or of any kind, a function an embedder registered; a text field
beside a time, read row by row; two list columns, equal where both are empty; a
statement's own two values; and an `in (get ...)` whose one column is a path, a
json field or of a collection that is not there. Any other is an `in` of such
values, and `not id in (get b select name)`, an int among texts, took every row;
so is a JOIN that names no column of the other table, and an `exists`. Its column
is found by what it is, not by the name it answers under (`Asked::column`): a
field given another name, a group's key, an aggregate, what is worked out of any.
Asked only where the list was one field by its own name, `delete from p where id
not in (select pid from r group by pid)` over a text `pid` took every row of `p`,
and `(select pid as p from r)` and `(select max(pid) from r)` with it.

`=`, `!=` and `in` stayed out at first, "a value of another kind equal to none,
an answer", since `a = $1 or b = $1` is written so. Programs written since met
the price: `id = $1` with a URL's `"5"` was `[]`, no word of why and a full
scan; `done = 1` over a bool and `tags = 'a'` over a list were too; and `a !=
$1` took every row, the thing `<` is refused for. The `or` is where an answer
of none is meant, so it is let by there and nowhere else, a list being one. A 1.x
lifts a refusal and makes none of a statement that some row answers
([compatibility.md](compatibility.md)), so what could go either way is refused: a
vector's length, and `in (get ...)` of two kinds.

A refusal says what is so of every row: an `=` between two kinds, `!=` and an
order between two that are one each, "holds for every row or for none". An order
between two lists, or beside what may be of several kinds, may hold for one row
and not for another -- an empty list is before any -- and is said to go by their
kinds (`Asked::by_rows`). `$1 has n` handed a list of numbers, read as a vector,
says to write `n in $1`.

Arithmetic and `coalesce` stayed at first, as of a kind not known: `a * 2 <
$1` handed `"5"` was every row, as `a < $1` had been, and `a < coalesce($1,
5)` hid the parameter from a check that looked for one beside the field. Two
columns, `n < t`, stayed as what no form or URL hands over; they are every
row or none as well, are asked by the same line, and a 1.x can lift the
refusal, never make it. The kinds of a list's columns are worked out
once a level, not at each name of one: a `having` of many comparisons naming
one long column would have walked it as often.

It is asked once a statement, over its trees, by each way one comes in --
`/query`, a line of `/batch`, a Durable Object's of either, REST, a
stream's shape, MCP's tools, the shell, the module, the native library, a
declared schema's migrations, `fennec import --where` (`kinds_held_over`,
with the plan, so `--dry-run` says it) -- under the lock it then runs
under, and never by `Database::execute` or `query` themselves. A token's rules are joined to a
statement as literals that hold a claim to its kind by this very order
(`access::kind_held`), so what is asked is the statement as its writer sent
it (`Sent`, fennec-http's), and asked once the rules let it through: before
them, a refusal would tell a token the type of a field they withhold. The
scan and every index go on answering alike between kinds, which
`tests/kinds.rs` holds through those entries, below the check. A new way in
owes its line. An importer's source holds a time as a text until it is read,
and one that names none, an empty one, is a row `created != ''` leaves out: its
rows are asked (`Asked::source`) with a text let by beside a time, save under
an order.

**What was let through is kept** (`engine/settled.rs`), since nearly every
statement holds an `=` where few held a `<`. A server keeps a text's statement,
and beside it now a number no other text has (`Compares`, none for one that
compares nothing, as a `put` does not). A verdict is by that number, by one the
database draws for the types it declares and lets go of before they change
(`Names::typed`), and by the kinds of the values handed, four bits each: three
words, looked up in a table of 1 024 places (32 KB) that a thread writes by a
turn, and read with no lock. What hangs on more than those is asked each time
-- a text beside a time, a list of several kinds, any beside a vector, what was
let by beside a side worked out of the statement's own values, and `expired()`,
an index being none of the types that number is of -- and so
is what was refused. `Collection::set_schema` takes the token that the number
was let go of (`Retyped`), so no change of a type compiles without it; a build
with its assertions on asks again whatever it finds kept, and the fuzz target
`fennecql` holds the two to one answer over several lists of values. The module,
the native library and the shell read their text at each run, and walk it: there
a field beside a value of its own kind is let by at once (`Asked::plain`), for
less than half of what the rest take.

Over REST a filter by a field, `?n=lt.5`, is read by the field's type, which
refuses another there, and only what a request says in FennecQL is asked: its
`where=`, `select=`, `group=` and `facet=`, a `lookup` level's among them
(`api::holds_text`), and of those one that is more than names (`api::compares`).

Counted single-stepped on an M1 (`tools/instr/trace.py`), the thirtieth
request, fennecdb's own code, from before an `=` was asked. Over `/query`, by
what was kept: `get t where id = $1` 11 441 -> 11 525 instructions, a scoped
token's `set` by id 23 207 -> 23 320. Walked, through the native library's
`run`: the same `get` 11 981 -> 12 106, one of two comparisons 20 464 ->
20 953, `get .. where n < $1 order n limit 10`, walked before too, 26 015 ->
25 897; and a REST `where=`, read anew each time, 18 570 -> 19 057. What hangs on
a value is walked over `/query` too, and a filter left out works its own side out
once more than its rows do: some 800 of the 46 190 of `get t where $1 = '' or at
>= $1 limit 10` through the library. A filter by a field, `?id=eq.7`, and a `put`
are asked nothing. The first walk, of orders alone, was some 460 of a `/query`'s
19 685, and a text with no `<`, no `>` and no `between` was asked nothing, a scan
of its bytes that went with what is kept. In the browser module the check is
7.8 KB of code where it was 5.6, and this added 2.6 KB to the module: 6.7 as it was
first written, each refusal then carried up through every call of the walk and
its sides worked out a second time to say it. Written with an `==` between two
expressions, to tell `-a` from `a * b`, it was 4 KB more.

Weighed for the cost and not taken: asking after a run that found nothing, as one
that matched a row could not have been refused. An `or`, a mixed `in`, a
`lookup`'s level, a facet, an aggregate and a `case` each match or not on their
own, and the refusal would come after the scan of every row that it saves.
And the pairs of a field and a value kept beside the text, asked at each call:
their kinds change with the schema, so the same number is owed, and one key is
less to read than the pairs.

A definition is asked as it is made (`definition_kinds`), by the type of
each parameter, claim and place of a row it reads (`Declared`): its body,
what an `insert` of it writes among it, a binding's condition, a hook's and a
`check`. There such a place beside a literal is asked as a field is
(`Asked::declared`) -- `case when new.a = 'x'` writes one value for every
row, and `check $n != '100'` lets every call through -- where a statement's
own two values are one answer whatever row is read, and are asked nothing. But
for those it is
refused only where each call of it is, whatever it is handed: what stands beside
a side made of a call's values is defined, `$from = '' or at >= $from` and `$n =
'' or n != $n` alike, and asked at the call, as is what hangs on the values of a
list, its length beside a vector and its numbers beside bytes. A list's declared
item kind is known, and `xs = $v` of an `[int]` and a `[text]` is refused as
defined (`Asked::takes`); the shapes of the two alone were asked at first, and
each call was refused. `tests/kinds.rs` draws definitions, stores each as it is
and calls it: none refused has a call that answers. A binding's body is asked
whole (`Asked::once`), since the writes it is bound to ask it nothing more. It
is asked again at each call, scheduled run and webhook event
(`callee_kinds`), its body with the values handed and its `check` by the
types it declares and those: a text argument names a time or none by what it
holds, and a json one is of any kind, as a path into a json field is, its value
asked where a body compares it. A hook's condition is asked before it is asked
of the event, since one that holds for none passes every event over with a 200.

A `check` and a hook's condition read no row, and are asked at a run where they
come to a comparison (`Asked::holds`), what stands before it in an `or`, an
`and` or a `case` deciding first, as it does when they are worked out. `$s text =
''` with `check $s = '' or $s > now()` was refused its own default, a text that
names no time, at the call that left the argument out; the `check $s > now()`
handed `forever` is refused as it was. A definition and an open ask them by the
types, each term of the condition's `and` by itself, for a call that passes holds
them all: `check $n > 0 and $n < '100'` is no call's. *Rejected*: the defaults
asked as a definition is made, which refuses the condition above to its author.

What no run changes is known once, as the text is read (`Asks`). A condition
beside the body reads no collection, so its types answer for every run, but
where they refuse it or a text stands beside a time; a body reads fields, which
a collection made again under it gives another type: it is asked by its types
once and that kept (`Database::body_settled`), or, where a text stands beside a
time or a json argument beside anything, by its values at each call. Walked at
every call, `check $n >= 0 and $id > 0` was
543 instructions; with this its call takes 30 698 where it took 30 619 before a
`check` was asked, a call that compares nothing by order 25 455 where it took
25 579, and an event 21 more of the engine's own (callgrind, in process). A
`check` that puts a text argument beside a time is asked at every call, which
reads the text as a time once more: `$s > now()` takes its call to 31 392 from
29 926, and `$s = '' or $s > now()` to 33 255 from 30 768.

So a definition stored before opens as it was, and its call, its run or its
event is refused in the words its definition now is, nothing of it run and no
event's key kept -- a purge that took every row had better say so than go on.
They name the statement's literals and fields, so a scoped caller is told that
it could not run (`told_call`: the `check`'s is asked past `callee`, whose
refusals are told whole) and an event's sender that the log says why
(`hooks::told`); the log says why of both (`audit::not_run`). Until the candidate's sentences were run one by one an
event's body was asked nothing -- `{"s":"5"}` to a `del t where n < $s` took
every row, where `call` refused it -- and a `check` was asked only as it was
defined.

One bound to writes, stored before, runs as it did, nothing being asked a
row; defined again, it is refused. So the server says each stored statement
it would now refuse as it opens the file, and a node as it opens the tenant
(`Database::miskinded`, `calls::log_miskinded`), by its name and its
refusal: a `del kids where n < new.w`, or `n != new.w`, went on taking every
row at each write, and nothing told of it. Marking it broken was the other
way, and refuses every write that would wake it: an upgrade that stops an
app's writes over a definition that ran as its author last saw it.

Rejected: reading a text as the number it writes, as SQL types a literal
of no type by what it meets -- a value would then be a number in a comparison
and a text in a key, a group and a write, which refuses it; being refused,
it can still be given that meaning in any 1.x. Refusing in `Filter::bind`,
which every filter passes: it meets a rule's literals, and says so of a row
the first one read. Refusing the parameter alone, the first cut: `?where=at
< '2021'`, `--where "n < '5'"` and a scheduled `del ... where at < '2021'`
take no parameter, and a literal a stricter reader of times comes to refuse
would have gone from no row to every row.

## Composite indexes

**An index over several fields is its parts' bytes laid end to end**
(`composite.rs`, `Schema::composites`). `@sorted(owner, created desc)` among
a `create collection`'s fields or `create index on posts (owner, created
desc) @sorted`, `@unique(org, slug)` the same refusing a second holder of
every part, `drop index on posts (owner, created)` by its fields; 2 to 8
parts of bool, int, float, timestamp, text or json, a path among them. The
schema writes them one nameless place past its last behind type tag 16
(`TAG_COMPOSITES`), which a binary from before refuses. A part's value is
encoded so its bytes order as `cmp_value` orders the values -- an int's sign
bit flipped, a float's bits made to order with `-0.0` folded, a bool a tag,
text escaped (`00` as `00 FF`) and ended (`00 01`), a json number as its
`f64` below json text -- null a tag below every value, a descending part's
bytes inverted; a collated text is kept as written behind a tag naming the
collation, and an index holding one compares part by part (`cmp_keys`),
the rest as bytes. A float's `NaN` is its part's last key, every `NaN` one
(`float_key`, [above](#sorted)). A json bool, list, object or int no
`f64` holds exactly (2^53 + 1; one a float holds is keyed as that float,
which `cmp_value` finds it equal to) are apart: their codec bytes are their
part, a list's and an object's floats folded as a hash key folds them
(`codec::encode_key`; a unique index finds them by them), the rows are
listed, and while one is no walk answers and a
filter's run takes them as candidates to test. Entries are `(KeyBytes,
DocId)` in the ordered index's `Chunked`, a key of up to 22 bytes held in the
32-byte entry (an int and a time are 18), longer on the heap, two held ones
compared as a `u128` and a `u64` big-endian and then by length: each boxed,
a million keys counted 48 MB and a put cost 2.0 us; `memcmp` a comparison
was 13% of an insert. Natively the build sorts the keys once (1 015 -> 148
ms over a million); the browser module inserts them, a sort of these entries
being code of its own there. The planner (`composed`) fixes the parts the
`and` chain's equalities name, in order -- an `in` whose every element it
can say makes a span each, `MAX_SPANS` (256) at most together -- narrows the
part after them by its comparisons, and calls the plan exact when it took
every term and nothing is apart; any term it did not take is tested row by
row, so a literal it cannot say (`null`, `12.5` against an int) changes
nothing -- but one of another kind than a typed part's is true of every
value or of none (`SortedIndex::by_kind` over `CompositeIndex::part_type`,
natively, as `@sorted` takes it): true, it is taken where the part is fixed
or ranged, whose values are of its kind, and false leaves no span. Left to
be tested, the edge a scoped token's rule holds a claim to its kind by
(`level > true` beside `team = $jwt.team and level <= $jwt.c`) read every
row of the span a count was answered from: 285 us over 5 000 of 200 000
rows against the server token's 0.85, 1.3 with the verdict (three runs in
turns against the build before; `make policy-bench ARGS=ranges` has the
case). `filter_candidates` takes its spans by exact count, two searches
each, under a range's rule; `walk_composite` an `order` on the parts after
the fixed ones in their directions or every one reversed (an `in`'s part is
no fixed one for an order), the spans merged by the order's parts
(`CompositeIndex::walk`), ties gathered and put in id order, a walk testing
the filter only while its run is no longer than `indexed_size`'s smallest
set and giving up past an eighth of the collection; `count_composed` counts
an exact plan off the chunks. A read names it only by its first part
(`names_first`), so one it cannot help neither builds it nor, pinned, meets
it -- and `pin` declines a read naming a composite's first part. Over a
million posts and 10 000 owners `where owner = $1 order created desc limit
20` took 6.3 us p50 against 11.8 through `owner @hash` and 24.4
ms through `created @sorted`, a feed over ten owners 22 us against
100, built in 147 ms in 40 MB; a lone put 715 ns, 1 561
beside it (its first part puts a write anywhere in it), 851 beside
`created @sorted` and `owner @hash`; `@unique(org, slug)` 1 745 ns a put
against 1 285 for `@unique` on the two joined, a read by both 2.5 us
against 1.3 -- a hash index over several fields would answer that by a
microsecond sooner, not worth a third index's code (`make composite-bench`).
`create index` builds it beside the database (`begin_composite` copies the
keys under the read lock); a block puts one made or dropped back
(`Undo::Composed`, `Uncomposed`); a field renamed renames its parts, one
dropped takes it off, either way unbuilt for the first read
(`fit_composites`). A replica builds what the schema declares, a sync
replica a unique one as an ordered one (`schema_ddl`, `schemaDDL`, from
`/collections`' `indexes`). Without `sorted` a file declaring one opens, its
queries the scan's and a unique one asked by reading the rows
(`holds_tuple`). `tests/composite.rs` holds every filter, order and page --
`limit $1` too -- to a twin collection without it through writes, a block
put back, a reopen, an index made later and one beside the database, a
rename and a drop, NaN, nulls, `-0.0`, collations and json paths. The
browser module grew 43.6 KB, 14.1 KB brotli -- the index, its planner, its DDL
and its declared schema, no one function past 4 KB -- and the test build
without the indexes 12.8 KB, 3.9 KB brotli.

## Lazy indexes

**An open builds no hash, text, ordered or sparse index.** Each is a
`Derived` -- a `OnceLock` of the index or of the error its build met -- which
an open leaves empty and the first statement that reads it fills from the
documents, under the read lock too, a second reader waiting for the first
one's build (`Collection::hash`, `text`, `sorted_index`, `sparse_index`). A
write skips an unbuilt one, since its build reads the documents as they stand
then; a block undone after a read built one takes its writes back out as it
does from any other. An ordered index over a collated field is built at the
open still: in the browser a comparison meeting a script whose chunk it lacks
has the load refused and run again with the chunk, and one built by a read
would keep the order it had without it. `stats` and `memory_bytes` count
what is built -- counted by building, every metrics scrape would build them
all. With one `@hash` field, 100 000 x 128 opens in 21.9 ms against 31.0,
and the browser module loads 20 000 x 128 with a hash, an ordered and a text
index in 19.0 ms against 41.8; the first read of each pays its build. It
cost the module 0.7 KB brotli, most of it a builder and a cell a kind. Nor
does an open list a collection's ids where nothing is built from its
documents (`rebuild_indexes_with`): listed for every collection, they were
2.1 ms of a million rows' open.
A statement builds every unbuilt index it reads, one after another under one read hold, so on a cold tenant its writes wait for the sum of those builds; only `warm` builds each under a hold of its own, and a write waits out one index at most.

## warm

**A server warms what an open left for the first read** (`--warm`,
`fennec_http::warm`). The first `match` after a start built its `@text`
index inside the request: a shop's first search page took 2.68 s to its
largest paint against 1.40 warm. `Database::unbuilt_indexes` lists the
derived indexes nothing has built by field and kind (`DerivedKind`), a
text field keeping `@text` beside its `@unique` listed twice; `warm_index`
builds the one named as its first read would, and a thread of the server's
builds them one at a time, each under
the read lock on its own -- reads go on, one needing the index waits for
that build, a write waits out one index at most. So a bench times nothing
until its warm-up has read every index the writes keep up: `make
recon-bench`'s read all but the journal's `@hash` on its account, which no
statement there reads, and `--warm` built it -- 100 to 150 ms over a million
entries -- as the first round began, every transfer and every read behind
them waiting; a read of it waits for that build, or makes it. The thread starts once the
HTTP endpoint is up: `Server::new` takes the write lock for its watcher,
and a build's read lock held the listener back by its 141 ms. Over 100 000
products with a text, two hash and an ordered index the first answer came
16 ms after the start either way, the indexes were built 208 ms after it,
and the first `match` took 1.4 ms against 166; the process held 99 MB
against 88 for a cold one that had searched. On by default for a file (an
index is declared to be read; `--warm off`, or a list of collections and
`collection.field`s), off for a `--dir` node's tenants, which open per
request and close when idle (`Tenants::with_warm` when asked). The native
library has `fennec_warm` (and each binding a `warm`), embedded Rust
`Database::warm`.

## @geo

**A point is two `f64`s on Redis's sphere, and `@geo` is Morton keys in the
ordered index's chunks** (`geo.rs`). A `geo` field (type tag 15) holds
`[lon, lat]` in degrees as written, 16 bytes behind value tag 15, refused
past 180 or 90 degrees rather than wrapped, and once read is a
`Value::List` of two floats: a `Value::Geo` of its own broke `Value`'s
niche, 16 -> 24 bytes on wasm32 and 6 KB more of the browser module.
`distance(a, b)` is the haversine on Redis's radius (6 372 797.56 m), so it
is `GEODIST`: over 2 000 pairs within 0.05 mm of Redis's answer from the
points it keeps (`GEOPOS`, its 52-bit geohash's cells) and 0.54 m from the
points as written; PostGIS's sphere is the mean radius, 0.03% less. Its
`sin`, `cos` and `asin` are series of `geo.rs`'s own, held to the standard
library's within a few units in the last place: the platform's libm rounds
its last bit its own way, so a point on a radius's edge could be in on a
server and out in a page, and in the browser module it brought libm's range
reduction and tables. A list of numbers going to a `geo` field, a
`distance`, a `within` or a `near` over one is read again as written
(`DataType::keeps_numbers`, `geo::is_geo_call` in `exactly_for`'s
walk), as a json
field's is: read the quick way into `f32`s, a point moved by up to 1.7 m at
the antimeridian. `within(p, [w, s, e, n])` holds the box's edges, a west
east of its east crossing the antimeridian; `near loc p` orders by
`(distance, id)`, `_score` the metres as an `f32`, `ef` refused; a build
without `sorted` answers every one of them by the scan. `@geo` (index kind
10) is derived, built at the first read as `@sorted` is: each row's key --
its longitude and latitude cut to 32 bits each, monotonely, and interleaved
-- in a `Chunked<(u64, DocId)>`, the ordered index's own chunks. A
radius's bounding box (padded 1e-7; every longitude over a pole; two boxes
across the antimeridian) or a box is covered by at most 32 cells of the
quadtree over the keys, each a range of them, each key's own cut
coordinates tested against the box with no margin, the ids left tested by
the filter; `filter_candidates` takes it by the rule a range is taken by,
while it names fewer rows than what is in hand. `near` walks the cells
best first by the nearest a cell's points can lie (`cell_floor`, a metre
and 1e-7 under), a cell ahead of a point as near so ties come out by id,
and stops at the page or at a radius the filter puts on the same point; a
hash bucket of 4 096 rows or fewer (`GEO_SET`) is measured whole instead,
and past an eighth of the collection tested the walk gives up for the
filter's set. Not a radius's own box: over 100 000 rows round cities a 50
km box held thousands of rows where the walk met a few dozen, 440 us
against 32. A row whose
latitudes alone put it past a radius (`geo::past`: the meridian arc
between them, less a metre and 1e-9 of it, which the haversine is never
under) is answered with no trigonometry, so a scan by a radius over a
million rows went 136 -> 22 ms, and `near ... exact`'s page of ten, kept
in order as the rows come rather than put in order by `order_rows`, 147 ->
6.1 ms; the test is out of `Filter::test`'s line (`geo_test`), which it
grew by a quarter. The browser module's scans run 3% slower than main's
(`make wasm-speed`'s filter 1.71 -> 1.75 ms) with no point anywhere in
their path -- the read, the test and the binding taken out, the same -- as
main's own did with 26 KB of float formatting that nothing calls: where
the code lands, not what it does. `tests/geo.rs` holds every filter,
order, page and nearest to a twin collection without the index over 2 000
rows round both poles, the antimeridian and a city, radius 0 to past half
the earth, through writes, an index made later and a block put back, and
Redis's own `GEOSEARCH` examples. Over a million points round 48 cities (`make
geo-bench`: fennecdb in process; PostGIS 3.5 and Redis 7 in Docker, each
server's own mean time read from `pg_stat_statements`, planning included,
and `INFO commandstats`): the index builds in 34 ms and holds 20 MB
(PostGIS's GiST 5.4 s and 82 MB, Redis's sorted set 86 MB); within 100 m
7.2 us p50 against Redis's 12.6 and PostGIS's 1 262 (its plan read 132
pages of the GiST); 1 km 12.6 against 34 and 1 310; 10 km, 2 543 rows,
0.56 ms against 1.73 and 4.84; 100 km, 36 341 rows, 5.9 ms against 7.6 and
32.2, the scan 22-28 ms; the ten nearest 33 us anywhere and 38 within 50
km, against Redis's 198 ms and 6.0 ms (its search sorts every member of
the cells it reads) and PostGIS's KNN 1.75 and 1.77 ms. A put with `@geo`
costs 1.19 us against 0.62 without and a `@sorted` float's 0.98. The
browser module grew 23.1 KB, 8.0 KB brotli -- the index's cover and walk
4.4 KB of the 23.1 -- and the one without indexes 11.3 KB, 4.2 brotli.
