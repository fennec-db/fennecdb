# AGENTS.md

fennec-http's connections -- the thread a connection gets or its 503, the HTTPS listener, a request read and an answer written in time, a body's ceiling and chunked bodies -- for code in `crates/fennec-http/src/conn.rs` and `crates/fennec-http/src/conn/`, which binds the accept loops (`accept.rs`), a body's framing (`http.rs`), a connection's loop (`lib.rs`), the router's clients, fennec-tls's reads (`read_by`), a follower's cut (`replication::Link`), a stream's wait (`sse.rs`) and the router's relay of one (`fennec_shard::upstream::Answer::relay`) too, and a body's budget of values binds fennec-core's and fennec-ql's `read_on` hooks (`engine/room.rs`, `json.rs`, the lexer and the parser), `api.rs`'s refusals, MCP's tools and fennec-shard's `fanout::read_ask`; the rest of fennec-http's rules are in [its AGENTS.md](../../AGENTS.md), the rules every change meets in the root's [AGENTS.md](../../../../AGENTS.md). It is written from CLAUDE.md by `make agents-md`: edit that one.

## Invariants

### The HTTP server

**[A body is held to the ceiling its head
earns.](../../../../docs/design/http.md#a-bodys-ceiling)** `max_body`, judged
from the head before a byte of the body is read (`body_ceiling`,
`http::read_head`): a tenant node reads an image's import, `PUT
/_admin/tenants/<t>/file`, to `max_import` where it carries the admin token
alone (`admin::carries`), and refuses one carrying another or none with its
route's 401, waited out as every refusal is, its body unread. A route
reading past `max_body` is judged so there, from its head, never by a
ceiling raised for every request and refused after the read.

**[A body reads into at most `max_values`
values.](../../../../docs/design/http.md#a-bodys-values)** Each run of a
request reads into one budget on its thread (`Values::budget`, at the top
of `serve_connection`'s `run`, so a `Fennec-Wait` rerun counts afresh, and
around a node's `/_admin/` and `/_changes`, answered before it; never over
a stream), its count and its ceiling one thread-local (`Budget`), found
once as it is installed and once as it is given back: a cost of every
request which CI's `perf` jobs, calling `handle`, do not see. It is counted
down at the `read_on` hooks natively: a JSON value, each document of a list
too, a token and an expression one each, a vector's `f32`s one in eight, a
`put` text's numbers kept as written one in two. The router's query across
tenants reads into one of its own (`fanout::read_ask`). Past it the request is 413 naming the bound
(`api::status_of`, by `PAST_VALUES`), nothing run, no fsync waited
(`api::refusal_read`), no key kept. `/batch`'s lines, an MCP message and
the `/query` its tool sends share the one budget, never reset inside a
request; a parameter read again as written gives its first reading's
charge back first (`api::read_again`, `json::charged`), so a count is the
request's, never the parse cache's hint's; what the engine reads of its own
-- a named statement's stored text (`fennec_ql::stored_definition`) --
reads under `Values::unbounded`, so no read refuses what a write took. A
new reader of a request's bytes charges `read_on` as it makes values, a
quick path giving back (`Charged`) what the general one charges again; the
browser module's `read_on` stays the reserve's. Held by fennec-http's `tests/values.rs` and
`a_message_past_the_budget_of_values_is_413`, fennec-core's
`a_budget_of_values_reads_its_count_and_refuses_the_next`, fennec-ql's
`tests/values.rs` and the `json` fuzz target under a budget of 16, which
holds what each reader read to `json::charged`.

**[A chunked body grows as it comes, held to the
ceiling](../../../../docs/design/http.md#chunked-bodies)** (`read_onto`); a framing
read two ways is refused (`chunked_framing`, `end_refused`), and so is a
head (`read_head`): a request line but three parts between single SPs,
its version `HTTP/1.1` or `HTTP/1.0` as written (`request_line`, 505 for
another), two `Host`s, an invalid one or an HTTP/1.1 request's none, two
`Authorization`s, a path holding `%2F` (`decoded`; the global entry's
`slashed` alike), a head past 64 KiB, its last CRLF counted (431); `close`
in any `Connection` token ends the connection. A check is made in the
bytes the reader scans anyway, and one added says what a request pays.

**[A connection no thread can be made for is answered
503.](../../../../docs/design/http.md#connections-without-a-thread)** Both accept loops
spawn through `accept::spawn`, which hands back a refused thread's stream
for `accept::refuse` to answer on the accepting thread, non-blocking,
counted by `reason` and marked `Fennec-Unserved`: unrun to the entry and
relays, as a standby's 409 marked `Fennec-Follows` is. Its writing then
shut, the one lingering thread (`accept::linger`) reads it off till the
client ends it; only no such thread, no room (`most_held`) or an answer not
sent whole closes it at once. A new accept loop calls
`accept::ready()` and `accept::widen` before its first accept. A TLS
listener's is told `fennec_tls::REFUSAL`, an alert (`accept::refuse_tls`):
no handshake runs on the accepting thread. A connection's place under
`--max-connections` is an `accept::Slot`, given back by its drop before
its socket closes, on every way out, a panic's unwinding too -- never by a
line after the connection's work, which a panic skips; so is every count
taken around a connection or a held request (`waits::Answering`, a
`waits::Ticket` leaving its group). [A file's server's subscription is
counted apart](../../../../docs/design/http.md#connections-without-a-thread):
`serve_connection` moves its `Slot` into `sse::serve`, which drops it only
once `--http-max-streams` gave the stream its own place: both held for an
instant, never neither, a connection always under one ceiling. At
`--http-max-streams 0`, which bounds nothing, and on a tenant node a
stream keeps its `Slot`, `--max-connections` the one bound on its thread.
A tenant's stream its quota of streams counts is held to that quota
alone, `--http-max-streams` bounding a tenant whose quota bounds none
(`serve_connection`'s `ceiling`).

**[A request is read in time, and an answer written in
time.](../../../../docs/design/http.md#slow-clients)** A served connection's
requests, the router's too, are read through `conn::Paced`, told each
(`waiting`): the wait for a request's first byte is the idle timeout's;
from that byte -- over TLS its first record's first part -- the request,
head and body alike, has `--header-timeout` and a second more for every
`conn::MIN_RATE` bytes that came, else 408 and `end_refused`; a record in
parts is held to the same bound, its bytes earning as they come
(`fennec_tls::TlsStream::read_by`). The clock is read and a timeout set by
a read past a request's first alone: a request one read takes whole (the
`BufReader`'s 8 KiB), or in the buffer already, pays nothing; a bound past
what `Instant` can name is none, never a panic. `--write-timeout` is set
once a connection; a stream setting its own ends the connection after,
and a handler that sets the read timeout and serves on puts the idle
timeout back first (`node_stream`): `Paced` takes it to stand. A cut and a
write timed out are counted by their bound (`conn::Timeout`) in the
thread's shard, before a 408 is written. A new reader of a served
connection goes through `Paced`, never a bare `BufReader` over the `Conn`.
Over TLS every timeout and mode is set on the session's own socket
(`fennec_tls::TlsStream::socket`), never a `dup`'s: on Windows a
duplicate's timeouts are its own, and bound none of the session's reads.
Held on every platform by the handles' numbers, which a `dup` shared on
Linux and macOS cannot pass: `a_tls_connections_socket_is_its_sessions_own_handle`
(`Conn::socket` against the session's `get_ref`) and fennec-tls's
`what_is_set_through_the_socket_bounds_the_session` (`socket` against
`get_ref`, a dial's and an accept's). A follower's halt cuts its
session's own socket too, plain or TLS, never a `dup`
([`replication::Link`](../../../../docs/design/replication.md#replication)),
and keeps what the shutdown answered (`Follower::cut`): a `dup`'s cut
that reached nothing is how a Windows failure was read, and what
`windows (http)` then saw -- 2 of 158 cuts through a dial's `dup` refused
with `WSAENOTCONN`, the connection alive, and 200 of 200 through its own
handle reaching the far side (run 47557610168: a rate seen once, no
bound). Held by
`a_halts_cut_is_the_sessions_own_socket`, the halt's handle shared with
the stream and its cut answered Ok; on Windows,
`what_a_cut_through_a_dials_duplicate_reaches` prints what a duplicate's
cut reaches.

**[A stream's client is watched as it
waits.](../../../../docs/design/http.md#closed-streams)** A stream its client
closes is let go as it closes -- its thread, its place under
`--http-max-streams` and in its tenant's quota of streams -- never at its
next write, a keep-alive line 20 s on. One thread (`conn::watch`) `poll`s
every waiting stream's socket, `WSAPoll` on Windows, with no timeout, its
bell (a pipe; a loopback datagram on Windows) its only other wake; a socket
that moves is out of the `poll`, its stream's flag set (`Watch::flag`, read
under the hub's lock in `Hub::wait`) and its stream's group of the hub
stirred, 32 streams to a `Condvar`, whose other waits go on: never the
whole hub, which woke every stream at each close of a wave. A wake runs on
the watcher's thread under the watcher's lock, so what it reaches is still
open, and must not block -- a hub stirred, a relay's node connection shut,
never a TLS session another thread writes through nor a `Watch` of its
own: one wake that waits holds every stream's watch with it. The stream reads
its client without waiting, on its own thread (`Conn::peer`, a TLS
`close_notify` its end): an end or a reset ends it, bytes of a next request
leave it watched no more, records with no plaintext watch it again
(`Watch::again`); over TLS the session is read so before the socket is
first watched, a `close_notify` taken in with the request its end. A socket
is out of the `poll` before it closes: a `Watch` let go while a `poll`
holds its descriptor waits that round out, ringing again every 10 ms
(`Watcher::forget`: its own ring may not have gone out), and drops before its
connection -- its number, reused, was watched in its stead. The router's relay watches
its client so too (`Answer::relay`), its wake cutting the node's connection
as a failover's cut does (`Flight::end_stream`), which the node reads as
its client's end -- a client that sent bytes is ended too, to open again:
never a `poll` in the relay's thread, a system call every event. No timer
and no thread a stream: idle, nothing wakes. Held by fennec-http's
`a_stream_closed_with_nothing_written_gives_its_quota_place_back_as_it_closes`
and `a_stream_its_client_ends_over_tls_is_let_go_as_it_ends` (a
`close_notify`, the socket left open;
`a_stream_whose_close_notify_came_with_its_request_is_let_go_at_once`, in
one write with it) and fennec-shard's
`a_stream_closed_through_the_router_gives_its_quota_place_back_as_it_closes`,
by the next stream admitted with keep-alive lines ten minutes apart; a
failed ring by `a_ring_that_did_not_go_out_is_tried_again_at_the_next`
and `a_watch_whose_own_ring_failed_is_let_go`, a
stir by `a_stir_wakes_its_group_and_ends_its_streams_wait_alone`, which
counts a wake a ring made -- a group's `Condvar` is reached by
`bell::Bell::notify_all` alone -- never one the platform makes of its own:
Windows' `Condvar` returns with nothing told.

**[`--tls-cert` and `--tls-key` make a listener HTTPS
alone](../../../../docs/design/http.md#tls)**, `--metrics` too, each handshake on its
connection's thread (`Tls::handshake`, `conn::Conn::open`), a plain request
a 400; without the flags the `&Conn` is the `TcpStream` it was, nothing
added. [The pair is read again as its files
change](../../../../docs/design/http.md#renewal) (`conn/renewal.rs`): the accept loops
begin a look at each file's stamp -- device and inode, length, times,
links followed -- once in `LOOK_EVERY` (a second) at most, never a
handshake, none while nothing connects, on a thread of its own, one at a
time, waited for `LOOK_WITHIN` (100 ms) at most, so storage that stops
answering holds up no accept (`Renewal::look`); each connection's thread
is handed the pair it was accepted under (`Tls::served`, `Served`), the
lock the accept loops' alone, no file's I/O under it. A change is read
once it has stood still for a look (`renewal::decide`); one that cannot
be served -- half renewed, half written, a key not the certificate's --
leaves the pair before served, said in the log and counted
(`fennec_tls_reloads_total{outcome}`, the router's under its name) once a
change, an unread one read again each look; a connection open keeps its
session. No signal reloads: `SIGHUP` is the one shutdown's. Held by
`a_renewed_certificate_is_served_without_a_restart` and
`a_broken_renewal_keeps_the_old_certificate`, fennec-http's and
fennec-shard's, the interval and the age by
`a_renewal_is_read_at_a_look_once_it_stands_still`, storage held up by
`a_look_at_files_that_do_not_answer_holds_up_no_accept`. A failed handshake is counted by reason, logged a minute apart at
most; an end on purpose sends `close_notify` (`conn::end_all`), never after
a failed write or `Conn::cut`. The one shutdown waits for a handshake under
way as for a connection listed, up to its grace (`END_GRACE`, half a second,
which a stalled one holds it) -- counted from the peek that saw its
record's first byte until it is listed (`open::Shaking`), its read side
shut by `open::note` or `open::shut_reading`, whichever takes the list's
lock second -- and lets none begin after it, closed before a byte of the
server's: TLS 1.3 ends the client's handshake before the server's, and a
session its client had begun was cut bare. One that has sent nothing is
not waited for: it has no session. A request the server had not read is
served on Linux if it had arrived by the thread's next read (one still on
the wire goes unanswered), discarded on macOS (`close_notify`, no answer)
and reset on Windows, as the exit reset it; nothing is shut mid-handshake.
Held by fennec-http's `tls_ending`, a binary of its own and its one test,
by events, never the grace. A timeout set where the peer may have reset, bytes of its still to
read, goes through `conn::unless_gone` (fennec-tls's own in a handshake):
macOS's EINVAL there never fails a handshake done.
