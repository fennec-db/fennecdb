#!/bin/sh
# A release's night: the candidate against the release before it, both
# built here by one compiler and measured in turns, every family the pages
# state -- YCSB in process, against the server and against the server in
# Docker; scale-bench at 1 000 000 x 128; BEIR's SciFact; the requests and
# the round trip taken apart; replica-bench -- three runs a side, and the
# comparison that judges them (tools/bench_compare.py: no cell's median
# worse than the base's by more than the larger of the two sides' spreads
# and 3%).
#
#   export FENNEC_BENCH_MACHINE=m1-air
#   crates/fennec-bench/ycsb/run-ab.sh --preflight
#   crates/fennec-bench/ycsb/run-ab.sh --build-base
#   crates/fennec-bench/ycsb/run-ab.sh --plan
#   crates/fennec-bench/ycsb/run-ab.sh --dry
#   nohup crates/fennec-bench/ycsb/run-ab.sh > night-ab.log 2>&1 &
#
# from the repository's root, on a machine doing nothing else. The sides
# are parameters, the next release's night being this one against 1.0:
#
#   BASE=v0.2.0 CANDIDATE=HEAD RUNS=3
#   FAMILIES="ycsb scale beir requests roundtrip replica"
#   WORK=$HOME/.cache/fennecdb-ab RESULTS=crates/fennec-bench/results
#   RUN=ab-<the candidate's commit> GAP=180 QUIET_LOAD=4 SILENT=900
#   PROBE_BASE=<ms> ENV_LOAD_WAIT=900 ENV_EVERY=30 (ycsb/env-check.sh)
#   YCSB_RECORDS=1000000 YCSB_SECONDS=30 YCSB_WARMUP=5 YCSB_THREADS=1,4,16
#   YCSB_WORKLOADS=ABCDEF YCSB_GAP=10 SCALE_ROWS=1000000 SCALE_DIM=128
#   RT_RECORDS=100000 RT_OPS=20000 REPLICA_ROWS=100000 REPLICA_DIM=128
#   FAILOVER_TRIALS=10 BEIR_DATASET=scifact BASE_HARNESS=this
#
# `--preflight`, in a window where the network may be used, makes
# everything a run needs, once, under WORK and never in the repository:
# an export of each commit (`git archive`, a tree with no checkout); in
# both, this tree's build recipe over the commit's own -- rust-toolchain.toml,
# the Dockerfile, .dockerignore, tools/image-cargo.sh -- so that one
# compiler, this tree's pin, builds both sides, natively and in the images
# (v0.2.0's own files say `stable` and `rust:alpine`, whatever those are
# that day); the native binaries of each; the server's image of each,
# plain and with `--features timing`, tagged and labelled with its commit,
# its server under the user its own Dockerfile runs it as (v0.2.0's `USER
# 65534:65534`, which this tree's Dockerfile does not say: its server
# becomes FENNEC_USER by itself, and v0.2.0's under it would stay root);
# BEIR's dataset, by its checksum, and the vectors beir/embed.mjs writes
# beside it. Then it looks at each as a run does, with no network. The
# output names the compiler.
#
# One harness measures both sides wherever it can. Where a bench only
# talks to a server -- YCSB's `server` and `server-docker`, scale, the
# round trip -- the candidate's build of this tree's bench drives each
# side's server (`FENNECBENCH_SERVER`, `--image`, `FENNEC_SERVER`): one
# client, two servers, and no build ever opens a file another wrote.
# Where a bench links the engine -- requests makes its file in process,
# BEIR and the replica's example run it in process, the failover's example
# is the server's own -- this tree's source of it is built in each export
# against that side's crates (BASE_HARNESS=own: the base's own source,
# which must then write FENNECBENCH_RECORD's lines itself). YCSB in
# process is the one bench each side measures with its own program: `ycsb`
# is the engine's whole surface, and the base's cells are the base's
# `ycsb`'s (v0.2.0's writes the wide lines of before the schema, which
# tools/bench_record.py reads). `--preflight` says how far the two differ.
#
# A run measures pairs: one unit -- a YCSB system's grid, the scale run, a
# bench -- by both sides back to back, the side that goes first changing
# from pair to pair. Before each side the load must be down to QUIET_LOAD
# (waited for, ENV_LOAD_WAIT s at most), GAP idle seconds pass and the
# CPU probe must run within 4% of the idle speed taken at the run's start
# (`ycsb cool`: the fanless Air slows under minutes of load); `ycsb` holds
# each of its cells to the same idle speed (`--probe-base`). A pair's rows
# are appended once both sides have measured it, through
# tools/bench_record.py: the candidate's to RESULTS/<family>.tsv, where the
# pages' medians read them, the base's to RESULTS/base/<family>.tsv, which
# no page reads, under run ids that name the side (<RUN>-cand-2,
# <RUN>-base-2) and each side's own commit. A pair is then marked under
# WORK, and a run started again measures the pairs still owed and no
# other: a night cut short goes on the next. Never one side on one night
# and the other on another: a pair one side of which failed is measured
# again whole.
#
# `--build-base` is the base's part of the pre-flight and no more: its
# export, this tree's files over it, its binaries -- and its images, where
# FAMILIES names a unit that runs in one -- by the pre-flight's own steps,
# then the look at each. Nothing of the candidate, no dataset, no label
# asked for. It is what .github/workflows/night-base.yml runs on a pull
# request that changes a file laid over the base: the base is another
# release's tree, which no other job builds under this tree's files, and one
# of them asking its crates for what they do not have was found by a
# pre-flight alone, the night it was run. A build that fails is said by the
# side, the step and the files laid, the compiler's own lines above it
# naming the file. Exit status 0 built, 2 not.
#
# `--plan` prints every command a run would make, in order, with the
# minutes each is estimated at, and runs nothing -- the pairs still owed,
# where WORK holds a night's marks. `--dry` is the whole
# path in minutes: tiny sizes and one run a side unless a setting says
# otherwise, no wait for a quiet machine, its rows in WORK/dry/results
# and never the tree's (RESULTS is not read), its verdict no verdict.
#
# Refused before anything starts, a dry run too: no FENNEC_BENCH_MACHINE,
# the label every row names the hardware by, or this host's name for one,
# and, for the tree's results, one site/build.py's MACHINES does not list
# (`m1-air`, an M1 MacBook Air, is one) -- the pre-flight says it last, its
# builds made all the same --; something
# the pre-flight makes that is missing or was made for another commit,
# compiler or harness (each said, with how to get it), less free disk than
# the largest unit needs. While
# a unit runs, the disks are held to a floor and its output to a line
# every SILENT seconds; one that fails either is stopped, and the run
# ends there as the environment's failure, its pairs owed. Everything a
# run starts is stopped when it ends, however it ends: the unit's whole
# process tree by its pids -- a bench stopped alone leaves the server it
# started -- its containers by the run's own names (ab-<pid>-*; the round
# trip's `fennecrt-server` where this run started it), its files under
# WORK/tmp. `kill <its pid>` stops it cleanly. The last line it prints
# begins `night-ab: END`.
#
# Exit status: 0 every pair measured and the comparison within the bar; 1
# measured, and a cell past the bar (the comparison's table above it); 3
# pairs owed or runs missing; 2 refused before anything started.
set -eu
cd "$(dirname "$0")/../../.."

usage() {
    echo "usage: run-ab.sh [--preflight | --build-base | --plan | --dry]" >&2
    exit 2
}
[ $# -le 1 ] || usage
ab_mode=${1:-run}
case $ab_mode in
run | --preflight | --build-base | --plan | --dry) ;;
*) usage ;;
esac

if [ "$ab_mode" = --dry ]; then
    # The whole path, small: nothing here is a figure, and each of these
    # is still the setting's where one is given.
    RUNS=${RUNS:-1} GAP=${GAP:-5} QUIET_LOAD=${QUIET_LOAD:-100000} COOL_MOST=${COOL_MOST:-0}
    FLOOR_KB=${FLOOR_KB:-262144}
    YCSB_RECORDS=${YCSB_RECORDS:-20000} YCSB_SECONDS=${YCSB_SECONDS:-3} YCSB_WARMUP=${YCSB_WARMUP:-1}
    YCSB_THREADS=${YCSB_THREADS:-1,4} YCSB_WORKLOADS=${YCSB_WORKLOADS:-ACE} YCSB_GAP=${YCSB_GAP:-1}
    SCALE_ROWS=${SCALE_ROWS:-20000} SCALE_DIM=${SCALE_DIM:-32}
    RT_RECORDS=${RT_RECORDS:-5000} RT_OPS=${RT_OPS:-1000}
    REPLICA_ROWS=${REPLICA_ROWS:-5000} REPLICA_DIM=${REPLICA_DIM:-32} FAILOVER_TRIALS=${FAILOVER_TRIALS:-1}
fi
BASE=${BASE:-v0.2.0}
CANDIDATE=${CANDIDATE:-HEAD}
RUNS=${RUNS:-3}
FAMILIES=${FAMILIES:-ycsb scale beir requests roundtrip replica}
WORK=${WORK:-$HOME/.cache/fennecdb-ab}
RESULTS=${RESULTS:-crates/fennec-bench/results}
GAP=${GAP:-180}
QUIET_LOAD=${QUIET_LOAD:-4}
SILENT=${SILENT:-900}
YCSB_RECORDS=${YCSB_RECORDS:-1000000}
YCSB_SECONDS=${YCSB_SECONDS:-30}
YCSB_WARMUP=${YCSB_WARMUP:-5}
YCSB_THREADS=${YCSB_THREADS:-1,4,16}
YCSB_WORKLOADS=${YCSB_WORKLOADS:-ABCDEF}
YCSB_GAP=${YCSB_GAP:-10}
SCALE_ROWS=${SCALE_ROWS:-1000000}
SCALE_DIM=${SCALE_DIM:-128}
RT_RECORDS=${RT_RECORDS:-100000}
RT_OPS=${RT_OPS:-20000}
REPLICA_ROWS=${REPLICA_ROWS:-100000}
REPLICA_DIM=${REPLICA_DIM:-128}
FAILOVER_TRIALS=${FAILOVER_TRIALS:-10}
BEIR_DATASET=${BEIR_DATASET:-scifact}
# BEIR's own distribution, held to the bytes it had on 2026-12-04 (its md5
# as BEIR's table gives it, 5f7d1de60b170fc8027bb7898e2efca1).
BEIR_URL=${BEIR_URL:-https://public.ukp.informatik.tu-darmstadt.de/thakur/BEIR/datasets/$BEIR_DATASET.zip}
BEIR_SHA256=${BEIR_SHA256:-536e14446a0ba56ed1398ab1055f39fe852686ecad24a6306c80c490fa8e0165}
BASE_HARNESS=${BASE_HARNESS:-this}
# The most a wait for the probe takes, in seconds (`ycsb cool`).
COOL_MOST=${COOL_MOST:-600}
# What a running unit's disks are held to, and what the pre-flight's
# builds need, in KB.
FLOOR_KB=${FLOOR_KB:-1048576}
NEED_PREFLIGHT_KB=${NEED_PREFLIGHT_KB:-12582912}

results=$RESULTS
state=$WORK
if [ "$ab_mode" = --dry ]; then
    # Its rows and its marks apart: never the tree's, never the night's.
    state=$WORK/dry
    results=$state/results
fi

say() {
    echo "$(date '+%F %H:%M') $*"
}

# The two commits. AB_BASE_COMMIT and AB_CANDIDATE_COMMIT name them where
# git has not got them -- a plan made in a shallow checkout, a test's.
commit_of() {
    git rev-parse --verify --quiet "$1^{commit}" || {
        echo "no commit $1 in this repository: git fetch --tags origin" >&2
        exit 2
    }
}
base_commit=${AB_BASE_COMMIT:-$(commit_of "$BASE")}
cand_commit=${AB_CANDIDATE_COMMIT:-$(commit_of "$CANDIDATE")}
base_short=$(printf '%.8s' "$base_commit")
cand_short=$(printf '%.8s' "$cand_commit")
RUN=${RUN:-ab-$cand_short}
[ "$ab_mode" = --dry ] && RUN=dry-$cand_short
# The label every row names the hardware by, which a run and a dry run
# ask for first (env-check.sh's `env_labelled`); a plan shows its place.
machine=${FENNEC_BENCH_MACHINE:-'<FENNEC_BENCH_MACHINE>'}
channel=$(sed -n 's/^channel *= *"\([^"]*\)".*/\1/p' rust-toolchain.toml)

# The units a family is, in the order they run.
units=
for ab_f in $FAMILIES; do
    case $ab_f in
    ycsb) units="$units ycsb-fennec ycsb-server ycsb-server-docker" ;;
    scale | beir | requests | roundtrip) units="$units $ab_f" ;;
    replica) units="$units replica failover" ;;
    *)
        echo "no family $ab_f: ycsb scale beir requests roundtrip replica" >&2
        exit 2
        ;;
    esac
done
has() {
    case " $units " in
    *" $1 "*) return 0 ;;
    esac
    return 1
}
need_image=0 need_timing=0 need_beir=0
has ycsb-server-docker && need_image=1
has roundtrip && need_timing=1
has beir && need_beir=1

# The run's own names: its process id in each, so that a run never removes
# another's. A plan has no process to name.
name=ab-$$
[ "$ab_mode" = --plan ] && name='ab-<pid>'
tmp_root=$state/tmp
log_dir=$state/log
# A pair's mark is its run's and its two commits': another candidate, or
# another run id, owes every pair again.
done_dir=$state/done/$RUN.$base_short.$cand_short
PROBE=$WORK/cand/target/release/ycsb
AB_MARKER=$state/env-failed

# This tree's build recipe, which both exports take: one compiler, one
# Dockerfile, one way of building in it.
RECIPE="rust-toolchain.toml Dockerfile .dockerignore tools/image-cargo.sh"
# This tree's source of the benches that link the engine, which the base's
# export takes (BASE_HARNESS=this); the candidate's takes the bench whole.
HARNESS_BASE="crates/fennec-bench/src/record.rs crates/fennec-bench/src/bin/requests.rs
    crates/fennec-bench/src/bin/beir.rs crates/fennec-http/examples/replica.rs
    crates/fennec-server/examples/failover.rs"
# What those take from this tree beside their own files, and the base's own
# `ycsb` takes from the base: the client they ask, and the start of a server
# on a port the system picks (`#[path = "../http.rs"]`). Laid only once the
# base's `ycsb` is built over the base's own copy (`make_side`). Left the
# base's own, the base's export stopped building the day this tree's
# `requests` was written against a start the base's does not have -- and
# nothing said so until a pre-flight was run: no job builds a base.
HARNESS_BASE_LATE="crates/fennec-bench/src/http.rs"
harness_cand() {
    echo crates/fennec-bench/Cargo.toml
    # What git tracks there, or sees untracked and not ignored: an editor's
    # leftovers are no part of the bench.
    git ls-files --cached --others --exclude-standard -- crates/fennec-bench/src | LC_ALL=C sort |
        while IFS= read -r hc_f; do
            if [ -f "$hc_f" ]; then
                echo "$hc_f"
            fi
        done
    echo crates/fennec-http/examples/replica.rs
    echo crates/fennec-server/examples/failover.rs
}

# What a side is: its export, its commit, the name it was asked by.
side() {
    case $1 in
    base) s_dir=$WORK/base s_commit=$base_commit s_short=$base_short s_ref=$BASE ;;
    *) s_dir=$WORK/cand s_commit=$cand_commit s_short=$cand_short s_ref=$CANDIDATE ;;
    esac
}

# The files this tree lays over a side's export, a line each.
laid() {
    # shellcheck disable=SC2086 # a word a file
    printf '%s\n' $RECIPE
    case $1 in
    recipe) ;;
    base)
        if [ "$BASE_HARNESS" = this ]; then
            # shellcheck disable=SC2086
            printf '%s\n' $HARNESS_BASE $HARNESS_BASE_LATE
        fi
        ;;
    *) harness_cand ;;
    esac
}

# Their identity, which a build and an image are stamped with: built from
# other bytes of them, a side is built again.
laid_hash() {
    # shellcheck disable=SC2046 # a word a file
    cat $(laid "$1") | git hash-object --stdin
}

# The user a side's own Dockerfile runs its server as, where it names one.
# v0.2.0's ends `USER 65534:65534`; this tree's names none, its server
# becoming FENNEC_USER by itself -- a variable a server from before that
# never reads, so this tree's Dockerfile alone ran the base's as root
# beside a candidate that is not, in every cell measured in Docker. An
# image takes its side's own line back under this tree's Dockerfile.
own_user() {
    git show "$s_commit:Dockerfile" 2>/dev/null |
        sed -n 's/^USER[[:space:]]\{1,\}\([^[:space:]]\{1,\}\).*/\1/p' | tail -n 1
}

# What an image of the side `side` set is labelled as built by: the
# compiler, this tree's recipe, and the user its own Dockerfile gave it.
image_built() {
    ib_user=$(own_user)
    echo "$channel-$(laid_hash recipe)${ib_user:+-user-$ib_user}"
}

# How the base's own `ycsb` writes its cells: `wide` before the schema
# (v0.2.0's), `rows` since. AB_BASE_WIDE=1 or 0 says it where neither the
# export nor git can.
base_cells() {
    bc_file=crates/fennec-bench/src/bin/ycsb.rs
    case ${AB_BASE_WIDE:-} in
    1) echo wide ;;
    0) echo rows ;;
    *)
        bc_text=
        if [ -f "$WORK/base/$bc_file" ]; then
            bc_text=$(grep -c '"--family"' "$WORK/base/$bc_file" || true)
        elif git cat-file -e "$base_commit:$bc_file" 2>/dev/null; then
            bc_text=$(git show "$base_commit:$bc_file" | grep -c '"--family"' || true)
        fi
        if [ "${bc_text:-1}" = 0 ]; then
            echo wide
        else
            echo rows
        fi
        ;;
    esac
}

# ------------------------------------------------------------- estimates

# minutes UNIT: what one side of it is estimated to take, from the sizes
# asked for: YCSB's by its cells (the published grid's 33, a warm-up, the
# measured window and the wait before each) and its four loads; the rest
# by what the same sizes took when the pages' figures were measured.
minutes() {
    case $1 in
    ycsb-*)
        mi_w=$(printf '%s' "$YCSB_WORKLOADS" | tr -d ',')
        mi_all=${#mi_w}
        # C writes nothing and runs in one mode.
        case $mi_w in
        *C*) mi_durable=$((mi_all - 1)) ;;
        *) mi_durable=$mi_all ;;
        esac
        mi_t=$(printf '%s\n' "$YCSB_THREADS" | awk -F, '{print NF}')
        mi_cells=$(((mi_all + mi_durable) * mi_t))
        case $1 in
        ycsb-fennec) mi_load=$((YCSB_RECORDS / 100000 + 1)) ;;
        ycsb-server) mi_load=$((YCSB_RECORDS / 20000 + 2)) ;;
        *) mi_load=$((YCSB_RECORDS / 15000 + 4)) ;;
        esac
        mi_s=$((mi_cells * (YCSB_SECONDS + YCSB_WARMUP + YCSB_GAP + 2) + 4 * mi_load + 30))
        ;;
    # 700 s for a million rows of 128. An estimate multiplies before it
    # divides: CI's shellcheck fails the job on `a / b * c` (SC2017).
    scale) mi_s=$((SCALE_ROWS * SCALE_DIM * 700 / (1000000 * 128) + 20)) ;;
    beir) mi_s=180 ;;
    requests) mi_s=90 ;;
    roundtrip) mi_s=$((RT_OPS / 100 + RT_RECORDS / 1000 + 60)) ;;
    replica) mi_s=$((REPLICA_ROWS * REPLICA_DIM * 3 / (1000 * 128) + 30)) ;;
    failover) mi_s=$((FAILOVER_TRIALS * 12 + 10)) ;;
    esac
    echo $(((mi_s + 59) / 60))
}
settle_minutes=$(((GAP + 60 + 59) / 60))

# KB of disk a unit needs before it starts: YCSB's file between two
# compactions and an image beside it, the scale run's file and its graph.
need_kb() {
    case $1 in
    ycsb-*) echo $((YCSB_RECORDS * 6 + FLOOR_KB)) ;;
    scale) echo $((SCALE_ROWS * SCALE_DIM * 16 / 1024 + FLOOR_KB)) ;;
    *) echo $((FLOOR_KB * 2)) ;;
    esac
}

# Whether a unit starts containers, whose disk is Docker's VM's.
in_docker() {
    case $1 in
    ycsb-server-docker | roundtrip) return 0 ;;
    esac
    return 1
}

# The words as a shell reads them back, for the plan and the log.
quoted() {
    q_out=
    for q_w in "$@"; do
        case $q_w in
        '' | *[!A-Za-z0-9_./:=,@%+-]*) q_w="'$(printf '%s' "$q_w" | sed "s/'/'\\\\''/g")'" ;;
        esac
        q_out="$q_out${q_out:+ }$q_w"
    done
    printf '%s\n' "$q_out"
}

# ------------------------------------------------------------ the checks

if [ "$ab_mode" != --plan ]; then
    ENV_PREFIX=$name
    # The long runs' shared checks, which a lint of this file does not
    # follow.
    # shellcheck source=/dev/null
    . crates/fennec-bench/ycsb/env-check.sh
    # Until the run's own cleanup takes over: what a bounded docker call
    # was in, stopped, however the script ends.
    trap env_end EXIT
    trap 'exit 130' INT TERM
    # A label MACHINES lists for the tree's results, any label but this
    # host's name for a dry run's (`env_machine`).
    # shellcheck disable=SC2034 # env-check.sh's, which env_machine reads
    ENV_RESULTS=$results
    case $ab_mode in
    --preflight | --build-base) ;;
    *) env_labelled ;;
    esac
fi

child=
unit_tmp=
unit_docker=0
unit_volume=
started_docker=0
started_rt=0
ab_end=
# rustup's cargo, never another on the PATH (CLAUDE.md).
cargo=${CARGO:-cargo}
[ -z "${CARGO:-}" ] && [ -x "$HOME/.cargo/bin/cargo" ] && cargo="$HOME/.cargo/bin/cargo"
awake=""
if command -v caffeinate >/dev/null 2>&1; then
    awake="caffeinate -i"
fi

# stop_tree PID: PID and every process under it, stopped by pid -- taken
# before the first signal, since a child whose parent ended is no longer
# found under it: a bench stopped alone leaves the fennec-server it
# started, `caffeinate` stopped alone the bench. TERM, which the server
# syncs on, then KILL for what is still there 30 s later.
stop_tree() {
    st_all=$(env_tree "$1")
    # shellcheck disable=SC2086 # the pids, a word each
    kill -TERM $st_all 2>/dev/null || true
    st_n=0
    while :; do
        st_left=
        for st_p in $st_all; do
            if env_toy_alive "$st_p"; then
                st_left="$st_left $st_p"
            fi
        done
        if [ -z "$st_left" ]; then
            return 0
        fi
        if [ "$st_n" -ge 150 ]; then
            break
        fi
        sleep 0.2
        st_n=$((st_n + 1))
    done
    # shellcheck disable=SC2086
    kill -KILL $st_left 2>/dev/null || true
    return 0
}

# room KB: whether the disk under WORK has KB free and, for a unit that
# starts containers, Docker's VM's too; ENV_WHY names the one that has not.
room() {
    ro_h=$(df -kP "$WORK" 2>/dev/null | awk 'NR == 2 {print $4}')
    if [ -z "$ro_h" ] || [ "$ro_h" -lt "$1" ]; then
        ENV_WHY="the disk under $WORK has ${ro_h:-an unread number of} KB free, under the $1 KB the step needs"
        return 1
    fi
    if [ "$unit_docker" = 1 ]; then
        env_vm_free "$unit_volume"
        if [ -z "$ENV_VM_FREE" ] || [ "$ENV_VM_FREE" -lt "$1" ]; then
            ENV_WHY="Docker's VM's disk has ${ENV_VM_FREE:-an unread number of} KB free, under the $1 KB the step needs"
            return 1
        fi
    fi
    return 0
}

# ab_guard PID LOG: beside a running unit until PID ends. Every ENV_EVERY
# seconds the disks are held to FLOOR_KB, and a unit whose LOG gained
# nothing in SILENT seconds is hung: either way the unit's whole tree is
# stopped and the reason goes to AB_MARKER, which the run reads after it.
ab_guard() {
    # A background shell of a `set -e` script's: a check that fails must
    # not end the guard.
    set +e
    exec 2>/dev/null
    # Its `df` answers in a file of its own beside the script shell's.
    # shellcheck disable=SC2034 # env-check.sh's, which env_vm_free writes
    ENV_DF=$ENV_DIR/df.guard
    g_pid=$1 g_log=$2
    g_ticks=0 g_size=-1 g_at=$(date +%s)
    while kill -0 "$g_pid" 2>/dev/null; do
        g_now=$(date +%s)
        g_n=$(wc -c <"$g_log" 2>/dev/null || echo 0)
        if [ "$g_n" != "$g_size" ]; then
            g_size=$g_n g_at=$g_now
        elif [ $((g_now - g_at)) -ge "$SILENT" ]; then
            echo "the unit printed nothing for $((g_now - g_at)) s: stopped as hung" >"$AB_MARKER"
            stop_tree "$g_pid"
            return 0
        fi
        g_ticks=$((g_ticks + 1))
        if [ $((g_ticks * 2 % ENV_EVERY)) -lt 2 ] && ! room "$FLOOR_KB"; then
            echo "$ENV_WHY, under the floor a running unit is held to" >"$AB_MARKER"
            stop_tree "$g_pid"
            return 0
        fi
        sleep 2
    done
    return 0
}

# watched LOG CMD...: CMD as a unit runs -- in the background, waited for,
# its pid in `child` for the trap, its output in LOG -- with the guard
# beside it; CMD's exit status.
watched() {
    w_log=$1
    shift
    rm -f "$AB_MARKER"
    # shellcheck disable=SC2086 # caffeinate and its flag
    $awake "$@" >>"$w_log" 2>&1 &
    child=$!
    ab_guard "$child" "$w_log" &
    # shellcheck disable=SC2034 # env-check.sh's, which env_stop_guard stops
    env_guard_pid=$!
    w_s=0
    wait "$child" || w_s=$?
    child=
    env_stop_guard
    return "$w_s"
}

# The run's containers and volumes, removed by its own names: `ycsb`'s
# (ab-<pid>-*), and the round trip's -- which names its own
# `fennecrt-server` -- where this run started it.
remove_containers() {
    if [ "$started_docker" = 1 ]; then
        env_within 120 "docker rm" docker rm -f "$name-server" "$name-server-watch" \
            "$name-server-look" >/dev/null 2>&1 || true
        env_within 120 "docker volume rm" docker volume rm -f "$name-data" >/dev/null 2>&1 || true
    fi
    if [ "$started_rt" = 1 ]; then
        env_within 120 "docker rm" docker rm -f fennecrt-server >/dev/null 2>&1 || true
        env_within 120 "docker volume rm" docker volume rm -f fennecrt-server >/dev/null 2>&1 || true
    fi
    return 0
}

# shellcheck disable=SC2329 # the EXIT trap's
cleanup() {
    cl_s=$?
    # A second signal ends no cleanup -- and is not ignored either: what
    # is ignored here stays ignored in every watch a bounded call starts,
    # which then sleeps out its second instead of being stopped.
    trap : INT TERM
    if [ -n "$child" ]; then
        stop_tree "$child"
        wait "$child" 2>/dev/null || true
        child=
    fi
    env_stop_guard
    remove_containers
    case $unit_tmp in
    "$tmp_root"/*) rm -rf "$unit_tmp" ;;
    esac
    if [ -z "$ab_end" ]; then
        case $cl_s in
        0) ab_end="done" ;;
        130) ab_end="stopped by a signal: the pairs not yet marked are owed, and a run started again measures them" ;;
        *) ab_end="ended with status $cl_s" ;;
        esac
    fi
    echo "night-ab: END: $ab_end"
    env_end
    return 0
}

ab_pf() {
    if [ "$1" = 0 ]; then
        echo "  ok       $2"
    else
        echo "  MISSING  $2: $3"
        ab_bad=1
    fi
}

# in_tree DIR CMD...: CMD in DIR as a build runs -- the pinned compiler
# whatever the environment or the export's own file says, and a target
# directory of the export's own, never one the two sides would share --
# in the background and waited for, so that a signal stops it.
in_tree() {
    it_dir=$1
    shift
    (
        cd "$it_dir"
        unset CARGO_TARGET_DIR
        RUSTUP_TOOLCHAIN=$channel
        export RUSTUP_TOOLCHAIN
        exec "$@"
    ) &
    child=$!
    it_s=0
    wait "$child" || it_s=$?
    child=
    return "$it_s"
}

# A side's binaries, under its export.
binaries() {
    echo target/release/fennec-server
    echo target/release/ycsb
    echo target/release/requests
    echo target/release/beir
    echo target/release/examples/replica
    echo target/release/examples/failover
    [ "$need_timing" = 1 ] && echo target/timing/release/fennec-server
    if [ "$1" = cand ]; then
        echo target/release/scale
        echo target/release/roundtrip
    fi
    return 0
}

# ab_image TAG: whether the image TAG is one the pre-flight built
# for the side `side` set -- labelled with its commit, the compiler,
# this tree's recipe and its user; its id in AB_IMAGE then, which every
# container starts from, never the tag. ENV_WHY says why not. The labels
# are read by ranging over the config, as env-check.sh's `env_image` reads
# them.
ab_image() {
    AB_IMAGE=
    ai_out=$ENV_DIR/ab-image
    # shellcheck disable=SC2016 # Go's template, none of the shell's
    env_within 60 "docker image inspect" docker image inspect --format \
        '{{.Id}}{{range $k, $v := .Config}}{{if eq $k "Labels"}}{{range $l, $w := $v}} {{$l}}={{$w}}{{end}}{{end}}{{end}}' \
        "$1" >"$ai_out" 2>/dev/null || : >"$ai_out"
    ai_id=$(awk 'NR == 1 {print $1}' "$ai_out")
    ai_commit=$(tr ' ' '\n' <"$ai_out" | sed -n 's/^com\.fennecdb\.commit=//p')
    ai_built=$(tr ' ' '\n' <"$ai_out" | sed -n 's/^com\.fennecdb\.built=//p')
    rm -f "$ai_out"
    case $ai_id in
    sha256:*) ;;
    *)
        ENV_WHY="no image $1 on this machine"
        return 1
        ;;
    esac
    if [ "$ai_commit" != "$s_commit" ]; then
        ENV_WHY="$1 is labelled for ${ai_commit:-no commit}, not $s_commit"
        return 1
    fi
    ai_want=$(image_built)
    if [ "$ai_built" != "$ai_want" ]; then
        ENV_WHY="$1 was built by another compiler or recipe, or for another user (${ai_built:-unlabelled}; this tree's is $ai_want)"
        return 1
    fi
    AB_IMAGE=$ai_id
    return 0
}

# Whether the image the looks and `df` run in is here, by its digest, and
# runs with no network.
small_image_runs() {
    env_within 120 "the small image's run" docker run --rm --pull never --network none \
        --name "$ENV_PREFIX-df" "$ENV_ALPINE" true >/dev/null 2>&1
}

# preflight [build [SIDES]]: everything a run needs, each looked at and
# said -- `ok`, or `MISSING` with how to get it; with `build`, where the
# network may be used, what is missing is made first. 1 when something is
# missing at the end. A run passes no argument and only looks: it pulls,
# fetches and builds nothing. SIDES, `base` for `--build-base`, is the
# sides made and looked at, by the steps both take: asked for one, what
# belongs to no side -- the dataset, the label -- is left out.
preflight() {
    ab_bad=0
    pf_build=${1:-}
    pf_sides=${2:-base cand}
    pf_how="run --preflight where the network may be used"
    # One side is asked for with `build` alone, by `--build-base`: what a
    # look lacks was tried just above, and a pre-flight is no way to it --
    # it is what a red night-base.yml stands in for.
    [ "$pf_sides" = "base cand" ] || pf_how="the lines above say what failed"
    if [ "$pf_sides" = "base cand" ]; then
        say "pre-flight: $BASE ($base_short) and $CANDIDATE ($cand_short), under $WORK"
    else
        say "the base alone: $BASE ($base_short), under $WORK"
    fi
    rustup=rustup
    command -v rustup >/dev/null 2>&1 || rustup=$HOME/.cargo/bin/rustup
    if [ "$pf_build" = build ] && ! "$rustup" toolchain list 2>/dev/null | grep -q "^$channel"; then
        "$rustup" toolchain install --profile minimal "$channel" || true
    fi
    pf_s=0
    "$rustup" toolchain list 2>/dev/null | grep -q "^$channel" || pf_s=1
    ab_pf "$pf_s" "rustup's toolchain $channel, this tree's pin: the one compiler of both sides" \
        "rustup toolchain install $channel"
    pf_docker=0
    if [ "$need_image" = 1 ] || [ "$need_timing" = 1 ]; then
        pf_docker=1
        pf_s=0
        env_within 60 "docker info" docker info --format '{{.MemTotal}}' >/dev/null 2>&1 || pf_s=1
        ab_pf "$pf_s" "Docker answering" "start Docker Desktop"
        # Run, not inspected, and first: an idle Docker Desktop answered
        # every inspect "No such image" until a run woke it (env-check.sh).
        if [ "$pf_build" = build ] && ! small_image_runs; then
            env_within 600 "docker pull" docker pull "$ENV_ALPINE" >/dev/null 2>&1 || true
        fi
        pf_s=0
        small_image_runs || pf_s=1
        ab_pf "$pf_s" "the image $ENV_ALPINE, by its digest, runs with no network" \
            "docker pull $ENV_ALPINE, where the network may be used"
    fi
    for pf_side in $pf_sides; do
        side "$pf_side"
        pf_laid=$(laid_hash "$pf_side")
        pf_want="$s_commit $channel $pf_laid"
        if [ "$pf_build" = build ] && [ "$ab_bad" = 0 ]; then
            make_side "$pf_side" || true
        fi
        pf_s=0
        [ "$(cat "$s_dir/.ab-export" 2>/dev/null)" = "$s_commit" ] || pf_s=1
        ab_pf "$pf_s" "the export of $s_ref ($s_short) in $s_dir" "$pf_how"
        pf_s=0
        [ "$(cat "$s_dir/.ab-built" 2>/dev/null)" = "$pf_want" ] || pf_s=1
        for pf_b in $(binaries "$pf_side"); do
            [ -x "$s_dir/$pf_b" ] || pf_s=1
        done
        ab_pf "$pf_s" "its binaries, built from it by $channel with this tree's harness ($(printf '%.12s' "$pf_laid"))" \
            "none, or built from another commit, compiler or harness: $pf_how"
        if [ "$need_image" = 1 ]; then
            pf_s=0
            ab_image "fennecdb-ab:$s_short" || pf_s=1
            ab_pf "$pf_s" "its image fennecdb-ab:$s_short, run as $(printf '%.19s' "$AB_IMAGE")" "$ENV_WHY: $pf_how"
            eval "img_$pf_side=\$AB_IMAGE"
        fi
        if [ "$need_timing" = 1 ]; then
            pf_s=0
            ab_image "fennecdb-ab-timing:$s_short" || pf_s=1
            ab_pf "$pf_s" "its image with --features timing, fennecdb-ab-timing:$s_short, run as $(printf '%.19s' "$AB_IMAGE")" \
                "$ENV_WHY: $pf_how"
            eval "timg_$pf_side=\$AB_IMAGE"
        fi
    done
    if [ "$need_beir" = 1 ] && [ "$pf_sides" = "base cand" ]; then
        pf_dir=$WORK/beir/$BEIR_DATASET
        if [ "$pf_build" = build ] && [ "$ab_bad" = 0 ]; then
            make_beir || true
        fi
        pf_s=0
        for pf_f in corpus.jsonl queries.jsonl qrels/test.tsv corpus.f32 corpus.ids queries.f32 queries.ids; do
            [ -s "$pf_dir/$pf_f" ] || pf_s=1
        done
        ab_pf "$pf_s" "BEIR's $BEIR_DATASET and its vectors in $pf_dir" "$pf_how"
    fi
    # Last: a missing label makes nothing above less.
    if [ "$pf_sides" = "base cand" ]; then
        pf_s=0
        env_machine || pf_s=1
        ab_pf "$pf_s" "the label every row names the machine by, FENNEC_BENCH_MACHINE=${FENNEC_BENCH_MACHINE:-}" \
            "$ENV_WHY: $ENV_MACHINE_HOW"
    fi
    [ "$pf_docker" = 1 ] && env_within 60 "docker rm" docker rm -f "$ENV_PREFIX-df" >/dev/null 2>&1
    return "$ab_bad"
}

# ms_cargo ARGS...: a step of the build of the side `make_side` is at, in
# its export. One that fails is said by the side and the step, since the
# compiler's lines name a path and no commit, and a path of the base's
# export is one of this tree's too; and, for the base, with the files in
# its export that are this tree's as the step ran -- the one laid late is
# the base's own under the base's `ycsb`. The base built from its own
# alone, so where the compiler names one of them, that file asks the
# base's crates for what the release does not have.
ms_cargo() {
    in_tree "$s_dir" "$cargo" build --release --locked "$@" && return 0
    echo "  $s_ref ($s_short) did not build: \`cargo build --release --locked $*\` failed in $s_dir"
    if [ "$ms_side" = base ]; then
        echo "  this tree's files over $s_ref's tree there -- where the compiler's lines above name one, it asks $s_ref for what the release does not have:"
        for mc_f in $(laid base); do
            if cmp -s "$mc_f" "$s_dir/$mc_f"; then
                echo "    $mc_f"
            fi
        done
    fi
    return 1
}

# make_side SIDE: its export, this tree's files over it, its binaries and
# its images, each made where it is not there for this commit, compiler
# and harness already. What a step lacked is the look's to say.
make_side() {
    ms_side=$1
    side "$ms_side"
    if [ "$(cat "$s_dir/.ab-export" 2>/dev/null)" != "$s_commit" ]; then
        echo "  exporting $s_ref ($s_short) to $s_dir"
        # Another commit's export, or none: a tree of its own, the target
        # directory of the one before kept, since most of it still holds.
        case $s_dir in
        "$WORK"/base | "$WORK"/cand)
            rm -rf "$WORK/.target-$ms_side"
            [ -d "$s_dir/target" ] && mv "$s_dir/target" "$WORK/.target-$ms_side"
            rm -rf "$s_dir"
            mkdir -p "$s_dir"
            [ -d "$WORK/.target-$ms_side" ] && mv "$WORK/.target-$ms_side" "$s_dir/target"
            ;;
        esac
        git archive --format=tar "$s_commit" >"$WORK/.export-$ms_side.tar" || return 1
        tar -x -C "$s_dir" -f "$WORK/.export-$ms_side.tar" || return 1
        rm -f "$WORK/.export-$ms_side.tar"
        echo "$s_commit" >"$s_dir/.ab-export"
    fi
    if [ "$ms_side" = base ] && [ "$BASE_HARNESS" != this ]; then
        for ms_f in $HARNESS_BASE; do
            case $ms_f in
            */record.rs) continue ;;
            esac
            grep -q FENNECBENCH_RECORD "$s_dir/$ms_f" 2>/dev/null || {
                echo "  $s_ref's own $ms_f writes no FENNECBENCH_RECORD line: BASE_HARNESS=this builds this tree's against its crates"
                return 1
            }
        done
    fi
    for ms_f in $(laid "$ms_side"); do
        if ! cmp -s "$ms_f" "$s_dir/$ms_f"; then
            mkdir -p "$(dirname "$s_dir/$ms_f")"
            cp "$ms_f" "$s_dir/$ms_f"
            echo "  this tree's $ms_f over $s_ref's"
        fi
    done
    ms_laid=$(laid_hash "$ms_side")
    ms_want="$s_commit $channel $ms_laid"
    ms_fresh=1
    [ "$(cat "$s_dir/.ab-built" 2>/dev/null)" = "$ms_want" ] || ms_fresh=0
    for ms_b in $(binaries "$ms_side"); do
        [ -x "$s_dir/$ms_b" ] || ms_fresh=0
    done
    if [ "$ms_fresh" = 0 ]; then
        echo "  building $s_ref ($s_short) with $channel"
        rm -f "$s_dir/.ab-built"
        ms_bins="--bin ycsb --bin requests --bin beir"
        [ "$ms_side" = cand ] && ms_bins="$ms_bins --bin scale --bin roundtrip"
        ms_cargo -p fennec-server || return 1
        if [ "$need_timing" = 1 ]; then
            ms_cargo -p fennec-server --features timing --target-dir target/timing || return 1
        fi
        if [ "$ms_side" = base ] && [ "$BASE_HARNESS" = this ]; then
            # The base's own `ycsb` over the base's own copy of what this
            # tree lays late, then this tree's copy again under the benches
            # that are this tree's: one file, two programs written against
            # two shapes of it.
            for ms_f in $HARNESS_BASE_LATE; do
                git show "$s_commit:$ms_f" >"$s_dir/$ms_f" || return 1
            done
            ms_cargo -p fennec-bench --bin ycsb || return 1
            for ms_f in $HARNESS_BASE_LATE; do
                cp "$ms_f" "$s_dir/$ms_f"
            done
            ms_cargo -p fennec-bench --bin requests --bin beir || return 1
        else
            # shellcheck disable=SC2086 # a word a flag
            ms_cargo -p fennec-bench $ms_bins || return 1
        fi
        ms_cargo -p fennec-http --example replica || return 1
        ms_cargo -p fennec-server --example failover || return 1
        echo "$ms_want" >"$s_dir/.ab-built"
        ms_rustc=$(cd "$s_dir" && RUSTUP_TOOLCHAIN=$channel rustc -V 2>/dev/null) || ms_rustc="rustc $channel"
        echo "  built by $ms_rustc"
    fi
    ms_label="--label com.fennecdb.commit=$s_commit --label com.fennecdb.built=$(image_built)"
    # The Dockerfile an image is built by, beside the export and no part
    # of what is built: this tree's, and under it the side's own `USER`.
    ms_file=$WORK/Dockerfile.$ms_side
    ms_user=$(own_user)
    cp "$s_dir/Dockerfile" "$ms_file"
    ms_as=
    if [ -n "$ms_user" ]; then
        echo "USER $ms_user" >>"$ms_file"
        ms_as=", its server as $s_ref's own Dockerfile's USER $ms_user"
    fi
    if [ "$need_image" = 1 ] && ! ab_image "fennecdb-ab:$s_short"; then
        echo "  building the image fennecdb-ab:$s_short$ms_as: $ENV_WHY"
        # shellcheck disable=SC2086 # a word a flag
        env_within 3600 "the image's build" docker build -q $ms_label -f "$ms_file" -t "fennecdb-ab:$s_short" "$s_dir" \
            >"$ENV_DIR/build" 2>&1 || tail -n 20 "$ENV_DIR/build" | sed 's/^/    | /'
    fi
    if [ "$need_timing" = 1 ] && ! ab_image "fennecdb-ab-timing:$s_short"; then
        echo "  building the image fennecdb-ab-timing:$s_short$ms_as: $ENV_WHY"
        # shellcheck disable=SC2086
        env_within 3600 "the image's build" docker build -q $ms_label -f "$ms_file" --build-arg FEATURES=timing \
            -t "fennecdb-ab-timing:$s_short" "$s_dir" \
            >"$ENV_DIR/build" 2>&1 || tail -n 20 "$ENV_DIR/build" | sed 's/^/    | /'
    fi
    rm -f "$ENV_DIR/build"
    return 0
}

# BEIR's dataset as BEIR ships it, held to its checksum, and the vectors
# beir/embed.mjs writes beside it: a copy of that directory under WORK, its
# packages installed there, so that nothing lands in the repository.
make_beir() {
    mb_root=$WORK/beir
    mb_dir=$mb_root/$BEIR_DATASET
    mkdir -p "$mb_root"
    if [ ! -s "$mb_dir/corpus.jsonl" ]; then
        echo "  fetching $BEIR_URL"
        curl -fsSL --retry 3 --max-time 600 -o "$mb_root/$BEIR_DATASET.zip" "$BEIR_URL" || return 1
        mb_sum=$(python3 -c 'import hashlib, sys; print(hashlib.sha256(open(sys.argv[1], "rb").read()).hexdigest())' \
            "$mb_root/$BEIR_DATASET.zip")
        if [ "$mb_sum" != "$BEIR_SHA256" ]; then
            echo "  $BEIR_DATASET.zip is $mb_sum, not the $BEIR_SHA256 this script holds it to: not unpacked"
            return 1
        fi
        python3 -m zipfile -e "$mb_root/$BEIR_DATASET.zip" "$mb_root" || return 1
    fi
    if [ ! -s "$mb_dir/corpus.f32" ] || [ ! -s "$mb_dir/queries.f32" ]; then
        echo "  embedding $BEIR_DATASET (beir/embed.mjs: all-MiniLM-L6-v2 on the CPU)"
        mkdir -p "$mb_root/node"
        cp crates/fennec-bench/beir/embed.mjs crates/fennec-bench/beir/package.json \
            crates/fennec-bench/beir/package-lock.json "$mb_root/node/"
        in_tree "$mb_root/node" npm ci --no-audit --no-fund || return 1
        in_tree "$mb_root/node" node embed.mjs "$mb_dir" || return 1
    fi
    return 0
}

# ------------------------------------------------------------- the steps

tot_ycsb=0 tot_scale=0 tot_beir=0 tot_requests=0 tot_roundtrip=0 tot_replica=0
spend() {
    case $1 in
    ycsb-*) tot_ycsb=$((tot_ycsb + $2)) ;;
    scale) tot_scale=$((tot_scale + $2)) ;;
    beir) tot_beir=$((tot_beir + $2)) ;;
    requests) tot_requests=$((tot_requests + $2)) ;;
    roundtrip) tot_roundtrip=$((tot_roundtrip + $2)) ;;
    *) tot_replica=$((tot_replica + $2)) ;;
    esac
}

# settle UNIT: before a side's turn, the machine idle GAP seconds, its
# load down to QUIET_LOAD and its disks with what the unit needs, then the
# probe within 4% of the idle speed -- `ycsb cool` waits for it, COOL_MOST
# seconds at the most, and its ratio is said. 1 where the environment
# cannot take the unit: ENV_WHY says why.
settle() {
    spend "$1" "$settle_minutes"
    if [ "$ab_mode" = --plan ]; then
        printf '[%3s min] wait   %s\n' "$settle_minutes" \
            "$GAP s idle, the load at $QUIET_LOAD or under, the probe within 4% of idle"
        return 0
    fi
    sleep "$GAP" &
    child=$!
    wait "$child" || true
    child=
    env_quiet || return 1
    unit_docker=0 unit_volume=
    if in_docker "$1"; then
        unit_docker=1
    fi
    room "$(need_kb "$1")" || return 1
    # Waited for as a unit is, not in the shell's foreground: a stop of
    # the run must not wait out the ten minutes a warm machine may take.
    "$PROBE" cool "$probe_base" "$COOL_MOST" >"$state/cool" 2>>"$log_dir/cool.log" &
    child=$!
    se_s=0
    wait "$child" || se_s=$?
    child=
    se_ratio=unread
    if [ "$se_s" = 0 ]; then
        se_ratio=$(cat "$state/cool")
    fi
    rm -f "$state/cool"
    say "  the load $(env_load), the probe ${se_ratio}x of idle"
    return 0
}

# measure UNIT SIDE R: one side's turn at a unit, its figures into a file
# of the pair's (`m_out`). The command is the plan's line and the run's
# step, one and the same.
measure() {
    m_unit=$1 m_side=$2 m_r=$3
    side "$m_side"
    m_min=$(minutes "$m_unit")
    spend "$m_unit" "$m_min"
    m_tmp=$tmp_root/$m_unit.$m_side.$m_r
    m_out=$m_tmp.out
    m_bin=$s_dir/target/release
    m_drive=$WORK/cand/target/release
    eval "m_img=\${img_$m_side:-} m_timg=\${timg_$m_side:-}"
    if [ "$ab_mode" = --plan ]; then
        m_img="sha256:<of fennecdb-ab:$s_short>"
        m_timg="sha256:<of fennecdb-ab-timing:$s_short>"
    fi
    m_ycsb="--records $YCSB_RECORDS --seconds $YCSB_SECONDS --warmup $YCSB_WARMUP --threads $YCSB_THREADS
        --workloads $YCSB_WORKLOADS --modes durable,buffered --gap $YCSB_GAP --runs 1 --turn-gap 0
        --probe-base $probe_base --run-id $RUN-$m_side-$m_r --out $m_out"
    set -- env "TMPDIR=$m_tmp" "FENNEC_BENCH_COMMIT=$s_short" "FENNEC_BENCH_MACHINE=$machine"
    # shellcheck disable=SC2086 # a word a flag
    case $m_unit in
    ycsb-fennec) set -- "$@" "$m_bin/ycsb" --systems fennec $m_ycsb ;;
    ycsb-server)
        set -- "$@" "FENNECBENCH_SERVER=$m_bin/fennec-server" "$m_drive/ycsb" --systems server $m_ycsb
        ;;
    ycsb-server-docker)
        set -- "$@" "$m_drive/ycsb" --systems server-docker --image "$m_img" --docker-name "$name" $m_ycsb
        ;;
    scale)
        set -- "$@" "FENNECBENCH_RECORD=$m_out" "FENNECBENCH_SERVER=$m_bin/fennec-server" \
            "$m_drive/scale" "$SCALE_ROWS" "$SCALE_DIM" --only fennec
        ;;
    beir) set -- "$@" "FENNECBENCH_RECORD=$m_out" "$m_bin/beir" "$WORK/beir/$BEIR_DATASET" ;;
    requests)
        # No PostgreSQL beside it: the rivals' columns stay as the pages
        # date them, and a port nothing listens on is refused at once.
        set -- "$@" "FENNECBENCH_RECORD=$m_out" "FENNECBENCH_SERVER=$m_bin/fennec-server" \
            "FENNECBENCH_PG=host=127.0.0.1 port=1 connect_timeout=1" "$m_bin/requests"
        ;;
    roundtrip)
        set -- "$@" "FENNECBENCH_RECORD=$m_out" "FENNEC_SERVER=$s_dir/target/timing/release/fennec-server" \
            "$m_drive/roundtrip" --systems server,server-docker --image "$m_timg" --modes always,250 \
            --records "$RT_RECORDS" --ops "$RT_OPS" --measure read,update,scan50
        ;;
    replica)
        set -- "$@" "FENNECBENCH_RECORD=$m_out" "$m_bin/examples/replica" "$REPLICA_ROWS" "$REPLICA_DIM"
        ;;
    failover) set -- "$@" "FENNECBENCH_RECORD=$m_out" "$m_bin/examples/failover" "$FAILOVER_TRIALS" ;;
    esac
    if [ "$ab_mode" = --plan ]; then
        printf '[%3s min] %-6s $ %s\n' "$m_min" "$m_side" "$(quoted "$@")"
        return 0
    fi
    unit_tmp=$m_tmp
    rm -rf "$m_tmp" "$m_out"
    mkdir -p "$m_tmp"
    unit_docker=0 unit_volume=
    if in_docker "$m_unit"; then
        unit_docker=1
        case $m_unit in
        roundtrip) started_rt=1 unit_volume=fennecrt-server ;;
        *) started_docker=1 unit_volume=$name-data ;;
        esac
    fi
    m_log=$log_dir/$m_unit.$m_side.$m_r.log
    say "  $m_side ($s_ref, $s_short): $(quoted "$@")"
    m_t=$(date +%s)
    m_s=0
    watched "$m_log" "$@" || m_s=$?
    case $unit_tmp in
    "$tmp_root"/*) rm -rf "$unit_tmp" ;;
    esac
    unit_tmp=
    if [ "$unit_docker" = 1 ]; then
        remove_containers
    fi
    if [ -s "$AB_MARKER" ]; then
        ENV_WHY=$(cat "$AB_MARKER")
        return 2
    fi
    if [ "$m_s" != 0 ] || [ ! -s "$m_out" ]; then
        say "  $m_side: $m_unit ended with $m_s$([ -s "$m_out" ] || echo ", no figure written"); the end of $m_log:"
        tail -n 12 "$m_log" | sed 's/^/    | /'
        return 1
    fi
    say "  $m_side: $m_unit took $(($(date +%s) - m_t)) s"
    return 0
}

# record UNIT SIDE R: a side's figures of a pair appended through
# tools/bench_record.py, under the run id that names the side and the
# side's own commit: the candidate's where the pages read, the base's
# under base/.
record() {
    r_unit=$1 r_side=$2 r_r=$3
    side "$r_side"
    r_out=$tmp_root/$r_unit.$r_side.$r_r.out
    r_how=--lines
    case $r_unit in
    ycsb-*) r_how=--rows ;;
    esac
    set -- python3 tools/bench_record.py
    if [ "$r_unit" = ycsb-fennec ] && [ "$r_side" = base ] && [ "$base_wide" = wide ]; then
        # The family first: the wide lines name none.
        r_how=--wide
        set -- "$@" ycsb
    fi
    set -- "$@" --results "$results" --run "$RUN-$r_side-$r_r" --commit "$s_short" --machine "$machine"
    if [ "$r_side" = base ]; then
        set -- "$@" --base
    fi
    set -- "$@" "$r_how" "$r_out"
    if [ "$ab_mode" = --plan ]; then
        printf '[%3s min] record $ %s\n' 0 "$(quoted "$@")"
        return 0
    fi
    "$@" || return 1
    rm -f "$r_out"
    return 0
}

# ---------------------------------------------------------------- the run

base_wide=$(base_cells)
probe_base=${PROBE_BASE:-<idle-ms>}

echo "night A/B: $CANDIDATE ($cand_short) against $BASE ($base_short), $RUNS runs a side, run ids $RUN-base-N and $RUN-cand-N"
echo "one compiler builds both sides: rustc $channel, this tree's rust-toolchain.toml"
echo "the candidate's rows to $results/<family>.tsv, the base's to $results/base/<family>.tsv; what it makes under $WORK"

case $ab_mode in
--preflight | --build-base)
    # One side's builds and images are half of the two's.
    pf_need=$NEED_PREFLIGHT_KB pf_for="two builds and two images"
    [ "$ab_mode" = --build-base ] && pf_need=$((NEED_PREFLIGHT_KB / 2)) pf_for="the base's build and its images"
    free=$(df -kP "$(dirname "$WORK")" 2>/dev/null | awk 'NR == 2 {print $4}')
    if [ -n "$free" ] && [ "$free" -lt "$pf_need" ]; then
        echo "not enough disk for $pf_for: $((pf_need >> 20)) GB needed, $((free >> 20)) GB free" >&2
        exit 2
    fi
    mkdir -p "$WORK"
    trap cleanup EXIT
    if [ "$BASE_HARNESS" = this ]; then
        echo "the benches that link the engine are this tree's on both sides; from $BASE's own they differ by:"
        # shellcheck disable=SC2086 # a word a file
        git diff --stat "$base_commit" -- $HARNESS_BASE $HARNESS_BASE_LATE 2>/dev/null | sed 's/^/  /' || true
    fi
    if [ "$ab_mode" = --build-base ]; then
        if preflight build base; then
            say "the base alone: $BASE ($base_short) builds under this tree's files"
            ab_end="the base builds under this tree's files"
            exit 0
        fi
        say "the base alone: $BASE ($base_short) does not build under this tree's files, the lines above saying where"
        ab_end="the base does not build under this tree's files"
        exit 2
    fi
    echo "YCSB in process is each side's own ycsb ($BASE's writes $base_wide); from this tree's it differs by:"
    git diff --stat "$base_commit" -- crates/fennec-bench/src/bin/ycsb.rs crates/fennec-bench/src/http.rs \
        crates/fennec-bench/src/register.rs 2>/dev/null | sed 's/^/  /' || true
    if preflight build; then
        say "pre-flight: every step of a run can start, with no network"
        ab_end="the pre-flight is whole"
        exit 0
    fi
    say "pre-flight: something is missing, the lines above saying what"
    ab_end="the pre-flight is not whole"
    exit 2
    ;;
run | --dry)
    mkdir -p "$WORK"
    if [ "$ab_mode" = --dry ]; then
        # A dry run is whole each time: nothing of the one before counts.
        case $state in
        "$WORK"/dry) rm -rf "$state" ;;
        esac
    fi
    mkdir -p "$tmp_root" "$log_dir" "$done_dir" "$results"
    trap cleanup EXIT
    preflight || {
        echo "the pre-flight failed: nothing was started" >&2
        ab_end="refused: the pre-flight failed, nothing was started"
        exit 2
    }
    need=0
    for ab_u in $units; do
        ab_k=$(need_kb "$ab_u")
        [ "$ab_k" -gt "$need" ] && need=$ab_k
    done
    free=$(df -kP "$WORK" | awk 'NR == 2 {print $4}')
    echo "needs $((need >> 20)) GB of disk under $WORK, $((free >> 20)) GB free; a turn waits for a load of $QUIET_LOAD"
    if [ "$free" -lt "$need" ]; then
        echo "not enough disk: $((need >> 20)) GB needed, $((free >> 20)) GB free" >&2
        ab_end="refused: not enough disk, nothing was started"
        exit 2
    fi
    if [ -z "${PROBE_BASE:-}" ]; then
        # The idle speed every cell and every turn of the night is held
        # to, taken once, with the machine quiet.
        env_quiet || {
            echo "$ENV_WHY: the machine is not quiet, nothing was started" >&2
            ab_end="refused: $ENV_WHY"
            exit 2
        }
        probe_base=$("$PROBE" probe)
    fi
    say "the probe at idle: $probe_base ms"
    ;;
esac

owed=0
measured=0
ab_n=0
for unit in $units; do
    r=1
    while [ "$r" -le "$RUNS" ]; do
        ab_n=$((ab_n + 1))
        if [ -f "$done_dir/$unit.$r" ]; then
            echo "== $unit, run $r of $RUNS: measured $(cat "$done_dir/$unit.$r"), nothing owed"
            r=$((r + 1))
            continue
        fi
        # The side that goes first changes from pair to pair: what a
        # second turn inherits from a first -- heat, a warm page cache --
        # falls on each side as often.
        case $((ab_n % 2)) in
        1) order="base cand" ;;
        *) order="cand base" ;;
        esac
        echo "== $unit, run $r of $RUNS: ${order%% *} first"
        ok=1
        for turn in $order; do
            settle "$unit" || {
                say "the environment's failure before $unit: $ENV_WHY"
                ab_end="the environment's failure, pairs owed: $ENV_WHY"
                exit 3
            }
            s=0
            measure "$unit" "$turn" "$r" || s=$?
            if [ "$s" = 2 ]; then
                say "the environment's failure in $unit: $ENV_WHY"
                ab_end="the environment's failure, pairs owed: $ENV_WHY"
                exit 3
            fi
            if [ "$s" != 0 ]; then
                ok=0
                break
            fi
        done
        # The base's rows first: a pair recorded by half leaves the file
        # the pages read as it was.
        if [ "$ok" = 1 ] && record "$unit" base "$r" && record "$unit" cand "$r"; then
            if [ "$ab_mode" != --plan ]; then
                date '+%F %H:%M' >"$done_dir/$unit.$r"
                measured=$((measured + 1))
            fi
        else
            # Neither side's rows are kept: the pair is measured again
            # whole, both sides in turn.
            rm -f "$tmp_root/$unit.base.$r.out" "$tmp_root/$unit.cand.$r.out"
            say "  $unit, run $r: owed, both sides"
            owed=$((owed + 1))
        fi
        r=$((r + 1))
    done
done

if [ "$ab_mode" = --plan ]; then
    total=$((tot_ycsb + tot_scale + tot_beir + tot_requests + tot_roundtrip + tot_replica))
    echo "estimated, both sides, $RUNS runs, the waits before each turn among them:"
    for ab_f in $FAMILIES; do
        ab_m=0
        eval "ab_m=\$tot_$ab_f"
        printf '  %-10s %5s min  %s h\n' "$ab_f" "$ab_m" "$(awk -v m="$ab_m" 'BEGIN {printf "%.1f", m / 60}')"
    done
    printf '  %-10s %5s min  %s h\n' total "$total" "$(awk -v m="$total" 'BEGIN {printf "%.1f", m / 60}')"
    exit 0
fi

if [ "$owed" != 0 ]; then
    say "$measured pairs measured now, $owed owed: a run started again measures them"
    ab_end="$owed pairs owed"
    exit 3
fi
# The comparison holds the units this night measured, each owing a cell
# with the runs on both sides -- a unit, not the results file it shares
# with another -- and reads the base's runs beside this candidate's alone.
held=
for unit in $units; do
    held="$held${held:+,}$unit"
done
say "every pair is measured; the comparison:"
c=0
python3 tools/bench_compare.py --base "$base_short" --candidate "$cand_short" --results "$results" \
    --runs "$RUNS" --units "$held" || c=$?
if [ "$ab_mode" = --dry ]; then
    case $c in
    0 | 1 | 3)
        say "a dry run's verdict is no verdict: one run of tiny cells. Its rows are in $results"
        ab_end="the dry run is whole"
        exit 0
        ;;
    esac
    ab_end="the dry run's comparison could not be made (status $c)"
    exit 3
fi
case $c in
0) ab_end="complete: every cell within its bar" ;;
1) ab_end="complete: a cell past its bar, the table above" ;;
3) ab_end="complete, but the comparison is missing runs, the table above" ;;
*)
    ab_end="measured, but the comparison could not be made (status $c)"
    c=3
    ;;
esac
exit "$c"
