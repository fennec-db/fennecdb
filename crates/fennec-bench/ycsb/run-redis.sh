#!/bin/sh
# YCSB with Redis beside fennec-server -- on the Mac and in Docker --,
# PostgreSQL and MongoDB, in turns, three runs: the lines
# benchmarks-ycsb.html#ycsb-redis is written from once they are in
# results/ycsb.tsv. Hours long (about nine on the M1 Air: 33 cells a system a
# run, Redis's 48 with its snapshot mode, each 45 s with its idle gap, the
# loads, three idle minutes between systems), so it runs in the background
# and appends as it goes:
#
#   export FENNEC_BENCH_MACHINE=m1-air
#   nohup crates/fennec-bench/ycsb/run-redis.sh > ycsb-redis.log 2>&1 &
#
# from the repository's root, on a machine doing nothing else: the probe
# each cell waits on (`cool`) catches a CPU that is hot, not one another
# program is using, and the idle speed it holds them to is measured at the
# start. So the script first waits for the load average to fall under
# QUIET_LOAD (2 by default); PROBE_BASE=<ms> holds the cells to an idle
# probe measured before instead (62.5 ms on the Air).
#
# First a --verify pass over Redis, A to F at 1 and 16 clients, its three
# modes, into verify.tsv as run `rv`; the measurement starts only if it
# found no mismatch. Then the measurement, runs `rd1`-`rd3` (`RUN=rx`
# names them `rx1`-`rx3`, for runs that replace those), into
# results/ycsb.tsv. Its cells of fennec-server, fennec-server in Docker,
# PostgreSQL and MongoDB join the medians of those cells' earlier runs:
# commit them with the pages `CI=1 python3 site/build.py` then flags, or
# name the earlier runs in results/superseded.tsv so every compared cell is of one
# day. Refused before anything starts: no FENNEC_BENCH_MACHINE, the label
# every line names the hardware by, or one site/build.py's MACHINES does
# not list (`m1-air`, an M1 MacBook Air, is one; never this host's name).
set -eu
cd "$(dirname "$0")/../../.."
# The label first, before the wait for a quiet machine and any build
# (env-check.sh's `env_labelled`), in a shell of its own: this one keeps
# no trap, so a TERM ends it at once, in the middle of a wait too.
(. crates/fennec-bench/ycsb/env-check.sh && trap env_end EXIT && env_labelled) || exit 2

results=crates/fennec-bench/results/ycsb.tsv
verify=crates/fennec-bench/ycsb/verify.tsv
probe=${PROBE_BASE:+--probe-base $PROBE_BASE}
run=${RUN:-rd}

# Kept awake: the Mac sleeping in the middle of a run cuts it short.
awake=""
if command -v caffeinate >/dev/null 2>&1; then
    awake="caffeinate -i"
fi

load() {
    if [ "$(uname)" = Darwin ]; then
        sysctl -n vm.loadavg | awk '{print $2}'
    else
        cut -d' ' -f1 /proc/loadavg
    fi
}
while [ "$(load | awk -v q="${QUIET_LOAD:-2}" '{print ($1 < q)}')" != 1 ]; do
    echo "$(date '+%H:%M') load $(load), waiting for a quiet machine"
    sleep 60
done

# fennec-server's image for `server-docker`, and the images the others run.
docker build -t fennecdb-ycsb .
for image in redis:7 postgres:17 mongo:8 alpine; do
    docker image inspect "$image" >/dev/null 2>&1 || docker pull "$image"
done

echo "$(date '+%F %H:%M') verify pass"
# shellcheck disable=SC2086
$awake make ycsb YCSB_ARGS="--systems redis --records 100000 --seconds 10 \
    --threads 1,16 --modes durable,buffered,snapshot --run-id rv \
    --verify $verify --out ${TMPDIR:-/tmp}/ycsb-redis-verify.tsv $probe"
wrong=$(awk -F'\t' '$1 == "rv" && $2 == "redis" && ($10 != 0 || $11 != 0)' "$verify")
if [ -n "$wrong" ]; then
    echo "--verify found answers not as written:"
    echo "$wrong"
    exit 1
fi

echo "$(date '+%F %H:%M') measurement"
# shellcheck disable=SC2086
$awake make ycsb YCSB_ARGS="--systems server,server-docker,pg,mongo,redis \
    --modes durable,buffered,snapshot --runs 3 --run-id $run --out $results $probe"
echo "$(date '+%F %H:%M') done: ./target/release/ycsb report $results"
