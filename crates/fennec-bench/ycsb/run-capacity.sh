#!/bin/sh
# What a connection and an open tenant cost fennec-server (`make
# capacity-bench`): the server's memory -- its resident set, anonymous and
# file-backed apart, and its cgroup's charge, kernel and sockets apart --
# threads and descriptors, and a request's p99, with CONNS connections held
# idle and sending a request a second each; on a `--dir` node, TENANTS open
# tenants empty and under each index kind of KINDS, ROWS rows each, what
# `--max-memory` holds the node to and what closing them gives back; and
# the peak of a SEED_ROWS-row sync seed, a replica's stream read in parts. Everything runs in Docker's
# VM: the server in a container, its clients in another on a network of
# their own -- never this machine's loopback, whose ports many clients ran
# out on 2026-10-25, cutting every program here off the network.
# src/bin/capacity.rs says what each part reads and how;
# docs/design/benchmarks.md#capacity what it cannot say.
#
#   export FENNEC_BENCH_MACHINE=m1-air
#   crates/fennec-bench/ycsb/run-capacity.sh --preflight
#   nohup crates/fennec-bench/ycsb/run-capacity.sh > capacity.log 2>&1 &
#   crates/fennec-bench/ycsb/run-capacity.sh --self-test
#
# from the repository's root, on a machine doing nothing else. Defaults:
# 100, 1 000 and 10 000 connections, idle and at a request a second; 1 000,
# 5 000 and 10 000 tenants of 1 000 rows -- 5 000 the size `@text` and
# `@hnsw` fit in Docker Desktop's 4 GiB VM, whose slope from 1 000 is the
# one the pages quote for every kind; a 1 000 000-row seed; three runs.
# Each setting is an environment variable (src/bin/capacity.rs's
# CONN_SIZES and TENANT_SIZES are these, a test holding the two alike):
#
#   CONNS=100,1000,10000 MODES=idle,rate CELL_SECONDS=30 WARMUP=5 SETTLE=3
#   TENANTS=1000,5000,10000 KINDS=empty,hash,sorted,text,hnsw ROWS=1000 DIM=32
#   SEED_ROWS=1000000 PARTS=connections,tenants,seed RUNS=3 GAP=60 RUN=cap
#   QUIET_LOAD=4 RESULTS=crates/fennec-bench/results
#   ENV_LOAD_WAIT=900 ENV_EVERY=30 (ycsb/env-check.sh)
#
# A cell the machine cannot hold is skipped, and its line says why
# (`skipped`): at a request a second a connection is a thread on each
# side, refused past the VM's threads-max; a tenants cell is estimated from
# the size before it and refused past four fifths of the VM's memory. A
# kind left with one size measured has no slope, and the run says so. A
# cell that failed says so (`failed`) -- one short of its bar too, every
# connection or tenant asked for and no error -- the others of its part
# measured still. The lines go to RESULTS/capacity.tsv, family `capacity`, through
# tools/bench_record.py as each part ends -- as measured, the run's id
# RUN<n> -- and `./target/release/capacity report
# crates/fennec-bench/results/capacity.tsv` prints the medians and the
# slopes the pages quote.
#
# Refused before anything starts: no FENNEC_BENCH_MACHINE, the label every
# line names the hardware by, or one site/build.py's MACHINES does not list
# (`m1-air`, an M1 MacBook Air, is one; never this host's name) --
# `--preflight` says so too --, less free disk than the run needs
# (printed), a load average over QUIET_LOAD, a part it has no name for.
# Before each part the load must be down to QUIET_LOAD (waited for,
# ENV_LOAD_WAIT s at most) and the host's and Docker's VM's disks must
# have room, and while it runs both are held to a gigabyte
# (ycsb/env-check.sh): a part the environment cannot take ends the run,
# written `env_failed` -- the environment's failure, never a pass and never
# the server's. `--preflight`, in a window where the network may be used,
# says what must be on this machine first and builds the server's image
# from this tree, labelled with the tree's identity; a run checks the same
# before it starts anything and runs the server from that image's id,
# refusing one built from another tree: nothing is pulled, fetched or
# built while it runs but this tree's tools, offline. Everything it starts
# is named p7-<its pid>-* -- containers, the network, the volumes -- so
# that a run never removes another's, and removed when it ends, however it
# ends: `kill <its pid>` stops it cleanly, the lines of the cells measured
# so far kept (`--self-test` holds the trap's stops with toys, not this).
set -eu
cd "$(dirname "$0")/../../.."
ENV_PREFIX=p7
. crates/fennec-bench/ycsb/env-check.sh
# Until the run's own cleanup takes over: what a bounded docker call was
# in, stopped, however the script ends (the pre-flight's build among them).
trap env_end EXIT
trap 'exit 130' INT TERM
# Where the lines go, before the pre-flight asks for their machine's label
# (`env_machine`: the tree's results take one MACHINES lists).
RESULTS=${RESULTS:-crates/fennec-bench/results}
ENV_RESULTS=$RESULTS
case ${1:-} in
--self-test)
    # Sizes any disk has room for: the toys measure nothing.
    export TENANTS=10 SEED_ROWS=1000
    env_self_test crates/fennec-bench/ycsb/run-capacity.sh ''
    exit
    ;;
--preflight)
    env_preflight build
    exit
    ;;
esac

CONNS=${CONNS:-100,1000,10000}
MODES=${MODES:-idle,rate}
CELL_SECONDS=${CELL_SECONDS:-30}
WARMUP=${WARMUP:-5}
SETTLE=${SETTLE:-3}
TENANTS=${TENANTS:-1000,5000,10000}
KINDS=${KINDS:-empty,hash,sorted,text,hnsw}
ROWS=${ROWS:-1000}
DIM=${DIM:-32}
SEED_ROWS=${SEED_ROWS:-1000000}
PARTS=${PARTS:-connections,tenants,seed}
RUNS=${RUNS:-3}
GAP=${GAP:-60}
RUN=${RUN:-cap}
QUIET_LOAD=${QUIET_LOAD:-4}
# What the run is made of, each replaced by a toy in `--self-test`.
CAPACITY=${CAPACITY:-./target/release/capacity}
LINUX_TOOLS=${LINUX_TOOLS:-crates/fennec-bench/ycsb/linux-tools.sh}
# The run's own names, its process id in each.
P=p7-$$
ENV_PREFIX=$P

# A part's arguments, or no part at all.
part_args() {
    case $1 in
    connections)
        echo "--sizes $CONNS --modes $MODES --seconds $CELL_SECONDS --warmup $WARMUP --settle $SETTLE"
        ;;
    tenants) echo "--sizes $TENANTS --kinds $KINDS --rows $ROWS --dim $DIM --settle $SETTLE" ;;
    seed) echo "--rows $SEED_ROWS --settle $SETTLE" ;;
    *) return 1 ;;
    esac
}
for part in $(echo "$PARTS" | tr , ' '); do
    part_args "$part" >/dev/null || {
        echo "PARTS: no part $part (connections, tenants, seed)" >&2
        exit 2
    }
done
# The label every line of the run names the machine by, asked first:
# refused without one before anything is built or started (env-check.sh).
env_labelled

# The largest of a list of sizes.
largest() {
    echo "$1" | tr , '\n' | sort -n | tail -n 1
}
# What the parts asked for may write, KB, on each disk, the largest of
# them: the tenants' files, twice a row of 64 bytes and its vector's
# components -- the largest tenant, 1 000 rows of `vector<32>` under
# @hnsw, was 181 324 bytes, 181 a row (2026-12-05), and a cell's copies
# stay until it ends -- or the seed's file and the image its server writes
# beside it, and a GB more. The image the VM keeps of its disk grows on
# this machine's as the VM writes.
need=0
case ,$PARTS, in
*,tenants,*) need=$(($(largest "$TENANTS") * ROWS * (64 + DIM * 4) * 2 / 1024)) ;;
esac
case ,$PARTS, in
*,seed,*) [ $((SEED_ROWS * 300 / 1024)) -gt "$need" ] && need=$((SEED_ROWS * 300 / 1024)) ;;
esac
need=$((need + (1 << 20)))
ENV_FLOOR=$((1 << 20))
free=$(df -k . | awk 'NR == 2 {print $4}')
echo "needs $((need >> 20)) GB of disk, $((free >> 20)) GB free; refused over a load of $QUIET_LOAD"
if [ "$free" -lt "$need" ]; then
    echo "not enough disk: $((need >> 20)) GB needed, $((free >> 20)) GB free" >&2
    exit 2
fi
if [ "$(env_load | awk -v q="$QUIET_LOAD" '{print ($1 > q)}')" = 1 ]; then
    echo "the load average is $(env_load), over $QUIET_LOAD: the machine is not quiet" >&2
    exit 2
fi

child=
id=
# The guard's verdict (ENV_MARKER) and the lines a part writes as it
# measures (FENNECBENCH_RECORD).
gate=$(mktemp -d "${TMPDIR:-/tmp}/p7-gate.XXXXXX")
ENV_MARKER=$gate/env-failed
lines=$gate/lines
: >"$lines"
export FENNECBENCH_RECORD="$lines"
# The lines a part wrote, appended under the run's id, as measured.
record() {
    if [ -s "$lines" ]; then
        python3 tools/bench_record.py capacity --run "$1" --lines "$lines" --results "$RESULTS"
        : >"$lines"
    fi
}
# shellcheck disable=SC2329 # the EXIT trap's
cleanup() {
    env_stop_child
    env_stop_guard
    # A part interrupted: the cells it measured before, kept.
    [ -n "$id" ] && { record "$id" || true; }
    # Each call goes on past a failure: under `set -e` the first to fail
    # ends the trap, and run-soak.sh's left a run's volumes behind so.
    env_within 120 "docker rm" docker rm -f "$P-server" "$P-client" "$P-agent" \
        "$P-look" "$P-watch" "$P-build" "$P-df" >/dev/null 2>&1 || true
    env_within 60 "docker network rm" docker network rm "$P-net" >/dev/null 2>&1 || true
    env_within 120 "docker volume rm" docker volume rm -f "$P-data" "$P-tools" >/dev/null 2>&1 || true
    [ -n "$gate" ] && [ -d "$gate" ] && rm -rf "$gate"
    env_end
    return 0
}
trap cleanup EXIT
trap 'exit 130' INT TERM
# A step run in the background and waited for, so a signal reaches the
# trap at once and the trap stops it.
step() {
    "$@" &
    child=$!
    s=0
    wait "$child" || s=$?
    child=
    return "$s"
}

# rustup's cargo, never another on the PATH (CLAUDE.md).
cargo=${CARGO:-cargo}
[ -z "${CARGO:-}" ] && [ -x "$HOME/.cargo/bin/cargo" ] && cargo="$HOME/.cargo/bin/cargo"
awake=""
if command -v caffeinate >/dev/null 2>&1; then
    awake="caffeinate -i"
fi
export FENNEC_BENCH_MACHINE

env_preflight || {
    echo "the pre-flight failed: nothing was started" >&2
    exit 2
}
echo "$(date '+%F %H:%M') the tools"
step "$LINUX_TOOLS" "$P"
step "$cargo" build --release --offline -q -p fennec-bench --bin capacity --no-default-features
# The run's own network, which reaches nothing past its containers.
env_within 60 "docker network create" docker network create --internal "$P-net" >/dev/null

# The environment failed a part of run $2 ($1): what it measured before
# kept, the part written as the environment's, and the run ends.
env_failed() {
    echo "$(date '+%F %H:%M') the environment's failure: $3" >&2
    record "$2"
    python3 tools/bench_record.py capacity --run "$2" --cell "$1" env_failed=1 --results "$RESULTS"
    "$CAPACITY" report "$RESULTS/capacity.tsv" || true
    exit 3
}

r=1
while [ "$r" -le "$RUNS" ]; do
    id="$RUN$r"
    for part in $(echo "$PARTS" | tr , ' '); do
        echo "$(date '+%F %H:%M') run $r: $part"
        env_check "$need" "$P-data" || env_failed "$part" "$id" "$ENV_WHY"
        ENV_VOLUME="$P-data" ENV_KILL="$P-server $P-client $P-agent $P-look $P-watch"
        s=0
        # The server from the image the pre-flight found labelled with this
        # tree, by its id: a build moving the tag meanwhile changes nothing.
        # shellcheck disable=SC2046,SC2086 # the part's arguments and caffeinate, a word each
        guarded $awake "$CAPACITY" "$part" --image "$ENV_IMAGE" --name "$P" $(part_args "$part") || s=$?
        record "$id"
        [ -s "$ENV_MARKER" ] && env_failed "$part" "$id" "$(cat "$ENV_MARKER")"
        if [ "$s" != 0 ]; then
            echo "$(date '+%F %H:%M') the $part part ended with $s: its lines say which cells failed"
        fi
        if [ "$GAP" -gt 0 ]; then
            echo "$(date '+%F %H:%M') idle $GAP s"
            step sleep "$GAP"
        fi
    done
    r=$((r + 1))
done
id=
echo "$(date '+%F %H:%M') done"
"$CAPACITY" report "$RESULTS/capacity.tsv"
