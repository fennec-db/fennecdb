#!/usr/bin/env bash
# Two releases' processes beside each other (docs/design/compatibility.md,
# "The compatibility matrix"): a published release's binaries,
# OLD_BIN_DIR, as tools/release-bins.sh takes them from its assets, and this
# tree's, NEW_BIN_DIR, each case driven both ways where it has two:
#
#   tools/compat-matrix.sh OLD_BIN_DIR NEW_BIN_DIR
#   tools/compat-matrix.sh --self-test
#
# Each directory holds `fennec-server`, `fennec` and `fennec-shard`
# (`make compat-check` builds this tree's and takes the release's; the old
# router is built from the release's tag, which publishes none). The policy
# it holds is RELEASING.md's (*Every reader upgrades before any primary*):
# a binary one release back beside a newer one works or stops in words, and
# never reads wrong -- naming the record kind, tag or version where it names
# one -- and a newer reader reads what an older writer wrote, but for the
# values and types no write makes any more that compatibility.md lists.
#
# The old release is the last one published, or 0.2.0, whose files and copies
# every 1.x reads: compat.yml runs each. A part holds what is true of the one
# there, asked once ("What stands on the old side", below), and is said of
# either. In the list below it is what the part holds of 0.2.x and, after
# `1.x:`, of a release from 1.0.0-rc.1 on where that is another thing: of the
# exceptions 0.2.0 alone meets, that each is gone. The cases, each printing
# one line a part, CASES below their list:
#
#   a1  an old primary and a new replica: the first HALF writes in the
#       replica's one image (`images` 1), the rest as records, its reads and
#       its file opened again the primary's; 1.x: the image had by opening
#       the primary again without `<file>.times`, as a2's;
#   a1b a1's primary opened again as it stopped: 0.2.x keeps no time of a
#       write, so it hands over none from before and sends the same image;
#       1.x: `<file>.times` kept, it sends the first HALF as the records its
#       file holds, no image (`images` 0), and the replica holds every write
#       at the time its primary appended it at;
#   a2  a new primary and an old replica, placed by position: the primary's
#       change counter after each write against the replica's, so a stop is
#       put on the write it is at, never on a later one; there the write
#       must be one of UNKNOWN_TO_OLD (by its text) and the stop's words its
#       entry's, the kind or tag named where the old binary names one; its
#       reads and its file, opened by the old binary, the primary's then. The
#       primary was opened again without `<file>.times`, as a backup's file
#       is, so the first HALF writes come in one image (`images` 1);
#   a2b a2 with `<file>.times` kept: the primary opened again sends the
#       first HALF as the records its file holds, no image (`images` 0);
#       1.x: and the replica holds each at the time its primary appended it at;
#   a3  an old primary's `[[json]]` row nested 66 levels deep, which this
#       tree refuses where it reads it (crates.md, "How deep a value
#       nests"): a new replica takes an image and holds it, a new server
#       opens the file, and each answers what compatibility.md says; 1.x: it
#       refuses to write one, and the deepest it writes, 64, is read whole;
#   a3b an old file whose schema holds a type of 65 nested lists, refused by
#       this tree's server at the open, in words; 1.x: it refuses to make the
#       type, and one of 64 opens and reads;
#   a4  what the old release writes and this tree no longer takes -- a
#       stored definition holding 1e400, a vector component of 1e39 --
#       followed by a new replica and read there as the old primary reads it;
#       1.x: it refuses to write either, and the furthest numbers it takes
#       are followed and read so;
#   b1-b6  archives: the old `fennec archive`'s, plain and sealed (version 1),
#       verified and restored by the new `fennec`, to the end and to a moment;
#       the new archiver's, plain, read by the old `fennec`, and sealed
#       (version 3), refused by it in RELEASING.md's words, every file as it
#       was; the old archiver started again on that sealed archive, stopping
#       of itself in words, every file as it was; and the old `fennec backup`
#       into it, which does not stop -- it adds an image sealed as version 1
#       -- the new `fennec` refusing the archive naming that image in
#       RELEASING.md's words and reading it once the image is moved out; 1.x:
#       both seal as version 3 and read the other's, either's archiver goes
#       on with the archive the other's began, and either's backup into it
#       adds an image both read it with;
#   c1-c3  the old `fennec backup`, plain and sealed, opened by the new
#       server; a file the old server wrote, opened and written by the new,
#       then verified, typed and opened by the old; the new backup opened, or
#       refused in words by the old `restore` and `verify`, as it was; 1.x:
#       the new sealed backup restored by the old `restore`;
#   d1-d2  an old router over new nodes and a new router over old nodes: a
#       tenant created, written, copied to its replica, moved and deleted;
#       the new nodes under the old router, asking no token, run
#       `--insecure` (`insecure_under`), as d4's and g1's; 1.x: they do not;
#   d3-d4  RELEASING.md's router and move lines: a tenant created with a
#       schema declaring the newest kinds of statement, by a new router on a
#       new node and moved onto an old one, and by an old router on a new
#       node and moved onto another; 1.x: d3's move compares the two copies'
#       digests, each release's own of a row;
#   e   a rolling upgrade under durable writes: a router and two `--dir`
#       nodes, one the other's standby, all of the release, upgraded in
#       RELEASING.md's and deploy/RUNBOOK.md's order -- the router, the
#       standby's node, then the primary's, the runbook's condition met
#       between the nodes -- each write classed acknowledged, not sent or
#       unknown and read back from both nodes at the end. Every restart is a
#       graceful TERM: what a kill keeps is the power-cut and chaos rigs';
#   f1-f2  a `github` hook kept with `key delivery`, which RELEASING.md says
#       the release refuses: a single server's hooks file line, and a
#       tenant's set kept by an old node, the router and node upgraded; 1.x:
#       it refuses both as this tree does, and a hooks file or a set with
#       `key body` is read by either, an event one took known to the other;
#   g1-g2  a node serving HTTPS, recorded at https:// by a router of the
#       other release;
#   g3-g4  the old replica of a new primary serving HTTPS (RELEASING.md's
#       HTTPS paragraph, whose binaries from before refuse to follow one): a
#       file's, `--replica-of https://`, and a tenant's on an old node, its
#       primary a new node recorded at https://, each through the history;
#   h1-h4  a field dropped and a compact, at which every release up to
#       0.2.0 took the field's places out of the documents and told no
#       copy, and this tree keeps them (compatibility.md, "A 0.2.0 node and
#       a compact"): an old primary's compact and its next write, which a
#       new copy refuses by name, taking an image and ending with the
#       primary's rows -- its next `alter` where the dropped field was the
#       last -- and the same with the copy compacting first; a new primary's
#       compact and write beside an old copy run `--auto-compact off`, a
#       compaction of its own due and a look for it waited out, ending with
#       the primary's rows, and beside one whose own compaction runs, which
#       reads the write a field late and, from the primary's next `alter`,
#       the rows it rewrote a field early, as compatibility.md says; 1.x:
#       both compacts keep the places, so the same steps leave every copy its
#       primary's rows, each write a record, nothing refused and no image;
#   i1-i2  what a new primary writes, met by the old release: the old
#       archiver following it through the whole history, its archive verified
#       by the old `fennec` and what both restores wrote of it opened by the
#       old server (RELEASING.md's archiver and server lines; a2 holds its
#       replica's); and `<file>.times`, which the old server leaves as it was
#       over a write of its own, the new primary then sending its replica,
#       behind that write, an image rather than the write with no time; 1.x:
#       the old server reads the times and times its write beside them, which
#       the new primary then sends as a record, with that time;
#   j1-j4  the release's nodes under a new router beside new nodes, the
#       mixed state of the order: an old node pair's standby and an old
#       tenant replica following a new primary node; a tenant's hook set
#       copied by the router's `hook-secrets` onto its old replica and onto
#       the old node a move puts it on, which answers the hook; and a
#       tenant's schema declaring a schedule placed on an old node directly,
#       a slot of it run there by that node's clock;
#   k   a node rolled back over the freezes it keeps beside its tenants'
#       files (`<tenant>.frozen`, compatibility.md, "A 0.2.0 node and a
#       freeze"), which the old one has no reader of, and upgraded again: the
#       tenant the old one wrote is let go, the one it did not is held; 1.x:
#       1.0.0-rc.1 as 0.2.x, and from 1.0.0 on each holds what the other
#       froze, by its note, and lets it go at a thaw.
#
# Every part is a row of compatibility.md's table of the matrix, and every
# row a part, said there of either old side (the self-test holds the two to
# one list, and a part written as two functions to having both).
#
# Not driven, each for its reason (compatibility.md says the same):
# `token_expired` and a seed sent in parts (#665) are the sync client's, the
# native library's and the browser module's, neither in the release's tarball
# nor reachable from a shell -- an old client against a new server is T4's; an
# archive cut from a copy of the other release, restored to a moment by the
# times that copy kept, is driven by no case (b's archivers follow a primary;
# a1b, a2b and i2 hold a 1.x copy's times by `/_changes`); a replica's follow
# record synced before the follow is answered is e's only as far as a graceful
# restart reads the copy's role the old node wrote, its durability under a
# kill being the power-cut rig's; a page's store sealed as version 2, which
# 0.2.0's web client refuses, is the browser module's, not in the machine's
# tarball; a record 0.2.0's server makes again at a place a kill left, beside
# this tree's `<file>.times`, is the power-cut rig's (i2 stops each server
# gracefully); OP_MARK, REC_SPILL and REC_LAND as FORMAT says.
#
# FORMAT holds every record kind, type tag and op of the tree (every
# REC_*, TAG_* and OP_* `u8` constant of crates/fennec-core/src, whatever
# its file and visibility) to a write of HISTORY that makes it, or to a
# reason none is needed; a run and the self-test fail on one it does not
# name, so the next addition cannot be forgotten. The other numbered spaces
# a file or a stream carries are tables of their own, held the same way and
# in both directions (a code with no line, a line with no code): GRAPHS
# (the graph record's versions), INDEX_KINDS (the byte behind a field's
# index), SMALL_CODES (metric, quantization and collation codes) and STREAM
# (the replication stream's message tags). Where a space is literals and not
# constants, the check reads the match arms of the function that owns it
# (`arm_codes`) and the table is required to be the same list.
#
# COMPAT_CASES, where set, names the cases to run (`a2 e`): a case that
# failed under load is run again alone before it is believed.
#
# Held to two bashes: macOS's /bin/bash 3.2, which runs `make compat-check`
# on a Mac, and the GitHub Linux runner's (5.x); `--self-test` is run under
# both. 3.2 differs where it counts here: a subshell with an EXIT trap that
# dies on `set -u` exits 0 (so a case's status alone cannot be believed: each
# case writes a `finished` sentinel after it returns, required beside its
# parts), `set -e` does not act inside a function used as an `if` condition
# (so a check in a helper is `|| fail`, an `exit`, never a bare command: the
# toy case `t_cond` holds it), no associative arrays and no namerefs.
#
# A case runs in a subshell of its own under `set -eE`: a command failing
# anywhere in it fails it, its line and command written down whatever it
# printed before, a case that exits other than 0 fails, and each part a
# case owes (CASES) must print exactly one line of its own: a part unsaid
# fails by name, and the run ends held to the whole list. The script exits 1
# where any part failed or went unsaid. A difference is one of three:
# promised in RELEASING.md or compatibility.md, which the case asserts in
# the promised words; a break nobody wrote down; or a bug. The last two fail
# the case until someone decides: nothing here passes over one.
#
# Every server listens on port 0, found by its `listening on:` line, and a
# server restarted takes port 0 again and is told to whatever finds it --
# but for e's primary node, whose standby follows it by the address it was
# started with: a machine keeps its address across `systemctl restart`, so
# that node comes back at its own. Everything started is killed and every
# path made removed on the way out, and a failure prints the logs' tails.
# COMPAT_LOGS, where set, is a directory the logs are copied into before
# they go. Needs curl, jq and openssl; --self-test, jq alone.

set -uo pipefail
# One collation for sort and comm, which reads its lines in sort's order.
export LC_ALL=C

usage='usage: tools/compat-matrix.sh OLD_BIN_DIR NEW_BIN_DIR | --self-test'
ROOT=$(cd "$(dirname "$0")/.." && pwd)

# --- What stands on the old side ----------------------------------------------

# Asked here and nowhere else, of OLD_VERSION, the version the old binaries say:
# what a case holds of a release is of one of two kinds. 0.2.x, whose files
# and copies every 1.x reads but for what compatibility.md lists, and which
# refuses some of what 1.x writes or, a dropped field compacted, reads it a
# field off. And a release from 1.0.0-rc.1 on, a candidate being a later one
# than 0.2.x: none of 0.2.x's exceptions is left, so a part holds of it that
# each is gone -- never that it was not driven. A part whose steps differ is
# two functions, `<part>_02` and `<part>_1x`, run by `sided`; one whose steps
# are the same but for an expectation asks where the two part.
OLD_VERSION=

# version_key X.Y.Z[-rc.N]: what sorts as the versions do, a candidate before
# its release; 1 for a version of another form than tools/version.py's one.
version_key() {
    local form='^([0-9]{1,5})\.([0-9]{1,5})\.([0-9]{1,5})(-rc\.([0-9]{1,5}))?$'
    [[ $1 =~ $form ]] || return 1
    printf '%05d%05d%05d%05d\n' "$((10#${BASH_REMATCH[1]}))" "$((10#${BASH_REMATCH[2]}))" \
        "$((10#${BASH_REMATCH[3]}))" "$((10#${BASH_REMATCH[5]:-99999}))"
}

# old_before X.Y.Z[-rc.N]: the old release is older than that one.
old_before() { [[ $(version_key "$OLD_VERSION") < $(version_key "$1") ]]; }

# The old release is 0.2.x.
old_is_02() { old_before 1.0.0-rc.1; }

# The old release keeps a move's freeze in its memory alone, as 0.2.x and
# 1.0.0-rc.1 do: from 1.0.0 on a node keeps it beside the tenant's file (k).
old_forgets_freezes() { old_before 1.0.0-rc.2; }

# old_known: the matrix has something to hold of the old release: 0.2.0, or a
# release after it. One that says no version of the form would read as older
# than every other, and be held to 0.2.x's exceptions.
old_known() { version_key "$OLD_VERSION" >/dev/null && ! old_before 0.2.0; }

# sided PART: PART as the old release has it.
sided() { if old_is_02; then "${1}_02"; else "${1}_1x"; fi; }

# --- What a case does with ---------------------------------------------------

# Stops each process: TERM, a server's own shutdown, then KILL after 20 s.
stop() {
    local p
    for p in "$@"; do kill "$p" 2>/dev/null || true; done
    for p in "$@"; do
        for _ in $(seq 1 400); do
            kill -0 "$p" 2>/dev/null || break
            sleep 0.05
        done
        kill -9 "$p" 2>/dev/null || true
    done
}

cleanup() {
    # shellcheck disable=SC2046 # one pid a word
    stop $(cat "$WORK/pids" 2>/dev/null)
    if [ -n "${COMPAT_LOGS:-}" ]; then
        mkdir -p "$COMPAT_LOGS"
        (cd "$WORK" && find . \( -name '*.log' -o -name '*.out' -o -name lines \) -type f) |
            while read -r f; do
                mkdir -p "$COMPAT_LOGS/$(dirname "$f")"
                cp "$WORK/$f" "$COMPAT_LOGS/$f"
            done
    fi
    rm -rf "$WORK"
}

# The line a part of a case ends on.
held() { echo "$1 ok: $2" >>"$C/lines"; }
differs() { echo "$1 FAILED: $2" >>"$C/lines"; }
# A difference that ends the case where it stands.
fail() {
    echo "$CASE FAILED: $*" >>"$C/lines"
    exit 1
}

# spawn LOG CMD...: started in the background, its pid kept for the way out.
spawn() {
    local log=$1
    shift
    "$@" >"$log" 2>&1 &
    SPAWNED=$!
    echo "$SPAWNED" >>"$WORK/pids"
    echo "$SPAWNED" >>"$C/pids"
}

# up LOG PID: waits, bounded, for the server PID to say where it listens (the
# address printed, status 0) or to exit (1: its log says why); 2 where it did
# neither in 30 s. awk reads the log whole, as no pipe closed early would.
up() {
    local log=$1 pid=$2 line
    for _ in $(seq 1 600); do
        line=$(awk '/listening on: http:\/\//{ match($0, /http:\/\/[^ ]*/); print substr($0, RSTART, RLENGTH); exit }' "$log" 2>/dev/null || true)
        if [ -n "$line" ]; then
            echo "$line"
            return 0
        fi
        kill -0 "$pid" 2>/dev/null || return 1
        sleep 0.05
    done
    return 2
}

# The address a server said it listens on, waited for; the case's failure
# where it exits or says none.
addr() {
    local log=$1 pid=$2 a rc=0
    a=$(up "$log" "$pid") || rc=$?
    case $rc in
    0) echo "$a" ;;
    1) fail "$(basename "$log" .log) exited before it listened: $(tail -3 "$log" | tr '\n' ' ')" ;;
    *) fail "$(basename "$log" .log) said no address in 30 s" ;;
    esac
}

# refused_start LOG CMD...: CMD, a server that must refuse to start, started
# in the background as every other is and waited for by one of two events,
# bounded: its exit (REFUSED_RC its status) or its `listening on:` line, which
# fails the case by its name. Run in the foreground, a refusal that regressed
# started the server and the run hung to the job's timeout, naming no case.
refused_start() {
    local log=$1 pid
    spawn "$@"
    pid=$SPAWNED
    for _ in $(seq 1 600); do
        if grep -q 'listening on: ' "$log" 2>/dev/null; then
            stop "$pid"
            fail "the server started where it must refuse, so the refusal $CASE holds has regressed: $(tail -2 "$log" | tr '\n' ' ' | bare)"
        fi
        if ! kill -0 "$pid" 2>/dev/null; then
            REFUSED_RC=0
            wait "$pid" || REFUSED_RC=$?
            return 0
        fi
        sleep 0.05
    done
    stop "$pid"
    fail "the server neither exited nor listened in 30 s: $(tail -2 "$log" | tr '\n' ' ' | bare)"
}

# exits LOG CMD...: CMD, a process that must stop of itself -- an old
# archiver restarted on what this tree wrote -- started in the background and
# waited for by its exit, bounded: EXIT_RC its status. One still running
# after 30 s went on where it must stop, and fails the case by its name
# rather than following the primary to the job's timeout.
exits() {
    local log=$1 pid
    spawn "$@"
    pid=$SPAWNED
    for _ in $(seq 1 600); do
        if ! kill -0 "$pid" 2>/dev/null; then
            EXIT_RC=0
            wait "$pid" || EXIT_RC=$?
            return 0
        fi
        sleep 0.05
    done
    stop "$pid"
    fail "$(basename "$log" .log) went on for 30 s where it must stop: $(tail -2 "$log" | tr '\n' ' ' | bare)"
}

# A file's SHA-256, whichever tool the machine has.
digest() {
    if command -v sha256sum >/dev/null; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

# sums PATH: every file under the directory PATH, or the file PATH itself,
# by its SHA-256 and its name, one a line in name order: what an old binary
# meeting this tree's archive, backup or side file is held to leave as it
# was. A name holds no space (the matrix makes every one).
sums() {
    local f
    if [ -d "$1" ]; then
        (cd "$1" && find . -type f | sort | while read -r f; do echo "$(digest "$f") $f"; done)
    elif [ -f "$1" ]; then
        echo "$(digest "$1") $(basename "$1")"
    fi
}

# changed_files BEFORE AFTER: two `sums`, each file that differs named --
# `<name> changed`, `<name> added`, `<name> gone` -- on one line; nothing
# where every file is as it was.
changed_files() {
    awk 'NF == 2 && NR == FNR { b[$2] = $1; next }
        NF == 2 { a[$2] = $1 }
        END {
            for (n in b) { if (!(n in a)) print n " gone"; else if (a[n] != b[n]) print n " changed" }
            for (n in a) if (!(n in b)) print n " added"
        }' <(printf '%s\n' "$1") <(printf '%s\n' "$2") | sort | tr '\n' ' ' | sed 's/ $//'
}

# server NAME BIN_DIR ARGS...: a fennec-server on port 0; ADDR and PID set.
server() {
    local name=$1 bin=$2
    shift 2
    spawn "$C/$name.log" "$bin/fennec-server" --http 127.0.0.1:0 "$@"
    PID=$SPAWNED
    ADDR=$(addr "$C/$name.log" "$PID") || exit 1
}

# router NAME BIN_DIR ARGS...: a fennec-shard on port 0; ADDR and PID set.
router() {
    local name=$1 bin=$2
    shift 2
    spawn "$C/$name.log" "$bin/fennec-shard" --listen 127.0.0.1:0 "$@"
    PID=$SPAWNED
    ADDR=$(addr "$C/$name.log" "$PID") || exit 1
}

# Waits up to 30 s for `pattern` in `log`.
said() {
    for _ in $(seq 1 600); do
        grep -Eq "$2" "$1" 2>/dev/null && return 0
        sleep 0.05
    done
    return 1
}

# q URL QUERY [TOKEN]: the answer's body.
q() {
    curl -sS --max-time 60 -H "Authorization: Bearer ${3:-t}" -H 'Content-Type: application/json' \
        -d "$(jq -cn --arg q "$2" '{query: $q}')" "$1/query"
}

# w URL QUERY [TOKEN]: a write the case needs, answered 2xx and no error,
# anything else the case's end.
w() {
    local code
    code=$(curl -sS --max-time 60 -o "$C/w.out" -w '%{http_code}' -H "Authorization: Bearer ${3:-t}" \
        -H 'Content-Type: application/json' -d "$(jq -cn --arg q "$2" '{query: $q}')" "$1/query") ||
        fail "\`$2\` had no answer from $1"
    case $code in
    2??) ;;
    *) fail "\`$2\` was answered $code by $1: $(head -c 300 "$C/w.out")" ;;
    esac
    if grep -q '"error"' "$C/w.out"; then
        fail "\`$2\` was answered $code with an error by $1: $(head -c 300 "$C/w.out")"
    fi
}

# refuses URL QUERY WORDS WHO: WHO, at URL, answers QUERY 400 in words holding
# WORDS: what no release from 1.0.0-rc.1 on writes. Taken, or refused in other
# words, it is the case's end.
refuses() {
    local code
    code=$(curl -sS --max-time 60 -o "$C/refused.out" -w '%{http_code}' -H 'Authorization: Bearer t' \
        -H 'Content-Type: application/json' -d "$(jq -cn --arg q "$2" '{query: $q}')" "$1/query") ||
        fail "\`$(echo "$2" | cut -c1-120)\` had no answer from $4"
    if [ "$code" != 400 ] || ! grep -qF -- "$3" "$C/refused.out"; then
        fail "$4 answered \`$(echo "$2" | cut -c1-120)\` $code, not 400 in its words (\"$3\"): $(head -c 300 "$C/refused.out")"
    fi
}

# nested INNER N: INNER in N lists, one in another.
nested() {
    local v=$1 i
    for ((i = 0; i < $2; i++)); do v="[$v]"; done
    echo "$v"
}

# admin URL METHOD PATH [BODY] [TOKEN]: the status; the body in $C/admin.out.
admin() {
    curl -sS --max-time 60 -o "$C/admin.out" -w '%{http_code}' -X "$2" \
        -H "Authorization: Bearer ${5:-root}" ${4:+-d "$4"} "$1$3"
}

# status URL [TOKEN]: URL's /_replication/status.
status() {
    curl -sS --max-time 30 -H "Authorization: Bearer ${2:-r}" "$1/_replication/status"
}

# seq_of URL: the change counter URL's status says it is at.
seq_of() {
    status "$1" | jq -er .seq
}

# write_times URL: each write URL's `/_changes` hands over from the first on,
# its number and the time it was appended at, one a line, read once every
# write URL holds is on its disk, which is what is handed over; what URL says
# where it hands over none (410: a primary opened again that kept no time of
# the writes before).
write_times() {
    for _ in $(seq 1 600); do
        status "$1" 2>/dev/null | jq -e '.durable == .seq' >/dev/null 2>&1 && break
        sleep 0.05
    done
    curl -sS --max-time 60 -H 'Authorization: Bearer t' "$1/_changes?since=0" |
        jq -r 'if has("at") then "\(.seq) \(.at)" else .error // tostring end'
}

# The history every case writes. Each record kind, type tag and op a write
# makes comes from one of these (FORMAT names which); kind 13's ops 1 to 4
# and 6, tags 11 to 18 among them. A release that adds a kind, a tag or an
# op adds a write making it here and its line to FORMAT; where the last
# release does not read it, its text to UNKNOWN_TO_OLD.
HISTORY=(
    "create collection notes (title text nocase @hash @text, kind text @hash, n int @sorted, meta json)"
    "create collection docs (v vector<3> @hnsw(cosine), label text @text)"
    "create collection ledger (o int)"
    "create collection kinds (b bool, f float, raw bytes, h vector<2, f16>, at timestamp, sp sparse<8>, name text collate tr, place geo @geo, gone int, k1 int, k2 text, @sorted(k1, k2))"
    "put notes [{title: 'Hello', kind: 'open', n: 1, meta: {a: [1, 2], b: 'x', c: true, f: 1.5}}, {title: 'two', kind: 'open', n: 2, meta: null}, {title: 'three', kind: 'void', n: 3}]"
    "put docs [{v: [1, 0, 0.5], label: 'first'}, {v: [0, 1, 0], label: 'second'}, {v: [0.25, 0.25, 1], label: 'third'}]"
    "create collection indexed (code text @unique, born timestamp @ttl(30d), cn text @text(chars), ac text @text(accents), v8 vector<3> @hnsw(cosine, quant=int8), vb vector<8> @hnsw(cosine, quant=bit), vl vector<3> @hnsw(l2), vd vector<3> @hnsw(dot), lang text collate und, s sparse<8> @inverted)"
    "put kinds [{b: true, f: 1.5, raw: 'aGVsbG8=', h: [0.5, 0.25], at: '2026-11-15T10:00:00Z', sp: '{1:0.5,7:0.25}/8', name: 'Ilık', place: [13.4, 52.5], gone: 1, k1: 1, k2: 'a'}, {b: false, name: 'ırmak', k1: 2, k2: 'b'}]"
    "put indexed [{code: 'a1', born: '2099-01-01T00:00:00Z', cn: 'Ilık', ac: 'Café', v8: [1, 0, 0.5], vb: [1, 0, 0, 0, 0, 0, 0, 0], vl: [0, 1, 0], vd: [0.25, 0.25, 1], lang: 'ä', s: '{1:0.5,7:0.25}/8'}, {code: 'b2', born: '2099-01-02T00:00:00Z', cn: 'ırmak', ac: 'cafe', v8: [0, 1, 0.5], vb: [0, 1, 0, 0, 0, 0, 0, 0], vl: [1, 0, 0], vd: [1, 1, 0.25], lang: 'z', s: '{2:1}/8'}]"
    "create statement titles() as get notes select title order n"
    "create statement gone() as get notes count"
    "create statement paid after set notes where new.kind = 'paid' as insert ledger {o: new.id}"
    "create statement tidy every 1d as del notes where kind = 'gone'"
    "create statement two() public as begin insert ledger {o: 100}; insert ledger {o: 101} end"
    "create statement pushed(\$sha text from event.after) on hook gh where hook.event = 'push' as insert ledger {o: 7}"
    "drop statement gone"
    "call two"
    "set notes {kind: 'paid'} where title = 'HELLO'"
    "del notes where n = 3"
    "alter collection notes add field extra text"
    "create index on ledger (o) @sorted"
    "alter collection kinds drop field gone"
    "create collection scratch (x int)"
    "drop collection scratch"
    "put notes {title: 'after', kind: 'open', n: 4, extra: 'x'}"
    "set docs {label: 'moved'} where label = 'second'"
    "put notes {title: 'last', kind: 'open', n: 5}"
)
# Where a replica started after the history began takes its image.
HALF=12

# Where the numbered spaces live, relative to the tree's root.
CORE_SRC=crates/fennec-core/src
# NAME|the start of the write of HISTORY that makes it, or NAME|- why none
# is needed. Every REC_*, TAG_* and OP_* constant of CORE_SRC has its line,
# and no line names one the tree no longer has (check_tables).
FORMAT=(
    "REC_CREATE|create collection notes"
    "REC_DROP|drop collection scratch"
    "REC_DATA|put notes ["
    "REC_GRAPH|- not a write: an image holds it (a1's and a2's replicas each take one, docs' graph in it), and a server appends it as it saves its graphs"
    "REC_ALTER|create index on ledger (o) @sorted"
    "REC_SEQ|- not a write: the head of every image (a1's and a2's replicas each take one)"
    "REC_NEXTID|- not a write: an image holds one a collection (a1's and a2's replicas each take one)"
    "REC_HISTORY|- not a write and never sent as one: a replica takes its primary's history from the stream, and a file's own is written as it is made and promoted (a1 and a2 open a copy with --promote)"
    "REC_BLOCK|set notes {kind: 'paid'}"
    "REC_SPILL|- a block past 16 MB, in its primary's file alone: never sent (the feed sends the block as REC_BLOCK), and a write of 16 MB in every case's history costs the run more than it would show"
    "REC_LAND|- a spilled block's landing, in its primary's file alone: REC_SPILL's reason"
    "REC_FIELDS|alter collection notes add field extra text"
    "REC_STATEMENT|create statement titles()"
    "REC_SYNCED|- not a write and never sent: a file's server appends it as it closes, which c2's file, closed by the new server and opened by the old, holds"
    "OP_PUT|put notes ["
    "OP_DEL|del notes where n = 3"
    "OP_DEFINE|create statement titles()"
    "OP_DROP|drop statement gone"
    "OP_BOUND|create statement paid after"
    "OP_SCHEDULED|create statement tidy every 1d"
    "OP_MARK|- a scheduled run's mark, written by the primary's clock at a slot: a slot each second would move the change counter between the history's writes, by which a2 places the old replica"
    "OP_HOOKED|create statement pushed("
    "TAG_NULL|put notes ["
    "TAG_BOOL|put kinds ["
    "TAG_INT|put notes ["
    "TAG_FLOAT|put kinds ["
    "TAG_TEXT|put notes ["
    "TAG_BYTES|put kinds ["
    "TAG_VECTOR|put docs ["
    "TAG_LIST|put notes ["
    "TAG_VECTOR_F16|put kinds ["
    "TAG_TIMESTAMP|put kinds ["
    "TAG_SPARSE|put kinds ["
    "TAG_COLLATED|create collection kinds"
    "TAG_DROPPED|alter collection kinds drop field gone"
    "TAG_OBJECT|put notes ["
    "TAG_JSON|create collection notes"
    "TAG_GEO|create collection kinds"
    "TAG_COMPOSITES|create collection kinds"
    "TAG_NOCASE|create collection notes"
    "TAG_BESIDE|create collection notes"
)
# A write of HISTORY an older release does not read, WRITE|X.Y.Z|WORDS: its
# text, the release that reads it first, and the words (an extended regex) the
# replica of one before must stop with: the kind or tag number where the old
# binary names one -- `record kind 15`, `type tag 19` -- or `a statement
# record this version does not read` for an op. The release is there because
# the old side is one of two (compat.yml): what 1.1.0 adds is still unknown
# to 0.2.0 once 1.1.0 is the last release. Empty: every kind, tag and op this
# tree writes is 0.2.0's (kinds 1 to 14, tags 0 to 18, ops 1 to 6).
UNKNOWN_TO_OLD=()
# The graph record's version byte (vector.rs's GRAPH_VERSION*), in the same
# form. A server writes 9 into an image and 10 into its file's tail as it
# saves its graphs (`save_graphs`, under the read lock, when a graph is due:
# a server's own timing, not a write's, so REC_GRAPH's reason); 3 to 8 are
# written by no build any more. The reader of a record it does not restore
# rebuilds the graph from the documents (`restore_graph` answers None): the
# graph is derived data, never read wrong.
GRAPHS=(
    "GRAPH_VERSION|- read only: no build writes version 3 any more, and a record of it restores or is rebuilt from the documents (vector.rs's test a_flat_graph_record_restores_as_the_varint_one_did writes the older layouts with the test-only serialize_varint and restores them)"
    "GRAPH_VERSION_QUANT|- read only, as version 3's reason"
    "GRAPH_VERSION_UNLINKED|- read only, as version 3's reason"
    "GRAPH_VERSION_KEPT|- read only, as version 3's reason"
    "GRAPH_VERSION_FLAT|- read only, as version 3's reason"
    "GRAPH_VERSION_FLAT_KEPT|- read only, as version 3's reason"
    "GRAPH_VERSION_ALIASED|put docs ["
    "GRAPH_VERSION_ALIASED_KEPT|- written by a server's own timing into its file's tail (REC_GRAPH's reason), never by a write: a1's and a2's replicas take version 9 in an image, and a file's tail is read by whichever release opens it next"
)
# The byte `encode_index` writes behind a field's index (schema.rs), a
# literal and no constant: the check reads `encode_index`'s `out.push(N)`s
# and `decode_index`'s arms, requires the two to be one list, and the table
# to be it. KIND|write or reason, as FORMAT's.
INDEX_KINDS=(
    "0|create collection ledger"
    "1|create collection notes"
    "2|create collection docs"
    "3|create collection notes"
    "4|create collection notes"
    "5|create collection indexed"
    "6|create collection indexed"
    "7|create collection indexed"
    "8|create collection indexed"
    "9|create collection indexed"
    "10|create collection kinds"
    "11|create collection indexed"
)
# The codes a schema writes for a vector index's metric (`Metric::code`), its
# quantization (`Quant::code`) and a field's collation (`Collation::code`),
# literals in match arms the check reads (`from_code`'s: the reader is what
# refuses an unknown one). KIND:CODE|write or reason.
SMALL_CODES=(
    "metric:0|create collection docs"
    "metric:1|create collection indexed"
    "metric:2|create collection indexed"
    "quant:0|- never written: an index with no quantization is kind 2 and carries no quantization byte (encode_index); a 0 behind kind 5 is read as none"
    "quant:1|create collection indexed"
    "quant:2|create collection indexed"
    "collation:1|create collection kinds"
    "collation:2|create collection indexed"
)
# The replication stream's message tags (`[tag: u8][length][payload]`,
# crates/fennec-http/src/replication.rs): `b'X'` literals the primary
# writes (`message(.., b'X', ..)`) and the replica reads (`b'X' =>`, or
# `tag == b'X'` for the image it takes as it arrives), the
# two to be one list and the table to be it. The stream is the primary's
# answer to a replica, the one place a tag crosses releases.
STREAM=(
    "H|- the hello opens every stream: a1's and a2's, each way"
    "I|- a1's and a2's replicas take their image in it, each way"
    "W|- the writes after the image, each way: a1's and a2's histories"
    "K|- a primary says where its disk stands every 2 s (ALIVE): with nothing to send, and after a W while its replica is behind, which a replica of every release reads between any two messages; a3's replica waits steady at its primary's counter, the old primary to the new replica; the other way no case waits two seconds idle"
    "E|- the stream's end, text only: e's primary node closing sends it to its standby, the old to the new; the new primary's to the old replica is not driven (a2's primary is stopped after its replica)"
)
READS=(
    "get notes order id"
    "get docs select id, v, label order id"
    "get ledger order id"
    "get kinds order id"
    "call titles"
    "describe notes"
    "describe kinds"
    "statements"
    "get notes where title = 'HELLO' select id, title"
    "get notes match title 'hello' select id"
    "get docs near v [1, 0, 0.4] limit 2 select id, label"
    "get kinds order name collate tr select id, name"
    "get kinds where k1 = 2 and k2 = 'b' select id"
    "get indexed order id"
    "get indexed where code = 'b2' select id"
)

# Every read of READS at URL, one normalized answer a line: a refusal is
# `"error"`, whatever its words, so states of two versions compare; a
# score is left out (the order is the ranking) and so are a schedule's
# `next` and `last`, which the clock moves.
state() {
    local r
    for r in "${READS[@]}"; do
        q "$1" "$r" "${2:-t}" |
            jq -S -c 'if type == "object" and has("error") then "error" else . end
                | walk(if type == "object" then del(._score, .next, .last) else . end)' 2>/dev/null ||
            echo "no answer to $r"
    done
}

# until_state URL WANT [SECONDS] [TOKEN]: waits for URL's state to be WANT.
until_state() {
    local tries=$((${3:-60} * 10))
    for _ in $(seq 1 "$tries"); do
        [ "$(state "$1" "${4:-t}")" = "$2" ] && return 0
        sleep 0.1
    done
    return 1
}

# A line a binary said, without the paths this run made.
bare() { sed "s|$C/||g; s|$WORK/||g"; }

# The first line of two states that differs, each side named.
first_difference() {
    { diff <(echo "$1") <(echo "$2") || true; } |
        awk '/^[<>]/ && n < 2 { n++; print substr($0, 1, 300) }' | tr '\n' ' '
}

# answered WHAT STATE: every read of STATE was answered and none refused:
# two refusals would compare equal whatever each said.
answered() {
    local bad
    bad=$(printf '%s\n' "$2" | awk -v ORS=' ' '/^"error"$/ || /^no answer to / { n++; if (n <= 2) print NR ": " substr($0, 1, 80) }')
    [ -z "$bad" ] || fail "$1: a read was refused or not answered ($bad)"
}

# state_holds OLD NEW: every answer of OLD, an older release's, is held by
# the same answer of NEW: each key it has is there with its value (an array
# as long as it was), so a field a later release adds to `describe` or
# `statements` fails nothing, and a key that changed or is gone does. A
# state with a line that is no JSON (`no answer to ...`) holds nothing.
state_holds() {
    jq -n -e --slurpfile o <(printf '%s\n' "$1") --slurpfile n <(printf '%s\n' "$2") '
        def holds($o; $n):
            if ($o | type) == "object" then
                ($n | type) == "object" and
                    ([$o | keys_unsorted[] as $k | ($n | has($k)) and holds($o[$k]; $n[$k])] | all)
            elif ($o | type) == "array" then
                ($n | type) == "array" and ($o | length) == ($n | length) and
                    ([range(0; $o | length) | holds($o[.]; $n[.])] | all)
            else $o == $n end;
        ($o | length) == ($n | length) and ([range(0; $o | length) | holds($o[.]; $n[.])] | all)' >/dev/null 2>&1
}

# until_holds URL OLD [SECONDS] [TOKEN]: waits for URL's state to hold OLD's.
until_holds() {
    local tries=$((${3:-60} * 10))
    for _ in $(seq 1 "$tries"); do
        state_holds "$2" "$(state "$1" "${4:-t}")" && return 0
        sleep 0.1
    done
    return 1
}

# first_line CMD...: the first line CMD says, whatever its status.
first_line() {
    local o
    o=$("$@" 2>&1) || true
    printf '%s\n' "${o%%$'\n'*}"
}

# first_image DIR: the first image file of an archive, none where it has none.
first_image() {
    find "$1" -name 'image-*' | awk 'NR == 1'
}

# reaches ARCHIVE SEQ [KEY_FILE]: waits, bounded, for the new `fennec verify`
# of ARCHIVE to say it reaches change SEQ; 1, what it last said in REACHED,
# where it does not in 30 s. The output is kept whole before it is looked at:
# under pipefail, `verify | grep -q` took the SIGPIPE of a grep that had found
# its line for a failure, and its `break` was missed.
reaches() {
    for _ in $(seq 1 600); do
        REACHED=$("$NEW/fennec" verify "$1" ${3:+--key-file "$3"} 2>&1 || true)
        case $REACHED in
        *"to $2,"*) return 0 ;;
        esac
        sleep 0.05
    done
    REACHED=$(echo "$REACHED" | tail -2 | tr '\n' ' ' | bare)
    return 1
}

# verified_to ARCHIVE SEQ [KEY_FILE]: `reaches`, or the case's end.
verified_to() {
    reaches "$@" || fail "the archive $(basename "$1") did not reach change $2 in 30 s: $REACHED"
}

# history URL FROM TO [STATUS_URL]: HISTORY's writes FROM to TO
# (exclusive), URL's state after each kept in SNAP[i+1] and, with
# STATUS_URL, its change counter in PSEQ[i+1].
history() {
    local i
    for ((i = $2; i < $3; i++)); do
        w "$1" "${HISTORY[$i]}"
        SNAP[i + 1]=$(state "$1")
        if [ -n "${4:-}" ]; then
            PSEQ[i + 1]=$(seq_of "$4") || fail "no change counter from $4 after write $((i + 1))"
        fi
    done
}
SNAP=()
PSEQ=()

# written URL: every write of HISTORY sent to URL, in order, with no state
# read between: the copies that follow it are held at its end.
written() {
    local h
    for h in "${HISTORY[@]}"; do w "$1" "$h"; done
}

# until_held URL NEW [SECONDS]: waits for URL's state, an older release's,
# to be held by NEW, a state of this tree's (`state_holds`), SECONDS (60)
# by the clock: a state is a read of each of READS, so a count of tries
# would bound the wait at several times what it says.
until_held() {
    local end=$(($(date +%s) + ${3:-60}))
    while :; do
        state_holds "$(state "$1")" "$2" && return 0
        [ "$(date +%s)" -lt "$end" ] || return 1
        sleep 0.1
    done
}

# caught_up COPY PRIMARY WHAT [LOG]: waits, bounded, for COPY's replication
# status to say it is connected, `behind` 0 and at PRIMARY's change counter
# -- RELEASING.md's condition, the counter beside it so a copy that stopped
# short says so; the case's failure where it does not in 30 s, naming LOG's
# last line of a refusal where LOG, the copy's log, is given.
caught_up() {
    local s= p= end=$(($(date +%s) + 30))
    while [ "$(date +%s)" -lt "$end" ]; do
        s=$(status "$1" 2>/dev/null || true)
        p=$(seq_of "$2" 2>/dev/null || true)
        if [ -n "$p" ] &&
            echo "$s" | jq -e --argjson p "$p" '.connected == true and .behind == 0 and .seq == $p' >/dev/null 2>&1; then
            return 0
        fi
        sleep 0.05
    done
    fail "$3 is not connected, \`behind\` 0, at its primary's counter (${p:-none said}) after 30 s: its status $(echo "$s" | cut -c1-200)${4:+; its log: $(log_line "$4" 'could not\|refus\|certif\|handshake\|error')}"
}

# images_of COPY: the images COPY's replication status says it took.
images_of() {
    status "$1" | jq -er .images
}

# as_records COPY IMAGES WHAT: COPY took no image past IMAGES, the count read
# once it stood at its primary's counter before the history, so every write
# of the history reached it as a record: the copy read this tree's records,
# not an image holding them. Its reads and its counter alone do not tell --
# a copy that attaches late, or reconnects past what its primary's buffer
# kept, is sent an image and ends the same. 0.2.0 counts an image before it
# says it is connected (`Follower::session`), so the count `caught_up` leaves
# moves only with an image taken after it.
as_records() {
    local now
    now=$(images_of "$1") || fail "no image count from $3's status"
    [ "$now" = "$2" ] ||
        fail "$3 took an image during the history (\`images\` $2 before it, $now after), not every write as a record: its status $(status "$1" | cut -c1-200)"
}

# log_line LOG PATTERN: the last line of LOG matching PATTERN (grep -i),
# without the run's paths; nothing where none does, and never a failure: it
# only names what a failure says, and a grep finding nothing in a command
# substitution under `set -eE` would write a failure of its own first.
log_line() {
    { grep -i -- "$2" "$1" 2>/dev/null || true; } | tail -1 | bare
}

# tls_addr LOG PID: waits, bounded, for the server PID serving HTTPS to say
# where it listens, and gives it as https://localhost:PORT, the name the
# tests' certificate is for; the case's failure where it exits or says none.
# awk, not a pipe of greps: no line is no failure of a pipeline.
tls_addr() {
    local log=$1 pid=$2 a=
    local end=$(($(date +%s) + 30)); while [ "$(date +%s)" -lt "$end" ]; do
        a=$(awk '/listening on: https:\/\//{ match($0, /https:\/\/[^ ]*/); print substr($0, RSTART, RLENGTH); exit }' "$log" 2>/dev/null || true)
        if [ -n "$a" ]; then
            echo "https://localhost:${a##*:}"
            return 0
        fi
        kill -0 "$pid" 2>/dev/null || fail "$(basename "$log" .log) exited before it listened: $(tail -2 "$log" | tr '\n' ' ' | bare)"
        sleep 0.05
    done
    fail "$(basename "$log" .log) said no https:// address in 30 s"
}

# opened NAME BIN_DIR FILE: FILE opened by BIN_DIR's server, its state in
# OPENED; a replica's file is opened as a copy, promoted.
opened() {
    local name=$1 bin=$2 file=$3
    shift 3
    server "$name" "$bin" --file "$file" --http-token t "$@"
    OPENED=$(state "$ADDR")
    stop "$PID"
}

# copy_of FILE: a copy beside it, taken with the file closed.
copy_of() {
    cp "$1" "$1.copy.fennec"
    echo "$1.copy.fennec"
}

# --- a: replication ------------------------------------------------------------

# a1_followed PART: an old primary followed by a new replica starting from
# nothing, the primary opened again after the first HALF writes. Its ring of
# writes is empty then, so it sends an image holding them, or the records its
# file holds where it kept a time for each beside it (`<file>.times`;
# docs/design/replication.md, "A reopened primary's records"); the writes
# after come as records either way. 0.2.x keeps no times, so a1 is all there is
# of it and a1b holds that there are none to send. A release from 1.0.0-rc.1
# on keeps them: a1 takes them away, as a backup's file has none, and a1b
# leaves them, the replica then holding each write at the time its primary
# appended it at.
a1_followed() {
    local part=$1 want_images=1 from= first= times gone
    server primary "$OLD" --file "$C/p.fennec" --http-token t --replication-token r
    local P=$ADDR n=${#HISTORY[@]}
    history "$P" 0 "$HALF"
    [ "$part" = a1 ] || first=$(write_times "$P")
    stop "$PID"
    if ! old_is_02; then
        [ -s "$C/p.fennec.times" ] ||
            fail "$OLD_SAYS's primary stopped without the times of its writes ($(basename "$C/p.fennec.times"))"
        if [ "$part" = a1 ]; then
            rm "$C/p.fennec.times"
            from=", the old primary's file opened again without its times,"
        else
            want_images=0
        fi
    elif [ "$part" = a1b ] && [ -e "$C/p.fennec.times" ]; then
        fail "$OLD_SAYS's primary kept times beside its file, which no 0.2.x does"
    fi
    server primary-again "$OLD" --file "$C/p.fennec" --http-token t --replication-token r
    P=$ADDR
    [ "$part" = a1 ] || gone=$(write_times "$P")
    server replica "$NEW" --file "$C/r.fennec" --http-token t --replication-token r --replica-of "$P"
    local R=$ADDR RPID=$PID
    history "$P" "$HALF" "$n"
    local want=${SNAP[$n]} images
    answered "the old primary's reads of its own history" "$want"
    if ! until_holds "$R" "$want"; then
        fail "the new replica's reads do not hold the old primary's: $(first_difference "$want" "$(state "$R")"); its log: $(grep -m1 -i 'could not\|refus' "$C/replica.log")"
    fi
    images=$(status "$R" | jq -r .images)
    if [ "$want_images" = 1 ]; then
        [ "$images" = 1 ] ||
            fail "the new replica says it took $images images, not the one holding the first $HALF writes: $(status "$R")"
    else
        [ "$images" = 0 ] ||
            fail "the new replica says it took $images images, not the first $HALF writes as the records the old primary's file held as it was opened again, their times beside it: $(status "$R")"
        # Every write of the primary's at the primary's own time, those from
        # before its restart at the times it said of them then.
        times=$(write_times "$P")
        [ "$gone" = "$first" ] && [ "${times#"$first"}" != "$times" ] ||
            fail "$OLD_SAYS's primary opened again does not hand over its first $HALF writes at the times it appended them at: $(first_difference "$first" "$gone")"
        [ "$(write_times "$R")" = "$times" ] ||
            fail "the new replica does not hold each write at the time the old primary appended it at: $(first_difference "$times" "$(write_times "$R")")"
    fi
    stop "$RPID"
    opened reopened "$NEW" "$(copy_of "$C/r.fennec")" --promote
    state_holds "$want" "$OPENED" ||
        fail "the new replica's file, opened again, does not hold what the old primary answered: $(first_difference "$want" "$OPENED")"
    if [ "$part" = a1 ]; then
        held a1 "the new replica followed the old primary's $n writes, the first $HALF in its one image (\`images\` 1)$from and the rest as records; its reads and its file opened again are the primary's"
    elif old_is_02; then
        case $gone in
        *'no longer kept'*) ;;
        *) fail "$OLD_SAYS's primary opened again, no times kept beside its file, hands over the writes from before: $(echo "$gone" | tr '\n' ' ' | cut -c1-200)" ;;
        esac
        held a1b "$OLD_SAYS keeps no time of a write beside its file: its primary stopped with no <file>.times there and, opened again, hands over none of the first $HALF writes (\`/_changes\`: \"$gone\"), so the new replica took them in its one image (\`images\` 1), as a1's; the rest as records, its reads and its file opened again the primary's"
    else
        held a1b "the new replica followed the old primary's $n writes, the first $HALF as the records the old primary's file held as it was opened again, its times beside it: no image (\`images\` 0), and each of the $(echo "$times" | wc -l | tr -d ' ') writes \`/_changes\` hands over at the time the old primary appended it at, those from before its restart too; its reads and its file opened again are the primary's"
    fi
}

case_a1() { a1_followed a1; }
case_a1b() { a1_followed a1b; }

# unknown_entry [WRITE]: the stop words of UNKNOWN_TO_OLD's entry for WRITE --
# with none given, of its first -- where the old release does not read it; 1
# where it reads each.
unknown_entry() {
    local e at
    for e in ${UNKNOWN_TO_OLD[@]+"${UNKNOWN_TO_OLD[@]}"}; do
        at=${e#*|}
        if { [ $# = 0 ] || [ "${e%%|*}" = "$1" ]; } && old_before "${at%%|*}"; then
            echo "${at#*|}"
            return 0
        fi
    done
    return 1
}

# a2_followed PART IMAGES: case a2, its replica taking IMAGES images: 1, the
# reopened primary's file without its times (`<file>.times`), so that it has
# no record to send with a time; or 0, its times kept, so that it sends the
# records the file holds (docs/design/replication.md, "A reopened primary's
# records"). Written before a stop kept the records of a file holding a
# graph (#898), a2 alone took the image and failed from then on. A replica of
# a release from 1.0.0-rc.1 on keeps each record's time, which a2b holds of
# it: 0.2.x's times a write by its own clock, as it applies it.
a2_followed() {
    local part=$1 want=$2 how times
    server primary "$NEW" --file "$C/p.fennec" --http-token t --replication-token r
    local P=$ADDR n=${#HISTORY[@]} i
    SNAP[0]=$(state "$P")
    PSEQ[0]=$(seq_of "$P")
    history "$P" 0 "$HALF" "$P"
    stop "$PID"
    [ -s "$C/p.fennec.times" ] ||
        fail "the primary stopped without the times of its writes ($C/p.fennec.times)"
    if [ "$want" = 1 ]; then
        rm "$C/p.fennec.times"
        how="the first $HALF in its one image, the primary's file opened again without its times"
    else
        how="the first $HALF as the records the primary's file held as it was opened again, no image taken"
    fi
    server primary-again "$NEW" --file "$C/p.fennec" --http-token t --replication-token r
    P=$ADDR
    server replica "$OLD" --file "$C/r.fennec" --http-token t --replication-token r --replica-of "$P"
    local R=$ADDR RPID=$PID
    history "$P" "$HALF" "$n" "$P"
    answered "the new primary's reads of its own history" "${SNAP[$n]}"
    # Each write moved the counter, so a position names one write.
    for ((i = 1; i <= n; i++)); do
        [ "${PSEQ[$i]}" -gt "${PSEQ[$((i - 1))]}" ] ||
            fail "write $i, \`${HISTORY[$((i - 1))]}\`, left the primary's counter at ${PSEQ[$i]}: a position would name two writes"
    done
    # The replica at the primary's last position, or stopped short of it
    # and standing there (a second of the same counter after its stop).
    local at= last= steady=0 k= stopped= words
    for _ in $(seq 1 600); do
        at=$(seq_of "$R" 2>/dev/null || true)
        [ "$at" = "${PSEQ[$n]}" ] && break
        if grep -q 'could not apply' "$C/replica.log" && [ -n "$at" ] && [ "$at" = "$last" ]; then
            steady=$((steady + 1))
            if [ "$steady" -ge 20 ]; then break; fi
        else
            steady=0
        fi
        last=$at
        sleep 0.05
    done
    for ((i = 0; i <= n; i++)); do
        if [ "${PSEQ[$i]}" = "$at" ]; then
            k=$i
            break
        fi
    done
    [ -n "$k" ] ||
        fail "the old replica stands at change '$at', where no write of the primary's history ended (${PSEQ[*]}): $(grep -m1 'could not apply' "$C/replica.log" || true)"
    local got
    got=$(state "$R")
    # What the old release answers is held by the new primary's answer: a
    # key a later release adds to `describe` or `statements` is no difference.
    state_holds "$got" "${SNAP[$k]}" ||
        fail "the old replica stands where write $k left the primary, but its reads are not held by the primary's then: $(first_difference "${SNAP[$k]}" "$got")"
    if [ "$k" -lt "$n" ]; then
        stopped=$(grep -m1 'could not apply' "$C/replica.log" || true)
        words=$(unknown_entry "${HISTORY[$k]}") ||
            fail "the old replica stopped at write $((k + 1)), \`${HISTORY[$k]}\`, which UNKNOWN_TO_OLD does not name ($OLD_SAYS reads it): ${stopped:-it said nothing}"
        grep -Eq "$words" <<<"$stopped" ||
            fail "the old replica stopped at write $((k + 1)), \`${HISTORY[$k]}\`, without the words UNKNOWN_TO_OLD gives it ($words): ${stopped:-it said nothing}"
    else
        local images
        images=$(status "$R" | jq -r .images)
        [ "$images" = "$want" ] ||
            fail "the old replica says it took $images images, not $want ($how): $(status "$R")"
        if [ "$want" = 0 ] && ! old_is_02; then
            times=$(write_times "$P")
            [ "$(write_times "$R")" = "$times" ] ||
                fail "the old replica does not hold each write at the time the new primary appended it at: $(first_difference "$times" "$(write_times "$R")")"
            how="$how, each write at the time the new primary appended it at"
        fi
    fi
    stop "$RPID"
    opened reopened "$OLD" "$(copy_of "$C/r.fennec")" --promote
    [ "$OPENED" = "$got" ] ||
        fail "the old replica's file, opened by $OLD_SAYS, is not what it answered: $(first_difference "$got" "$OPENED")"
    if [ "$k" -lt "$n" ]; then
        held "$part" "the old replica stopped in UNKNOWN_TO_OLD's words at write $((k + 1)), \`${HISTORY[$k]}\` (${stopped}), its counter the primary's after write $k; its reads and its file, opened by the old binary, the primary's then"
    else
        held "$part" "the old replica followed all ${n} writes of the new primary, $how (\`images\` $want), to the primary's counter (${PSEQ[$n]}); every kind, tag and op FORMAT names is one $OLD_SAYS reads; its reads -- describe, statements, nocase, match, near among them -- and its file, opened by the old binary, the primary's"
    fi
}

case_a2() { a2_followed a2 1; }
case_a2b() { a2_followed a2b 0; }

# The answer this tree gives a read of a row nested past 64 levels, and a
# write that would decode it: compatibility.md's exception (i).
DEEP_REFUSED='{"error":"a value nests more than 64 levels deep"}'

# compacted_ok URL: a `compact` of URL answered "compaction done". The answer
# is kept whole before it is looked at (a pipe into `grep -q` ends early, and
# under pipefail the writer's SIGPIPE read as a failure).
compacted_ok() {
    local out
    out=$(q "$1" compact) || return 1
    case $out in
    *'"message":"compaction done'*) return 0 ;;
    esac
    echo "$out" | cut -c1-200 >>"$C/compact.refused.log"
    return 1
}

# answers URL QUERY WANT WHAT: QUERY's answer at URL is WANT exactly, or
# the case ends naming WHAT.
answers() {
    local got
    got=$(q "$1" "$2")
    [ "$got" = "$3" ] || fail "$4: \`$2\` answered $(echo "$got" | cut -c1-200), not $3"
}

a3_02() {
    local deep='1' i
    for ((i = 0; i < 63; i++)); do deep="[$deep]"; done
    server primary "$OLD" --file "$C/p.fennec" --http-token t --replication-token r
    local P=$ADDR
    w "$P" "create collection other (n int, s text)"
    w "$P" "put other [{n: 1, s: 'a'}, {n: 2, s: 'b'}]"
    # A field before the deep one, and one after it.
    w "$P" "create collection deep (name text, v [[json]], after int)"
    w "$P" "put deep {name: 'deep', v: [[$deep]], after: 7}"
    # And one whose deep field is the last it stores: dropping a deep field
    # reads the row only where no field is stored after it (below).
    w "$P" "create collection deeplast (name text, v [[json]])"
    w "$P" "put deeplast {name: 'last', v: [[$deep]]}"
    # The old primary reads both whole.
    q "$P" "get deep order id" | jq -e 'length == 1 and .[0].after == 7' >/dev/null ||
        fail "$OLD_SAYS does not read the row it took: $(q "$P" "get deep order id" | cut -c1-200)"
    q "$P" "get deeplast order id" | jq -e 'length == 1 and .[0].name == "last"' >/dev/null ||
        fail "$OLD_SAYS does not read the row it took, its deep field last: $(q "$P" "get deeplast order id" | cut -c1-200)"
    # Restarted, so the new replica starts from an image holding the row.
    stop "$PID"
    server primary-again "$OLD" --file "$C/p.fennec" --http-token t --replication-token r
    P=$ADDR
    local PP=$PID
    server replica "$NEW" --file "$C/r.fennec" --http-token t --replication-token r --replica-of "$P"
    local R=$ADDR RP=$PID
    w "$P" "put deep {name: 'shallow', v: [[1]], after: 8}"
    local pseq other st=
    pseq=$(seq_of "$P")
    other=$(q "$P" "get other order id")
    # Its steady state: connected, an image taken, at the primary's
    # counter, the counts the primary's (not the first "could not apply").
    for _ in $(seq 1 600); do
        st=$(status "$R" 2>/dev/null || true)
        if echo "$st" | jq -e --argjson s "$pseq" '.connected == true and .images >= 1 and .seq == $s and .behind == 0' >/dev/null 2>&1 &&
            [ "$(q "$R" "get deep count")" = '[{"count":2}]' ] &&
            [ "$(q "$R" "get other count")" = '[{"count":2}]' ]; then
            break
        fi
        st=
        sleep 0.05
    done
    [ -n "$st" ] ||
        fail "the new replica did not reach its primary's counter $pseq with an image and the counts: $(status "$R" 2>&1 | cut -c1-300); its log: $(grep -m1 'could not apply' "$C/replica.log" || true)"
    answers "$R" "get deep order id" "$DEEP_REFUSED" "the new replica's read of the deep row"
    answers "$R" "get deeplast order id" "$DEEP_REFUSED" "the new replica's read of the row whose deep field is last"
    answers "$R" "get other order id" "$other" "the new replica's other collection"
    answers "$R" "get deep where id = 2" '[{"id":2,"name":"shallow","v":[[1]],"after":8}]' "the new replica's other row"
    stop "$RP" "$PP"

    # This tree's server opening the file 0.2.0 wrote.
    server reopen "$NEW" --file "$C/p.fennec" --http-token t --replication-token r
    local N=$ADDR NP=$PID
    answers "$N" "get other order id" "$other" "another collection of the file"
    answers "$N" "get deep count" '[{"count":2}]' "the deep collection's count"
    answers "$N" "get deep where id = 2" '[{"id":2,"name":"shallow","v":[[1]],"after":8}]' "the deep collection's other row"
    answers "$N" "get deep select name order id" '[{"name":"deep"},{"name":"shallow"}]' "a field stored before the deep one"
    answers "$N" "get deep order id" "$DEEP_REFUSED" "a read decoding the deep row"
    answers "$N" "get deeplast count" '[{"count":1}]' "the count of the collection whose deep field is last"
    answers "$N" "get deeplast select name" '[{"name":"last"}]' "the field stored before the deep one, the deep one last"
    answers "$N" "del deep where id = 1" "$DEEP_REFUSED" "a del of the deep row"
    answers "$N" "set deep {name: 'x'} where id = 1" "$DEEP_REFUSED" "a set of the deep row"
    answers "$N" "create index on deep (after) @sorted" "$DEEP_REFUSED" "an index over a field after the deep one"
    answers "$N" "get deep count" '[{"count":2}]' "the count after the refused writes"
    # A backup carries the row as it is.
    "$NEW/fennec" backup "$N" "$C/backup.fennec" --token r >"$C/backup.log" 2>&1 ||
        fail "the new \`fennec backup\` of the file failed: $(tr '\n' ' ' <"$C/backup.log")"
    # A compact without dropped fields copies the row's bytes, kept across
    # a reopen.
    compacted_ok "$N" || fail "a compact of the file (no dropped field) was refused"
    stop "$NP"
    server compacted "$NEW" --file "$C/p.fennec" --http-token t
    N=$ADDR
    answers "$N" "get deep count" '[{"count":2}]' "the deep collection's count after a compact and a reopen"
    answers "$N" "get deep order id" "$DEEP_REFUSED" "the deep row after a compact and a reopen"
    answers "$N" "get other order id" "$other" "another collection after a compact and a reopen"
    # Dropping the deep field. Every skip of a dropped place goes through
    # `codec::skip_field`, which refuses a list, an object or a point at
    # depth 64 as the decoder does, so the fields stored before the dropped
    # one read and any field after it is refused in the same words: the row
    # reads, and can be deleted, only where the deep field is the last of
    # its collection. Both layouts are in the file: `deeplast` (the deep
    # field last) and `deep` (a field after it).
    answers "$N" "del deeplast where id = 1" "$DEEP_REFUSED" "a del of the row whose deep field is last, before the drop"
    w "$N" "alter collection deeplast drop field v"
    answers "$N" "get deeplast order id" '[{"id":1,"name":"last"}]' "the row whose deep field, the last stored, was dropped"
    w "$N" "alter collection deep drop field v"
    answers "$N" "get deep select name order id" '[{"name":"deep"},{"name":"shallow"}]' "a field stored before the dropped deep one"
    answers "$N" "get deep select after order id" "$DEEP_REFUSED" "a field stored after the dropped deep one"
    answers "$N" "get deep order id" "$DEEP_REFUSED" "a read of every field, one stored after the dropped deep one"
    answers "$N" "del deep where id = 1" "$DEEP_REFUSED" "a del of the row with a field after its dropped deep one"
    # A compact asked for here is answered as this release answers it, which
    # changes between releases (refused, or taken): what holds either way is
    # that every other answer of the file is what it was, so each is read
    # again, on a reopened server too.
    q "$N" compact >/dev/null || true
    stop "$PID"
    server dropped "$NEW" --file "$C/p.fennec" --http-token t
    N=$ADDR
    answers "$N" "get other order id" "$other" "another collection after a compact was asked for"
    answers "$N" "get deeplast order id" '[{"id":1,"name":"last"}]' "the readable row after a compact was asked for"
    answers "$N" "get deep select name order id" '[{"name":"deep"},{"name":"shallow"}]' "the readable fields after a compact was asked for"
    answers "$N" "get deep select after order id" "$DEEP_REFUSED" "a field after the dropped deep one, after a compact was asked for"
    # deeplast: the readable row is deleted; deep: its readable rows are out
    # (selected above), the collection dropped.
    w "$N" "del deeplast where id = 1"
    answers "$N" "get deeplast count" '[{"count":0}]' "the collection whose row was deleted"
    w "$N" "drop collection deep"
    w "$N" "drop collection deeplast"
    q "$N" collections | jq -e '[.[].name] == ["other"]' >/dev/null ||
        fail "\`drop collection deep\` left: $(q "$N" collections | cut -c1-200)"
    answers "$N" "get other order id" "$other" "another collection after the deep one was dropped"
    stop "$PID"
    server backup "$NEW" --file "$C/backup.fennec" --http-token t
    answers "$ADDR" "get deep count" '[{"count":2}]' "the backup's deep collection"
    answers "$ADDR" "get deep order id" "$DEEP_REFUSED" "the backup's deep row"
    stop "$PID"
    held a3 "a \`[[json]]\` row nested 66 levels deep, which $OLD_SAYS takes and reads: this tree's replica takes it in an image and stands steady at its primary's counter (connected, \`behind\` 0, the counts equal), and this tree's server opens the file; each reads every other collection and row, \`count\` 2 and a field stored before the deep one, answers a read of the row exactly $DEEP_REFUSED, refuses its \`del\`, its \`set\` and an index over a later field in the same words, the count still 2; a backup and a compact (no dropped field) carry the row unchanged across a reopen; with the deep field dropped, the fields stored before it read, a field stored after it is refused in the same words (its row cannot be deleted either), a row whose deep field is the last of its collection reads whole and is deleted, and every other answer is what it was after a compact was asked for"
}

# No release from 1.0.0-rc.1 on writes a row nested past 64 levels: the type
# that took one, `[[json]]`, is refused as it is declared, and a json value of
# 65 levels as it is put, by the old release and by this tree alike. The
# deepest either writes, 64, is read whole on the other: by a new replica that
# took it as a record, and by a new server over the old one's file, which sets
# and deletes the row as any.
a3_1x() {
    local deep type='a list of json is a json field holding a list'
    local value='a json value nests at most 64 levels deep' row
    local make="create collection deeper (name text, v [[json]], after int)"
    deep=$(nested 1 64)
    local put="put deep {name: 'deeper', v: [$deep], after: 9}"
    server primary "$OLD" --file "$C/p.fennec" --http-token t --replication-token r
    local P=$ADDR PP=$PID
    server copy "$NEW" --file "$C/r.fennec" --http-token t --replication-token r --replica-of "$P"
    local R=$ADDR RP=$PID
    w "$P" "create collection deep (name text, v json, after int)"
    refuses "$P" "$make" "$type" "$OLD_SAYS"
    refuses "$P" "$put" "$value" "$OLD_SAYS"
    w "$P" "put deep {name: 'deep', v: $deep, after: 7}"
    row="{\"id\":1,\"name\":\"deep\",\"v\":$deep,\"after\":"
    follows "$R" "$P" 0 "after the deep row"
    answers "$P" "get deep order id" "[${row}7}]" "$OLD_SAYS's read of the deepest row it writes"
    answers "$R" "get deep order id" "[${row}7}]" "the new replica's read of the deep row"
    stop "$RP" "$PP"
    server reopen "$NEW" --file "$C/p.fennec" --http-token t
    local N=$ADDR
    answers "$N" "get deep order id" "[${row}7}]" "the new server's read of the deep row, over the old one's file"
    refuses "$N" "$make" "$type" "this tree"
    refuses "$N" "$put" "$value" "this tree"
    w "$N" "set deep {after: 8} where id = 1"
    answers "$N" "get deep order id" "[${row}8}]" "the deep row once the new server set a field of it"
    w "$N" "del deep where id = 1"
    answers "$N" "get deep count" '[{"count":0}]' "the count once the new server deleted the deep row"
    held a3 "no row nests past 64 levels under $OLD_SAYS, as under this tree: each refuses the type \`[[json]]\` (400, \"$type\") and a json value of 65 levels (400, \"$value\"); the deepest it writes, 64, reads whole on this tree's replica, which took it as a record, and on this tree's server over its file, which set a field of the row and deleted it"
}

case_a3() { sided a3; }

a3b_02() {
    local t='int' i
    for ((i = 0; i < 65; i++)); do t="[$t]"; done
    server primary "$OLD" --file "$C/p.fennec" --http-token t
    w "$ADDR" "create collection deeptype (v $t)"
    stop "$PID"
    local rc said_
    refused_start "$C/new.log" "$NEW/fennec-server" --file "$C/p.fennec" --http 127.0.0.1:0 --http-token t
    rc=$REFUSED_RC
    said_=$(grep -m1 'could not open' "$C/new.log" | bare || true)
    [ "$rc" = 1 ] && [ "$said_" = "could not open p.fennec: corrupt: a value nests more than 64 levels deep" ] ||
        fail "the new server opening a file whose type nests 65 lists exited $rc, saying: $(tr '\n' ' ' <"$C/new.log" | bare | cut -c1-300)"
    held a3b "a file whose schema holds a type of 65 nested lists, which $OLD_SAYS takes: this tree's server refuses it at the open, exit 1, \"$said_\""
}

# No release from 1.0.0-rc.1 on makes a type of more than 64 lists, so no file
# of one is refused for it: the declaration is, 400. One of 64, the deepest it
# makes, opens on this tree and reads, its schema and a row 64 lists deep.
a3b_1x() {
    local words='a list type nests at most 64 levels' value described
    server primary "$OLD" --file "$C/p.fennec" --http-token t
    local P=$ADDR
    refuses "$P" "create collection deeper (v $(nested int 65))" "$words" "$OLD_SAYS"
    w "$P" "create collection deeptype (v $(nested int 64))"
    value=$(nested 1 64)
    w "$P" "put deeptype {v: $value}"
    described=$(q "$P" "describe deeptype")
    stop "$PID"
    server reopen "$NEW" --file "$C/p.fennec" --http-token t
    local N=$ADDR
    state_holds "$described" "$(q "$N" "describe deeptype")" ||
        fail "the new server describes the old one's type of 64 lists otherwise: $(q "$N" "describe deeptype" | cut -c1-300)"
    answers "$N" "get deeptype order id" "[{\"id\":1,\"v\":$value}]" "the new server's read of a row 64 lists deep"
    refuses "$N" "create collection deeper (v $(nested int 65))" "$words" "this tree"
    held a3b "no file of $OLD_SAYS holds a type of more than 64 nested lists: it refuses the declaration, as this tree does (400, \"$words\"); one of 64, the deepest it makes, opens on this tree's server, which describes it as it did and reads a row 64 lists deep"
}

case_a3b() { sided a3b; }

# What 0.2.x writes and this tree no longer takes, but reads: a stored
# definition holding a number past a float's range (this tree's parser refuses
# `1e400` in a new text, and reads a stored one as it did, to its digest) and
# a vector's component past an f32's (`1e39`, refused by this tree's writes,
# read as the file holds it).
a4_02() {
    server primary "$OLD" --file "$C/p.fennec" --http-token t --replication-token r
    local P=$ADDR
    local -a READS
    READS=(
        "get far order id"
        "call below"
    )
    w "$P" "create collection far (n float, v vector<3>)"
    w "$P" "put far [{n: 1, v: [1, 0, 0]}, {n: 2, v: [1e39, 0, 0]}]"
    w "$P" "create statement below() as get far select n where n < 1e400 order n"
    server replica "$NEW" --file "$C/r.fennec" --http-token t --replication-token r --replica-of "$P"
    local R=$ADDR want broken
    want=$(state "$P")
    # The old primary's own answers are no refusal: two refusals would
    # compare equal whatever each said.
    case $want in
    *'"error"'*) fail "$OLD_SAYS refused a read of what it wrote: $want" ;;
    esac
    if until_state "$R" "$want" 30; then
        # The listing's other fields may grow between releases; whether the
        # definition is marked broken may not.
        broken=$(q "$R" statements | jq -c '[.[] | select(.name == "below") | .broken]' 2>/dev/null || echo "no listing")
        if [ "$broken" != '[null]' ]; then
            differs a4 "the new replica marks the old primary's definition holding 1e400 broken: $broken"
            return 0
        fi
        held a4 "a definition holding 1e400 and a vector component of 1e39, which $OLD_SAYS takes and this tree refuses to write, followed by the new replica, read and called there as the old primary reads and calls them"
    else
        differs a4 "what $OLD_SAYS writes and this tree refuses (a definition holding 1e400, a vector component of 1e39), on the new replica: $(first_difference "$want" "$(state "$R")")"
    fi
}

# No release from 1.0.0-rc.1 on writes either: each is refused, 400, naming the
# range, and the furthest number of each kind it does take -- the largest
# `f32` in a vector, the largest float in a definition -- is followed by the
# new replica and read and called there as the old primary does.
a4_1x() {
    server primary "$OLD" --file "$C/p.fennec" --http-token t --replication-token r
    local P=$ADDR want broken
    local part="a vector's component is a number at most 3.4028235e38" number="is past a float's range"
    local -a READS
    READS=(
        "get far order id"
        "call below"
    )
    w "$P" "create collection far (n float, v vector<3>)"
    refuses "$P" "put far {n: 2, v: [1e39, 0, 0]}" "$part" "$OLD_SAYS"
    refuses "$P" "create statement past() as get far select n where n < 1e400 order n" "$number" "$OLD_SAYS"
    w "$P" "put far [{n: 1, v: [1, 0, 0]}, {n: 2, v: [3.4028235e38, 0, -3.4028235e38]}]"
    w "$P" "create statement below() as get far select n where n < 1.7976931348623157e308 order n"
    server replica "$NEW" --file "$C/r.fennec" --http-token t --replication-token r --replica-of "$P"
    want=$(state "$P")
    answered "the old primary's reads of the furthest numbers it takes" "$want"
    until_state "$ADDR" "$want" 30 ||
        fail "the furthest numbers $OLD_SAYS takes, on the new replica: $(first_difference "$want" "$(state "$ADDR")")"
    broken=$(q "$ADDR" statements | jq -c '[.[] | select(.name == "below") | .broken]' 2>/dev/null || echo "no listing")
    [ "$broken" = '[null]' ] || fail "the new replica marks the old primary's definition broken: $broken"
    held a4 "$OLD_SAYS writes no vector component of 1e39 (400, \"$part ...\") and no definition holding 1e400 (400, \"$number\"); the furthest it takes, 3.4028235e38 in a vector and 1.7976931348623157e308 in a definition, followed by the new replica, read and called there as the old primary reads and calls them"
}

case_a4() { sided a4; }

# --- b: archives ----------------------------------------------------------------

# The words 0.2.x refuses a sealed file of this tree in (version 3, whose
# magic 0.2.0 does not take, so they name no version): its `restore` of a
# backup, its `verify`, `restore` and archiver of an archive, and its `verify`
# of a backup, which takes the file for a database. b4, b5 and c3 hold its
# binaries to them, and the self-test holds RELEASING.md's and the runbook's
# paragraphs on a sealed file bound to what it is to naming each
# (`old_words_named`): a release's notes are written from them, and the first
# review found the last missing there. A release from 1.0.0-rc.1 on seals as
# version 3 itself, so b2, b4 to b6, c1 and c3 hold that each side reads, and
# goes on with, what the other sealed.
OLD_NOT_SEALED='not a sealed file'
OLD_NOT_ARCHIVE='not sealed, where the archive is'
OLD_NOT_DATABASE='invalid fennecdb signature'

# The version the old release seals a file as.
old_seals() { if old_is_02; then echo 1; else echo 3; fi; }

# archived ARCHIVE BIN_DIR OUT [ARGS...]: BIN_DIR's `fennec restore` of
# ARCHIVE into OUT, opened by BIN_DIR's server; its state in OPENED.
archived() {
    local archive=$1 bin=$2 out=$3
    shift 3
    "$bin/fennec" restore "$archive" "$out" "$@" >"$C/$(basename "$out").restore.log" 2>&1 || {
        OPENED="the restore failed: $(tr '\n' ' ' <"$C/$(basename "$out").restore.log")"
        return 0
    }
    opened "$(basename "$out" .fennec)" "$bin" "$out"
}

# The magic a sealed file starts with, its version byte as a digit; nothing
# for no file (an archive that took no image), which its case then says.
sealed_version() {
    [ -n "$1" ] && [ -f "$1" ] || return 0
    head -c 8 "$1" | od -An -c | tr -d ' \n' | sed -n 's/^FENECSL00\([0-9]\)$/\1/p'
}

# reads_archive BIN_DIR ARCHIVE NAME KEY_FILE: BIN_DIR's `fennec` verifies
# ARCHIVE and restores it, as NAME, to its end and to case_b's moment `at`,
# each restore opened by BIN_DIR's server and holding the primary's reads
# then (`want`, `moment_state`). What differs is said in the caller's `why`,
# and nothing is asked where that says something already.
reads_archive() {
    local bin=$1 archive=$2 out=$C/$3 key=$4 who
    who="the $(release_of "$bin") \`fennec\` over $(basename "$archive")"
    [ -z "$why" ] || return 0
    if ! "$bin/fennec" verify "$archive" --key-file "$key" >"$out-verify.log" 2>&1; then
        why="$who: verify refused it: $(tr '\n' ' ' <"$out-verify.log" | bare)"
        return 0
    fi
    archived "$archive" "$bin" "$out-end.fennec" --key-file "$key"
    if ! state_holds "$want" "$OPENED"; then
        why="$who, restored to its end: $(first_difference "$want" "$OPENED")"
        return 0
    fi
    archived "$archive" "$bin" "$out-at.fennec" --key-file "$key" --to "$at"
    state_holds "$moment_state" "$OPENED" ||
        why="$who, restored to $at: $(first_difference "$moment_state" "$OPENED")"
}

case_b() {
    server primary "$OLD" --file "$C/p.fennec" --http-token t --replication-token r --sync always
    local P=$ADDR
    "$OLD/fennec" key "$C/old.key" >"$C/old-key.log" 2>&1 || fail "the old \`fennec key\` made no key"
    "$NEW/fennec" key "$C/new.key" >"$C/new-key.log" 2>&1 || fail "the new \`fennec key\` made no key"
    local a
    spawn "$C/old-plain.log" "$OLD/fennec" archive "$P" "$C/old-plain" --token r --image-every 1s
    local A1=$SPAWNED
    spawn "$C/old-sealed.log" "$OLD/fennec" archive "$P" "$C/old-sealed" --token r --image-every 1s \
        --key-file "$C/old.key"
    local A2=$SPAWNED
    spawn "$C/new-plain.log" "$NEW/fennec" archive "$P" "$C/new-plain" --token r --image-every 1s
    local A3=$SPAWNED
    spawn "$C/new-sealed.log" "$NEW/fennec" archive "$P" "$C/new-sealed" --token r --image-every 1s \
        --key-file "$C/new.key"
    local A4=$SPAWNED
    for a in old-plain old-sealed new-plain new-sealed; do
        said "$C/$a.log" 'image at change' || fail "the $a archiver took no image: $(tail -2 "$C/$a.log")"
    done
    history "$P" 0 "$HALF"
    # A moment between two halves, a second and more from either.
    sleep 1.5
    local at moment_state
    at=$(date -u +%Y-%m-%dT%H:%M:%SZ)
    moment_state=${SNAP[$HALF]}
    sleep 1.5
    history "$P" "$HALF" "${#HISTORY[@]}"
    local want=${SNAP[${#HISTORY[@]}]} seq
    answered "the old primary's reads of its own history" "$want"
    answered "the old primary's reads at the moment between its halves" "$moment_state"
    seq=$(seq_of "$P")
    for a in old-plain new-plain; do
        verified_to "$C/$a" "$seq"
    done
    for a in old-sealed new-sealed; do
        local key=$C/old.key
        [ "$a" = new-sealed ] && key=$C/new.key
        verified_to "$C/$a" "$seq" "$key"
    done
    stop "$A1" "$A2" "$A3" "$A4"

    # b1: the old archiver's plain archive, read by the new `fennec`.
    local why=
    "$NEW/fennec" verify "$C/old-plain" >"$C/b1-verify.log" 2>&1 ||
        why="the new verify refused it: $(tr '\n' ' ' <"$C/b1-verify.log")"
    if [ -z "$why" ]; then
        archived "$C/old-plain" "$NEW" "$C/b1-end.fennec"
        state_holds "$want" "$OPENED" || why="restored to its end: $(first_difference "$want" "$OPENED")"
    fi
    if [ -z "$why" ]; then
        archived "$C/old-plain" "$NEW" "$C/b1-at.fennec" --to "$at"
        state_holds "$moment_state" "$OPENED" || why="restored to $at: $(first_difference "$moment_state" "$OPENED")"
    fi
    if [ -z "$why" ]; then
        held b1 "the old archiver's archive verified by the new \`fennec\`, restored to its end (change $seq) and to a moment between two writes"
    else
        differs b1 "the old archiver's archive, read by the new \`fennec\`: $why"
    fi

    # b2: the old archiver's sealed archive (version 1 of 0.2.x's, 3 of a
    # later one's), read by the new.
    why=
    local v seals
    seals=$(old_seals)
    v=$(sealed_version "$(first_image "$C/old-sealed")")
    [ "$v" = "$seals" ] || why="its image is no version $seals sealed file (version '$v')"
    if [ -z "$why" ]; then
        "$NEW/fennec" verify "$C/old-sealed" --key-file "$C/old.key" >"$C/b2-verify.log" 2>&1 ||
            why="the new verify refused it: $(tr '\n' ' ' <"$C/b2-verify.log")"
    fi
    if [ -z "$why" ]; then
        archived "$C/old-sealed" "$NEW" "$C/b2-end.fennec" --key-file "$C/old.key"
        state_holds "$want" "$OPENED" || why="restored to its end: $(first_difference "$want" "$OPENED")"
    fi
    if [ -z "$why" ]; then
        archived "$C/old-sealed" "$NEW" "$C/b2-at.fennec" --key-file "$C/old.key" --to "$at"
        state_holds "$moment_state" "$OPENED" || why="restored to $at: $(first_difference "$moment_state" "$OPENED")"
    fi
    if [ -z "$why" ]; then
        held b2 "the old archiver's sealed archive (version $v) verified and restored by the new \`fennec\`, to its end and to a moment"
    else
        differs b2 "the old archiver's sealed archive, read by the new \`fennec\`: $why"
    fi

    # b3: the new archiver's plain archive, read by the old `fennec`: no
    # format moved since the release, so it reads.
    why=
    "$OLD/fennec" verify "$C/new-plain" >"$C/b3-verify.log" 2>&1 ||
        why="the old verify refused it: $(tr '\n' ' ' <"$C/b3-verify.log")"
    if [ -z "$why" ]; then
        archived "$C/new-plain" "$OLD" "$C/b3-end.fennec"
        [ "$OPENED" = "$want" ] || why="restored to its end: $(first_difference "$want" "$OPENED")"
    fi
    if [ -z "$why" ]; then
        archived "$C/new-plain" "$OLD" "$C/b3-at.fennec" --to "$at"
        [ "$OPENED" = "$moment_state" ] || why="restored to $at: $(first_difference "$moment_state" "$OPENED")"
    fi
    if [ -z "$why" ]; then
        held b3 "the new archiver's plain archive verified and restored by the old \`fennec\`, to its end and to a moment"
    else
        differs b3 "the new archiver's plain archive, read by the old \`fennec\`: $why"
    fi

    # b4 to b6: the new archiver's sealed archive in the old release's hands,
    # each part leaving the archive as the next begins with it.
    sided b4
    sided b5
    sided b6
}

# b4: the new archiver's sealed archive is version 3, which 0.2.x's `fennec`
# refuses as RELEASING.md says ("not a sealed file", "not sealed, where the
# archive is"), writing nothing and leaving every file of the archive as it
# was; the new reads it. Words that name no version: 0.2.0 knew of no other.
b4_02() {
    local why= v verify_said= restore_said= kept left
    v=$(sealed_version "$(first_image "$C/new-sealed")")
    [ "$v" = 3 ] || why="its image is no version 3 sealed file (version '$v')"
    kept=$(sums "$C/new-sealed")
    if [ -z "$why" ]; then
        if "$OLD/fennec" verify "$C/new-sealed" --key-file "$C/new.key" >"$C/b4-verify.log" 2>&1; then
            why="the old verify read it"
        elif ! grep -qF "$OLD_NOT_ARCHIVE" "$C/b4-verify.log"; then
            why="the old verify refused it in other words: $(tr '\n' ' ' <"$C/b4-verify.log")"
        fi
        verify_said=$(grep -m1 -F "$OLD_NOT_ARCHIVE" "$C/b4-verify.log" | bare || true)
    fi
    if [ -z "$why" ]; then
        if "$OLD/fennec" restore "$C/new-sealed" "$C/b4-old.fennec" --key-file "$C/new.key" \
            >"$C/b4-restore.log" 2>&1; then
            why="the old restore read it"
        elif ! grep -qF -e "$OLD_NOT_SEALED" -e "$OLD_NOT_ARCHIVE" "$C/b4-restore.log"; then
            why="the old restore refused it in other words: $(tr '\n' ' ' <"$C/b4-restore.log")"
        elif [ -e "$C/b4-old.fennec" ]; then
            why="the old restore wrote a file"
        fi
        restore_said=$(grep -m1 -F -e "$OLD_NOT_SEALED" -e "$OLD_NOT_ARCHIVE" "$C/b4-restore.log" | bare || true)
    fi
    if [ -z "$why" ]; then
        left=$(changed_files "$kept" "$(sums "$C/new-sealed")")
        [ -z "$left" ] || why="the old verify and restore left the archive other than it was: $left"
    fi
    if [ -z "$why" ]; then
        archived "$C/new-sealed" "$NEW" "$C/b4-new.fennec" --key-file "$C/new.key"
        state_holds "$want" "$OPENED" || why="the new restore of it: $(first_difference "$want" "$OPENED")"
    fi
    if [ -z "$why" ]; then
        held b4 "the new archiver's sealed archive (version 3) refused by the old \`fennec\` as promised, in words naming no version -- verify: \"$verify_said\"; restore: \"$restore_said\", no file written, every file of the archive as it was -- and restored by the new"
    else
        differs b4 "the new archiver's sealed archive: $why"
    fi
}

# b4 of a release that seals as this tree does: it reads the archive as b3's.
b4_1x() {
    local why= v kept left
    v=$(sealed_version "$(first_image "$C/new-sealed")")
    [ "$v" = 3 ] || why="its image is no version 3 sealed file (version '$v')"
    kept=$(sums "$C/new-sealed")
    reads_archive "$OLD" "$C/new-sealed" b4-old "$C/new.key"
    if [ -z "$why" ]; then
        left=$(changed_files "$kept" "$(sums "$C/new-sealed")")
        [ -z "$left" ] || why="the old verify and restores left the archive other than it was: $left"
    fi
    reads_archive "$NEW" "$C/new-sealed" b4-new "$C/new.key"
    if [ -z "$why" ]; then
        held b4 "the new archiver's sealed archive (version 3) verified and restored by the old \`fennec\`, to its end and to a moment, every file of the archive as it was, and by the new"
    else
        differs b4 "the new archiver's sealed archive: $why"
    fi
}

# b5: 0.2.x's archiver started again on that archive, its key given -- an
# archiver rolled back after RELEASING.md's order had it upgraded -- stops of
# itself in the words its verify says (`history: not sealed, where the archive
# is`: the first file it reads), exit other than 0, every file of the archive
# as it was; it neither follows the primary nor sweeps or cuts a file it
# cannot read.
b5_02() {
    local why= kept left said_
    kept=$(sums "$C/new-sealed")
    exits "$C/b5-old-archiver.log" "$OLD/fennec" archive "$P" "$C/new-sealed" --token r --image-every 1s \
        --key-file "$C/new.key"
    said_=$(grep -m1 -F "$OLD_NOT_ARCHIVE" "$C/b5-old-archiver.log" | bare || true)
    if [ "$EXIT_RC" = 0 ]; then
        why="the old archiver exited 0: $(tr '\n' ' ' <"$C/b5-old-archiver.log" | bare)"
    elif [ -z "$said_" ]; then
        why="the old archiver stopped in other words, exit $EXIT_RC: $(tr '\n' ' ' <"$C/b5-old-archiver.log" | bare)"
    fi
    if [ -z "$why" ]; then
        left=$(changed_files "$kept" "$(sums "$C/new-sealed")")
        [ -z "$left" ] || why="the old archiver left the archive other than it was: $left"
    fi
    if [ -z "$why" ]; then
        held b5 "the old archiver started again on the new archiver's sealed archive (version 3), its key given, stopped of itself, exit $EXIT_RC: \"$said_\"; every file of the archive as it was"
    else
        differs b5 "the old archiver started again on the new archiver's sealed archive: $why"
    fi
}

# b5 of a release that seals as this tree does: an archiver goes on with what
# the other release's began -- rolled back, the old one on the new one's
# archive; upgraded, the new one on the old one's. Written to meanwhile, the
# primary is followed to its last change in each, no file of either gone, and
# both `fennec`s read both archives, to their end and to the moment before
# they changed hands: the same archive going on, not one begun beside it.
b5_1x() {
    local why= A1 A2 before_new before_old who at_hand key left
    before_new=$(sums "$C/new-sealed")
    before_old=$(sums "$C/old-sealed")
    spawn "$C/b5-old-archiver.log" "$OLD/fennec" archive "$P" "$C/new-sealed" --token r --image-every 1s \
        --key-file "$C/new.key"
    A1=$SPAWNED
    spawn "$C/b5-new-archiver.log" "$NEW/fennec" archive "$P" "$C/old-sealed" --token r --image-every 1s \
        --key-file "$C/old.key"
    A2=$SPAWNED
    w "$P" "put notes {title: 'the archivers changed hands', kind: 'open', n: 10}"
    w "$P" "del notes where n = 5"
    # case_b's, which b6 reads the archives by after this.
    want=$(state "$P")
    seq=$(seq_of "$P")
    for who in old new; do
        at_hand=$C/new-sealed key=$C/new.key left=$before_new
        [ "$who" = old ] || at_hand=$C/old-sealed key=$C/old.key left=$before_old
        if [ -z "$why" ] && ! reaches "$at_hand" "$seq" "$key"; then
            why="the $who archiver started again on $(basename "$at_hand") did not take it to change $seq in 30 s: $REACHED; its log: $(tail -2 "$C/b5-$who-archiver.log" | tr '\n' ' ' | bare)"
        fi
        left=$(changed_files "$left" "$(sums "$at_hand")")
        case " $left " in
        *' gone '*) [ -n "$why" ] || why="the $who archiver started again on $(basename "$at_hand") let go of files of it: $left" ;;
        esac
    done
    stop "$A1" "$A2"
    reads_archive "$OLD" "$C/new-sealed" b5-old-new "$C/new.key"
    reads_archive "$NEW" "$C/new-sealed" b5-new-new "$C/new.key"
    reads_archive "$OLD" "$C/old-sealed" b5-old-old "$C/old.key"
    reads_archive "$NEW" "$C/old-sealed" b5-new-old "$C/old.key"
    if [ -z "$why" ]; then
        held b5 "the old archiver started again on the new archiver's sealed archive, and the new one on the old one's, each its key given, went on with it to change $seq, no file of either gone; both archives verified and restored by the old \`fennec\` and by the new, to their end and to a moment before they changed hands"
    else
        differs b5 "an archiver going on with the other release's sealed archive: $why"
    fi
}

# b6: 0.2.x's `fennec backup` into that archive (`fennec backup <primary>
# <archive-dir>`, a base image), its key given, does not stop: knowing no
# version but its own it seals its image as version 1 beside the version 3
# files. The new `fennec` then refuses the archive naming that image in
# RELEASING.md's words (`sealed before version 3, at or past ...: no archiver
# puts it there`), writing no file, and with the image moved out of the
# directory, as those words say, verifies and restores it. Every file the
# archive held before is as it was.
b6_02() {
    local why= v kept left added= image= nv_said=
    kept=$(sums "$C/new-sealed")
    "$OLD/fennec" backup "$P" "$C/new-sealed" --token r --key-file "$C/new.key" >"$C/b6-backup.log" 2>&1 ||
        why="the old backup into the archive failed: $(tr '\n' ' ' <"$C/b6-backup.log" | bare)"
    if [ -z "$why" ]; then
        left=$(changed_files "$kept" "$(sums "$C/new-sealed")")
        added=${left#./}
        added=${added% added}
        case $left in
        *" "*" "*) why="the old backup changed more than one file of the archive: $left" ;;
        "./image-"*" added") ;;
        *) why="the old backup changed the archive other than by one image added: ${left:-nothing}" ;;
        esac
    fi
    if [ -z "$why" ]; then
        image=$C/new-sealed/$added
        v=$(sealed_version "$image")
        [ "$v" = 1 ] || why="the old backup's image, $added, is no version 1 sealed file (version '$v')"
    fi
    if [ -z "$why" ]; then
        if "$NEW/fennec" verify "$C/new-sealed" --key-file "$C/new.key" >"$C/b6-verify.log" 2>&1; then
            why="the new verify read the archive with the old backup's image in it"
        elif ! grep -q "$added: .*sealed before version 3, at or past .*no archiver puts it there" "$C/b6-verify.log"; then
            why="the new verify refused it in other words: $(tr '\n' ' ' <"$C/b6-verify.log" | bare)"
        fi
        nv_said=$(grep -o 'sealed before version 3, at or past [^:]*: no archiver puts it there' "$C/b6-verify.log" | head -1 || true)
    fi
    if [ -z "$why" ]; then
        if "$NEW/fennec" restore "$C/new-sealed" "$C/b6-new.fennec" --key-file "$C/new.key" \
            >"$C/b6-restore.log" 2>&1; then
            why="the new restore read the archive with the old backup's image in it"
        elif ! grep -q "$added: .*no archiver puts it there" "$C/b6-restore.log"; then
            why="the new restore refused it in other words: $(tr '\n' ' ' <"$C/b6-restore.log" | bare)"
        elif [ -e "$C/b6-new.fennec" ]; then
            why="the new restore wrote a file"
        fi
    fi
    if [ -z "$why" ]; then
        mkdir -p "$C/b6-moved"
        mv "$image" "$C/b6-moved/"
        left=$(changed_files "$kept" "$(sums "$C/new-sealed")")
        [ -z "$left" ] || why="with the image moved out, the archive is not what it held before the old backup: $left"
    fi
    if [ -z "$why" ]; then
        verified_to "$C/new-sealed" "$seq" "$C/new.key"
        archived "$C/new-sealed" "$NEW" "$C/b6-new.fennec" --key-file "$C/new.key"
        state_holds "$want" "$OPENED" || why="the new restore with the image moved out: $(first_difference "$want" "$OPENED")"
    fi
    if [ -z "$why" ]; then
        held b6 "the old \`fennec backup\` into the new archiver's sealed archive added one image sealed as version 1 ($added), every other file as it was; the new verify and restore refused the archive naming it (\"$nv_said\"), and with it moved out verified and restored it to change $seq"
    else
        differs b6 "the old \`fennec backup\` into the new archiver's sealed archive: $why"
    fi
}

# b6 of a release that seals as this tree does: `fennec backup` of either
# into the other's sealed archive adds one image bound to it, sealed as
# version 3, every other file as it was, and both read the archive with it.
b6_1x() {
    local why= bin who archive key kept left v
    for bin in "$OLD" "$NEW"; do
        who=$(release_of "$bin")
        archive=$C/new-sealed key=$C/new.key
        [ "$who" = old ] || archive=$C/old-sealed key=$C/old.key
        [ -z "$why" ] || break
        kept=$(sums "$archive")
        if ! "$bin/fennec" backup "$P" "$archive" --token r --key-file "$key" >"$C/b6-$who-backup.log" 2>&1; then
            why="the $who backup into $(basename "$archive") failed: $(tr '\n' ' ' <"$C/b6-$who-backup.log" | bare)"
            break
        fi
        left=$(changed_files "$kept" "$(sums "$archive")")
        case $left in
        *" "*" "*) why="the $who backup changed more than one file of $(basename "$archive"): $left" ;;
        "./image-"*" added")
            v=$(sealed_version "$archive/${left% added}")
            [ "$v" = 3 ] || why="the $who backup's image, ${left% added}, is no version 3 sealed file (version '$v')"
            ;;
        *) why="the $who backup changed $(basename "$archive") other than by one image added: ${left:-nothing}" ;;
        esac
        reads_archive "$OLD" "$archive" "b6-old-$(basename "$archive")" "$key"
        reads_archive "$NEW" "$archive" "b6-new-$(basename "$archive")" "$key"
    done
    if [ -z "$why" ]; then
        held b6 "the old \`fennec backup\` into the new archiver's sealed archive, and the new one into the old one's, each added one image sealed as version 3, every other file as it was; both archives verified and restored with it by the old \`fennec\` and by the new, to change $seq and to a moment"
    else
        differs b6 "a \`fennec backup\` into the other release's sealed archive: $why"
    fi
}

# --- c: backups and files -------------------------------------------------------

case_c() {
    server primary "$OLD" --file "$C/p.fennec" --http-token t --replication-token r
    local P=$ADDR PP=$PID
    history "$P" 0 "${#HISTORY[@]}"
    local want=${SNAP[${#HISTORY[@]}]} why= v seals
    seals=$(old_seals)
    answered "the old primary's reads of its own history" "$want"
    "$OLD/fennec" key "$C/old.key" >"$C/old-key.log" 2>&1 || fail "the old \`fennec key\` made no key"

    # c1: the old `fennec backup`, plain and sealed, opened by the new.
    "$OLD/fennec" backup "$P" "$C/backup.fennec" --token r >"$C/c1-backup.log" 2>&1 ||
        fail "the old backup failed: $(tr '\n' ' ' <"$C/c1-backup.log")"
    "$OLD/fennec" backup "$P" "$C/backup.sealed" --token r --key-file "$C/old.key" \
        >"$C/c1-sealed.log" 2>&1 || fail "the old sealed backup failed: $(tr '\n' ' ' <"$C/c1-sealed.log")"
    opened c1-open "$NEW" "$C/backup.fennec"
    state_holds "$want" "$OPENED" || why="its plain backup, opened by the new server: $(first_difference "$want" "$OPENED")"
    v=$(sealed_version "$C/backup.sealed")
    [ -n "$why" ] || [ "$v" = "$seals" ] || why="its sealed backup is no version $seals file (version '$v')"
    if [ -z "$why" ]; then
        archived "$C/backup.sealed" "$NEW" "$C/c1-sealed.fennec" --key-file "$C/old.key"
        state_holds "$want" "$OPENED" || why="its sealed backup, restored by the new \`fennec\`: $(first_difference "$want" "$OPENED")"
    fi
    if [ -z "$why" ]; then
        held c1 "the old \`fennec backup\`, plain and sealed (version $v), opened by the new server and restored by the new \`fennec\`"
    else
        differs c1 "the old \`fennec backup\`: $why"
    fi

    # c2: the old server's file, opened and written by the new, then opened
    # by the old: no feature since the release moves the file, so the
    # rollback compatibility.md promises before a feature's first use holds.
    why=
    stop "$PP"
    server new-on-old "$NEW" --file "$C/p.fennec" --http-token t
    local N=$ADDR NP=$PID after
    state_holds "$want" "$(state "$N")" || why="the new server's reads of it: $(first_difference "$want" "$(state "$N")")"
    w "$N" "put notes {title: 'by the new release', kind: 'open', n: 9}"
    w "$N" "set docs {label: 'set by the new release'} where label = 'first'"
    after=$(state "$N")
    stop "$NP"
    if [ -z "$why" ]; then
        "$NEW/fennec" verify "$C/p.fennec" >"$C/c2-verify-new.log" 2>&1 ||
            why="the new verify refused it: $(tr '\n' ' ' <"$C/c2-verify-new.log")"
    fi
    if [ -z "$why" ]; then
        "$OLD/fennec" verify "$C/p.fennec" >"$C/c2-verify-old.log" 2>&1 ||
            why="the old verify refused it: $(tr '\n' ' ' <"$C/c2-verify-old.log")"
    fi
    if [ -z "$why" ]; then
        "$NEW/fennec" types "$C/p.fennec" >"$C/c2-types-new.out" 2>"$C/c2-types-new.log" ||
            why="the new \`fennec types\` refused it: $(tr '\n' ' ' <"$C/c2-types-new.log")"
    fi
    if [ -z "$why" ]; then
        "$OLD/fennec" types "$C/p.fennec" >"$C/c2-types-old.out" 2>"$C/c2-types-old.log" ||
            why="the old \`fennec types\` refused it: $(tr '\n' ' ' <"$C/c2-types-old.log")"
    fi
    if [ -z "$why" ]; then
        opened old-again "$OLD" "$C/p.fennec"
        state_holds "$OPENED" "$after" || why="opened by the old server again: $(first_difference "$after" "$OPENED")"
    fi
    if [ -z "$why" ]; then
        held c2 "a file the old server wrote, opened and written by the new, verified and typed (\`fennec types\`) by both and opened by the old again with the new writes"
    else
        differs c2 "a file the old server wrote, then the new: $why"
    fi

    # c3: the new `fennec backup`, plain, opened by the old server; sealed
    # (version 3), refused by 0.2.x's `fennec restore` in RELEASING.md's words
    # and by its `fennec verify`, which takes a sealed backup for a database
    # and refuses its signature; neither writes a file, and the backup is as
    # it was. A later release's restores it.
    why=
    server new-primary "$NEW" --file "$C/n.fennec" --http-token t --replication-token r
    local NN=$ADDR
    SNAP=()
    history "$NN" 0 "${#HISTORY[@]}"
    want=${SNAP[${#HISTORY[@]}]}
    answered "the new primary's reads of its own history" "$want"
    "$NEW/fennec" key "$C/new.key" >"$C/new-key.log" 2>&1 || fail "the new \`fennec key\` made no key"
    "$NEW/fennec" backup "$NN" "$C/new-backup.fennec" --token r >"$C/c3-backup.log" 2>&1 ||
        fail "the new backup failed: $(tr '\n' ' ' <"$C/c3-backup.log")"
    "$NEW/fennec" backup "$NN" "$C/new-backup.sealed" --token r --key-file "$C/new.key" \
        >"$C/c3-sealed.log" 2>&1 || fail "the new sealed backup failed: $(tr '\n' ' ' <"$C/c3-sealed.log")"
    opened c3-open "$OLD" "$C/new-backup.fennec"
    state_holds "$OPENED" "$want" || why="its plain backup, opened by the old server: $(first_difference "$want" "$OPENED")"
    v=$(sealed_version "$C/new-backup.sealed")
    [ -n "$why" ] || [ "$v" = 3 ] || why="its sealed backup is no version 3 file (version '$v')"
    sided c3
}

# c3's sealed half, `why` what its plain one differed by.
c3_02() {
    local said_= verify_said= kept left
    kept=$(sums "$C/new-backup.sealed")
    if [ -z "$why" ]; then
        if "$OLD/fennec" restore "$C/new-backup.sealed" "$C/c3-old.fennec" --key-file "$C/new.key" \
            >"$C/c3-restore.log" 2>&1; then
            why="the old restore read its sealed backup"
        elif ! grep -qF "$OLD_NOT_SEALED" "$C/c3-restore.log"; then
            why="the old restore refused its sealed backup in other words: $(tr '\n' ' ' <"$C/c3-restore.log")"
        elif [ -e "$C/c3-old.fennec" ]; then
            why="the old restore wrote a file from its sealed backup"
        fi
        said_=$(grep -m1 -F "$OLD_NOT_SEALED" "$C/c3-restore.log" | bare || true)
    fi
    if [ -z "$why" ]; then
        if "$OLD/fennec" verify "$C/new-backup.sealed" --key-file "$C/new.key" >"$C/c3-verify.log" 2>&1; then
            why="the old verify passed its sealed backup"
        elif ! grep -qF "$OLD_NOT_DATABASE" "$C/c3-verify.log"; then
            why="the old verify refused its sealed backup in other words: $(tr '\n' ' ' <"$C/c3-verify.log" | bare)"
        fi
        verify_said=$(grep -m1 -F "$OLD_NOT_DATABASE" "$C/c3-verify.log" | bare || true)
    fi
    if [ -z "$why" ]; then
        left=$(changed_files "$kept" "$(sums "$C/new-backup.sealed")")
        [ -z "$left" ] || why="the old restore and verify left its sealed backup other than it was: $left"
    fi
    if [ -z "$why" ]; then
        held c3 "the new \`fennec backup\` opened by the old server; sealed (version 3), refused by the old restore as promised, in words naming no version: \"$said_\", no file written, and by the old verify, which reads it as a database: \"$verify_said\"; the backup as it was"
    else
        differs c3 "the new \`fennec backup\`: $why"
    fi
}

c3_1x() {
    local kept left
    kept=$(sums "$C/new-backup.sealed")
    if [ -z "$why" ]; then
        archived "$C/new-backup.sealed" "$OLD" "$C/c3-old.fennec" --key-file "$C/new.key"
        state_holds "$OPENED" "$want" ||
            why="its sealed backup, restored by the old \`fennec\`: $(first_difference "$want" "$OPENED")"
    fi
    if [ -z "$why" ]; then
        left=$(changed_files "$kept" "$(sums "$C/new-backup.sealed")")
        [ -z "$left" ] || why="the old restore left its sealed backup other than it was: $left"
    fi
    if [ -z "$why" ]; then
        held c3 "the new \`fennec backup\`, plain opened by the old server and sealed (version 3) restored by the old \`fennec\`, the primary's reads; the backup as it was"
    else
        differs c3 "the new \`fennec backup\`: $why"
    fi
}

# --- d: the router ----------------------------------------------------------------

# The address node N said it listens on.
node_at() { cat "$C/$1.addr"; }

# insecure_under ROUTER_BIN NODE_BIN: `--insecure` where the router is 0.2.x's
# and the nodes this tree's. They ask no data token, and such a node refuses
# what a 0.2.x router forwards it, from loopback too -- its one mark is the
# one a router listening past loopback sends -- unless it runs `--insecure`:
# what the upgrade order, routers first, never meets. A later release's router
# marks what it forwards from loopback alone, so the nodes under one run as
# they are (d1, d4, g1).
insecure_under() {
    if [ "$1" = "$OLD" ] && [ "$2" = "$NEW" ] && old_is_02; then echo --insecure; fi
}
# And what a part says where a later release's router needs none.
open_under() {
    if [ "$1" = "$OLD" ] && [ "$2" = "$NEW" ] && ! old_is_02; then
        echo "; the new nodes ask no token and run without \`--insecure\`, which a 0.2.x router's need"
    fi
}

# router_case NAME ROUTER_BIN NODE_BIN: a tenant created by ROUTER_BIN's
# router on NODE_BIN's nodes, written, copied to its replica, moved and
# deleted, each step working or refused in words.
router_case() {
    local name=$1 rbin=$2 nbin=$3 n code insecure
    insecure=$(insecure_under "$rbin" "$nbin")
    for n in n1 n2 n3; do
        server "$n" "$nbin" --dir "$C/$n" --admin-token "a$n" --replication-token r --sync always \
            ${insecure:+"$insecure"}
        echo "$ADDR" >"$C/$n.addr"
    done
    router router "$rbin" --directory "$C/router.fennec" --token root --replicas
    local RT=$ADDR
    for n in n1 n2 n3; do
        code=$(admin "$RT" PUT "/_shard/nodes/$n" "{\"addr\":\"$(node_at "$n" | sed "s|^http://||")\",\"token\":\"a$n\"}")
        case $code in
        2??) ;;
        *) fail "the router took no node $n ($code): $(cat "$C/admin.out")" ;;
        esac
    done
    code=$(admin "$RT" PUT /_shard/tenants/acme '{"node":"n1"}')
    case $code in
    2??) ;;
    *) fail "the create was refused ($code): $(cat "$C/admin.out")" ;;
    esac
    history "$RT/t/acme" 0 "${#HISTORY[@]}"
    local want=${SNAP[${#HISTORY[@]}]} rep
    answered "the reads of the tenant written through the router" "$want"
    admin "$RT" GET /_shard/tenants/acme >/dev/null
    rep=$(jq -r '.replica // .replica_on // empty' "$C/admin.out")
    [ -n "$rep" ] || fail "the tenant was given no replica: $(cat "$C/admin.out")"
    until_state "$(node_at "$rep")/t/acme" "$want" ||
        fail "the replica on $rep is not the tenant: $(first_difference "$want" "$(state "$(node_at "$rep")/t/acme")")"
    local to=
    for n in n2 n3; do
        if [ "$n" != "$rep" ]; then to=$n; fi
    done
    code=$(admin "$RT" POST /_shard/tenants/acme/move "{\"to\":\"$to\"}")
    case $code in
    2??) ;;
    *) fail "the move to $to was refused ($code): $(cat "$C/admin.out")" ;;
    esac
    admin "$RT" GET /_shard/tenants/acme >/dev/null
    jq -e --arg to "$to" '.node == $to' "$C/admin.out" >/dev/null ||
        fail "the tenant is not on $to after its move: $(cat "$C/admin.out")"
    [ "$(state "$RT/t/acme")" = "$want" ] ||
        fail "the moved tenant's reads: $(first_difference "$want" "$(state "$RT/t/acme")")"
    w "$RT/t/acme" "put notes {title: 'moved', kind: 'open', n: 6}"
    want=$(state "$RT/t/acme")
    answered "the moved tenant's reads" "$want"
    admin "$RT" GET /_shard/tenants/acme >/dev/null
    rep=$(jq -r '.replica // .replica_on // empty' "$C/admin.out")
    [ -n "$rep" ] || fail "the moved tenant has no replica: $(cat "$C/admin.out")"
    until_state "$(node_at "$rep")/t/acme" "$want" ||
        fail "the moved tenant's replica on $rep is not the tenant: $(first_difference "$want" "$(state "$(node_at "$rep")/t/acme")")"
    code=$(admin "$RT" DELETE /_shard/tenants/acme)
    [ "$code" = 204 ] || fail "the delete answered $code: $(cat "$C/admin.out")"
    for n in n1 n2 n3; do
        if [ -e "$C/$n/acme.fennec" ]; then fail "the delete left $n's acme.fennec"; fi
    done
    held "$name" "a tenant created on a node with a replica on another, its history written through the router, copied, moved to a third node with its replica following, and deleted from every node$(open_under "$rbin" "$nbin")"
}

case_d1() { router_case d1 "$OLD" "$NEW"; }
case_d2() { router_case d2 "$NEW" "$OLD"; }

# The schema d3 and d4 create a tenant with, and j4 too: collections, and a
# statement of each kind RELEASING.md's upgrade list names -- one bound to a
# collection's writes (kind 13's op 3), one run by the clock (op 4) and one
# taking a hook's events (op 6) -- which a router reads as it creates the
# tenant and its node applies as one block. Each statement is the write
# FORMAT gives its op, and each op a definition of HISTORY makes is one of
# them (`tenant_ops`, run with the tables).
TENANT_SCHEMA="create collection notes (title text nocase @hash @text, kind text @hash, n int @sorted)
create collection ledger (o int)
create statement titles() as get notes select title order n
create statement paid after set notes where new.kind = 'paid' as insert ledger {o: new.id}
create statement tidy every 1d as del notes where kind = 'gone'
create statement pushed(\$sha text from event.after) on hook gh where hook.event = 'push' as insert ledger {o: 7}"
TENANT_READS=("get notes order id" "get ledger order id" "call titles" "statements")

# A tenant's reads of TENANT_READS at URL, one normalized answer a line, as
# `state` normalizes READS'.
tenant_state() {
    local r
    for r in "${TENANT_READS[@]}"; do
        q "$1" "$r" |
            jq -S -c 'if type == "object" and has("error") then "error" else . end
                | walk(if type == "object" then del(._score, .next, .last) else . end)' 2>/dev/null ||
            echo "no answer to $r"
    done
}

# release_of BIN_DIR: `old` or `new`, the release BIN_DIR is.
release_of() {
    if [ "$1" = "$OLD" ]; then echo old; else echo new; fi
}

# schema_case NAME ROUTER_BIN SOURCE_BIN TARGET_BIN: RELEASING.md's router
# and move lines. ROUTER_BIN's router creates a tenant on SOURCE_BIN's node
# with TENANT_SCHEMA -- a router reads a tenant's schema as it creates it,
# and one from before a statement's kind refuses it (400), nothing placed --
# the tenant is written, a bound statement runs, and the tenant is moved
# onto TARGET_BIN's node -- a node from before a kind or op fails a move at
# its install, the tenant left on its source -- which answers it as its
# source did and takes a write after. Against 0.2.0 nothing in the schema
# is a kind it does not read, so each works; while UNKNOWN_TO_OLD names a
# write the part fails saying so, until its stop is written here.
schema_case() {
    local name=$1 rbin=$2 sbin=$3 tbin=$4 code want after alike=,
    if unknown_entry >/dev/null; then
        differs "$name" "UNKNOWN_TO_OLD names a write the old release does not read: this part holds the old router and node to a schema of the tree's newest statements, and is given that write's stop before it can hold them"
        return 0
    fi
    server src "$sbin" --dir "$C/src" --admin-token asrc --replication-token r $(insecure_under "$rbin" "$sbin")
    echo "$ADDR" >"$C/src.addr"
    server dst "$tbin" --dir "$C/dst" --admin-token adst --replication-token r $(insecure_under "$rbin" "$tbin")
    echo "$ADDR" >"$C/dst.addr"
    router router "$rbin" --directory "$C/router.fennec" --token root
    local RT=$ADDR n
    for n in src dst; do
        code=$(admin "$RT" PUT "/_shard/nodes/$n" "{\"addr\":\"$(node_at "$n" | sed "s|^http://||")\",\"token\":\"a$n\"}")
        case $code in
        2??) ;;
        *) fail "the router took no node $n ($code): $(cat "$C/admin.out")" ;;
        esac
    done
    code=$(admin "$RT" PUT /_shard/tenants/acme "$(jq -cn --arg s "$TENANT_SCHEMA" '{node: "src", schema: $s}')")
    case $code in
    2??) ;;
    *) fail "the router refused the tenant's schema ($code): $(head -c 300 "$C/admin.out")" ;;
    esac
    jq -e '.schema.applied == true' "$C/admin.out" >/dev/null ||
        fail "the tenant's schema was not applied: $(head -c 300 "$C/admin.out")"
    w "$RT/t/acme" "put notes [{title: 'Hello', kind: 'open', n: 1}, {title: 'two', kind: 'open', n: 2}]"
    w "$RT/t/acme" "set notes {kind: 'paid'} where title = 'HELLO'"
    want=$(tenant_state "$RT/t/acme")
    answered "the tenant's reads on its source" "$want"
    q "$RT/t/acme" "get ledger count" | jq -e '. == [{"count": 1}]' >/dev/null ||
        fail "the bound statement did not run on the source: $(q "$RT/t/acme" "get ledger order id")"
    code=$(admin "$RT" POST /_shard/tenants/acme/move '{"to":"dst"}')
    case $code in
    2??) ;;
    *) fail "the move onto $(basename "$tbin") of the other release was refused ($code): $(head -c 300 "$C/admin.out")" ;;
    esac
    # A move compares its two copies' digests before its flip, and fails where
    # they differ: a row hashed alike by both releases, where the old one
    # answers a digest, which 0.2.x does not.
    if [ "$sbin" != "$tbin" ] && ! old_is_02; then
        jq -e '.compared == true' "$C/admin.out" >/dev/null ||
            fail "the move did not compare the two releases' digests of the tenant: $(head -c 300 "$C/admin.out")"
        alike=", its copy's digest the source's (\`compared\`),"
    fi
    admin "$RT" GET /_shard/tenants/acme >/dev/null
    jq -e '.node == "dst"' "$C/admin.out" >/dev/null || fail "the tenant is not on dst after its move: $(cat "$C/admin.out")"
    # Read on dst itself, which asks no data token: its answers, held to the
    # source's by the older release's (`state_holds`).
    after=$(tenant_state "$(node_at dst)/t/acme")
    answered "the moved tenant's reads on dst" "$after"
    if [ "$tbin" = "$OLD" ]; then
        state_holds "$after" "$want"
    else
        state_holds "$want" "$after"
    fi || fail "the moved tenant's reads on dst: $(first_difference "$want" "$after")"
    w "$RT/t/acme" "set notes {kind: 'paid'} where title = 'two'"
    q "$RT/t/acme" "get ledger count" | jq -e '. == [{"count": 2}]' >/dev/null ||
        fail "the bound statement did not run on dst after the move: $(q "$RT/t/acme" "get ledger order id")"
    held "$name" "the $(release_of "$rbin") router created a tenant with a schema declaring a bound, a scheduled and a hook's statement on the $(release_of "$sbin") release's node, written there, its bound statement run; moved onto the $(release_of "$tbin") release's node$alike which answers it as its source did and runs the statement on a write after$(open_under "$rbin" "$sbin")"
}

case_d3() { schema_case d3 "$NEW" "$NEW" "$OLD"; }
case_d4() { schema_case d4 "$OLD" "$NEW" "$NEW"; }

# --- e: a rolling upgrade under writes ---------------------------------------------

# New acknowledgements each step waits for before the next, so every step
# meets writes; the writer's pause between two writes, and after a write
# not acknowledged (a refusal is no reason to spin); and the writes it may
# send at most, whose end before the case's is the case's failure.
STEP_ACKS=50
WRITER_PAUSE=0.02
REFUSED_PAUSE=0.1
WRITER_CAP=100000

# The runbook's wait between two nodes' restarts: the standby's own
# /t/<tenant>/_replication/status connected with `behind` 0, and the
# primary's listing a stream whose `sent` is its `durable`.
standby_caught_up() {
    local s= p=
    for _ in $(seq 1 1200); do
        s=$(status "$E_N2/t/acme" 2>/dev/null || true)
        p=$(status "$E_N1/t/acme" 2>/dev/null || true)
        if echo "$s" | jq -e '.connected == true and .behind == 0' >/dev/null 2>&1 &&
            echo "$p" | jq -e '.durable as $d | [.replicas[] | select(.sent == $d)] | length >= 1' >/dev/null 2>&1; then
            return 0
        fi
        sleep 0.05
    done
    fail "the standby did not catch up in 60 s ($1): the standby's status $(echo "$s" | cut -c1-200); the primary's $(echo "$p" | cut -c1-200)"
}

case_e() {
    local n1 n2 rt n1p n2p rtp p code
    server n1 "$OLD" --dir "$C/n1" --admin-token a1 --replication-token r --sync always
    n1=$ADDR n1p=$PID
    server n2 "$OLD" --dir "$C/n2" --admin-token a2 --replication-token r --replica-of "$n1"
    n2=$ADDR n2p=$PID
    router router "$OLD" --directory "$C/router.fennec" --token root
    rt=$ADDR rtp=$PID
    code=$(admin "$rt" PUT /_shard/nodes/n2 "{\"addr\":\"${n2#http://}\",\"token\":\"a2\"}")
    case $code in 2??) ;; *) fail "the router took no node n2 ($code): $(cat "$C/admin.out")" ;; esac
    code=$(admin "$rt" PUT /_shard/nodes/n1 "{\"addr\":\"${n1#http://}\",\"token\":\"a1\",\"standby\":\"n2\"}")
    case $code in 2??) ;; *) fail "the router took no node n1 ($code): $(cat "$C/admin.out")" ;; esac
    code=$(admin "$rt" PUT /_shard/tenants/acme '{"node":"n1"}')
    case $code in 2??) ;; *) fail "the create was refused ($code): $(cat "$C/admin.out")" ;; esac
    # @hash, not @unique: a seq landing twice -- a write run twice by a
    # resend -- must show as two rows, not as a refusal.
    w "$rt/t/acme" "create collection seqs (seq int @hash)"
    echo "$rt" >"$C/router.addr"
    E_N1=$n1 E_N2=$n2

    # One writer, each write a new seq, sent through whatever router.addr
    # names, classed by its answer: `ack` a 2xx (durable on the primary,
    # --sync always), `unsent` curl's exit 7 (no connection) or the router's
    # 503 saying the request was not sent (`Fennec-Unsent`), `unknown`
    # anything else (a timeout, a 502), which may have run.
    (
        trap - ERR
        set +eEu
        trap 'exit 0' TERM
        i=0
        while [ ! -e "$C/writer.stop" ] && [ "$i" -lt "$WRITER_CAP" ]; do
            i=$((i + 1))
            rm -f "$C/writer.body" "$C/writer.head"
            code=$(curl -sS --max-time 10 -o "$C/writer.body" -D "$C/writer.head" -w '%{http_code}' \
                -H 'Authorization: Bearer t' -H 'Content-Type: application/json' \
                -d "{\"query\":\"put seqs {seq: $i}\"}" "$(cat "$C/router.addr")/t/acme/query" 2>/dev/null)
            rc=$?
            body=$(head -c 160 "$C/writer.body" 2>/dev/null | tr '\n' ' ')
            if [ "$rc" = 0 ] && [ "${code#2}" != "$code" ] && grep -q '"affected":1' <<<"$body"; then
                echo "$i ack"
            elif [ "$rc" = 7 ]; then
                echo "$i unsent: no connection (curl exit 7)"
                sleep "$REFUSED_PAUSE"
            elif [ "$code" = 503 ] && { grep -qi '^fennec-unsent: *1' "$C/writer.head" 2>/dev/null ||
                grep -q 'the request was not sent' <<<"$body"; }; then
                echo "$i unsent: $body"
                sleep "$REFUSED_PAUSE"
            else
                echo "$i unknown: curl exit $rc, status $code, $body"
                sleep "$REFUSED_PAUSE"
            fi
            sleep "$WRITER_PAUSE"
        done >"$C/writer.out"
        echo done >>"$C/writer.out"
    ) &
    local writer=$!
    echo "$writer" >>"$WORK/pids"
    echo "$writer" >>"$C/pids"
    acked() { grep -c ' ack$' "$C/writer.out" 2>/dev/null || true; }
    # wait_acked WHAT: STEP_ACKS writes acknowledged after WHAT; a writer
    # gone before them fails the case, as a step that let none through does.
    wait_acked() {
        local before now
        before=$(acked)
        for _ in $(seq 1 1200); do
            now=$(acked)
            [ "$now" -ge $((before + STEP_ACKS)) ] && return 0
            kill -0 "$writer" 2>/dev/null ||
                fail "the writer is gone after $now acknowledged writes, waiting for $STEP_ACKS after $1: $(tail -2 "$C/writer.out" | tr '\n' ' ')"
            sleep 0.05
        done
        fail "$((now - before)) of $STEP_ACKS writes acknowledged in 60 s after $1: $(tail -3 "$C/writer.out" | tr '\n' ' ')"
    }
    wait_acked "the start"

    # 1. Archivers: none here. 2. The router: a router is found by its
    # tunnel's name, not its port, so it comes back on a port of its own
    # and the writer is told it.
    stop "$rtp"
    router router-new "$NEW" --directory "$C/router.fennec" --token root
    rtp=$PID rt=$ADDR
    echo "$rt" >"$C/router.addr.new"
    mv -f "$C/router.addr.new" "$C/router.addr"
    wait_acked "the router's upgrade"

    # 3. The nodes, one at a time, the standby's first, back on a port of
    # its own, its new address told to the router.
    standby_caught_up "before the standby's node"
    stop "$n2p"
    server n2-new "$NEW" --dir "$C/n2" --admin-token a2 --replication-token r --replica-of "$n1"
    n2p=$PID n2=$ADDR E_N2=$ADDR
    code=$(admin "$rt" PUT /_shard/nodes/n2 "{\"addr\":\"${n2#http://}\",\"token\":\"a2\"}")
    case $code in 2??) ;; *) fail "the router took no new address for n2 ($code): $(cat "$C/admin.out")" ;; esac
    standby_caught_up "after the standby's node's upgrade"
    wait_acked "the standby's node's upgrade"

    # The primary's node, back at its own address: its standby follows it
    # by the address it was started with (--replica-of), as a machine keeps
    # its address across a restart. Its tenant takes no write meanwhile:
    # the router answers "was not sent" (automatic failover is off unless
    # --auto-failover asks).
    standby_caught_up "before the primary's node"
    p=${n1##*:}
    stop "$n1p"
    # On Linux the port it freed is in the ephemeral range, where another
    # socket can take it before the node is back. The case keeps the address
    # (the standby follows it there) and waits, bounded, for it to be free,
    # starting the node again each time it exits saying it is in use: the
    # case is never rerun, and the wait is said on its line.
    local rebound=0 up_rc=1
    for _ in $(seq 1 100); do
        spawn "$C/n1-new.log" "$NEW/fennec-server" --http "127.0.0.1:$p" --dir "$C/n1" --admin-token a1 \
            --replication-token r --sync always
        n1p=$SPAWNED
        up_rc=0
        up "$C/n1-new.log" "$n1p" >/dev/null || up_rc=$?
        [ "$up_rc" = 0 ] && break
        if [ "$up_rc" = 1 ] && grep -qi 'address already in use\|address in use' "$C/n1-new.log"; then
            rebound=$((rebound + 1))
            wait "$n1p" 2>/dev/null || true
            sleep 0.3
            continue
        fi
        break
    done
    [ "$up_rc" = 0 ] ||
        fail "the primary's node did not come back at 127.0.0.1:$p after $rebound waits for the port (status $up_rc): $(tail -3 "$C/n1-new.log" | tr '\n' ' ' | bare)"
    wait_acked "the primary's node's upgrade"
    touch "$C/writer.stop"
    for _ in $(seq 1 600); do
        kill -0 "$writer" 2>/dev/null || break
        sleep 0.05
    done
    if kill -0 "$writer" 2>/dev/null; then fail "the writer did not stop in 30 s"; fi
    grep -qx done "$C/writer.out" || fail "the writer ended without its last line: $(tail -2 "$C/writer.out" | tr '\n' ' ')"
    standby_caught_up "the end"

    # Each class held to the rows of the primary and of the standby.
    local sent ok unsent unknown landed_unknown
    # awk, not grep: a class with no write is no failure.
    awk '$2 == "ack" { print $1 }' "$C/writer.out" | sort >"$C/acked.seqs"
    awk '$2 == "unsent:" { print $1 }' "$C/writer.out" | sort >"$C/unsent.seqs"
    awk '$2 == "unknown:" { print $1 }' "$C/writer.out" | sort >"$C/unknown.seqs"
    sent=$(grep -c '^[0-9]' "$C/writer.out" || true)
    ok=$(wc -l <"$C/acked.seqs" | tr -d ' ')
    unsent=$(wc -l <"$C/unsent.seqs" | tr -d ' ')
    unknown=$(wc -l <"$C/unknown.seqs" | tr -d ' ')
    [ "$((ok + unsent + unknown))" = "$sent" ] ||
        fail "the writer's lines do not class every write: $ok + $unsent + $unknown of $sent"
    local where count
    for where in primary standby; do
        local at=$n1
        [ "$where" = standby ] && at=$n2
        q "$at/t/acme" "get seqs select seq" | jq -r '.[].seq' | sort >"$C/$where.all" ||
            fail "the $where's rows were not read: $(q "$at/t/acme" "get seqs count" | cut -c1-200)"
        count=$(q "$at/t/acme" "get seqs count" | jq -r '.[0].count')
        [ "$(wc -l <"$C/$where.all" | tr -d ' ')" = "$count" ] ||
            fail "the $where's rows read are not its count, $count"
        [ -z "$(uniq -d "$C/$where.all")" ] ||
            fail "a seq landed twice on the $where: $(uniq -d "$C/$where.all" | head -5 | tr '\n' ' ')"
        uniq "$C/$where.all" >"$C/$where.seqs"
        [ -z "$(comm -23 "$C/acked.seqs" "$C/$where.seqs")" ] ||
            fail "$(comm -23 "$C/acked.seqs" "$C/$where.seqs" | wc -l | tr -d ' ') of $ok acknowledged writes are not on the $where: $(comm -23 "$C/acked.seqs" "$C/$where.seqs" | head -5 | tr '\n' ' ')"
        [ -z "$(comm -12 "$C/unsent.seqs" "$C/$where.seqs")" ] ||
            fail "writes the router said it did not send landed on the $where: $(comm -12 "$C/unsent.seqs" "$C/$where.seqs" | head -5 | tr '\n' ' ')"
    done
    cmp -s "$C/primary.seqs" "$C/standby.seqs" ||
        fail "the standby, caught up, does not hold the primary's rows: $(diff "$C/primary.seqs" "$C/standby.seqs" | head -4 | tr '\n' ' ')"
    local note=
    [ "$rebound" = 0 ] || note=" (the primary's node's port was taken meanwhile: waited for, $rebound times)"
    landed_unknown=$(comm -12 "$C/unknown.seqs" "$C/primary.seqs" | wc -l | tr -d ' ')
    held e "the router, the standby's node and the primary's node upgraded in turn under one writer, $STEP_ACKS writes acknowledged after each and the standby caught up (its status connected, \`behind\` 0; the primary's \`sent\` its \`durable\`) before each node: $sent writes sent, $ok acknowledged (every one on the primary and the standby), $unsent not sent (none landed), $unknown unknown ($landed_unknown landed), no seq twice. Each restart a graceful TERM: durability under a kill is the power-cut and chaos rigs', not this case's$note"
}

# --- f: a GitHub hook, and what its events are keyed by ------------------------------

# RELEASING.md: a single server whose hooks file has a `github` line saying
# `key delivery` refuses to start on the release, exit 2, naming the line;
# a tenant's `github` hook 0.2.0 saved with `key delivery` is kept, its
# events answered 409 until it is set again with `key body`, its statements
# not armed, and the node says so as it starts. On Linux the old node is
# musl, its sidecar naming the tenant's file with no birth time, and the new
# a glibc build reading one: f2 holds the set as the tenant's across the two
# (docs/design/tenants.md, a birth time held where both sides name one),
# which the first run on main found put away, every event of it 401. No
# release from 1.0.0-rc.1 on takes `key delivery`, so none keeps a set with it:
# its refusal is this tree's, in a hooks file and of a tenant, and what the
# two hold of each other's is `key body`, an event the one took known to the
# other as taken.
GH_SECRET=0123456789abcdef0123456789abcdef0123456789abcdef

# event URL BODY DELIVERY: a push GitHub signed; "<body> <status>".
event() {
    local sig
    sig=$(printf '%s' "$2" | openssl dgst -sha256 -hmac "$GH_SECRET" | sed 's/^.*= //')
    curl -sS --max-time 60 -w ' %{http_code}' -H 'Content-Type: application/json' \
        -H 'X-GitHub-Event: push' -H "X-GitHub-Delivery: $3" \
        -H "X-Hub-Signature-256: sha256=$sig" -d "$2" "$1"
}

# The statement a push runs, on a file and on a tenant.
PUSHED="create statement pushed(\$sha text from event.after) on hook gh where hook.event = 'push' as insert pushes {sha: \$sha}"

# pushed_as URL WANT WHAT: the rows the pushes wrote at URL are WANT, a list
# of their `after`s, or the caller's `why` says WHAT.
pushed_as() {
    local rows
    rows=$(q "$1" "get pushes select sha order id" | jq -c 'map(.sha)' 2>/dev/null || true)
    [ -n "$why" ] || [ "$rows" = "$2" ] || why="$3: the rows its events wrote are ${rows:-not read}, not $2"
}

# taken_event URL BODY DELIVERY WHAT: a verified event is answered 200, or the
# caller's `why` says WHAT.
taken_event() {
    local out
    [ -z "$why" ] || return 0
    out=$(event "$1" "$2" "$3" || true)
    case $out in *' 200') ;; *) why="$4 was answered $out" ;; esac
}

case_f() {
    # f1: the single server's hooks file.
    printf '%s' "$GH_SECRET" >"$C/gh.secret"
    chmod 600 "$C/gh.secret"
    echo "gh github $C/gh.secret key delivery" >"$C/hooks"
    sided f1
    sided f2
}

f1_02() {
    server old-single "$OLD" --file "$C/s.fennec" --http-token t --hooks "$C/hooks"
    stop "$PID"
    local rc said_
    refused_start "$C/new-single.log" "$NEW/fennec-server" --file "$C/s.fennec" --http 127.0.0.1:0 \
        --http-token t --hooks "$C/hooks"
    rc=$REFUSED_RC
    said_=$(grep -m1 'hooks file line 1: `key delivery` is refused' "$C/new-single.log" | bare | cut -c1-120 || true)
    if [ "$rc" = 2 ] && [ -n "$said_" ]; then
        held f1 "a hooks file's \`github\` line saying \`key delivery\`: $OLD_SAYS starts on it, the new server refuses it as promised, exit 2: \"$said_...\""
    else
        differs f1 "a hooks file's \`github\` line saying \`key delivery\`: the new server exited $rc, saying $(tr '\n' ' ' <"$C/new-single.log" | bare | cut -c1-300)"
    fi
}

# Neither server starts on `key delivery`; both do on `key body`, over one
# file: an event the old one took, GitHub sending it again to the new one, is
# known by its body and runs nothing again, and one the new took is known to
# the old one put back.
f1_1x() {
    local why= side bin said_=
    for side in old new; do
        bin=$OLD
        [ "$side" = old ] || bin=$NEW
        refused_start "$C/$side-refused.log" "$bin/fennec-server" --file "$C/s.fennec" --http 127.0.0.1:0 \
            --http-token t --hooks "$C/hooks"
        said_=$(grep -m1 'hooks file line 1: `key delivery` is refused' "$C/$side-refused.log" | bare | cut -c1-120 || true)
        [ -n "$why" ] || { [ "$REFUSED_RC" = 2 ] && [ -n "$said_" ]; } ||
            why="the $side server exited $REFUSED_RC on \`key delivery\`, saying $(tr '\n' ' ' <"$C/$side-refused.log" | bare | cut -c1-300)"
    done
    echo "gh github $C/gh.secret key body" >"$C/hooks"
    server old-body "$OLD" --file "$C/s.fennec" --http-token t --hooks "$C/hooks"
    w "$ADDR" "create collection pushes (sha text)"
    w "$ADDR" "$PUSHED"
    taken_event "$ADDR/_hooks/gh" '{"after":"aaa"}' f1-1 "an event of the old server's"
    stop "$PID"
    server new-body "$NEW" --file "$C/s.fennec" --http-token t --hooks "$C/hooks"
    taken_event "$ADDR/_hooks/gh" '{"after":"aaa"}' f1-2 "the old server's event sent again to the new one"
    taken_event "$ADDR/_hooks/gh" '{"after":"bbb"}' f1-3 "an event of the new server's"
    pushed_as "$ADDR" '["aaa","bbb"]' "over the old server's file, its event sent again"
    stop "$PID"
    server old-again "$OLD" --file "$C/s.fennec" --http-token t --hooks "$C/hooks"
    taken_event "$ADDR/_hooks/gh" '{"after":"bbb"}' f1-4 "the new server's event sent again to the old one"
    taken_event "$ADDR/_hooks/gh" '{"after":"ccc"}' f1-5 "an event of the old server's, put back"
    pushed_as "$ADDR" '["aaa","bbb","ccc"]' "the old server put back over the file, the new one's event sent again"
    stop "$PID"
    if [ -z "$why" ]; then
        held f1 "a hooks file's \`github\` line saying \`key delivery\` is refused by $OLD_SAYS as by the new server, each exit 2: \"$said_...\"; one saying \`key body\` starts both over one file, and an event either took, sent again to the other, is known to it as taken, its statement not run again"
    else
        differs f1 "a hooks file's \`github\` line: $why"
    fi
}

# hook_kept KEY: a tenant's `github` hook, its events keyed by KEY, set
# through an old router on an old node, which takes an event of it (`aaa`);
# `rt`, `rtp`, `n1` and `n1p`, the router's and the node's addresses and pids,
# are the caller's, as is `code`.
hook_kept() {
    local out
    server n1 "$OLD" --dir "$C/n1" --admin-token a1
    n1=$ADDR n1p=$PID
    router router "$OLD" --directory "$C/router.fennec" --token root
    rt=$ADDR rtp=$PID
    code=$(admin "$rt" PUT /_shard/nodes/n1 "{\"addr\":\"${n1#http://}\",\"token\":\"a1\"}")
    case $code in 2??) ;; *) fail "the router took no node ($code): $(cat "$C/admin.out")" ;; esac
    code=$(admin "$rt" PUT /_shard/tenants/acme '{"node":"n1"}')
    case $code in 2??) ;; *) fail "the create was refused ($code): $(cat "$C/admin.out")" ;; esac
    code=$(admin "$rt" PUT /_shard/tenants/acme/hooks/gh \
        "{\"scheme\":\"github\",\"secrets\":[\"$GH_SECRET\"],\"key\":\"$1\"}")
    case $code in 2??) ;; *) fail "the old router refused the hook ($code): $(cat "$C/admin.out")" ;; esac
    w "$rt/t/acme" "create collection pushes (sha text)"
    w "$rt/t/acme" "$PUSHED"
    out=$(event "$rt/t/acme/_hooks/gh" '{"after":"aaa","ref":"refs/heads/main"}' d1)
    case $out in *' 200') ;; *) fail "the old node took no event: $out" ;; esac
}

# hook_node BIN_DIR LOG: the node of `hook_kept` stopped and BIN_DIR's started
# over its directory, on a port of its own, the router told its address.
hook_node() {
    stop "$n1p"
    server "$2" "$1" --dir "$C/n1" --admin-token a1
    n1p=$PID n1=$ADDR
    code=$(admin "$rt" PUT /_shard/nodes/n1 "{\"addr\":\"${n1#http://}\",\"token\":\"a1\"}")
    case $code in 2??) ;; *) fail "the new router took no new address for n1 ($code): $(cat "$C/admin.out")" ;; esac
}

# hook_upgraded: `hook_kept`'s router and then its node upgraded in turn.
hook_upgraded() {
    stop "$rtp"
    router router-new "$NEW" --directory "$C/router.fennec" --token root
    rtp=$PID rt=$ADDR
    hook_node "$NEW" n1-new
}

# hook_set: `hook_kept`'s tenant's hooks as the router lists them.
hook_set() {
    curl -sS --max-time 30 -H 'Authorization: Bearer root' "$rt/_shard/tenants/acme/hooks" | jq -S -c .hooks 2>/dev/null || true
}

# f2: a tenant's hook, set on the old node; the router and then the node
# upgraded in turn, each on a port of its own, the router told the node's new
# address. Of 0.2.x the hook says `key delivery`, which its node kept.
f2_02() {
    local n1 n1p rt rtp code out why= refused listing armed
    hook_kept delivery
    hook_upgraded

    refused=$(event "$rt/t/acme/_hooks/gh" '{"after":"bbb","ref":"refs/heads/main"}' d2 || true)
    case $refused in
    *'set again with `key body`'*' 409') ;;
    *) why="its verified event was answered $refused" ;;
    esac
    [ -n "$why" ] || [ "$(q "$rt/t/acme" "get pushes count" | jq -r '.[0].count' 2>/dev/null || true)" = 1 ] ||
        why="the refused event wrote: $(q "$rt/t/acme" "get pushes")"
    [ -n "$why" ] || grep -q 'was set with `key delivery`' "$C/n1-new.log" ||
        why="the upgraded node said nothing of the hook as it started: $(tail -3 "$C/n1-new.log" | tr '\n' ' ')"
    listing=$(curl -sS -H 'Authorization: Bearer root' "$rt/_shard/tenants/acme/hooks" || true)
    [ -n "$why" ] || echo "$listing" | jq -e '.hooks[0].key == "delivery"' >/dev/null 2>&1 ||
        why="its listing does not say \"key\":\"delivery\": $listing"
    armed=$(q "$rt/t/acme" "statements" | jq -c '[.[] | select(.name == "pushed") | .armed]' 2>/dev/null ||
        echo "a listing that is no list: $(q "$rt/t/acme" statements | cut -c1-200)")
    [ -n "$why" ] || [ "$armed" = '[false]' ] || why="its statement's \`armed\` is $armed"
    if [ -z "$why" ]; then
        code=$(admin "$rt" PUT /_shard/tenants/acme/hooks/gh "{\"scheme\":\"github\",\"secrets\":[\"$GH_SECRET\"],\"key\":\"body\"}")
        case $code in 2??) ;; *) why="setting it again with \`key body\` was refused ($code): $(cat "$C/admin.out")" ;; esac
    fi
    if [ -z "$why" ]; then
        out=$(event "$rt/t/acme/_hooks/gh" '{"after":"bbb","ref":"refs/heads/main"}' d3 || true)
        case $out in *' 200') ;; *) why="the redelivery after \`key body\` was answered $out" ;; esac
        [ -n "$why" ] || [ "$(q "$rt/t/acme" "get pushes count" | jq -r '.[0].count' 2>/dev/null || true)" = 2 ] ||
            why="the redelivery wrote nothing: $(q "$rt/t/acme" "get pushes")"
    fi
    if [ -z "$why" ]; then
        held f2 "a tenant's \`github\` hook the old node kept with \`key delivery\`: after the router and the node were upgraded its verified event was refused as promised (409, \"$(echo "${refused% *}" | jq -r .error 2>/dev/null | cut -c1-60)...\"), nothing written, the node's log naming it, its listing \"key\":\"delivery\" and its statement not armed; set again with \`key body\`, the redelivery was taken"
    else
        differs f2 "a tenant's \`github\` hook kept with \`key delivery\`: $why"
    fi
}

# f2 of a release from 1.0.0-rc.1 on: its router refuses the set 0.2.x kept,
# the one there kept as it was, and a set with `key body` is one node's as the
# other's: the old one's over the upgrade, and the new one's, its secret
# another, over the node put back.
f2_1x() {
    local n1 n1p rt rtp code why= kept listed said_ second=fedcba9876543210fedcba9876543210fedcba9876543210
    hook_kept body
    code=$(admin "$rt" PUT /_shard/tenants/acme/hooks/gh \
        "{\"scheme\":\"github\",\"secrets\":[\"$GH_SECRET\"],\"key\":\"delivery\"}")
    said_=$(jq -r .error "$C/admin.out" 2>/dev/null | grep -o 'hook `gh`: `key delivery` is refused' || true)
    [ "$code" = 400 ] && [ -n "$said_" ] ||
        why="the old router answered a set with \`key delivery\` $code: $(head -c 300 "$C/admin.out")"
    kept=$(hook_set)
    [ -n "$why" ] || jq -e 'map(.key) == ["body"]' <<<"$kept" >/dev/null 2>&1 ||
        why="the refused set left another than was there: $kept"

    hook_upgraded
    listed=$(hook_set)
    [ -n "$why" ] || [ "$listed" = "$kept" ] || why="the upgraded node lists $listed where the old one kept $kept"
    [ -n "$why" ] || q "$rt/t/acme" statements | jq -e '[.[] | select(.name == "pushed") | .armed] == [true]' >/dev/null 2>&1 ||
        why="its statement is not armed on the upgraded node: $(q "$rt/t/acme" statements | cut -c1-300)"
    taken_event "$rt/t/acme/_hooks/gh" '{"after":"aaa","ref":"refs/heads/main"}' d2 "the old node's event sent again to the upgraded one"
    taken_event "$rt/t/acme/_hooks/gh" '{"after":"bbb","ref":"refs/heads/main"}' d3 "an event under the set the old node kept"
    pushed_as "$rt/t/acme" '["aaa","bbb"]' "the node upgraded, its event from before sent again"

    code=$(admin "$rt" PUT /_shard/tenants/acme/hooks/gh "{\"scheme\":\"github\",\"secrets\":[\"$second\"],\"key\":\"body\"}")
    case $code in 2??) ;; *) [ -n "$why" ] || why="the upgraded router refused the hook a second secret ($code): $(cat "$C/admin.out")" ;; esac
    hook_node "$OLD" n1-back
    GH_SECRET=$second taken_event "$rt/t/acme/_hooks/gh" '{"after":"ccc","ref":"refs/heads/main"}' d4 "an event under the set the new node kept, the old one put back"
    pushed_as "$rt/t/acme" '["aaa","bbb","ccc"]' "the old node put back over the new one's set"
    if [ -z "$why" ]; then
        held f2 "a tenant's \`github\` hook: $OLD_SAYS's router refuses it \`key delivery\` (400, \"$said_\"), the set there as it was; one with \`key body\` the old node kept is the upgraded node's, listed alike, its statement armed, an event from before the upgrade known as taken and a new one run; and one the new node kept, its secret another, is the old node's put back over its directory, an event under it taken and run"
    else
        differs f2 "a tenant's \`github\` hook with \`key body\`: $why"
    fi
}

# --- g: a node recorded at https:// ---------------------------------------------

# https_case NAME ROUTER_BIN NODE_BIN: a node serving HTTPS, recorded at its
# https:// address by a router of the other release, which dials it over TLS.
https_case() {
    local name=$1 rbin=$2 nbin=$3 certs=$ROOT/crates/fennec-http/tests/certs url code insecure
    insecure=$(insecure_under "$rbin" "$nbin")
    spawn "$C/node.log" "$nbin/fennec-server" --dir "$C/node" --http 127.0.0.1:0 --admin-token atls \
        --tls-cert "$certs/server.pem" --tls-key "$certs/server.key" ${insecure:+"$insecure"}
    url=$(tls_addr "$C/node.log" "$SPAWNED") || exit 1
    router router "$rbin" --directory "$C/router.fennec" --token root --tls-ca "$certs/ca.pem"
    local rt=$ADDR
    code=$(admin "$rt" PUT /_shard/nodes/t1 "{\"addr\":\"$url\",\"token\":\"atls\"}")
    case $code in 2??) ;; *) fail "the router took no https:// node ($code): $(cat "$C/admin.out")" ;; esac
    code=$(admin "$rt" PUT /_shard/tenants/secure '{"node":"t1"}')
    case $code in 2??) ;; *) fail "no tenant on the https:// node ($code): $(cat "$C/admin.out")" ;; esac
    history "$rt/t/secure" 0 "${#HISTORY[@]}"
    local want=${SNAP[${#HISTORY[@]}]}
    case $want in
    *'"error"'*) fail "a read through the router to the https:// node was refused: $want" ;;
    esac
    code=$(admin "$rt" DELETE /_shard/tenants/secure)
    [ "$code" = 204 ] || fail "the delete answered $code: $(cat "$C/admin.out")"
    held "$name" "a node serving HTTPS, recorded at https://, a tenant on it created, written, read and deleted through the router over TLS$(open_under "$rbin" "$nbin")"
}

case_g1() { https_case g1 "$OLD" "$NEW"; }
case_g2() { https_case g2 "$NEW" "$OLD"; }

# g3: RELEASING.md's HTTPS paragraph, whose last line is a replica's: a
# server from before that dialing refuses to follow an https:// primary and
# takes nothing (upgrade-order.sh drives it against its base), and the last
# release, which dials HTTPS, must follow one. This tree's file server
# serving HTTPS alone (`--tls-cert`), the release's started on it beside
# (`--replica-of https://localhost:PORT`, the tests' CA its `--tls-ca`) and
# at its counter before the history, which reaches it as records over TLS
# (`as_records`): its reads held by the primary's, connected, `behind` 0, at
# the primary's counter.
case_g3() {
    local certs=$ROOT/crates/fennec-http/tests/certs P R want images
    # The primary answers HTTPS alone, so every curl of the case trusts the
    # tests' CA, as the replica is told to by --tls-ca.
    export CURL_CA_BUNDLE=$certs/ca.pem
    spawn "$C/primary.log" "$NEW/fennec-server" --file "$C/p.fennec" --http 127.0.0.1:0 --http-token t \
        --replication-token r --tls-cert "$certs/server.pem" --tls-key "$certs/server.key"
    P=$(tls_addr "$C/primary.log" "$SPAWNED") || exit 1
    server replica "$OLD" --file "$C/r.fennec" --http-token t --replication-token r --replica-of "$P" \
        --tls-ca "$certs/ca.pem"
    R=$ADDR
    caught_up "$R" "$P" "the old replica of the https:// primary, before the history," "$C/replica.log"
    images=$(images_of "$R")
    written "$P"
    want=$(state "$P")
    answered "the https:// primary's reads of its own history" "$want"
    until_held "$R" "$want" ||
        fail "the old replica of the https:// primary does not hold its reads: $(first_difference "$want" "$(state "$R")"); its log: $(log_line "$C/replica.log" 'could not\|refus\|certif\|handshake\|error')"
    caught_up "$R" "$P" "the old replica of the https:// primary"
    as_records "$R" "$images" "the old replica of the https:// primary"
    held g3 "the old replica followed a new primary serving HTTPS alone, at https://localhost (--replica-of, the tests' CA its --tls-ca), through all ${#HISTORY[@]} writes, each a record over TLS (\`images\` $images throughout): its reads held by the primary's, connected, \`behind\` 0, at the primary's counter ($(seq_of "$P"))"
}

# g4: the same line for a node's tenant: this tree's router (`--replicas`)
# and node serving HTTPS, recorded at https://, the tenant's replica placed
# on a node of the release in the clear, which dials its primary's address
# as the router hands it over, the tests' CA its `--tls-ca`; at its counter
# before the history, which reaches it as records, as g3's.
case_g4() {
    local certs=$ROOT/crates/fennec-http/tests/certs url rt code rep want images
    export CURL_CA_BUNDLE=$certs/ca.pem
    spawn "$C/p.log" "$NEW/fennec-server" --dir "$C/p" --http 127.0.0.1:0 --admin-token ap --replication-token r \
        --tls-cert "$certs/server.pem" --tls-key "$certs/server.key"
    url=$(tls_addr "$C/p.log" "$SPAWNED") || exit 1
    server c "$OLD" --dir "$C/c" --admin-token ac --replication-token r --tls-ca "$certs/ca.pem"
    echo "$ADDR" >"$C/c.addr"
    router router "$NEW" --directory "$C/router.fennec" --token root --replicas --tls-ca "$certs/ca.pem"
    rt=$ADDR
    code=$(admin "$rt" PUT /_shard/nodes/p "{\"addr\":\"$url\",\"token\":\"ap\"}")
    case $code in 2??) ;; *) fail "the router took no https:// node ($code): $(cat "$C/admin.out")" ;; esac
    code=$(admin "$rt" PUT /_shard/nodes/c "{\"addr\":\"$(node_at c | sed 's|^http://||')\",\"token\":\"ac\"}")
    case $code in 2??) ;; *) fail "the router took no node c ($code): $(cat "$C/admin.out")" ;; esac
    code=$(admin "$rt" PUT /_shard/tenants/secure '{"node":"p"}')
    case $code in 2??) ;; *) fail "no tenant on the https:// node ($code): $(cat "$C/admin.out")" ;; esac
    admin "$rt" GET /_shard/tenants/secure >/dev/null
    rep=$(jq -r '.replica // .replica_on // empty' "$C/admin.out")
    [ "$rep" = c ] || fail "the tenant's replica is on '$rep', not on the old node c: $(cat "$C/admin.out")"
    caught_up "$(node_at c)/t/secure" "$url/t/secure" "the old node's replica of the tenant on the https:// node, before the history," "$C/c.log"
    images=$(images_of "$(node_at c)/t/secure")
    written "$rt/t/secure"
    want=$(state "$rt/t/secure")
    answered "the https:// node's reads of its tenant" "$want"
    until_held "$(node_at c)/t/secure" "$want" ||
        fail "the old node's replica of the tenant on the https:// node does not hold its reads: $(first_difference "$want" "$(state "$(node_at c)/t/secure")"); its log: $(log_line "$C/c.log" 'could not\|refus\|certif\|handshake\|error')"
    caught_up "$(node_at c)/t/secure" "$url/t/secure" "the old node's replica of the tenant on the https:// node"
    as_records "$(node_at c)/t/secure" "$images" "the old node's replica of the tenant on the https:// node"
    held g4 "a tenant's replica placed by this tree's router on a node of the release, its primary a node of this tree's recorded at https://: followed over TLS (the tests' CA its --tls-ca) through all ${#HISTORY[@]} writes, each a record (\`images\` $images throughout), its reads held by the primary's, connected, \`behind\` 0, at its counter"
}

# --- h: a dropped field across a compact -----------------------------------------

# compatibility.md, "A 0.2.0 node and a compact": every release from 0.1.7 to
# 0.2.0 takes a dropped field's places out of the documents at a compact and
# tells no copy; this tree's compact keeps every place. The two releases
# beside each other meet it both ways round. h1 and h2: the old primary's
# compact took the places out, and this tree's copy reads each write as it
# was made, so it refuses the first one made by other places than it holds,
# by name, takes an image of its primary and holds the primary's rows from
# there -- no value read a field off reaches it. h3 and h4: this tree's
# primary keeps the places through its compact, and the old copy applies its
# writes by them for as long as it does not compact itself (`--auto-compact
# off`, h3); the one whose own compaction runs (h4) took the places out of
# its documents and reads the next write a field late, with nothing to tell
# it, and from the primary's next `alter`, whose record hands it the schema
# with the place again, that write right and the rows its compact rewrote a
# field early -- the window compatibility.md closes by its rule (drop no
# field until every node runs this release), asserted here as it is written
# there so that a change to it shows.
#
# A release from 1.0.0-rc.1 on keeps every place at a compact, as this tree
# does, so against one the four hold the window gone: the same drops, compacts
# and writes, and a copy that agrees with its primary after each, both ways
# round, every write landing as a record -- h1's and h2's refusals never come
# and take no image, and h4's copy, its own compaction run, reads as its
# primary does.
#
# `x` holds two fields after the dropped one, so a write made after a
# stripping compact holds a value less than the other side's places. `y`'s
# dropped field is its last, a place a write leaves out on both sides: the
# writes agree, and the copy tells at the primary's next `alter` instead.
X_ONE='{"id":1,"a":1,"c":3,"d":4}'
X_TWO='{"id":2,"a":5,"c":6,"d":7}'
X_THREE='{"id":3,"a":10,"c":30,"d":40}'
# The same write read a field late: `d`'s value where `c`'s is, as a copy
# that took the place out reads a document holding it.
X_LATE='{"id":3,"a":10,"c":null,"d":30}'
# `x` after the primary's `alter collection x add field e int`, as the
# primary answers it, and as a copy does that took the place out and was
# handed the schema holding it again by the alter's record: the rows its
# compact rewrote read a field early, `c` holding `d`'s value and `d` none,
# and the write it read late reads right.
X_ALTERED='[{"id":1,"a":1,"c":3,"d":4,"e":null},{"id":2,"a":5,"c":6,"d":7,"e":null},{"id":3,"a":10,"c":30,"d":40,"e":null}]'
X_EARLY='[{"id":1,"a":1,"c":4,"d":null,"e":null},{"id":2,"a":5,"c":7,"d":null,"e":null},{"id":3,"a":10,"c":30,"d":40,"e":null}]'

# follows COPY PRIMARY IMAGES WHEN: waits, bounded, for COPY to stand at
# PRIMARY's change counter, connected and `behind` 0, having taken IMAGES
# images in all: one more is a copy seeded again where none was promised,
# one less a refusal that never came.
follows() {
    local st= pseq
    pseq=$(seq_of "$2") || fail "the primary said no change counter $4"
    for _ in $(seq 1 600); do
        st=$(status "$1" 2>/dev/null || true)
        if echo "$st" | jq -e --argjson s "$pseq" --argjson i "$3" \
            '.connected == true and .behind == 0 and .seq == $s and .images == $i' >/dev/null 2>&1; then
            return 0
        fi
        sleep 0.05
    done
    fail "the copy does not stand at its primary's counter $pseq with $3 image(s) taken, $4: $(echo "$st" | cut -c1-300); its log: $(grep 'could not apply' "$C/copy.log" | tail -1 | cut -c1-200 || true)"
}

# both PRIMARY COPY QUERY WANT WHEN: QUERY answered WANT, to the byte, by
# the primary and by its copy.
both() {
    answers "$1" "$3" "$4" "the primary's rows $5"
    answers "$2" "$3" "$4" "the copy's rows $5"
}

# moved COPY COLLECTION: the copy's log names COLLECTION as one whose fields
# its primary's writes moved, the words a copy refuses such a write in. A
# copy that says nothing has read the write: what it answers is said.
moved() {
    said "$C/copy.log" "could not apply a write: .*the primary's writes moved the fields of \`$2\`" ||
        fail "the copy did not refuse its primary's write of \`$2\` by name (\"the primary's writes moved the fields of \`$2\`\") in 30 s: it answers $(q "$1" "get $2 order id" | cut -c1-200), and its log says $(grep 'could not apply' "$C/copy.log" | tail -1 | cut -c1-200 || echo nothing of a write it could not apply)"
}

# old_primary_dropped NAME [first]: the old release's primary and a copy of
# this tree across a drop, the primary's compact and a write, in both
# layouts; with `first`, the copy compacts before its primary does. The images
# the copy has taken are counted throughout: one at the write past 0.2.x's
# compact and one more at its alter, none under a later release.
old_primary_dropped() {
    local name=$1 first=${2:-} P R RP want other of_x=1 of_y=2
    old_is_02 || of_x=0 of_y=0
    local -a READS
    READS=(
        "get x order id"
        "get y order id"
    )
    server primary "$OLD" --file "$C/p.fennec" --http-token t --replication-token r
    P=$ADDR
    server copy "$NEW" --file "$C/r.fennec" --http-token t --replication-token r --replica-of "$P"
    R=$ADDR RP=$PID

    w "$P" "create collection x (a int, b int, c int, d int)"
    w "$P" "put x {a: 1, b: 2, c: 3, d: 4}"
    w "$P" "alter collection x drop field b"
    follows "$R" "$P" 0 "after the drop"
    both "$P" "$R" "get x order id" "[$X_ONE]" "after the drop"
    if [ -n "$first" ]; then
        compacted_ok "$R" || fail "the copy's own compact was refused: $(cat "$C/compact.refused.log")"
        both "$P" "$R" "get x order id" "[$X_ONE]" "after the copy's compact"
    fi
    # A write the primary makes before its compact holds a value at every
    # place: it lands as a record, the copy having compacted or not -- this
    # tree's compact took no place out, or the copy would refuse this
    # write, a value over.
    w "$P" "put x {a: 5, c: 6, d: 7}"
    follows "$R" "$P" 0 "after a write between the drop and the primary's compact"
    both "$P" "$R" "get x order id" "[$X_ONE,$X_TWO]" "after a write between the drop and the primary's compact"
    compacted_ok "$P" || fail "$OLD_SAYS refused a compact: $(cat "$C/compact.refused.log")"
    # A compact is no record: the copy stands where it stood.
    follows "$R" "$P" 0 "after the primary's compact"
    both "$P" "$R" "get x order id" "[$X_ONE,$X_TWO]" "after the primary's compact"
    # The write past the compact: a value less than the copy's places, where
    # the compact took one out.
    w "$P" "put x {a: 10, c: 30, d: 40}"
    if old_is_02; then moved "$R" x; fi
    follows "$R" "$P" "$of_x" "after the write its primary made past its compact"
    both "$P" "$R" "get x order id" "[$X_ONE,$X_TWO,$X_THREE]" "after the write past the compact"

    # The dropped field last. The copy follows these by records, from the
    # image it took where it took one: it holds `y`'s dropped place until
    # 0.2.x's next alter.
    w "$P" "create collection y (a int, c int, z int)"
    w "$P" "put y {a: 1, c: 3, z: 9}"
    w "$P" "alter collection y drop field z"
    follows "$R" "$P" "$of_x" "after the drop of a last field"
    both "$P" "$R" "get y order id" '[{"id":1,"a":1,"c":3}]' "after the drop of a last field"
    if [ -n "$first" ]; then
        compacted_ok "$R" || fail "the copy's own compact was refused, a last field dropped: $(cat "$C/compact.refused.log")"
    fi
    compacted_ok "$P" || fail "$OLD_SAYS refused a compact, a last field dropped: $(cat "$C/compact.refused.log")"
    both "$P" "$R" "get y order id" '[{"id":1,"a":1,"c":3}]' "after the compact, a last field dropped"
    w "$P" "put y {a: 10, c: 30}"
    follows "$R" "$P" "$of_x" "after a write past the compact, a last field dropped"
    both "$P" "$R" "get y order id" '[{"id":1,"a":1,"c":3},{"id":2,"a":10,"c":30}]' "after a write past the compact, a last field dropped"
    w "$P" "alter collection y add field e int"
    if old_is_02; then moved "$R" y; fi
    follows "$R" "$P" "$of_y" "after its primary's alter past the compact"
    w "$P" "put y {a: 100, c: 300, e: 500}"
    follows "$R" "$P" "$of_y" "after a write past the alter"
    both "$P" "$R" "get y order id" '[{"id":1,"a":1,"c":3,"e":null},{"id":2,"a":10,"c":30,"e":null},{"id":3,"a":100,"c":300,"e":500}]' "after the alter and a write"
    both "$P" "$R" "get x order id" "[$X_ONE,$X_TWO,$X_THREE]" "at the end"
    # Nothing else was refused -- of a later release, nothing at all -- and
    # the file the images or the records landed in reads the same.
    other=$(grep 'could not apply' "$C/copy.log" || true)
    if old_is_02; then other=$(grep -v 'moved the fields of `[xy]`' <<<"$other" || true); fi
    other=$(head -1 <<<"$other" | cut -c1-200)
    [ -z "$other" ] || fail "the copy refused something else of its primary's: $other"
    want=$(state "$P")
    answered "the old primary's reads at the end" "$want"
    stop "$RP"
    opened reopened "$NEW" "$(copy_of "$C/r.fennec")" --promote
    state_holds "$want" "$OPENED" ||
        fail "the copy's file, opened again, does not hold what the old primary answered: $(first_difference "$want" "$OPENED")"
    if ! old_is_02; then
        held "$name" "a field dropped on $OLD_SAYS's primary${first:+, the new copy compacting before its primary each time}: its compact keeps the dropped field's place, so the copy applied each write by the places both hold, two fields after the dropped one (\`x\`) and none (\`y\`), and the primary's next \`alter\`, all as records: nothing refused, no image taken (\`images\` 0); the primary's rows and the copy's the same after each drop, compact, write and alter, and the copy's file opened again the primary's"
        return 0
    fi
    held "$name" "a field dropped on $OLD_SAYS's primary${first:+, the new copy compacting before its primary each time}: a write before the primary's compact landed as a record; the first write past the compact, a value less than the copy's places, was refused by name (\"the primary's writes moved the fields of \`x\`\") and the copy took an image; the dropped field last, the write past the compact read alike on both and the primary's next \`alter\` was refused by name instead (\`y\`), an image again (\`images\` 2 in all); the primary's rows and the copy's the same after each drop, compact and write, and the copy's file opened again the primary's"
}

case_h1() { old_primary_dropped h1; }
case_h2() { old_primary_dropped h2 first; }

# The dead bytes the old release's own compaction waits for -- half the file
# and 64 MB (`--auto-compact`'s default, looked for every 5 s, on a replica
# too), which no flag lowers -- made beside `x`: CHURN_ROWS rows of
# CHURN_PAD bytes, written over CHURN_PASSES times, a mebibyte dead a pass.
# A row a statement: `w` hands curl its body as one argument, and Linux
# gives an argument 128 KiB. The copy is waited for every CHURN_STEP passes:
# a primary keeps 64 MiB of writes for a copy behind and sends one further
# behind an image, which holds nothing dead -- a copy that fell that far
# back under a loaded machine would never compact, and the case would fail
# for the machine's speed.
CHURN_ROWS=16
CHURN_PAD=65536
CHURN_PASSES=72
CHURN_STEP=16
CHURN_FLOOR=$((64 << 20))
# A look: the old release's compacter sleeps 5 s between two
# (`AUTO_COMPACT_EVERY`), and one that finds `--auto-compact off` says
# nothing. What holds the flag is therefore no event but a wait, read from
# below: a look, and CHURN_SPARE seconds for a thread woken late, begun once
# the copy's file is seen past the floor. Without it the case ended inside
# one sleep of the compacter's, 4 s from its start, and passed alike with
# the flag taken out of the copy's command line.
CHURN_LOOK=5
CHURN_SPARE=3

# churn PRIMARY COPY
churn() {
    local pad i
    pad=$(printf '%*s' "$CHURN_PAD" '' | tr ' ' x)
    w "$1" "create collection bulk (pad text, n int)"
    for ((i = 0; i < CHURN_ROWS; i++)); do
        w "$1" "put bulk {pad: '$pad', n: 0}"
    done
    for ((i = 1; i <= CHURN_PASSES; i++)); do
        w "$1" "set bulk {n: $i}"
        if [ $((i % CHURN_STEP)) = 0 ]; then
            follows "$2" "$1" 0 "after $i of the $CHURN_PASSES passes of updates"
        fi
    done
}

# dead_bytes URL: the dead bytes URL's /_metrics says its file holds.
dead_bytes() {
    curl -sS --max-time 30 -H 'Authorization: Bearer t' "$1/_metrics" |
        awk '/^fennec_dead_bytes[{ ]/ { s += $NF } END { printf "%d\n", s }'
}

# new_primary_dropped NAME [off]: this tree's primary and a copy of the old
# release across a drop, the primary's compact and a write; with `off` the
# copy runs `--auto-compact off`, else its own compaction runs first.
new_primary_dropped() {
    local name=$1 off=${2:-} P R got early dead compacted
    # The primary's compact is the one the case asks of it: its own
    # compaction, which keeps the places alike, is off so that none runs
    # beside the one asked for.
    server primary "$NEW" --file "$C/p.fennec" --http-token t --replication-token r --auto-compact off
    P=$ADDR
    server copy "$OLD" --file "$C/r.fennec" --http-token t --replication-token r --replica-of "$P" \
        ${off:+--auto-compact off}
    R=$ADDR
    w "$P" "create collection x (a int, b int, c int, d int)"
    w "$P" "put x {a: 1, b: 2, c: 3, d: 4}"
    w "$P" "alter collection x drop field b"
    follows "$R" "$P" 0 "after the drop"
    both "$P" "$R" "get x order id" "[$X_ONE]" "after the drop"
    w "$P" "put x {a: 5, c: 6, d: 7}"
    churn "$P" "$R"
    follows "$R" "$P" 0 "after the updates that leave $CHURN_PASSES MiB dead"
    compacted_ok "$P" || fail "the new primary refused a compact: $(cat "$C/compact.refused.log")"
    if [ -z "$off" ]; then
        # The event: the copy's own compaction, at its next look.
        said "$C/copy.log" ': compacted, ' ||
            fail "the old copy did not compact on its own in 30 s, $(dead_bytes "$R") bytes of its file dead: $(tail -2 "$C/copy.log" | tr '\n' ' ' | bare)"
    else
        # No event: a compact is due by the policy the flag turned off, and
        # the look it would come at is waited out.
        dead=$(dead_bytes "$R")
        [ "$dead" -ge "$CHURN_FLOOR" ] ||
            fail "the old copy's file holds $dead bytes dead, under the $CHURN_FLOOR its own compaction waits for: the case would hold nothing of \`--auto-compact off\`"
        sleep $((CHURN_LOOK + CHURN_SPARE))
    fi
    follows "$R" "$P" 0 "after the primary's compact"
    both "$P" "$R" "get x order id" "[$X_ONE,$X_TWO]" "after the compact"
    w "$P" "put x {a: 10, c: 30, d: 40}"
    follows "$R" "$P" 0 "after the write past the compact"
    answers "$P" "get x order id" "[$X_ONE,$X_TWO,$X_THREE]" "the primary's rows after the write past its compact"
    got=$(q "$R" "get x order id")
    compacted=$(grep -c ': compacted, ' "$C/copy.log" || true)
    if grep -q 'could not apply' "$C/copy.log"; then
        fail "the old copy refused a write of its primary's: $(grep -m1 'could not apply' "$C/copy.log" | cut -c1-200)"
    fi
    if [ -n "$off" ]; then
        # None ran, by the copy's log and by its file, which holds the dead
        # bytes it held before the wait.
        [ "$compacted" = 0 ] || fail "the old copy compacted under \`--auto-compact off\`: $(grep -m1 ': compacted, ' "$C/copy.log" | bare)"
        dead=$(dead_bytes "$R")
        [ "$dead" -ge "$CHURN_FLOOR" ] ||
            fail "the old copy's file holds $dead bytes dead at the end, under the $CHURN_FLOOR it held before the wait: it was compacted under \`--auto-compact off\`, its log saying nothing of it"
        [ "$got" = "[$X_ONE,$X_TWO,$X_THREE]" ] ||
            fail "the old copy under \`--auto-compact off\` does not hold its primary's rows after the write past the compact: $(echo "$got" | cut -c1-200)"
        held "$name" "a field dropped on the new primary, its compact and a write, followed by $OLD_SAYS's copy under \`--auto-compact off\`: the new compact kept the place, so the copy applied the write past it by the places both hold; the primary's rows and the copy's the same after the drop, the compact and the write, the copy's file still holding $((dead >> 20)) MiB dead (its own compaction, due past 64 MB and looked for every $CHURN_LOOK s, never ran: $((CHURN_LOOK + CHURN_SPARE)) s were waited before the write, more than a look)"
    elif ! old_is_02; then
        # A later release's own compaction keeps the place, as the primary's.
        [ "$compacted" = 1 ] || fail "the old copy compacted $compacted times on its own, not once"
        [ "$got" = "[$X_ONE,$X_TWO,$X_THREE]" ] ||
            fail "the old copy that compacted on its own does not hold its primary's rows after the write past the compact: $(echo "$got" | cut -c1-200)"
        w "$P" "alter collection x add field e int"
        follows "$R" "$P" 0 "after the primary's alter past the copy's compact"
        both "$P" "$R" "get x order id" "$X_ALTERED" "after the primary's alter past the copy's compact"
        if grep -q 'could not apply' "$C/copy.log"; then
            fail "the old copy refused its primary's alter: $(grep -m1 'could not apply' "$C/copy.log" | cut -c1-200)"
        fi
        held "$name" "a field dropped on the new primary, its compact and a write, followed by $OLD_SAYS's copy compacting on its own (\`--auto-compact\`, once: $(grep -m1 ': compacted, ' "$C/copy.log" | sed -E 's/^.*: compacted, ([^,]* MB -> [^ ]* MB).*$/\1/')): both compacts keep the dropped field's place, so the primary's rows and the copy's are the same after the drop, the compact, the write past the copy's own and the primary's next \`alter\`, nothing refused and no image taken"
    elif [ "$compacted" != 1 ] || [ "$got" != "[$X_ONE,$X_TWO,$X_LATE]" ]; then
        differs "$name" "the old copy that compacted on its own ($compacted times) answers $(echo "$got" | cut -c1-200) after its primary's write past the compact, not that write a field late ([$X_ONE,$X_TWO,$X_LATE]) as compatibility.md says a 0.2.0 copy reads it: the window moved, and what is written there no longer says what happens"
    else
        # The window's other side: the primary's next `alter` of the
        # collection is a record holding its schema, the dropped place in
        # it, which the copy takes for its own.
        w "$P" "alter collection x add field e int"
        follows "$R" "$P" 0 "after the primary's alter past the copy's compact"
        answers "$P" "get x order id" "$X_ALTERED" "the primary's rows after its alter past the copy's compact"
        early=$(q "$R" "get x order id")
        if grep -q 'could not apply' "$C/copy.log"; then
            fail "the old copy refused its primary's alter: $(grep -m1 'could not apply' "$C/copy.log" | cut -c1-200)"
        fi
        if [ "$early" != "$X_EARLY" ]; then
            differs "$name" "the old copy that compacted on its own and read its primary's next write a field late answers $(echo "$early" | cut -c1-300) after the primary's \`alter collection x add field e int\`, not the rows its compact rewrote a field early and that write right ($X_EARLY) as compatibility.md says a 0.2.0 copy reads them: the window moved, and what is written there no longer says what happens"
        else
            held "$name" "a field dropped on the new primary, its compact and a write, followed by $OLD_SAYS's copy compacting on its own (\`--auto-compact\`, once: $(grep -m1 ': compacted, ' "$C/copy.log" | sed -E 's/^.*: compacted, ([^,]* MB -> [^ ]* MB).*$/\1/')): the rows the same after the drop and the compact, and the write past the copy's own compact read a field late there, as compatibility.md says a 0.2.0 copy reads it ($X_LATE where the primary answers $X_THREE); the primary's next \`alter\` of the collection handed the copy the schema with the place again, and from it the rows the copy's compact rewrote read a field early there and that write right ($(echo "$early" | jq -c '.[0]') where the primary answers $(echo "$X_ALTERED" | jq -c '.[0]')), nothing refused, no image taken and nothing said -- the window its rule closes: drop no field until every copy runs this release, or run each old copy \`--auto-compact off\`"
        fi
    fi
}

case_h3() { new_primary_dropped h3 off; }
case_h4() { new_primary_dropped h4; }

# --- i: what this tree writes, kept and met by the old release ----------------------

# RELEASING.md's upgrade list says what an older reader does with what a newer
# primary wrote: an archiver keeps the stream, its `fennec verify` and
# `restore` read what it kept or refuse it in words, and a server opens the
# file a restore wrote or refuses it in words. a2 holds the replica's line;
# i1 holds the rest. Against 0.2.0 no write of HISTORY is one it does not
# read (UNKNOWN_TO_OLD is empty), so each reads: the old archiver follows
# this tree's primary through the whole history, the old `fennec` verifies
# its archive to the primary's change, and the old server opens what the old
# and the new `fennec restore` wrote of it. While UNKNOWN_TO_OLD names a
# write, i1 fails saying so, until that write's stop is written here as a2's
# is: a part that cannot hold its line never passes over it.
#
# i2 holds `<file>.times` (compatibility.md), which this tree keeps beside a
# file whose server may feed replicas, and which 0.2.0 has no reader of: the
# old server opening that file and writing to it leaves it byte for byte as
# it was, and this tree's primary opened on the file again sends its
# replica, behind the old server's write, an image -- never that write as a
# record, with a time nobody gave it -- the replica ending with its rows.
# A release from 1.0.0-rc.1 on reads the times and goes on with them, as this
# tree does with that release's: the old server hands over every write of the
# new primary's at the time it was made at, and the new primary again the old
# server's, which its replica behind takes as a record, with its time.
case_i() {
    server primary "$NEW" --file "$C/p.fennec" --http-token t --replication-token r --sync always
    local P=$ADDR PP=$PID n=${#HISTORY[@]} seq why=
    spawn "$C/old-archiver.log" "$OLD/fennec" archive "$P" "$C/old-plain" --token r --image-every 1s
    local A=$SPAWNED
    said "$C/old-archiver.log" 'image at change' ||
        fail "the old archiver took no image: $(tail -2 "$C/old-archiver.log" | tr '\n' ' ' | bare)"
    server replica "$NEW" --file "$C/r.fennec" --http-token t --replication-token r --replica-of "$P"
    local R=$ADDR RP=$PID
    history "$P" 0 "$n"
    local want=${SNAP[$n]}
    answered "the new primary's reads of its own history" "$want"
    seq=$(seq_of "$P")
    verified_to "$C/old-plain" "$seq"
    until_state "$R" "$want" ||
        fail "the new replica's reads are not its primary's: $(first_difference "$want" "$(state "$R")")"
    stop "$A"

    # i1: the old archiver of this tree's primary, its archive read by the old
    # `fennec`, and the files both restores wrote opened by the old server.
    if unknown_entry >/dev/null; then
        differs i1 "UNKNOWN_TO_OLD names a write the old release does not read: this part holds the old archiver, its \`fennec\` and its server to the whole history, and is given that write's stop before it can hold them"
    else
        if ! "$OLD/fennec" verify "$C/old-plain" >"$C/i1-verify.log" 2>&1; then
            why="the old verify refused it: $(tr '\n' ' ' <"$C/i1-verify.log" | bare)"
        elif ! grep -q "to $seq," "$C/i1-verify.log"; then
            why="the old verify did not reach change $seq: $(tr '\n' ' ' <"$C/i1-verify.log" | bare)"
        fi
        if [ -z "$why" ]; then
            archived "$C/old-plain" "$OLD" "$C/i1-old.fennec"
            state_holds "$OPENED" "$want" ||
                why="restored by the old \`fennec\` and opened by the old server: $(first_difference "$want" "$OPENED")"
        fi
        if [ -z "$why" ]; then
            "$NEW/fennec" restore "$C/old-plain" "$C/i1-new.fennec" >"$C/i1-new.restore.log" 2>&1 ||
                why="the new restore of it failed: $(tr '\n' ' ' <"$C/i1-new.restore.log" | bare)"
        fi
        if [ -z "$why" ]; then
            opened i1-new-open "$OLD" "$C/i1-new.fennec"
            state_holds "$OPENED" "$want" ||
                why="restored by the new \`fennec\` and opened by the old server: $(first_difference "$want" "$OPENED")"
        fi
        if [ -z "$why" ]; then
            held i1 "the old archiver kept the new primary's $n writes, every kind, tag and op this tree writes, verified to change $seq by the old \`fennec\`; what the old and the new \`fennec restore\` wrote of it opened by the old server, the primary's reads"
        else
            differs i1 "the old archiver of the new primary: $why"
        fi
    fi

    # i2: `<file>.times` beside a new primary's file, met by the old server.
    # A file of its own, holding no `@hnsw` graph: behind 0.2.0's restart one
    # that does costs a replica an image whatever its times (0.2.0 rewrites
    # the file as an image as it closes; this tree appends the changed graphs
    # instead since #898), and the image here must be the untimed write's
    # alone -- with this tree's server in the old one's place, its write
    # timed, the replica takes it as a record and the part fails.
    why=
    stop "$RP" "$PP"
    server times-primary "$NEW" --file "$C/t.fennec" --http-token t --replication-token r --sync always
    P=$ADDR PP=$PID
    server times-replica "$NEW" --file "$C/tr.fennec" --http-token t --replication-token r --replica-of "$P"
    R=$ADDR RP=$PID
    w "$P" "create collection times (x int)"
    w "$P" "put times [{x: 1}, {x: 2}]"
    local before after images kept left made more
    before=$(q "$P" "get times order id")
    old_is_02 || made=$(write_times "$P")
    for _ in $(seq 1 300); do
        [ "$(q "$R" "get times order id")" = "$before" ] && break
        sleep 0.1
    done
    [ "$(q "$R" "get times order id")" = "$before" ] ||
        fail "the new replica did not take its primary's rows: $(q "$R" "get times order id")"
    stop "$RP" "$PP"
    [ -s "$C/t.fennec.times" ] || fail "the new primary kept no <file>.times beside its file"
    kept=$(sums "$C/t.fennec.times")
    server old-on-new "$OLD" --file "$C/t.fennec" --http-token t --replication-token r
    local O=$ADDR OP=$PID
    [ "$(q "$O" "get times order id")" = "$before" ] ||
        why="the old server's reads of the new primary's file: $(q "$O" "get times order id")"
    if ! old_is_02 && [ -z "$why" ] && [ "$(write_times "$O")" != "$made" ]; then
        why="the old server does not hand over the new primary's writes at the times it made them at: $(first_difference "$made" "$(write_times "$O")")"
    fi
    w "$O" "put times {x: 3}"
    old_is_02 || more=$(write_times "$O")
    stop "$OP"
    if [ -z "$why" ] && ! old_is_02; then
        [ "${more#"$made"}" != "$more" ] && [ "$(echo "$more" | wc -l)" -eq $(($(echo "$made" | wc -l) + 1)) ] ||
            why="the old server hands over its own write otherwise than after the new primary's, at a time of its own: $(echo "$more" | tr '\n' ' '), after $(echo "$made" | tr '\n' ' ')"
    elif [ -z "$why" ]; then
        left=$(changed_files "$kept" "$(sums "$C/t.fennec.times")")
        [ -z "$left" ] || why="the old server left <file>.times other than it was: $left"
    fi
    server times-primary-again "$NEW" --file "$C/t.fennec" --http-token t --replication-token r --sync always
    P=$ADDR
    after=$(q "$P" "get times order id")
    if [ -z "$why" ]; then
        jq -e 'map(.x) == [1, 2, 3]' <<<"$after" >/dev/null ||
            why="the new primary opened again does not answer the old server's write: $after"
    fi
    if ! old_is_02 && [ -z "$why" ] && [ "$(write_times "$P")" != "$more" ]; then
        why="the new primary opened again does not hand over the old server's write at the time it made it at: $(first_difference "$more" "$(write_times "$P")")"
    fi
    server times-replica-again "$NEW" --file "$C/tr.fennec" --http-token t --replication-token r --replica-of "$P"
    R=$ADDR
    if [ -z "$why" ]; then
        for _ in $(seq 1 300); do
            [ "$(q "$R" "get times order id")" = "$after" ] && break
            sleep 0.1
        done
        [ "$(q "$R" "get times order id")" = "$after" ] ||
            why="the replica behind the old server's write does not hold its primary's rows: $(q "$R" "get times order id")"
    fi
    if [ -z "$why" ]; then
        images=$(status "$R" | jq -r .images)
        if old_is_02; then
            [ "$images" = 1 ] ||
                why="the replica behind the old server's write says it took $images images, not the 1 a write with no time costs: $(status "$R")"
        elif [ "$images" != 0 ]; then
            why="the replica behind the old server's write says it took $images images, not the write as a record with its time: $(status "$R")"
        elif [ "$(write_times "$R")" != "$more" ]; then
            why="the replica behind the old server's write does not hold it at the time the old server made it at: $(first_difference "$more" "$(write_times "$R")")"
        fi
    fi
    if [ -z "$why" ] && ! old_is_02; then
        held i2 "the old server opened a new primary's file, handed over each write of it at the time <file>.times keeps of it (\`/_changes\`), and wrote one more; the new primary opened again handed that one over at the old server's time and sent it to its replica, behind it, as a record (\`images\` 0), which holds every write at the time it was made at, by whichever server"
    elif [ -z "$why" ]; then
        held i2 "the old server opened a new primary's file and wrote to it, leaving <file>.times as it was; the new primary opened again answered that write, and sent its replica, behind it, an image (\`images\` 1), never the write as a record, the replica ending with its rows"
    else
        differs i2 "<file>.times met by the old server: $why"
    fi
}

# --- j: the release's nodes under this tree's router and primaries --------------

# The schema j4 creates a tenant with on a node of the release: TENANT_SCHEMA,
# whose schedule runs once a day, and one more the node's clock runs within
# the case -- a minute, `named::MIN_PERIOD`, the shortest a schedule takes --
# into a collection of its own, so no other read of the tenant moves with it.
SCHED_SCHEMA="$TENANT_SCHEMA
create collection ticks (n int)
create statement tick every 1m as insert ticks {n: 1}"
# How long j4 waits for the tick's first run after its definition: the next
# minute's slot, the scheduler's look a minute at most after it, and room.
TICK_WAIT=150

# RELEASING.md's lines a node of the last release reads rather than stops
# at, each met in the order's mixed state -- every router upgraded, a node
# of the release beside this tree's: a node pair's standby of the release
# following this tree's primary node, and a tenant's replica (`--replicas`)
# on one (j1, j2: the checksums' paragraph, whose followers from before
# keep following, and d1's and d2's nodes are of one release each); the
# router's `hook-secrets` copying a tenant's hook set onto that replica and
# onto the release's node a move puts the tenant on, which then answers the
# hook (j3: op 6's line, d3 setting none); and a tenant's schema declaring a
# schedule placed on the release's node directly, run there by its clock
# (j4: op 4's line, d3 moving such a tenant, never placing one). p1 and p2
# are this tree's, s, c and m the release's: s p1's standby, and a tenant on
# p2 takes its replica on c or m, the only nodes in no pair besides p2.
case_j() {
    local rt code n rep to want out sched_at took images
    server p1 "$NEW" --dir "$C/p1" --admin-token ap1 --replication-token r
    echo "$ADDR" >"$C/p1.addr"
    server s "$OLD" --dir "$C/s" --admin-token as --replication-token r --replica-of "$(node_at p1)"
    echo "$ADDR" >"$C/s.addr"
    for n in p2 c m; do
        if [ "$n" = p2 ]; then server "$n" "$NEW" --dir "$C/$n" --admin-token "a$n" --replication-token r; else
            server "$n" "$OLD" --dir "$C/$n" --admin-token "a$n" --replication-token r; fi
        echo "$ADDR" >"$C/$n.addr"
    done
    router router "$NEW" --directory "$C/router.fennec" --token root --replicas
    rt=$ADDR
    for n in s p1 p2 c m; do
        if [ "$n" = p1 ]; then
            code=$(admin "$rt" PUT /_shard/nodes/p1 "{\"addr\":\"$(node_at p1 | sed 's|^http://||')\",\"token\":\"ap1\",\"standby\":\"s\"}")
        else
            code=$(admin "$rt" PUT "/_shard/nodes/$n" "{\"addr\":\"$(node_at "$n" | sed 's|^http://||')\",\"token\":\"a$n\"}")
        fi
        case $code in 2??) ;; *) fail "the router took no node $n ($code): $(cat "$C/admin.out")" ;; esac
    done

    # j4's tenant first, so the minute its tick waits for passes under j1 to j3.
    code=$(admin "$rt" PUT /_shard/tenants/sched "$(jq -cn --arg s "$SCHED_SCHEMA" '{node: "c", schema: $s}')")
    case $code in
    2??) ;;
    *) fail "the router's create of a tenant declaring a schedule on the old node was refused ($code): $(head -c 300 "$C/admin.out")" ;;
    esac
    jq -e '.schema.applied == true' "$C/admin.out" >/dev/null ||
        fail "the tenant's schema declaring a schedule was not applied on the old node: $(head -c 300 "$C/admin.out")"
    sched_at=$(date +%s)

    # j1: the pair's standby.
    code=$(admin "$rt" PUT /_shard/tenants/pair '{"node":"p1"}')
    case $code in 2??) ;; *) fail "the create on the new node with the old standby was refused ($code): $(cat "$C/admin.out")" ;; esac
    caught_up "$(node_at s)/t/pair" "$(node_at p1)/t/pair" "the old standby, before the history," "$C/s.log"
    images=$(images_of "$(node_at s)/t/pair")
    written "$rt/t/pair"
    want=$(state "$rt/t/pair")
    answered "the new primary's reads of the tenant its old standby follows" "$want"
    until_held "$(node_at s)/t/pair" "$want" ||
        fail "the old standby does not hold the new primary's reads: $(first_difference "$want" "$(state "$(node_at s)/t/pair")"); its log: $(log_line "$C/s.log" 'could not\|refus')"
    caught_up "$(node_at s)/t/pair" "$(node_at p1)/t/pair" "the old standby"
    as_records "$(node_at s)/t/pair" "$images" "the old standby"
    held j1 "a node pair's standby of the release, following this tree's primary node: a tenant created there by this tree's router, all ${#HISTORY[@]} writes of the history, each a record (\`images\` $images throughout), the standby's reads held by the primary's, connected, \`behind\` 0, at its counter"

    # j2: a tenant's replica, placed by --replicas on a node of the release.
    code=$(admin "$rt" PUT /_shard/tenants/acme '{"node":"p2"}')
    case $code in 2??) ;; *) fail "the create on the new node in no pair was refused ($code): $(cat "$C/admin.out")" ;; esac
    admin "$rt" GET /_shard/tenants/acme >/dev/null
    rep=$(jq -r '.replica // .replica_on // empty' "$C/admin.out")
    case $rep in
    c | m) ;;
    *) fail "the tenant's replica is on '$rep', not on c or m, the old nodes in no pair: $(cat "$C/admin.out")" ;;
    esac
    caught_up "$(node_at "$rep")/t/acme" "$(node_at p2)/t/acme" "the old replica on $rep, before the history," "$C/$rep.log"
    images=$(images_of "$(node_at "$rep")/t/acme")
    written "$rt/t/acme"
    want=$(state "$rt/t/acme")
    answered "the new primary's reads of the tenant its old replica follows" "$want"
    until_held "$(node_at "$rep")/t/acme" "$want" ||
        fail "the old replica on $rep does not hold the new primary's reads: $(first_difference "$want" "$(state "$(node_at "$rep")/t/acme")"); its log: $(log_line "$C/$rep.log" 'could not\|refus')"
    caught_up "$(node_at "$rep")/t/acme" "$(node_at p2)/t/acme" "the old replica on $rep"
    as_records "$(node_at "$rep")/t/acme" "$images" "the old replica on $rep"
    held j2 "a tenant's replica placed by --replicas on a node of the release, following this tree's primary node: all ${#HISTORY[@]} writes, each a record (\`images\` $images throughout), the replica's reads held by the primary's, connected, \`behind\` 0, at its counter"

    # j3: the tenant's hook set, relayed onto its new primary and copied by
    # `hook-secrets` onto its old replica, then onto the old node a move
    # puts it on, which answers the hook.
    code=$(admin "$rt" PUT /_shard/tenants/acme/hooks/gh "{\"scheme\":\"github\",\"secrets\":[\"$GH_SECRET\"]}")
    case $code in 2??) ;; *) fail "the router refused the tenant's hook ($code): $(cat "$C/admin.out")" ;; esac
    out=$(event "$rt/t/acme/_hooks/gh" '{"after":"aaa","ref":"refs/heads/main"}' j3-new || true)
    case $out in *' 200') ;; *) fail "the new primary did not take a verified event: $out" ;; esac
    local end=$(($(date +%s) + 30)); while [ "$(date +%s)" -lt "$end" ]; do
        out=$(curl -sS --max-time 30 -H "Authorization: Bearer a$rep" "$(node_at "$rep")/_admin/tenants/acme/hooks" || true)
        echo "$out" | jq -e '[.hooks[].name] == ["gh"]' >/dev/null 2>&1 && break
        sleep 0.05
    done
    echo "$out" | jq -e '[.hooks[].name] == ["gh"]' >/dev/null 2>&1 ||
        fail "the old replica's node on $rep holds no hook gh 30 s after the router set it: $out"
    to=c
    if [ "$rep" = c ]; then to=m; fi
    code=$(admin "$rt" POST /_shard/tenants/acme/move "{\"to\":\"$to\"}")
    case $code in 2??) ;; *) fail "the move onto the old node $to was refused ($code): $(head -c 300 "$C/admin.out")" ;; esac
    admin "$rt" GET /_shard/tenants/acme >/dev/null
    jq -e --arg to "$to" '.node == $to' "$C/admin.out" >/dev/null ||
        fail "the tenant is not on $to after its move: $(cat "$C/admin.out")"
    out=$(event "$rt/t/acme/_hooks/gh" '{"after":"bbb","ref":"refs/heads/main"}' j3-old || true)
    case $out in *' 200') ;; *) fail "the old node the tenant moved onto did not take a verified event: $out; its log: $(log_line "$C/$to.log" 'hook')" ;; esac
    out=$(q "$rt/t/acme" "get ledger where o = 7 count")
    jq -e '. == [{"count": 2}]' <<<"$out" >/dev/null 2>&1 || fail "the hook's statement did not run once an event: \`get ledger where o = 7 count\` is $out"
    held j3 "a tenant's hook set by this tree's router: copied by \`hook-secrets\` onto its replica on the old node $rep, and onto the old node $to the move put it on, which took a verified event (200), its statement writing the row"

    # j4: the tick on the old node, run by its clock.
    for _ in $(seq 1 $((TICK_WAIT * 2))); do
        out=$(q "$rt/t/sched" "get ticks count")
        jq -e '. == [{"count": 0}]' <<<"$out" >/dev/null 2>&1 || break
        [ $(($(date +%s) - sched_at)) -lt "$TICK_WAIT" ] || break
        sleep 0.5
    done
    took=$(($(date +%s) - sched_at))
    jq -e '.[0].count >= 1' <<<"$out" >/dev/null 2>&1 ||
        fail "the old node ran no slot of a schedule declared by the tenant's schema in $took s: \`get ticks count\` is $out; its log: $(log_line "$C/c.log" 'schedul\|tick')"
    held j4 "a tenant created by this tree's router on the old node with a schema declaring a bound, a scheduled and a hook's statement and a schedule of a minute: applied, and the minute's run made by the old node's clock $took s after the definition"
}

# --- k: a freeze kept, over a rollback -------------------------------------------

# RELEASING.md's roll back of a node holding a move's source: this tree's node
# keeps the freeze of a move beside the tenant's file, 0.2.0 and 1.0.0-rc.1
# keep none and pass over a file they do not know (`old_forgets_freezes`). So
# the old node over that directory lists the two tenants and no third, reads
# both, writes the one asked to, and leaves each note byte for byte as it was;
# this tree's node started again lets go the tenant whose file went on without
# it, its note gone, and holds the other until a hand's thaw, no later start
# holding it again.
#
# From 1.0.0 on the old node keeps freezes too, so each release holds what the
# other left frozen, by the other's note, and lets it go at a thaw.
case_k() {
    local N
    server k-new "$NEW" --dir "$C/k" --admin-token a --http-token t --sync always
    N=$ADDR
    if old_forgets_freezes; then k_02; else k_1x; fi
}

# frozen_as TENANT MOVE: TENANT of the node at the caller's N frozen by the
# move MOVE, whose note is beside its file.
frozen_as() {
    local code
    code=$(curl -sS --max-time 60 -o "$C/admin.out" -w '%{http_code}' -X POST -H 'Authorization: Bearer a' \
        -H "Fennec-Instance: $2" "$N/_admin/tenants/$1/freeze")
    [ "$code" = 200 ] || fail "the freeze of $1 was answered $code: $(cat "$C/admin.out")"
    [ -s "$C/k/$1.frozen" ] || fail "the node kept no $1.frozen beside its file"
}

# freezes: every `<tenant>.frozen` of the node's directory, as `sums` names it.
freezes() {
    local f
    for f in "$C"/k/*.frozen; do
        if [ -e "$f" ]; then sums "$f"; fi
    done
}

# held_frozen WHO TENANT...: WHO, the node at the caller's N, lists each TENANT
# frozen and no other, answers its read and refuses it a write.
held_frozen() {
    local who=$1 t out want
    shift
    want=$(printf '%s\n' "$@" | jq -R . | jq -s -c sort)
    admin "$N" GET /_admin/open "" a >/dev/null
    out=$(jq -c '[.[] | select(.frozen) | .name] | sort' "$C/admin.out" 2>/dev/null || true)
    [ "$out" = "$want" ] || fail "$who lists ${out:-no list} frozen, not $want: $(cat "$C/admin.out")"
    for t in "$@"; do
        out=$(q "$N/t/$t" "get notes count")
        jq -e '. == [{"count": 1}]' <<<"$out" >/dev/null 2>&1 || fail "$who's read of the frozen tenant $t: $out"
        out=$(q "$N/t/$t" "put notes {title: 'late'}")
        grep -q 'the tenant is being moved' <<<"$out" || fail "$who does not hold the tenant $t from a write: $out"
    done
}

# thawed WHO TENANT TITLE: WHO, the node at the caller's N, lets TENANT go: its
# note gone, a write of TITLE taken.
thawed() {
    [ "$(admin "$N" POST "/_admin/tenants/$2/thaw" "" a)" = 200 ] || fail "$1's thaw of $2 was refused: $(cat "$C/admin.out")"
    [ ! -e "$C/k/$2.frozen" ] || fail "$1's thaw of $2 left its $2.frozen"
    w "$N/t/$2" "put notes {title: '$3'}"
}

# The new node freezes two tenants, the old one over its directory holds both,
# their notes as they were, thaws one of them and freezes a third; the new one
# started again holds the first by its own note and the third by the old
# one's, and takes the thawed one's writes. Thawed there, no start holds
# either again.
k_1x() {
    local t code out kept left
    for t in kept freed theirs; do
        code=$(admin "$N" PUT "/_admin/tenants/$t" "" a)
        [ "$code" = 201 ] || fail "the create of $t was answered $code: $(cat "$C/admin.out")"
        w "$N/t/$t" "create collection notes (title text)"
        w "$N/t/$t" "put notes {title: 'one'}"
    done
    frozen_as kept 00000000000000a1
    frozen_as freed 00000000000000a1
    stop "$PID"
    kept=$(freezes)

    server k-old "$OLD" --dir "$C/k" --admin-token a --http-token t --sync always
    N=$ADDR
    [ "$(admin "$N" GET /_admin/tenants "" a)" = 200 ] || fail "the old node lists no tenants: $(cat "$C/admin.out")"
    jq -e 'sort == ["freed", "kept", "theirs"]' "$C/admin.out" >/dev/null ||
        fail "the old node lists other tenants than the three: $(cat "$C/admin.out")"
    held_frozen "the old node" kept freed
    left=$(changed_files "$kept" "$(freezes)")
    [ -z "$left" ] || fail "the old node left the new one's notes other than they were: $left"
    thawed "the old node" freed two
    frozen_as theirs 00000000000000b2
    stop "$PID"

    server k-again "$NEW" --dir "$C/k" --admin-token a --http-token t --sync always
    N=$ADDR
    held_frozen "the new node started again" kept theirs
    out=$(q "$N/t/freed" "get notes order id select title")
    jq -e 'map(.title) == ["one", "two"]' <<<"$out" >/dev/null 2>&1 ||
        fail "the new node started again does not answer the write the old one took after its thaw: $out"
    w "$N/t/freed" "put notes {title: 'three'}"
    thawed "the new node" kept two
    thawed "the new node" theirs two
    stop "$PID"
    server k-last "$NEW" --dir "$C/k" --admin-token a --http-token t --sync always
    for t in kept freed theirs; do w "$ADDR/t/$t" "put notes {title: 'last'}"; done
    held k "a node's moves' freezes, rolled back and upgraded again: the old node, $OLD_SAYS, held both tenants the new one had frozen, reading each and refusing it a write, their \`<tenant>.frozen\` as they were, let one go at a thaw, its note gone, and froze a third; the new node started again held the one and the third by its note, took the thawed one's writes, and let both go at a thaw, which the next start keeps to"
}

k_02() {
    local t code out kept left
    for t in idle written; do
        code=$(admin "$N" PUT "/_admin/tenants/$t" "" a)
        [ "$code" = 201 ] || fail "the create of $t was answered $code: $(cat "$C/admin.out")"
        w "$N/t/$t" "create collection notes (title text)"
        w "$N/t/$t" "put notes {title: 'one'}"
        frozen_as "$t" 00000000000000a1
    done
    stop "$PID"
    kept=$(freezes)

    server k-old "$OLD" --dir "$C/k" --admin-token a --http-token t --sync always
    N=$ADDR
    [ "$(admin "$N" GET /_admin/tenants "" a)" = 200 ] || fail "the old node lists no tenants: $(cat "$C/admin.out")"
    jq -e 'sort == ["idle", "written"]' "$C/admin.out" >/dev/null ||
        fail "the old node lists other tenants than the two: $(cat "$C/admin.out")"
    out=$(q "$N/t/idle" "get notes count")
    jq -e '. == [{"count": 1}]' <<<"$out" >/dev/null 2>&1 || fail "the old node's read of the idle tenant: $out"
    w "$N/t/written" "put notes {title: 'two'}"
    stop "$PID"
    left=$(changed_files "$kept" "$(freezes)")
    [ -z "$left" ] || fail "the old node left the freezes' notes other than they were: $left"

    server k-again "$NEW" --dir "$C/k" --admin-token a --http-token t --sync always
    N=$ADDR
    out=$(q "$N/t/written" "get notes order id select title")
    jq -e 'map(.title) == ["one", "two"]' <<<"$out" >/dev/null 2>&1 ||
        fail "the new node opened again does not answer the old one's write: $out"
    w "$N/t/written" "put notes {title: 'three'}"
    [ ! -e "$C/k/written.frozen" ] || fail "the freeze the old node wrote past is kept still"
    out=$(q "$N/t/idle" "put notes {title: 'two'}")
    grep -q 'the tenant is being moved' <<<"$out" || fail "the tenant the old node did not write is not held: $out"
    admin "$N" GET /_admin/open "" a >/dev/null
    jq -e 'any(.name == "idle" and .frozen)' "$C/admin.out" >/dev/null || fail "the idle tenant is not listed frozen: $(cat "$C/admin.out")"
    [ "$(admin "$N" POST /_admin/tenants/idle/thaw "" a)" = 200 ] || fail "the thaw was refused: $(cat "$C/admin.out")"
    w "$N/t/idle" "put notes {title: 'two'}"
    stop "$PID"
    server k-last "$NEW" --dir "$C/k" --admin-token a --http-token t --sync always
    w "$ADDR/t/idle" "put notes {title: 'three'}"
    held k "a node keeping two moves' freezes, rolled back: the old node listed both tenants, read one and wrote the other, each \`<tenant>.frozen\` as it was; started again on this tree, the written one takes writes, its note gone, and the other is refused until a hand's thaw, which the next start keeps to"
}

# --- The run -----------------------------------------------------------------------

# Every case, and the parts it owes, the same beside either old release: each
# prints exactly one line a part, and the run is held to every part of the
# cases it ran.
CASES=(
    "a1:a1"
    "a1b:a1b"
    "a2:a2"
    "a2b:a2b"
    "a3:a3"
    "a3b:a3b"
    "a4:a4"
    "b:b1 b2 b3 b4 b5 b6"
    "c:c1 c2 c3"
    "d1:d1"
    "d2:d2"
    "d3:d3"
    "d4:d4"
    "e:e"
    "f:f1 f2"
    "g1:g1"
    "g2:g2"
    "g3:g3"
    "g4:g4"
    "h1:h1"
    "h2:h2"
    "h3:h3"
    "h4:h4"
    "i:i1 i2"
    "j:j1 j2 j3 j4"
    "k:k"
)

# The cases of CASES, in its order, and every part they owe, one a line.
case_names() {
    local spec
    for spec in "${CASES[@]}"; do echo "${spec%%:*}"; done
}
case_parts() {
    local spec p
    for spec in "${CASES[@]}"; do
        for p in ${spec#*:}; do echo "$p"; done
    done | sort -u
}

# doc_rows ROOT: the rows of compatibility.md's table of the matrix, each its
# parts ("b3, b4"), what they hold of 0.2.0 and what of a later release.
doc_rows() {
    awk '/^\| Case \| Of 0\.2\.0 \| Of a release from 1\.0\.0-rc\.1 on \|$/ { t = 1; next }
        t && /^\| -/ { next }
        t && /^\|/ { print; next }
        t { exit }' "$1/docs/design/compatibility.md"
}

# doc_parts ROOT: the parts the table names, one a line: the docs say what the
# matrix drives, and the self-test holds the two to one list.
doc_parts() {
    doc_rows "$1" | awk -F'|' '{ print $2 }' | tr ',' '\n' | tr -d ' ' | grep . | sort -u
}

# doc_unsaid ROOT: the parts of each row that does not say what they hold of
# 0.2.0, or of a later release, a line a row.
doc_unsaid() {
    doc_rows "$1" | awk -F'|' 'NF != 5 || $3 !~ /[^ ]/ || $4 !~ /[^ ]/ { print $2 }' | tr -d ' '
}

# sides_said: each part of CASES written as two functions has both, each with
# a line of the part's own: one written for the old release of the day alone
# would go unsaid beside the other, found in its weekly run. Says what is
# missing; 1 where anything is.
sides_said() {
    local p s bad=0
    for p in $(case_parts); do
        declare -F "${p}_02" >/dev/null || declare -F "${p}_1x" >/dev/null || continue
        for s in 02 1x; do
            if ! declare -f "${p}_$s" | grep -Eq "^ *held $p "; then
                echo "compat-matrix: $p is written for one kind of old release and not the other: no ${p}_$s holding it"
                bad=1
            fi
        done
    done
    return $bad
}

# consts ROOT REGEX: every `const NAME: u8` of ROOT's crates/fennec-core/src
# whose NAME REGEX matches, in any file and of any visibility (`pub(in ..)`
# among them), one a line.
consts() {
    (cd "$1/$CORE_SRC" && grep -rhE --include='*.rs' \
        "^[[:space:]]*(pub(\([^)]*\))?[[:space:]]+)?const[[:space:]]+$2[[:space:]]*:[[:space:]]*u8" .) |
        sed -E 's/^.*const[[:space:]]+([A-Z0-9_]+).*$/\1/' | sort -u
}

# arm_codes MODE FILE IMPL FN: the integers in `fn FN` of `impl IMPL` in FILE
# (a free function where IMPL is empty), sorted, one a line: MODE arms, the
# patterns of its match arms (`1 | 8 =>`); MODE push, the numbers an
# `out.push(..)` of it writes. Empty where the function is not found, which
# check_table refuses.
arm_codes() {
    awk -v mode="$1" -v impl="$3" -v fn="$4" '
        /^impl / { cur = $2; sub(/[^A-Za-z0-9_].*$/, "", cur) }
        /^}/ { cur = "" }
        !inside && $0 ~ ("fn " fn "\\(") && cur == impl {
            inside = 1
            ind = $0
            sub(/[^ ].*$/, "", ind)
            next
        }
        inside && $0 == ind "}" { inside = 0 }
        inside {
            line = $0
            sub(/\/\/.*/, "", line)
            if (mode == "arms" && line ~ /^[ ]*[0-9]+([ ]*\|[ ]*[0-9]+)*[ ]*=>/) {
                sub(/=>.*$/, "", line)
                gsub(/ /, "", line)
                n = split(line, parts, "|")
                for (i = 1; i <= n; i++) print parts[i]
            } else if (mode == "push" && line ~ /out\.push\(/) {
                gsub(/[^0-9]+/, " ", line)
                n = split(line, parts, " ")
                for (i = 1; i <= n; i++) print parts[i]
            }
        }' "$2" | sort -u
}

# stream_tags ROOT written|read: the tags the replication stream's primary
# writes (`b'X',` as an argument of `message`) or its replica matches
# (`b'X' =>`) or compares a message's tag to (`tag == b'X'`: the image,
# `I`, taken as it arrives, before any message is decoded), sorted, one a
# line. The file's code alone, its `mod tests` left out: a test frames a
# tag no primary sends (`b'Z'`, refused) to hold the replica's refusal of
# it.
stream_tags() {
    local f=$1/crates/fennec-http/src/replication.rs code
    code=$(awk '/^mod tests \{/ { exit } { print }' "$f")
    case $2 in
    written) grep -oE "b'[A-Z]'," <<<"$code" | sed -E "s/^b'(.).*/\1/" | sort -u ;;
    read) grep -oE "b'[A-Z]'( if .*)? =>|tag == b'[A-Z]'" <<<"$code" |
        sed -E "s/^(tag == )?b'(.).*/\2/" | sort -u ;;
    esac
}

# same_list WHAT A B: two lists (a line a code) are one; says what is in one
# and not the other. 1 where they differ.
same_list() {
    local only rc=0
    only=$(comm -23 <(echo "$2") <(echo "$3") | tr '\n' ' ')
    if [ -n "$only" ]; then
        echo "compat-matrix: $1: held by its first side and not its second: $only"
        rc=1
    fi
    only=$(comm -13 <(echo "$2") <(echo "$3") | tr '\n' ' ')
    if [ -n "$only" ]; then
        echo "compat-matrix: $1: held by its second side and not its first: $only"
        rc=1
    fi
    return $rc
}

# check_table LABEL CODES ENTRY...: CODES, a line each, is every code of a
# numbered space the tree has; each ENTRY is `CODE|a write of HISTORY it
# begins` or `CODE|- why none is needed`. Every code has its entry, no entry
# names a code the tree has not, none is twice, every write begins one of
# HISTORY's. Says what is wrong; 1 where anything is.
check_table() {
    local label=$1 codes=$2 bad=0 entry found how h f code dups
    shift 2
    if [ -z "$codes" ]; then
        echo "compat-matrix: $label: no code found in the tree's sources: what the check reads has moved"
        return 1
    fi
    for code in $codes; do
        found=
        for entry in "$@"; do
            if [ "${entry%%|*}" = "$code" ]; then found=$entry; fi
        done
        if [ -z "$found" ]; then
            echo "compat-matrix: $code has no line in $label: add a write making it to HISTORY and name it, or say why none is needed"
            bad=1
            continue
        fi
        how=${found#*|}
        case $how in
        '- '?*) ;;
        *)
            h=
            for f in "${HISTORY[@]}"; do
                case $f in "$how"*) h=1 ;; esac
            done
            if [ -z "$h" ]; then
                echo "compat-matrix: $label gives $code the write \`$how\`, which no write of HISTORY begins with"
                bad=1
            fi
            ;;
        esac
    done
    for entry in "$@"; do
        if ! grep -qxF "${entry%%|*}" <<<"$codes"; then
            echo "compat-matrix: $label names ${entry%%|*}, which the tree does not have"
            bad=1
        fi
    done
    dups=$(for entry in "$@"; do echo "${entry%%|*}"; done | sort | uniq -d)
    if [ -n "$dups" ]; then
        echo "compat-matrix: $label names more than once: $(echo "$dups" | tr '\n' ' ')"
        bad=1
    fi
    return $bad
}

# check_tables ROOT: every table held to ROOT's sources, and UNKNOWN_TO_OLD
# to HISTORY. Says what is wrong; 1 where anything is.
check_tables() {
    local root=$1 bad=0 core=$1/$CORE_SRC enc dec w r entry h f how codes kind code
    check_table FORMAT "$(consts "$root" '(REC|TAG|OP)_[A-Z0-9_]+')" "${FORMAT[@]}" || bad=1
    check_table GRAPHS "$(consts "$root" 'GRAPH_VERSION[A-Z0-9_]*')" "${GRAPHS[@]}" || bad=1
    # The index kinds: what `encode_index` writes is what `decode_index` reads.
    enc=$(arm_codes push "$core/schema.rs" "" encode_index)
    dec=$(arm_codes arms "$core/schema.rs" "" decode_index)
    same_list "an index kind written by encode_index and read by decode_index" "$enc" "$dec" || bad=1
    check_table INDEX_KINDS "$dec" "${INDEX_KINDS[@]}" || bad=1
    # A metric, a quantization and a collation, each as its `from_code` reads it.
    codes=
    for kind in "Metric $core/schema.rs metric" "Quant $core/schema.rs quant" "Collation $core/collate.rs collation"; do
        set -- $kind
        for code in $(arm_codes arms "$2" "$1" from_code); do
            codes="$codes$3:$code
"
        done
    done
    check_table SMALL_CODES "$(printf '%s' "$codes" | grep . || true)" "${SMALL_CODES[@]}" || bad=1
    # The replication stream's tags: written where the primary sends, read
    # where the replica matches.
    w=$(stream_tags "$root" written)
    r=$(stream_tags "$root" read)
    same_list "a message tag the replication stream writes and reads" "$w" "$r" || bad=1
    check_table STREAM "$r" "${STREAM[@]}" || bad=1
    for entry in ${UNKNOWN_TO_OLD[@]+"${UNKNOWN_TO_OLD[@]}"}; do
        h=
        for f in "${HISTORY[@]}"; do
            if [ "$f" = "${entry%%|*}" ]; then h=1; fi
        done
        how=${entry#*|}
        if [ -z "$h" ] || [ "${how#*|}" = "$how" ] || [ -z "${how#*|}" ] || ! version_key "${how%%|*}" >/dev/null; then
            echo "compat-matrix: UNKNOWN_TO_OLD's \`${entry%%|*}\` is no write of HISTORY, or names no release that reads it first (X.Y.Z), or no stop words"
            bad=1
        fi
    done
    tenant_ops || bad=1
    return $bad
}

# tenant_ops: TENANT_SCHEMA tied to the ops HISTORY's definitions make, both
# ways. Each OP_* line of FORMAT whose write is a `create statement` -- an
# op a definition makes, which a declared schema may hold -- begins a
# statement of TENANT_SCHEMA, and each statement of TENANT_SCHEMA begins as
# one of those writes: an op a later release adds to HISTORY and FORMAT
# reaches d3's and d4's router and nodes, and j4's, without a second list
# to forget it in. Says what is wrong; 1 where anything is.
tenant_ops() {
    local entry how line found bad=0 starts=
    for entry in "${FORMAT[@]}"; do
        how=${entry#*|}
        case ${entry%%|*} in OP_*) ;; *) continue ;; esac
        case $how in 'create statement '*) ;; *) continue ;; esac
        starts="$starts$how
"
        found=
        while IFS= read -r line; do
            case $line in "$how"*) found=1 ;; esac
        done <<<"$TENANT_SCHEMA"
        if [ -z "$found" ]; then
            echo "compat-matrix: TENANT_SCHEMA declares no statement beginning \`$how\`, the write FORMAT gives ${entry%%|*}: d3, d4 and j4 would not hold a router and a node to that op"
            bad=1
        fi
    done
    while IFS= read -r line; do
        case $line in 'create statement '*) ;; *) continue ;; esac
        found=
        while IFS= read -r how; do
            if [ -n "$how" ]; then
                case $line in "$how"*) found=1 ;; esac
            fi
        done <<<"$starts"
        if [ -z "$found" ]; then
            echo "compat-matrix: TENANT_SCHEMA's \`$line\` begins as no write FORMAT gives an op"
            bad=1
        fi
    done <<<"$TENANT_SCHEMA"
    return $bad
}

# The paragraphs on a sealed file bound to what it is, each `FILE|its first
# words`: the release's notes' and the operator's, which name what the old
# release says where the order is not kept.
SEALED_PARAGRAPHS=(
    "RELEASING.md|**A sealed file bound to what it is moves a sealed archive at once.**"
    "deploy/RUNBOOK.md|**A sealed archive's next file is bound to what it is, which older readers"
)

# old_words_named ROOT: each of SEALED_PARAGRAPHS in ROOT names every word
# b4, b5 and c3 hold the old release to (OLD_NOT_*), a line's break read as
# a space. Says what is missing; 1 where anything is.
old_words_named() {
    local root=$1 bad=0 entry para w
    for entry in "${SEALED_PARAGRAPHS[@]}"; do
        para=$(awk -v head="${entry#*|}" 'BEGIN { RS = "" } index($0, head) == 1' "$root/${entry%%|*}" 2>/dev/null |
            tr '\n' ' ' | tr -s ' ')
        if [ -z "$para" ]; then
            echo "compat-matrix: ${entry%%|*} has no paragraph beginning ${entry#*|}"
            bad=1
            continue
        fi
        for w in "$OLD_NOT_SEALED" "$OLD_NOT_ARCHIVE" "$OLD_NOT_DATABASE"; do
            if ! grep -qF -- "$w" <<<"$para"; then
                echo "compat-matrix: ${entry%%|*}'s paragraph ${entry#*|} does not name \`$w\`, which the old release says"
                bad=1
            fi
        done
    done
    return $bad
}

# run_cases SPEC...: each SPEC `case:part ...`, case_<case> run in a
# subshell of its own; its lines printed, its logs' tails where it failed.
# 1 where any case failed or any part went unsaid.
run_cases() {
    local spec c parts p n line own rc failed=0 expected= missing= unfinished=
    : >"$WORK/all-lines"
    for spec in "$@"; do
        c=${spec%%:*}
        parts=${spec#*:}
        expected="$expected $parts"
        CASE=$c
        C=$WORK/$c
        mkdir -p "$C"
        : >"$C/pids"
        : >"$C/lines"
        rm -f "$C/lines.extra" "$C/finished"
        SNAP=()
        PSEQ=()
        (
            set -eEuo pipefail
            # Always written down, whatever the case printed before: a case
            # dying after its first part is a failure, not a pass.
            trap 'echo "$CASE FAILED: line $LINENO: \`$BASH_COMMAND\` failed (exit $?)" >>"$C/lines"' ERR
            # shellcheck disable=SC2046 # one pid a word
            trap 'stop $(cat "$C/pids")' EXIT
            "case_$c"
            # Written once the case has returned, and required beside its
            # parts: under bash 3.2 a subshell with an EXIT trap that dies on
            # `set -u` exits 0, so its status alone cannot be believed.
            echo "$c" >"$C/finished"
        ) >"$C/case.out" 2>&1
        rc=$?
        if [ "$rc" != 0 ] && ! grep -q "^$c FAILED: " "$C/lines"; then
            echo "$c FAILED: the case exited $rc" >>"$C/lines"
        fi
        if [ ! -f "$C/finished" ]; then
            unfinished="$unfinished $c"
            if ! grep -q "^$c FAILED: " "$C/lines"; then
                echo "$c FAILED: the case did not finish (its status, $rc, says nothing: see its output)" >>"$C/lines"
            fi
        fi
        # Each part said once, and nothing said of a part not its own.
        for p in $parts; do
            n=$(grep -Ec "^$p (ok|FAILED): " "$C/lines" || true)
            if [ "$n" = 0 ]; then
                echo "$p FAILED: case $c printed no line for it (it stopped before, or never said it)" >>"$C/lines"
            elif [ "$n" != 1 ]; then
                echo "$p FAILED: case $c printed $n lines for it" >>"$C/lines"
            fi
        done
        while read -r line; do
            own=
            for p in $parts; do
                if [ "${line%% *}" = "$p" ]; then own=1; fi
            done
            # The case's own lines are its failures.
            case $line in "$c FAILED: "*) own=1 ;; esac
            [ -n "$own" ] || echo "$c FAILED: it printed a line of no part of its own ($parts): $line" >>"$C/lines.extra"
        done <"$C/lines"
        if [ -s "$C/lines.extra" ]; then cat "$C/lines.extra" >>"$C/lines"; fi
        cat "$C/lines"
        cat "$C/lines" >>"$WORK/all-lines"
        if [ "$rc" != 0 ] || grep -q ' FAILED: ' "$C/lines"; then
            failed=$((failed + 1))
            {
                echo "--- $c: what it printed"
                tail -20 "$C/case.out"
                for f in "$C"/*.log; do
                    [ -e "$f" ] || continue
                    echo "--- $f"
                    tail -12 "$f"
                done
            } >&2
        fi
    done
    # The end of the run held to the whole list.
    for p in $expected; do
        if ! grep -Eq "^$p ok: " "$WORK/all-lines" || grep -Eq "^$p FAILED: " "$WORK/all-lines"; then
            missing="$missing $p"
        fi
    done
    if [ "$failed" -gt 0 ] || [ -n "$missing" ] || [ -n "$unfinished" ]; then
        echo "compat-matrix: $failed case(s) failed; cases not finished:${unfinished:- none}; parts not held:${missing:- none (a case failed after its parts)}"
        return 1
    fi
    echo "compat-matrix: every part held:$expected"
}

# --self-test: the harness held to its own promises with toy cases and no
# binary -- a case dying after its first part, one printing a part too few,
# one dying in a command substitution (b2's path with no image), one
# printing a part not its own, one dying on an unset variable after every
# part, one exiting other than 0 with every part and its sentinel written
# (the status check alone), one failing a check in a helper used as an `if`
# condition, a state held by the old release's answer and not by a changed
# one, each failing the run -- and every table held to the tree, then to a
# tree with a code more or a code less.
self_test() {
    local out bad=0 toy
    case_t_good() { held t1 one; held t2 two; }
    case_t_dies() { held t3 one; false; held t4 two; }
    case_t_short() { held t5 one; }
    case_t_subst() {
        local v
        v=$(head -c 8 "$(first_image "$C")" | od -An -c)
        held t6 "$v"
    }
    case_t_alien() { held t7 one; held t8 "not its own"; }
    # Every part said, then an unset variable: bash 3.2 exits 0 from the
    # subshell with its EXIT trap; only the sentinel tells it did not finish.
    case_t_unset() {
        held t10 one
        echo "$never_set_variable"
        held t10b two
    }
    # Every part said and the sentinel written, then exit 3: only the
    # status check fails it.
    case_t_exit() {
        held t11 one
        echo "$CASE" >"$C/finished"
        exit 3
    }
    # A check in a helper used as an `if` condition: `set -e` does not act
    # there, so the helper's check is `|| fail`, which exits the case.
    case_t_cond() {
        t_check() { [ one = two ] || fail "the helper's check"; }
        if t_check; then :; fi
        held t12 one
    }
    # expect WHAT STATUS PATTERN SPEC...: run_cases on SPEC exits STATUS
    # (0, or 1 for any failure) and prints a line matching PATTERN.
    expect() {
        local what=$1 want=$2 pattern=$3 got
        shift 3
        out=$( (run_cases "$@") 2>/dev/null)
        got=$?
        [ "$got" -gt 1 ] && got=1
        if [ "$got" != "$want" ] || ! grep -Eq "$pattern" <<<"$out"; then
            echo "compat-matrix self-test FAILED: $what: exit $got, not $want, or no line /$pattern/: $(echo "$out" | tr '\n' ' ')"
            bad=1
        else
            echo "compat-matrix self-test ok: $what"
        fi
    }
    expect "a case printing every part passes" 0 '^compat-matrix: every part held: t1 t2$' "t_good:t1 t2"
    expect "a case dying after its first part fails, its unsaid part named" 1 '^t4 FAILED: case t_dies printed no line' \
        "t_good:t1 t2" "t_dies:t3 t4"
    expect "a case dying after its first part names its line" 1 '^t_dies FAILED: line [0-9]+: `false` failed' \
        "t_dies:t3 t4"
    expect "a case printing a part too few fails by the part's name" 1 'parts not held: t5b$' "t_short:t5 t5b"
    expect "a command failing in a substitution fails the case" 1 '^t_subst FAILED: ' "t_subst:t6"
    expect "a line of a part not its own fails the case" 1 '^t_alien FAILED: it printed a line of no part of its own' \
        "t_alien:t7"
    expect "an unset variable after every part fails the case" 1 '^t_unset FAILED: ' "t_unset:t10 t10b"
    expect "a case that did not finish is named in the run's last line" 1 'cases not finished: t_unset;' "t_unset:t10 t10b"
    expect "a status other than 0 fails a case whose parts and sentinel are all there" 1 '^t_exit FAILED: the case exited 3' \
        "t_exit:t11"
    expect "a failing check in a helper used as an if condition fails the case" 1 "^t_cond FAILED: the helper's check" \
        "t_cond:t12"
    # The old release's answer held by the new one's, and a changed key not.
    if state_holds '{"a":1,"b":[1,{"c":2}]}' '{"a":1,"b":[1,{"c":2,"later":3}],"also":4}' &&
        ! state_holds '{"a":1}' '{"a":2}' && ! state_holds '{"a":1,"b":2}' '{"a":1}' &&
        ! state_holds '"error"' '[]' && ! state_holds 'no answer to x' '"error"'; then
        echo "compat-matrix self-test ok: a state holds the older release's answer with keys added, not one changed or gone"
    else
        echo "compat-matrix self-test FAILED: state_holds"
        bad=1
    fi
    # What an old binary is held to leave as it was (b4 to b6, c3, i2): a
    # directory or a file as it was says nothing; a byte changed, a file
    # added and a file gone are each named, and a file read where it is gone
    # is named gone.
    local d=$WORK/sums before same changed file_before file_changed
    mkdir -p "$d/sub"
    echo one >"$d/a"
    echo two >"$d/sub/b"
    echo three >"$d/c"
    before=$(sums "$d")
    file_before=$(sums "$d/a")
    same=$(changed_files "$before" "$(sums "$d")")
    printf x >>"$d/a"
    echo four >"$d/sub/new"
    rm "$d/c"
    changed=$(changed_files "$before" "$(sums "$d")")
    file_changed=$(changed_files "$file_before" "$(sums "$d/a")")$(changed_files "$file_before" "$(sums "$d/gone")")
    if [ -z "$same" ] && [ "$changed" = "./a changed ./c gone ./sub/new added" ] &&
        [ "$file_changed" = "a changeda gone" ]; then
        echo "compat-matrix self-test ok: a file or a directory left as it was says nothing, and each file changed, added or gone is named"
    else
        echo "compat-matrix self-test FAILED: sums and changed_files: as it was \"$same\"; changed \"$changed\"; a file \"$file_changed\""
        bad=1
    fi
    # What stands on the old side, of each release it may be: 0.2.x or a later
    # one, whether it keeps a move's freeze, and one the matrix holds nothing
    # of refused rather than read as the oldest.
    local v said=
    for v in 0.1.10 0.2.0 0.2.10 1.0.0-rc.1 1.0.0-rc.2 1.0.0-rc.10 1.0.0 1.0.9 1.10.0 2.0.0 1.0 v1.0.0 1.0.0-beta.1 ''; do
        OLD_VERSION=$v
        said="$said $v"
        if ! old_known; then said="$said(unknown)"; continue; fi
        if old_is_02; then said="$said(0.2.x)"; fi
        if old_forgets_freezes; then said="$said(forgets)"; fi
    done
    if [ "$said" = " 0.1.10(unknown) 0.2.0(0.2.x)(forgets) 0.2.10(0.2.x)(forgets) 1.0.0-rc.1(forgets) 1.0.0-rc.2 1.0.0-rc.10 1.0.0 1.0.9 1.10.0 2.0.0 1.0(unknown) v1.0.0(unknown) 1.0.0-beta.1(unknown) (unknown)" ]; then
        echo "compat-matrix self-test ok: each release on the old side is 0.2.x or a later one, 1.0.0-rc.1 beside 0.2.x where a freeze is concerned, and a version of another form or before 0.2.0 is neither"
    else
        echo "compat-matrix self-test FAILED: what stands on the old side:$said"
        bad=1
    fi
    # A part written as two functions is said by the old side's own, and one
    # written for one side alone fails the run beside the other.
    t13_02() { held t13 "of 0.2.x"; }
    t13_1x() { held t13 "of a later release"; }
    t14_02() { held t14 "of 0.2.x"; }
    case_t_sided() { sided t13; }
    case_t_half() { sided t14; }
    OLD_VERSION=0.2.0
    expect "a part of two sides is said as 0.2.x has it" 0 '^t13 ok: of 0\.2\.x$' "t_sided:t13" "t_half:t14"
    OLD_VERSION=1.0.0-rc.1
    expect "a part of two sides is said as a later release has it, a candidate among them" 0 '^t13 ok: of a later release$' "t_sided:t13"
    OLD_VERSION=1.0.0
    expect "a part written for one side alone fails beside the other, by its name" 1 'parts not held: t14$' "t_half:t14"
    if out=$(sides_said); then
        echo "compat-matrix self-test ok: every part written as two functions has both, each holding it"
    else
        echo "compat-matrix self-test FAILED: $out"
        bad=1
    fi
    if out=$(unset -f b5_1x && f2_02() { true; } && sides_said) ||
        [ "$(grep -c 'no b5_1x holding it\|no f2_02 holding it' <<<"$out")" != 2 ]; then
        echo "compat-matrix self-test FAILED: a part with one of its two functions gone, or saying nothing, passed or failed in other words: $out"
        bad=1
    else
        echo "compat-matrix self-test ok: a part with one of its two functions gone, or saying nothing, fails, naming it"
    fi
    # A write an old release does not read is one of UNKNOWN_TO_OLD for as
    # long as the release is from before the one that reads it first.
    if (
        UNKNOWN_TO_OLD=("drop collection scratch|1.1.0|record kind 15|a word more")
        OLD_VERSION=1.0.9
        [ "$(unknown_entry "drop collection scratch")" = "record kind 15|a word more" ] &&
            unknown_entry >/dev/null && ! unknown_entry "drop statement gone" >/dev/null || exit 1
        OLD_VERSION=1.1.0
        ! unknown_entry "drop collection scratch" >/dev/null && ! unknown_entry >/dev/null
    ) && out=$(UNKNOWN_TO_OLD=("drop collection scratch|1.1.0|record kind 15") && check_tables "$ROOT") &&
        ! out=$(UNKNOWN_TO_OLD=("drop collection scratch|record kind 15") && check_tables "$ROOT") &&
        grep -q 'names no release that reads it first' <<<"$out"; then
        echo "compat-matrix self-test ok: a write an old release does not read is unknown to those before the release it names, and an entry naming none fails"
    else
        echo "compat-matrix self-test FAILED: UNKNOWN_TO_OLD by its release: $out"
        bad=1
    fi
    # The parts the run is held to are the ones compatibility.md's table
    # says it drives, both ways, each said there of either old side.
    if out=$(same_list "a part of CASES and a row of compatibility.md's table of the matrix" \
        "$(case_parts)" "$(doc_parts "$ROOT")"); then
        echo "compat-matrix self-test ok: every part of CASES has its row in compatibility.md's table, and every row a part"
    else
        echo "compat-matrix self-test FAILED: $out"
        bad=1
    fi
    if out=$(same_list "a part of a table with a row more" "$(case_parts)" "$(printf '%s\nz9\n' "$(doc_parts "$ROOT")" | sort)") ||
        ! grep -q 'not its first: z9' <<<"$out"; then
        echo "compat-matrix self-test FAILED: a row of compatibility.md's table naming no part passed: $out"
        bad=1
    else
        echo "compat-matrix self-test ok: a row of compatibility.md's table naming no part fails"
    fi
    out=$(doc_unsaid "$ROOT")
    if [ -z "$out" ]; then
        echo "compat-matrix self-test ok: every row of compatibility.md's table says what its parts hold of 0.2.0 and of a later release"
    else
        echo "compat-matrix self-test FAILED: compatibility.md's table does not say of both what these hold: $out"
        bad=1
    fi
    mkdir -p "$WORK/doc/docs/design"
    sed -E 's/^(\| e \|.*\|).*\|$/\1 |/; s/^(\| k \|).*(\|[^|]*\|)$/\1 \2/' "$ROOT/docs/design/compatibility.md" \
        >"$WORK/doc/docs/design/compatibility.md"
    out=$(doc_unsaid "$WORK/doc" | tr '\n' ' ')
    if [ "$out" = "e k " ]; then
        echo "compat-matrix self-test ok: a row with one of its two sides empty fails, by its parts"
    else
        echo "compat-matrix self-test FAILED: rows with a side emptied, e and k, were told as: $out"
        bad=1
    fi
    if out=$(check_tables "$ROOT"); then
        echo "compat-matrix self-test ok: every table names every code of the tree, and every line a code it has"
    else
        echo "compat-matrix self-test FAILED: the tables against the tree: $out"
        bad=1
    fi
    # The old release's words (b4, b5, c3) named where its notes are written
    # from; a word no paragraph says, and a paragraph gone, each fail by name.
    if out=$(old_words_named "$ROOT"); then
        echo "compat-matrix self-test ok: RELEASING.md's and the runbook's paragraphs on a sealed file name every word the old release refuses one in"
    else
        echo "compat-matrix self-test FAILED: $out"
        bad=1
    fi
    if out=$(OLD_NOT_DATABASE='a word no paragraph says' && old_words_named "$ROOT") ||
        ! grep -q "RELEASING.md's paragraph .* does not name \`a word no paragraph says\`" <<<"$out"; then
        echo "compat-matrix self-test FAILED: a word of the old release's no paragraph names passed, or failed in other words: $out"
        bad=1
    else
        echo "compat-matrix self-test ok: a word of the old release's a paragraph on a sealed file does not name fails, naming it"
    fi
    if out=$(SEALED_PARAGRAPHS=("RELEASING.md|**No such paragraph.**") && old_words_named "$ROOT") ||
        ! grep -q 'has no paragraph beginning \*\*No such paragraph' <<<"$out"; then
        echo "compat-matrix self-test FAILED: a paragraph on a sealed file gone passed, or failed in other words: $out"
        bad=1
    else
        echo "compat-matrix self-test ok: a paragraph on a sealed file gone fails, naming it"
    fi
    # Each table held both ways to a tree with a code more (a code with no
    # line) and to a table with a line more (a line with no code): the
    # tree's files copied, one mutated.
    toy=$WORK/toy
    for f in $CORE_SRC/engine.rs $CORE_SRC/engine/stored.rs $CORE_SRC/store.rs $CORE_SRC/codec.rs \
        $CORE_SRC/schema.rs $CORE_SRC/collate.rs $CORE_SRC/vector.rs crates/fennec-http/src/replication.rs; do
        mkdir -p "$toy/$(dirname "$f")"
        cp "$ROOT/$f" "$toy/$f"
    done
    mutant() {
        # mutant WHAT FILE AWK_PROGRAM NAME: FILE of the toy tree rewritten
        # by AWK_PROGRAM, which must change it, and check_tables must fail
        # naming NAME; the file is put back after.
        local what=$1 file=$toy/$2 prog=$3 name=$4
        cp "$file" "$file.orig"
        awk "$prog" "$file.orig" >"$file"
        if cmp -s "$file" "$file.orig"; then
            echo "compat-matrix self-test FAILED: $what: the mutation changed nothing (the source moved)"
            bad=1
        elif out=$(check_tables "$toy") || ! grep -q "$name" <<<"$out"; then
            echo "compat-matrix self-test FAILED: $what: passed, or failed without naming $name: $(echo "$out" | tr '\n' ' ' | cut -c1-300)"
            bad=1
        else
            echo "compat-matrix self-test ok: $what fails, naming $name"
        fi
        mv -f "$file.orig" "$file"
    }
    mutant "a record kind FORMAT does not name" $CORE_SRC/engine.rs '{ print } END { print "const REC_NEXT_ONE: u8 = 15;" }' \
        'REC_NEXT_ONE has no line in FORMAT'
    mutant "a type tag in a file of its own, its visibility pub(in ..)" $CORE_SRC/collate.rs \
        '{ print } END { print "pub(in crate::engine) const TAG_NEXT_ONE: u8 = 19;" }' 'TAG_NEXT_ONE has no line in FORMAT'
    mutant "a graph version GRAPHS does not name" $CORE_SRC/vector.rs \
        '{ print } /^const GRAPH_VERSION: u8/ { print "const GRAPH_VERSION_NEXT_ONE: u8 = 11;" }' 'GRAPH_VERSION_NEXT_ONE has no line in GRAPHS'
    mutant "an index kind decode_index reads and encode_index does not write" $CORE_SRC/schema.rs \
        '{ print } /^        0 => IndexKind::None,$/ { print "        12 => IndexKind::None," }' '12 has no line in INDEX_KINDS'
    mutant "an index kind encode_index writes and decode_index does not read" $CORE_SRC/schema.rs \
        '{ print } /^        IndexKind::Geo => out.push\(10\),$/ { print "        IndexKind::Geo => out.push(13)," }' 'not its second: 13'
    mutant "a metric code SMALL_CODES does not name" $CORE_SRC/schema.rs \
        '{ print } /^            2 => Metric::Dot,$/ { print "            3 => Metric::Dot," }' 'metric:3 has no line in SMALL_CODES'
    mutant "a quantization code SMALL_CODES does not name" $CORE_SRC/schema.rs \
        '{ print } /^            2 => Some\(Quant::Bit\),$/ { print "            3 => Some(Quant::Bit)," }' 'quant:3 has no line in SMALL_CODES'
    mutant "a collation code SMALL_CODES does not name" $CORE_SRC/collate.rs \
        '{ print } /^            2 => Some\(Collation::Root\),$/ { print "            3 => Some(Collation::Root)," }' 'collation:3 has no line in SMALL_CODES'
    mutant "a message tag the replica reads and the primary does not write" crates/fennec-http/src/replication.rs \
        '{ print } /^        b.E. => Message::End/ { print "        b'"'"'Z'"'"' => Message::End(String::new())," }' 'not its first: Z'
    mutant "a message tag the replica compares before it decodes and the primary does not write" \
        crates/fennec-http/src/replication.rs \
        '{ print } /^        if tag == b.I. \{$/ { print "        if tag == b'"'"'Y'"'"' {}" }' 'not its first: Y'
    for t in FORMAT GRAPHS INDEX_KINDS SMALL_CODES STREAM; do
        # The table with a line more, for a code the tree has not.
        if out=$(eval "$t=(\"\${$t[@]}\" \"ZZ_NEXT_ONE|put nothing\")" && check_tables "$ROOT"); then
            echo "compat-matrix self-test FAILED: a line of $t for no code of the tree passed"
            bad=1
        elif grep -q "$t names ZZ_NEXT_ONE" <<<"$out"; then
            echo "compat-matrix self-test ok: a line of $t naming no code of the tree fails"
        else
            echo "compat-matrix self-test FAILED: a $t line for no code failed in other words: $out"
            bad=1
        fi
    done
    # TENANT_SCHEMA held to the ops HISTORY's definitions make: without the
    # statement of one, and with a statement of a form FORMAT gives no op,
    # each failing by name.
    if out=$(TENANT_SCHEMA=$(grep -v ' every ' <<<"$TENANT_SCHEMA") && tenant_ops) ||
        ! grep -qF 'no statement beginning `create statement tidy every 1d`, the write FORMAT gives OP_SCHEDULED' <<<"$out"; then
        echo "compat-matrix self-test FAILED: TENANT_SCHEMA without its schedule passed, or failed in other words: $out"
        bad=1
    else
        echo "compat-matrix self-test ok: TENANT_SCHEMA without the statement of an op a definition of HISTORY makes fails, naming the op"
    fi
    if out=$(TENANT_SCHEMA="$TENANT_SCHEMA
create statement odd() as get notes count" && tenant_ops) ||
        ! grep -qF '`create statement odd() as get notes count` begins as no write FORMAT gives an op' <<<"$out"; then
        echo "compat-matrix self-test FAILED: a statement of TENANT_SCHEMA of no op's form passed, or failed in other words: $out"
        bad=1
    else
        echo "compat-matrix self-test ok: a statement of TENANT_SCHEMA beginning as no op's write fails, naming it"
    fi
    return $bad
}

WORK=$(mktemp -d "${TMPDIR:-/tmp}/fennec-compat.XXXXXX")
: >"$WORK/pids"
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

if [ "${1:-}" = --self-test ]; then
    command -v jq >/dev/null || { echo "compat-matrix: needs jq" >&2; exit 2; }
    self_test
    exit $?
fi

OLD=$(cd "${1:?$usage}" && pwd)
NEW=$(cd "${2:?$usage}" && pwd)
for dir in "$OLD" "$NEW"; do
    for b in fennec-server fennec fennec-shard; do
        [ -x "$dir/$b" ] || { echo "compat-matrix: $dir holds no $b" >&2; exit 2; }
    done
done
for tool in curl jq openssl; do
    command -v "$tool" >/dev/null || { echo "compat-matrix: needs $tool" >&2; exit 2; }
done
OLD_SAYS=$(first_line "$OLD/fennec-server" --version)
NEW_SAYS=$(first_line "$NEW/fennec-server" --version)
OLD_VERSION=${OLD_SAYS##* }
old_known || {
    echo "compat-matrix: $OLD/fennec-server says \"$OLD_SAYS\": the matrix holds this tree beside 0.2.0 and each release after it, X.Y.Z or X.Y.Z-rc.N" >&2
    exit 2
}

# Both trees may say the same version (this tree's is bumped at a release),
# so the binaries are told apart by their paths and bytes.
for side in OLD NEW; do
    dir=$OLD
    [ "$side" = NEW ] && dir=$NEW
    for b in fennec-server fennec fennec-shard; do
        echo "$(echo "$side" | tr 'A-Z' 'a-z'): $dir/$b, sha256 $(digest "$dir/$b"), says \"$(first_line "$dir/$b" --version)\""
    done
done
for b in fennec-server fennec fennec-shard; do
    if [ "$(digest "$OLD/$b")" = "$(digest "$NEW/$b")" ]; then
        echo "compat-matrix: $OLD/$b and $NEW/$b are the same bytes: the matrix would hold a release to itself" >&2
        exit 2
    fi
done
check_tables "$ROOT" || exit 1

SPECS=()
# Every case of CASES unless COMPAT_CASES names some: one list, so a case
# added there runs without a second list to forget it in.
for c in ${COMPAT_CASES:-$(case_names)}; do
    found=
    for spec in "${CASES[@]}"; do
        if [ "${spec%%:*}" = "$c" ]; then found=$spec; fi
    done
    [ -n "$found" ] || { echo "compat-matrix: no case $c (${CASES[*]})" >&2; exit 2; }
    SPECS+=("$found")
done
run_cases "${SPECS[@]}"
