#!/usr/bin/env bash
# The host's side of the Linux power-cut test (docs/design/durability.md,
# "A power cut"): an Ubuntu cloud image under QEMU/KVM on a GitHub-hosted
# runner, set up by cloud-init, reached over SSH and HTTP through QEMU's
# port forwards, running this commit's fennec-server on a data disk of its
# own ($FS, ext4 unless told otherwise), and cut by `kill -9` of QEMU while
# client.py writes to it -- the guest's memory, its page cache and the file
# system's unwritten journal go with it; what the guest wrote to its disks
# (cache.direct=on: O_DIRECT on the host) stays. A cut marked `lost` also
# rebuilds the data disk as of the last flush the guest asked for
# (blklogwrites, replay.py): a disk whose volatile write cache was lost,
# which is what `--sync always` and the sync log's fdatasync must survive,
# and every write a `/_changes` page under `--sync 250` handed over -- a
# page comes once its fsync returned, so only this disk tells an fsync that
# reached the disk from one that left its writes in the disk's cache.
# Windows' rig (.github/windows-power-cut/vm.sh) is this one's counterpart;
# the load, the check and the replay are both's (.github/power-cut/).
#
# $MODE is what the guest serves:
#   always   one file under `--sync always`: every acknowledged write there
#   sync250  one file under `--sync 250`, the default, and `--cdc`: every
#            write `/_changes` handed over there, and an acknowledged write
#            gone only within the sync's window of the cut (client.py)
#   dir      a `--dir` node of two tenants under `--sync always`, followed
#            by a standby node on the host (`--replica-of`), which the cut
#            leaves running: what it held when the node went is held to the
#            node as it came back, and once it follows again the two are
#            the same. A lost cut checks the rebuilt disk alone: the disk
#            QEMU left, served first, would send the standby writes the
#            rebuilt one never had.
#   dir250   that node and its standby under `--sync 250`: its tenants
#            synced each on a thread of the node's (`Tenants::sync_each`),
#            not by a file's syncer, each held to sync250's check, and the
#            standby to dir's -- the node sends a write once a sync covered
#            it.
#
# $MOUNT_OPTIONS, when given, are the data disk's mount options, at every
# mount: ext4's `data=writeback` or `data=journal` in place of the
# `data=ordered` it mounts with otherwise. A mount that does not show them
# fails as the rig's: it would test another mode under the asked one's name.
#
#   vm.sh boot           the cloud image's first boot, set up by cloud-init,
#                        then a clean restart
#   vm.sh fennec         this run's fennec-server from the job beside this
#                        one into the guest, the tokens, the data disk made
#                        and mounted at /d, the server started (and the
#                        standby beside it), the collections
#   vm.sh cut N MODE NEXT  the load, a kill -9 at a random time in the
#                        window, the boot, the data disk mounted, the server
#                        on the same file, the check. MODE plain: the disk
#                        as QEMU left it; lost: that, then the disk as of its
#                        last flush, which the next cuts go on from. NEXT
#                        log: the boot after this cut logs the data disk's
#                        writes, for a lost cut next.
#   vm.sh summary        what every step found, for the run's summary page
#   vm.sh stop           QEMU and the standby stopped
#
# A step that fails exits 1, the check's failure or the rig's own; the
# summary tells them apart. `BAD` and `VERDICT ... FAIL` are the server's.
# `RIG` is the rig's or the runner's: a cut that tested nothing, a disk
# that could not be rebuilt, a guest that did not boot as far as SSH
# (`wait_ssh`) -- no file of the server's was read then, and the line is
# never to be read as lost writes.
set -euo pipefail
VM=${VM:?}
# Where the data disk's images and its write log are kept on the host: the
# runner's disk with the rest ($VM), or a tmpfs (the hunt's memory arm).
DISKS=${DISKS:-$VM}
# TRACE: `strace`, the server started under strace in the guest; `bpf`,
# its syncs and sleeps timed by bpftrace beside it (syncs.bt); empty, none.
TRACE=${TRACE:-}
HERE=$(cd "$(dirname "$0")" && pwd)
SHARED=$(cd "$HERE/../power-cut" && pwd)
SEED=${SEED:-0}
FS=${FS:-ext4}
MODE=${MODE:-always}
MOUNT_OPTIONS=${MOUNT_OPTIONS:-}
WINDOW_LO=${WINDOW_LO:-2}
WINDOW_HI=${WINDOW_HI:-30}
# IS_NODE: a `--dir` node and its standby; SYNC_MS: the server's `--sync
# <ms>`, empty for `always`.
IS_NODE=
SYNC_MS=
case $MODE in
    always) ;;
    sync250) SYNC_MS=250 ;;
    dir) IS_NODE=1 ;;
    dir250) IS_NODE=1; SYNC_MS=250 ;;
    *) echo "MODE is always, sync250, dir or dir250, not $MODE" >&2; exit 2 ;;
esac
# ext4's data=journal: a write()'s bytes join the journal's running
# transaction as it returns, and the sync log's fdatasync commits that
# transaction, so a cut finds the file holding every entry the log does and
# the open puts none back -- run 43696612848's guest, all five cuts and both
# rebuilt disks, its checks passing. `summary` holds that guest to the log
# having been written instead (`JOURNALED`).
JOURNALED=
case ",$MOUNT_OPTIONS," in *,data=journal,*) JOURNALED=1 ;; esac
# What the checks are run for: the file (""), or a node's tenants by name.
# The second tenant takes single puts, batches and rewrites beside the
# first's whole load -- no spill nor compact, so none holds its writes up,
# and it makes about half as many again as the first -- so that the node's
# syncs and the standby's streams carry two files' writes at once. Under
# `--sync <ms>` the first's load is those three too (client.py's
# OPS_SYNCED), and the node syncs tenants of a like load. $NODE_TENANTS is
# how many, 2 to 8, two unless named: every one past the first takes the
# second's load. The dir250 guest runs four, where a pass syncing each in
# turn grew a tenant's window with the count (docs/design/durability.md,
# *A node's syncs*).
NODE_TENANTS=${NODE_TENANTS:-2}
case $NODE_TENANTS in
    [2-8]) ;;
    *) echo "NODE_TENANTS is 2 to 8, not $NODE_TENANTS" >&2; exit 2 ;;
esac
TENANTS=("")
if [ -n "$IS_NODE" ]; then
    TENANTS=()
    for t in a b c d e f g h; do
        [ "${#TENANTS[@]}" -lt "$NODE_TENANTS" ] && TENANTS+=("$t")
    done
fi
NODE=/d/n
# The client's arguments for the mode: `--sync 250`'s window, held.
MODE_ARGS=()
[ -n "$SYNC_MS" ] && MODE_ARGS=(--sync-ms "$SYNC_MS")
# The data disk, by the serial QEMU gives it: /dev/vdb as long as the root
# disk comes first, but named so it is never taken for another.
DATA=/dev/disk/by-id/virtio-fennecd
SSHO=(-i "$VM/key" -o IdentitiesOnly=yes -o BatchMode=yes -o StrictHostKeyChecking=no
      -o UserKnownHostsFile=/dev/null -o ConnectTimeout=10 -o LogLevel=ERROR)
gssh() { ssh "${SSHO[@]}" -p 2222 fennec@127.0.0.1 "$@"; }
gscp() { scp "${SSHO[@]}" -P 2222 "$@"; }
now() { date +%s; }
CLIENT=(python3 "$SHARED/client.py" --token-file "$VM/token" --state "$VM/state")

# client.py for $1, a tenant's name or "" for the file, then its arguments.
client() {
    local t=$1
    shift
    if [ -n "$t" ]; then
        "${CLIENT[@]}" "$@" --prefix "/t/$t" --name "$t" "${MODE_ARGS[@]}"
    else
        "${CLIENT[@]}" "$@" "${MODE_ARGS[@]}"
    fi
}

# The database files the guest serves, a path each: the checks read and
# copy them after a cut.
served() {
    local t
    if [ -n "$IS_NODE" ]; then
        for t in "${TENANTS[@]}"; do echo "$NODE/$t.fennec"; done
    else
        echo /d/t.fennec
    fi
}

# A line for the log and for the run's summary page.
say() { echo "$*"; echo "$*" >> "$VM/summary.txt"; }

qemu_alive() { kill -0 "$(cat "$VM/qemu.pid" 2>/dev/null)" 2>/dev/null; }

serial_tail() {
    echo "== the serial log's last 80 lines"
    tail -n 80 "$VM/serial.log" 2>/dev/null | tr -d '\r' || true
}

# Killed and gone: QEMU's own exit leaves nothing to wait for but the pid.
qemu_kill() {
    kill -9 "$(cat "$VM/qemu.pid")" 2>/dev/null || true
    for _ in $(seq 1 50); do qemu_alive || return 0; sleep 0.2; done
    echo "QEMU still there 10 s after kill -9"
    return 1
}

# This boot's id, as the guest's kernel says; nothing while it is down.
boot_id() {
    timeout 20 ssh "${SSHO[@]}" -p 2222 fennec@127.0.0.1 'cat /proc/sys/kernel/random/boot_id' 2>/dev/null
}

# The write log $1 behind a server of its own, a qemu-nbd QEMU writes it
# through, which the kill of QEMU leaves running. blklogwrites writes an
# entry, its header and its data, as one write to its log. Handed a file,
# that is a `pwritev` on a thread of QEMU's, and `kill -9` stops it between
# two pages (the kernel's `generic_perform_write` ends at a fatal signal):
# a header in the log and zeros where the rest of its megabyte was to go,
# with entries placed after it already written beyond. 46 of 400 kills of
# a qemu-storage-daemon under megabyte writes and small flushed ones left
# such an entry (docs/design/durability.md, "A place taken and not yet
# written"), and no replay can tell it from a whole one. Handed this
# server, the entry is one NBD write: the server takes it once it holds all
# of it and writes it itself, and drops the one QEMU was sending when it
# was killed, so a header in the log has its data -- none of 226 kills left
# one without. `--cache=unsafe` is the file node's `cache.no-flush=on`: the
# log needs no flush of its own, the host's page cache outliving both. An
# export does not grow, so the file is made as long as no log gets
# ($LOG_ROOM, sparse; the longest a run has kept is 5.5 GiB), and its end
# is where its bytes end (replay.py).
LOG_ROOM=64G
log_server() {
    rm -f "$VM/log.sock" "$VM/logd.pid"
    : > "$1"
    truncate -s "$LOG_ROOM" "$1"
    qemu-nbd --fork --socket="$VM/log.sock" --pid-file="$VM/logd.pid" --format=raw --cache=unsafe "$1"
}

# The log's server gone, after QEMU was killed: it wrote the entries it
# held whole and exits with its one client. Only then is the log read.
log_settled() {
    local p
    [ -f "$VM/logd.pid" ] || return 0
    p=$(cat "$VM/logd.pid")
    for _ in $(seq 1 150); do
        if ! kill -0 "$p" 2>/dev/null; then
            rm -f "$VM/logd.pid"
            return 0
        fi
        sleep 0.2
    done
    say "RIG the write log's server (qemu-nbd, pid $p) is still there 30 s after QEMU was killed"
    return 1
}

# $1 the data disk (qcow2); $2 a file to log its writes to, or empty. Both
# disks are virtio disks with a write cache the guest must flush
# (write-cache=on: the guest's /sys/block/vd?/queue/write_cache says "write
# back"), each image opened O_DIRECT on the host, so a guest's flush is the
# host's fdatasync. Only the data disk is ever logged: blklogwrites is a
# filter between it and its image, appending each write and each flush to
# $2 once the disk has done it (block/blklogwrites.c), through a server of
# the log's own (`log_server`). The root disk keeps
# what the guest wrote to it, a cut after a cut; cloud-init's seed rides
# along at every boot, so no boot is taken for a new instance. $3 nonempty:
# a blank spare disk before the data disk, which the guest then names vdc,
# not vdb -- the same file system and files under another device number,
# as a cloud volume attached again or a second disk probed first gives
# them after a power cut. The sync log beside a file names its device
# (crates/fennec-core/src/synclog.rs, `identity`), and a log written under
# one number is applied under the other.
start_vm() {
    local disk=$1 log=$2 spare=${3:-}
    rm -f "$VM/qemu.pid"
    wc -l < "$VM/serial.log" > "$VM/serial.mark" 2>/dev/null || echo 0 > "$VM/serial.mark"
    local drive=(-blockdev "driver=file,node-name=rf,filename=$VM/root.qcow2,cache.direct=on"
                 -blockdev "driver=qcow2,node-name=r0,file=rf"
                 -device "virtio-blk-pci,drive=r0,bootindex=0,write-cache=on"
                 -blockdev "driver=file,node-name=f0,filename=$disk,cache.direct=on")
    if [ -n "$log" ]; then
        log_server "$log"
        drive+=(-blockdev "driver=qcow2,node-name=q0,file=f0"
                -blockdev "driver=nbd,node-name=l0,server.type=unix,server.path=$VM/log.sock"
                -blockdev "driver=blklogwrites,node-name=d0,file=q0,log=l0,log-sector-size=512")
    else
        drive+=(-blockdev "driver=qcow2,node-name=d0,file=f0")
    fi
    # No merging of adjacent requests into one: virtio-blk merges them up
    # to IOV_MAX buffers, and blklogwrites writes a request's log entry as
    # its buffers and two of its own, which pwritev refuses past IOV_MAX --
    # run 43010736756's guest got EIO for four merged requests of 256
    # buffers each, and its log a hole where their entry was.
    if [ -n "$spare" ]; then
        [ -f "$VM/spare.img" ] || truncate -s 1M "$VM/spare.img"
        drive+=(-blockdev "driver=file,node-name=sf,filename=$VM/spare.img"
                -blockdev "driver=raw,node-name=s0,file=sf"
                -device "virtio-blk-pci,drive=s0,serial=fennecs")
    fi
    drive+=(-device "virtio-blk-pci,drive=d0,serial=fennecd,write-cache=on,request-merging=off")
    qemu-system-x86_64 -machine q35,accel=kvm -cpu host -smp 4 -m 4096 \
        "${drive[@]}" \
        -drive if=none,id=cd0,file="$VM/seed.iso",format=raw,media=cdrom,readonly=on \
        -device ide-cd,drive=cd0,bus=ide.1 \
        -nic user,model=virtio-net-pci,hostfwd=tcp:127.0.0.1:2222-:22,hostfwd=tcp:127.0.0.1:8080-:8080 \
        -chardev file,id=com1,path="$VM/serial.log",append=on -serial chardev:com1 \
        -display none -rtc base=utc \
        -pidfile "$VM/qemu.pid" -daemonize
    echo "qemu pid $(cat "$VM/qemu.pid"): data disk $(basename "$disk")${log:+, its writes logged to $(basename "$log")}${spare:+, a spare disk before it}"
}

# The I/O errors the guest's kernel logged since this boot began: a request
# QEMU failed, which is the rig's fault and never the server's, and which
# leaves a hole in a write log besides.
disk_errors() {
    local from
    from=$(cat "$VM/serial.mark" 2>/dev/null || echo 0)
    tail -n +"$((from + 1))" "$VM/serial.log" 2>/dev/null | tr -d '\r' |
        grep -E 'I/O error, dev vd|Buffer I/O error|EXT4-fs error|XFS \(vd.\).*(error|I/O)' || true
}

# What this boot's serial log says failed, systemd's lines and the
# kernel's: by the time a wait for SSH is over they are a hundred lines
# above the log's end, behind what started after them.
boot_failures() {
    local from
    from=$(cat "$VM/serial.mark" 2>/dev/null || echo 0)
    tail -n +"$((from + 1))" "$VM/serial.log" 2>/dev/null | tr -d '\r' | sed $'s/\x1b\\[[0-9;]*m//g' |
        grep -E "\[(FAILED|DEPEND)\]|Can't lookup blockdev|emergency mode|Kernel panic|Out of memory" |
        head -n 20 || true
}

# Until a command runs over SSH, bounded by $1 seconds. A guest that never
# gets there is the rig's failure and is said so (`RIG`), with what its
# serial log says failed and the log's last lines: no file of the server's
# was read in that boot, so a cut whose boot it was has no verdict, and
# none on its writes. Run 47504294859's `data=writeback` guest, the boot
# after its second cut: the kernel could not look up
# /dev/disk/by-label/BOOT in the instant after that partition's fsck, the
# mount of /boot failed, `local-fs.target` with it, and the guest sat in
# emergency mode with no sshd for the 300 s -- which read `no ssh after
# 302s` and nothing else. The mount is one the boot no longer needs
# (user-data's `nofail`, held in `boot`).
wait_ssh() {
    local limit=$1 tag=$2 t0 el why failed first
    t0=$(now)
    while :; do
        el=$(( $(now) - t0 ))
        if ! qemu_alive; then why="QEMU exited after ${el}s"; break; fi
        if timeout 20 ssh "${SSHO[@]}" -p 2222 fennec@127.0.0.1 true 2>/dev/null; then
            echo "ssh up after ${el}s ($tag)"
            return 0
        fi
        if (( el > limit )); then why="no ssh after ${el}s"; break; fi
        sleep 2
    done
    serial_tail
    failed=$(boot_failures)
    # The log ends inside a line where a guest waits at a prompt.
    echo
    echo "== what the serial log says failed in this boot"
    echo "${failed:-nothing it names}"
    first=$(grep -m 1 -F '[FAILED]' <<< "$failed" || head -n 1 <<< "$failed")
    say "RIG the guest did not boot as far as SSH ($tag): $why, its serial log naming ${first:-no failure} -- the rig's guest, not the server: no file of the server's was read in this boot, and this says nothing of the writes"
    return 1
}

boot() {
    mkdir -p "$VM/state" "$VM/seed"
    # This run's key, the guest's only way in: made here, never uploaded.
    ssh-keygen -q -t ed25519 -N '' -C power-cut -f "$VM/key"
    sed "s|@KEY@|$(cat "$VM/key.pub")|" "$HERE/user-data" > "$VM/seed/user-data"
    printf 'instance-id: fennec-power-cut\nlocal-hostname: fennec-cut\n' > "$VM/seed/meta-data"
    genisoimage -quiet -J -r -V cidata -o "$VM/seed.iso" "$VM/seed/user-data" "$VM/seed/meta-data"
    qemu-img create -q -f qcow2 -b "$VM/cloud.img" -F qcow2 "$VM/root.qcow2" 12G
    qemu-img create -q -f qcow2 "$DISKS/data.qcow2" 8G
    echo "$DISKS/data.qcow2" > "$VM/cur"
    local t0 tr booted again= fstab needs more
    t0=$(now)
    start_vm "$DISKS/data.qcow2" ""
    wait_ssh 600 first-boot
    for _ in $(seq 1 150); do
        gssh 'test -e /var/lib/power-cut-ready' 2>/dev/null && break
        qemu_alive || { echo "QEMU exited during cloud-init"; serial_tail; return 1; }
        sleep 2
    done
    if ! gssh 'test -e /var/lib/power-cut-ready'; then
        echo "cloud-init did not finish"
        gssh 'cloud-init status --long; sudo tail -n 60 /var/log/cloud-init-output.log' || true
        return 1
    fi
    say "TIMING first_boot_to_ready=$(( $(now) - t0 ))s"
    say "GUEST $(gssh '. /etc/os-release; echo "$PRETTY_NAME, kernel $(uname -r), $(nproc) cpus, $(free -m | awk "/^Mem:/ {print \$2}") MiB"')"
    # A clean restart before any cut: what cloud-init set (GRUB's
    # recordfail off, the timers off) on disk, and the boot a cut's boot
    # will be, held to a new boot id.
    booted=$(boot_id)
    tr=$(now)
    timeout 30 ssh "${SSHO[@]}" -p 2222 fennec@127.0.0.1 'sudo systemctl reboot' >/dev/null 2>&1 || true
    for _ in $(seq 1 150); do
        again=$(boot_id || true)
        [ -n "$again" ] && [ "$again" != "$booted" ] && break
        qemu_alive || { echo "QEMU exited during the restart"; serial_tail; return 1; }
        sleep 2
    done
    if [ -z "$again" ] || [ "$again" = "$booted" ]; then
        echo "the guest did not restart: its boot id is $booted still"
        serial_tail
        return 1
    fi
    say "TIMING clean_restart_to_first_command=$(( $(now) - tr ))s"
    # The boot a cut's boot will be needs no mount but its root's: every
    # other entry of fstab is `nofail` (user-data), so a mount that fails
    # -- /boot's, once (`wait_ssh`) -- leaves a guest with sshd. Held to
    # what systemd made of the fstab this boot read, not to the file's text.
    fstab=$(gssh 'cat /etc/fstab')
    needs=$(gssh 'systemctl show -p Requires --value local-fs.target')
    say "FSTAB $(awk '!/^[[:space:]]*(#|$)/ { printf "%s%s %s", s, $2, $4; s = "; " }' <<< "$fstab"); local-fs.target requires: ${needs:-nothing}"
    more=$(tr ' ' '\n' <<< "$needs" | grep -E '\.mount$' | grep -v -x -e '-\.mount' | tr '\n' ' ' || true)
    if [ -n "$more" ]; then
        say "RIG the guest's boot needs a mount beside its root's (${more% }): one that failed after a cut would leave no sshd, as /boot's did"
        return 1
    fi
}

# The data disk at /d, as no boot mounts it itself: the file system's own
# recovery after a cut (ext4's journal replayed) is this mount's, its
# kernel lines kept in the summary. $MOUNT_OPTIONS at every mount, each held
# to what the mount shows.
mount_data() {
    local what=$1 dev opts o
    if ! gssh "sudo mkdir -p /d && sudo mount -t $FS ${MOUNT_OPTIONS:+-o $MOUNT_OPTIONS} $DATA /d"; then
        echo "MOUNT $what: the data disk did not mount"
        gssh 'sudo dmesg | tail -n 60' || true
        return 1
    fi
    if [ -n "$MOUNT_OPTIONS" ]; then
        opts=$(gssh 'findmnt -no OPTIONS /d')
        for o in ${MOUNT_OPTIONS//,/ }; do
            if ! grep -q -E "(^|,)$o(,|$)" <<< "$opts"; then
                say "RIG the data disk mounted without $o at $what: $opts"
                return 1
            fi
        done
    fi
    dev=$(gssh "basename \"\$(readlink -f $DATA)\"")
    gssh 'sudo dmesg' | grep -E "(EXT4-fs|XFS) \($dev\)" | sed "s/^/MOUNT $what: /" |
        while read -r l; do say "$l"; done || true
}

# What the file held when a server could not open it or its check failed,
# into a log the run uploads (dump.sh): from the copy taken before the
# server opened it, where there is one. Never fails the step itself.
file_dump() {
    local tag=$1 dir=$2 at f
    at=$(grep -oE ' at [0-9]+' "$VM/server-$tag.log" | tail -1 | grep -oE '[0-9]+' || true)
    : > "$VM/server-$tag-file.log"
    for f in $(served); do
        gssh "bash -s -- '$at' '$dir' '$(basename "$f")'" < "$HERE/dump.sh" >> "$VM/server-$tag-file.log" 2>&1 || true
    done
    echo "FILE what the server found: $VM/server-$tag-file.log"
}

# The files a cut left beside the database, as they were before the server
# opened them -- the copy boot_check takes -- into the run's uploaded logs:
# what a failure is read from. Run 42533808035 of the Windows rig kept no
# file and its cause was read from the error alone.
keep() {
    local tag=$1
    mkdir -p "$VM/evidence"
    gssh 'tar -C pre -czf - .' > "$VM/evidence/files-$tag.tar.gz" 2>/dev/null || true
    say "KEPT the files cut $tag left, before the server opened them: evidence/files-$tag.tar.gz, $(stat -c %s "$VM/evidence/files-$tag.tar.gz") bytes"
    file_dump "$tag" pre
}

# The server over a session of its own, its output the host's file: the
# session ends with QEMU. The tokens come from the files the host copied in,
# never the command line (argv shows up in a process listing) nor the log.
# `--sync 250` is named, though it is the default, so that a change of the
# default changes nothing here.
# The calls the server's syncs make, timed by strace in the guest when
# TRACE is set (the hunt): the syncs and the sleeps between, on every
# thread -- a seccomp filter stops a thread at these alone. The trace goes
# out over the server's SSH session, apart from its log, as it is written:
# the cut takes the guest's memory. Not the appends (`write`) nor the
# times' writes (`pwrite64`): the request threads make those, some 200 a
# second, and run 47663510875 traced with them answered 37 % fewer writes
# (2 229 a second against 3 552 untraced), a node's tenant 29 % fewer.
TRACED=fdatasync,fsync,clock_nanosleep,nanosleep
STRACE="strace -f --seccomp-bpf -qq -ttt -T -y -s 0 -e signal=none -e trace=$TRACED"
# The server's syncs and sleeps from now on, by bpftrace in the guest
# (syncs.bt), its lines sent out over a session of their own as they are
# printed, on the guest's CLOCK_MONOTONIC (clock.py reads it against the
# host's clock before each load).
trace_bpf() {
    local tag=$1 p i
    p=$(gssh 'pgrep -x -o fennec-server')
    setsid ssh "${SSHO[@]}" -p 2222 fennec@127.0.0.1 "exec sudo bpftrace -B line ci/syncs.bt $p" \
        > "$VM/trace-$tag.log" 2>&1 < /dev/null &
    for i in $(seq 1 60); do
        grep -q '^Attaching' "$VM/trace-$tag.log" 2>/dev/null && break
        sleep 0.5
    done
    sleep 2
    say "TRACE server-$tag, pid $p: $(head -n 1 "$VM/trace-$tag.log")"
}

serve() {
    local tag=$1 t0 code sp run
    case $MODE in
        always) run='exec ci/fennec-server --file /d/t.fennec --http 0.0.0.0:8080 --sync always' ;;
        sync250) run='exec ci/fennec-server --file /d/t.fennec --http 0.0.0.0:8080 --sync 250 --cdc' ;;
        # A node's tenants keep the feed `/_changes` reads with the
        # replication token: no `--cdc`, which a node refuses.
        dir | dir250) run="FENNEC_ADMIN_TOKEN=\$(cat ci/admin) FENNEC_REPLICATION_TOKEN=\$(cat ci/repl); export FENNEC_ADMIN_TOKEN FENNEC_REPLICATION_TOKEN; exec ci/fennec-server --dir $NODE --http 0.0.0.0:8080 --sync ${SYNC_MS:-always}" ;;
    esac
    t0=$(now)
    echo "$tag" > "$VM/serving"
    if [ "$TRACE" = strace ]; then
        run="${run/exec ci\/fennec-server/exec $STRACE -o /dev/fd/9 ci/fennec-server} 9>&2 2>&1"
        setsid ssh "${SSHO[@]}" -p 2222 fennec@127.0.0.1 \
            "FENNEC_HTTP_TOKEN=\$(cat ci/token); export FENNEC_HTTP_TOKEN; $run" \
            > "$VM/server-$tag.log" 2> "$VM/trace-$tag.log" < /dev/null &
    else
        setsid ssh "${SSHO[@]}" -p 2222 fennec@127.0.0.1 \
            "FENNEC_HTTP_TOKEN=\$(cat ci/token); export FENNEC_HTTP_TOKEN; $run" \
            > "$VM/server-$tag.log" 2>&1 < /dev/null &
    fi
    sp=$!
    for _ in $(seq 1 120); do
        if ! kill -0 "$sp" 2>/dev/null; then
            echo "SERVER $tag exited before it answered"
            cat "$VM/server-$tag.log"
            return 1
        fi
        code=$(curl -s -o /dev/null -w '%{http_code}' --max-time 5 http://127.0.0.1:8080/_health || true)
        if [ "$code" = 200 ]; then
            say "SERVER $tag answered /_health $(( $(now) - t0 ))s after its start"
            sed "s/^/SERVER $tag: /" "$VM/server-$tag.log"
            grep -q -E '^(opened|serving tenants from): ' "$VM/server-$tag.log" ||
                { echo "no \`opened:\` or \`serving tenants from:\` line"; return 1; }
            [ "$TRACE" = bpf ] && trace_bpf "$tag"
            return 0
        fi
        sleep 1
    done
    echo "SERVER $tag: no answer from /_health in 120 s"
    cat "$VM/server-$tag.log"
    return 1
}

# A token of the run's own, made on the host into a file only the runner's
# user reads, never printed; and a curl header file carrying it, so that it
# is never on a command line either.
secret() {
    (umask 077
     python3 -c 'import secrets, sys; sys.stdout.write(secrets.token_urlsafe(32))' > "$VM/$1"
     printf 'Authorization: Bearer %s\n' "$(cat "$VM/$1")" > "$VM/$1.h")
}

# PUT /_admin/tenants/$3 on the node at $1 with the admin token named $2:
# an empty tenant, answered once its file is on disk.
make_tenant() {
    local code
    code=$(curl -s -o "$VM/admin.out" -w '%{http_code}' --max-time 30 -X PUT -H @"$VM/$2.h" "http://$1/_admin/tenants/$3" || true)
    if [ "$code" != 201 ]; then
        echo "PUT /_admin/tenants/$3 at $1 answered $code: $(head -c 300 "$VM/admin.out")"
        return 1
    fi
}

# The standby: a node on the host following the guest's (`--replica-of`,
# through QEMU's port forward), which a cut leaves running -- what it held
# when the node went is what the check holds the node to. Its own port, the
# one the system picked, from its `listening on:` line.
standby() {
    mkdir -p "$VM/standby"
    (FENNEC_HTTP_TOKEN=$(cat "$VM/token")
     FENNEC_ADMIN_TOKEN=$(cat "$VM/standby-admin")
     FENNEC_REPLICATION_TOKEN=$(cat "$VM/repl")
     export FENNEC_HTTP_TOKEN FENNEC_ADMIN_TOKEN FENNEC_REPLICATION_TOKEN
     exec "$VM/bin/fennec-server" --dir "$VM/standby" --http 127.0.0.1:0 --replica-of http://127.0.0.1:8080) \
        > "$VM/standby.log" 2>&1 < /dev/null &
    echo $! > "$VM/standby.pid"
    local addr=
    for _ in $(seq 1 100); do
        addr=$(grep -oE 'listening on: http://[0-9.]+:[0-9]+' "$VM/standby.log" | sed -n '1s|.*http://||p' || true)
        [ -n "$addr" ] && break
        kill -0 "$(cat "$VM/standby.pid")" 2>/dev/null || break
        sleep 0.2
    done
    if [ -z "$addr" ]; then
        echo "the standby did not listen"
        cat "$VM/standby.log"
        return 1
    fi
    echo "$addr" > "$VM/standby.addr"
    sed 's/^/STANDBY: /' "$VM/standby.log"
    say "STANDBY on the host at $(cat "$VM/standby.addr"), pid $(cat "$VM/standby.pid"), following the node through the port forward"
}

fennec() {
    local t0 ok=
    t0=$(now)
    for _ in $(seq 1 160); do
        if gh run download "$GITHUB_RUN_ID" -R "$GITHUB_REPOSITORY" -n fennec-linux-server -D "$VM/bin" >/dev/null 2>&1; then
            ok=1
            break
        fi
        if [ "$(gh run view "$GITHUB_RUN_ID" -R "$GITHUB_REPOSITORY" --json jobs \
                -q '.jobs[] | select(.name | startswith("fennec-server")) | .conclusion' 2>/dev/null)" = failure ]; then
            echo "fennec-server's build failed"
            return 1
        fi
        sleep 15
    done
    [ -n "$ok" ] || { echo "no fennec-server after $(( $(now) - t0 ))s"; return 1; }
    say "TIMING server_build_wait=$(( $(now) - t0 ))s"
    say "BINARY fennec-server $(wc -c < "$VM/bin/fennec-server") bytes, sha256 $(sha256sum "$VM/bin/fennec-server" | cut -c1-16)"
    gssh 'mkdir -p -m 700 ci'
    gscp "$VM/bin/fennec-server" "$VM/token" fennec@127.0.0.1:ci/
    gssh 'chmod 755 ci/fennec-server && chmod 600 ci/token'
    if [ -n "$IS_NODE" ]; then
        secret admin
        secret repl
        secret standby-admin
        gscp "$VM/admin" "$VM/repl" fennec@127.0.0.1:ci/
        gssh 'chmod 600 ci/admin ci/repl'
    fi
    say "FENNEC $(gssh 'ci/fennec-server --version')"
    if [ "$TRACE" = strace ]; then
        gssh 'command -v strace >/dev/null' || gssh 'sudo apt-get install -y -qq strace >/dev/null'
        gssh "$STRACE -o /dev/null true" || { echo "strace refused its options"; return 1; }
        say "STRACE $(gssh 'strace -V | head -1'): $STRACE"
    fi
    if [ "$TRACE" = bpf ]; then
        gssh 'command -v bpftrace >/dev/null' ||
            gssh 'sudo apt-get update -qq && sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq bpftrace >/dev/null'
        gscp "$HERE/syncs.bt" fennec@127.0.0.1:ci/
        gssh 'sudo bpftrace -e "BEGIN { exit(); }"' >/dev/null || { echo "bpftrace does not run"; return 1; }
        say "BPFTRACE $(gssh 'bpftrace --version')"
        gssh sync
    fi
    say "SPECTRE $(gssh 'cd /sys/devices/system/cpu/vulnerabilities && grep -H . spec_store_bypass spectre_v2' | tr '\n' ' ')"
    say "ARM data disk and write log in $DISKS ($(findmnt -no FSTYPE,SOURCE -T "$DISKS" | tr '\n' ' '))${TRACE:+, the server traced}"
    # The data disk, made whole now: no lazy init writing the inode tables
    # or the journal behind the cuts.
    case $FS in
        ext4) gssh "sudo mkfs.ext4 -q -F -L fennecd -E lazy_itable_init=0,lazy_journal_init=0 $DATA" ;;
        xfs) gssh "sudo mkfs.xfs -q -f -L fennecd $DATA" ;;
        *) echo "no mkfs for $FS"; return 1 ;;
    esac
    mount_data setup
    gssh 'sudo chown fennec:fennec /d'
    say "DISK $(gssh "dev=\$(basename \"\$(readlink -f $DATA)\"); echo \"\$dev: write_cache \$(cat /sys/block/\$dev/queue/write_cache), \$(findmnt -no FSTYPE,OPTIONS /d)\"")"
    # The rig's own files on disk before any cut: the Windows rig's run 4
    # lost a token copied in a minute before its first cut.
    gssh sync
    serve 0
    local t
    if [ -n "$IS_NODE" ]; then
        # The tenants on the node, then on the standby, which makes each
        # follow its namesake as the router would.
        for t in "${TENANTS[@]}"; do make_tenant 127.0.0.1:8080 admin "$t"; done
        standby
        for t in "${TENANTS[@]}"; do make_tenant "$(cat "$VM/standby.addr")" standby-admin "$t"; done
    fi
    for t in "${TENANTS[@]}"; do client "$t" setup; done
}

# The server that opened the file after the cut holds its lock: a second
# one over the file, $2, is refused, naming it. Bounded: one that is not
# refused would serve. A node holds a tenant's lock while the tenant is
# open, so its is asked after the check opened it.
lock_held() {
    local out
    out=$(timeout 60 ssh "${SSHO[@]}" -p 2222 fennec@127.0.0.1 \
        "ci/fennec-server --file $2 --http 127.0.0.1:0" 2>&1 || true)
    if ! grep -q 'it is open already' <<< "$out"; then
        echo "LOCK $1: a second server over $2 was not refused: $out"
        return 1
    fi
    say "LOCK $1: a second server over $2 refused: $out"
}

# The names a cut may leave on the data disk, as `boot_check` lists it:
# the file, its lock, the sync log, and the image a compact it stopped was
# writing (`.beside` for a compact beside the database, `.compacting` for
# one under the lock) with the scratch file it sorts a collection's
# records through (`.sorting`: made from 4 MiB of live records on, where
# the file is past the page cache or the process waits for the disk, as
# one reading a cold file after a boot can -- `store::InTurn::at` -- and
# here there only from its open to its unlink), each of which the server's
# open after removes (`fs::LEFT_BESIDE`, whose other two names are a
# replica's and the shell's, made by no server here); ext4's own
# lost+found (XFS keeps none). A node's directory holds each tenant's, its
# identity (`<t>.instance`) and `schedules.hint`, written again by rename
# from `schedules.hint.writing`. And the times (`<file>.times`,
# crates/fennec-core/src/fs/CLAUDE.md) only where the server feeds: beside
# the file `--cdc` keeps a feed of (`sync250`), and beside each of a node's
# tenants, which keep one for their replicas -- never beside the `always`
# guests' file, whose server feeds no one and removes them at its open:
# there they are a file the server does not keep, as any name not listed
# here is. Run 47445368404, the first after the times came, failed the
# three guests that feed at their first cut on a list that did not know
# them. (A 32-bit build and Windows' keep none anywhere; this guest's is
# neither.)
kept_names() {
    local t beside='lock|sync|beside|compacting|sorting'
    if [ -n "$IS_NODE" ]; then
        # Every tenant's, by name: run 43702806628's first cut of four
        # tenants failed as the rig's on `c`'s and `d`'s files.
        t=$(IFS='|'; echo "${TENANTS[*]}")
        echo "lost\\+found|n|n/schedules\\.hint(\\.writing)?|n/($t)\\.instance|n/($t)\\.fennec|n/($t)\\.fennec\\.($beside|times)"
    elif [ "$MODE" = sync250 ]; then
        echo "lost\\+found|t\\.fennec|t\\.fennec\\.($beside|times)"
    else
        echo "lost\\+found|t\\.fennec|t\\.fennec\\.($beside)"
    fi
}

# The data disk as of the last flush cut N's log holds: an overlay on the
# image the logged boot began from, the log replayed into it through
# qemu-nbd.
lost_disk() {
    local n=$1 base lost np t0
    base=$(cat "$VM/base-$n")
    lost=$DISKS/lost-$n.qcow2
    qemu-img create -q -f qcow2 -b "$base" -F qcow2 "$lost"
    rm -f "$VM/nbd.sock"
    qemu-nbd --socket="$VM/nbd.sock" --format=qcow2 --cache=writeback "$lost" &
    np=$!
    for _ in $(seq 1 100); do [ -S "$VM/nbd.sock" ] && break; sleep 0.1; done
    t0=$(now)
    # A log replay.py cannot place every entry of rebuilds no disk: the
    # cut ends here as the rig's, in the summary's words, never a pass and
    # never the server's failure. Its log of the replay lists the log's
    # last entries (`TAIL`), what a failed check after it is read from.
    # `--served`: this log came through `log_server`, an entry whole or not
    # at all, which is what lets the replay walk past a place never
    # written; of a file QEMU wrote itself it refuses one with a flush
    # beyond it.
    if ! python3 "$SHARED/replay.py" "$DISKS/log-$n.bin" "$VM/nbd.sock" --served > "$VM/replay-$n.log"; then
        cat "$VM/replay-$n.log"
        say "RIG cut $n: $(grep '^REPLAY could not' "$VM/replay-$n.log" | sed 's/^REPLAY //' | grep . || echo 'replay.py failed before it read the log')"
        kill "$np" 2>/dev/null || true
        return 1
    fi
    cat "$VM/replay-$n.log"
    wait "$np"
    say "$(grep '^REPLAY [0-9]' "$VM/replay-$n.log" | sed "s/^REPLAY/REPLAY cut $n:/")"
    # The log's bytes on the host, not its length: the file is as long as
    # its export (`log_server`).
    say "TIMING cut${n}_replay=$(( $(now) - t0 ))s log=$(( $(stat -c %b "$DISKS/log-$n.bin") * 512 >> 20 ))MiB"
    rm -f "$DISKS/log-$n.bin"
}

# Boot with data disk $3 (logging to $4 when given), the disk mounted, the
# server on the same file, the check of cut $1 as $2, kept as what the next
# cut is held to with $5.
boot_check() {
    local n=$1 label=$2 disk=$3 log=$4 commit=${5:-} t0 f t sl putback need checked spare=
    local rep=()
    # Cuts 2 and 3 boot with a spare disk before the data disk, the rest
    # without: the file's device is renumbered between the boot that wrote
    # the log and the one that applies it at cuts 2 and 4 -- both lost
    # cuts, the disk as QEMU left it and as of its last flush -- and stays
    # at 1, 3 and 5.
    case $n in 2|3) spare=1 ;; esac
    t0=$(now)
    start_vm "$disk" "$log" "$spare"
    wait_ssh 300 "boot$n-$label"
    say "TIMING cut${n}_${label}_boot_to_first_command=$(( $(now) - t0 ))s"
    mount_data "cut $n $label"
    # What the cut left beside the database (`kept_names`).
    gssh 'cd /d && ls -A && if [ -d n ]; then ls -A n | sed "s|^|n/|"; fi' > "$VM/files-$n-$label.txt"
    say "FILES cut $n $label: $(tr '\n' ' ' < "$VM/files-$n-$label.txt")"
    if grep -v -x -E "$(kept_names)" "$VM/files-$n-$label.txt"; then
        echo "a file the server does not keep is beside the database"
        return 1
    fi
    need='test -s ci/token && test -x ci/fennec-server'
    [ -n "$IS_NODE" ] && need="$need && test -s ci/admin && test -s ci/repl"
    if ! gssh "$need"; then
        echo "the rig's own files did not survive the cut: a token or fennec-server in ~/ci"
        return 1
    fi
    # The files as the cut left them, before the server's open applies the
    # sync log or cuts a torn tail: kept if anything after fails.
    if [ -n "$IS_NODE" ]; then
        gssh "rm -rf pre && mkdir -m 700 pre && cp -a $NODE/. pre/"
    else
        gssh 'rm -rf pre && mkdir -m 700 pre && cp -a /d/t.fennec* pre/'
    fi
    for f in $(served); do
        # Run outside `say`'s argument so its failure is seen: a crash of
        # the reader is the rig's, never a pass with nothing checked.
        if ! sl=$(gssh "python3 - $f $f.sync" < "$HERE/synclog.py"); then
            say "RIG synclog.py failed in cut $n $label for $f: $sl"
            return 1
        fi
        putback=$(sed -n 's/^PUTBACK \([0-9][0-9]*\)$/\1/p' <<< "$sl" | tail -n 1)
        if [ -z "$putback" ]; then
            say "RIG synclog.py printed no PUTBACK count in cut $n $label for $f: $sl"
            return 1
        fi
        echo "$putback" >> "$VM/putback.txt"
        say "SYNCLOG cut $n $label$([ -n "$IS_NODE" ] && echo " $(basename "$f")"): $(grep -v '^PUTBACK ' <<< "$sl")"
    done
    if ! serve "$n-$label"; then
        keep "$n-$label"
        return 1
    fi
    [ -n "$IS_NODE" ] || lock_held "$n-$label" /d/t.fennec
    [ -n "$IS_NODE" ] && rep=(--replica-url "http://$(cat "$VM/standby.addr")")
    t0=$(now)
    for t in "${TENANTS[@]}"; do
        checked=$VM/check-$n-$label${t:+-$t}.log
        if ! client "$t" check --cut "$n" --label "$label" --cut-time "$(tr '\n' ' ' < "$VM/cut-$n.time")" $commit "${rep[@]}" \
                > "$checked" 2>&1; then
            cat "$checked"
            # A failed tenant's NODE line says whether the node's other
            # tenants, unjudged after it, met its stall too (client.py).
            grep -E '^(VERDICT|BAD|RIG|NODE)' "$checked" >> "$VM/summary.txt" || true
            keep "$n-$label"
            return 1
        fi
        cat "$checked"
        grep -E '^(VERDICT|DOCS|CHURN|SPILL|IDEM|LOAD|BATCH|INFLIGHT|PROBE|WARM|SYNCS|IDLE|NODE|WINDOW|SOFT|LOST|REPLICA|STANDBY)' "$checked" >> "$VM/summary.txt"
    done
    [ -n "$IS_NODE" ] && lock_held "$n-$label" "$NODE/${TENANTS[0]}.fennec"
    say "TIMING cut${n}_${label}_check=$(( $(now) - t0 ))s"
    say "DISKS cut $n $label: $(du -sh --apparent-size "$DISKS" | cut -f1) apparent, $(du -sh "$DISKS" | cut -f1) held in $DISKS; the host $(free -m | awk '/^Mem:/ {print $3 " of " $2 " MiB used, " $7 " available"}')"
}

power_cut() {
    local n=$1 mode=$2 next=$3 lp delay cur base log errs t first
    local ops=() lps=()
    cur=$(cat "$VM/cur")
    if [ "$mode" = lost ] && [ ! -f "$DISKS/log-$n.bin" ]; then
        echo "cut $n is to lose the disk's cache, and its boot logged no writes"
        return 1
    fi
    # The loads are killed below once the cut stopped them; a step cancelled
    # or failing before leaves none behind either.
    cp "$VM/serving" "$VM/serving-$n.txt"
    # The guest's clock less the host's, for the trace's times: the closest
    # of 30 round trips over one session, a guest's python answering each.
    python3 "$HERE/clock.py" "${SSHO[@]}" -p 2222 fennec@127.0.0.1 > "$VM/clock-$n.txt" || true
    say "CLOCK cut $n: $(cat "$VM/clock-$n.txt"), the server's log server-$(cat "$VM/serving").log"
    trap 'kill -9 ${lps[*]:-} 2>/dev/null || true' EXIT
    trap 'kill -9 ${lps[*]:-} 2>/dev/null; exit 143' INT TERM
    for t in "${TENANTS[@]}"; do
        ops=()
        [ -n "$t" ] && [ "$t" != "${TENANTS[0]}" ] && ops=(--ops ssbc)
        client "$t" load --cut "$n" --seed "$SEED${t:+-$t}" "${ops[@]}" > "$VM/load-$n${t:+-$t}.log" 2>&1 &
        lps+=($!)
    done
    first=$VM/state/events-$n${TENANTS[0]:+-${TENANTS[0]}}.jsonl
    for _ in $(seq 1 120); do
        grep -q '"ev": "ack"' "$first" 2>/dev/null && break
        sleep 0.5
    done
    if ! grep -q '"ev": "ack"' "$first" 2>/dev/null; then
        echo "no write acknowledged in 60 s"
        cat "$VM"/load-"$n"*.log
        kill "${lps[@]}" 2>/dev/null || true
        return 1
    fi
    gssh 'p=$(pgrep -x -o fennec-server) && cd /proc/$p/task && for t in *; do echo "$t $(cat $t/comm)"; done' > "$VM/threads-$n.txt" 2>&1 || true
    gssh 'p=$(pgrep -x -o fennec-server) && cd /proc/$p/fd && for f in *; do echo "$f $(readlink $f)"; done' > "$VM/fds-$n.txt" 2>&1 || true
    delay=$(python3 -c 'import random, sys; print(f"{random.Random(sys.argv[1]).uniform(float(sys.argv[2]), float(sys.argv[3])):.3f}")' \
        "$SEED-$n" "$WINDOW_LO" "$WINDOW_HI")
    say "CUT $n ($mode) ${delay}s into the writes (seed $SEED, a window of ${WINDOW_LO} to ${WINDOW_HI}s)"
    sleep "$delay"
    date +%s.%N > "$VM/cut-$n.time"
    kill -9 "$(cat "$VM/qemu.pid")"
    date +%s.%N >> "$VM/cut-$n.time"
    qemu_kill
    log_settled
    # The load's threads each stop at their first error, which the cut is.
    for lp in "${lps[@]}"; do
        for _ in $(seq 1 120); do kill -0 "$lp" 2>/dev/null || break; sleep 0.5; done
        kill -9 "$lp" 2>/dev/null || true
        wait "$lp" 2>/dev/null || true
    done
    trap - EXIT INT TERM
    errs=$(disk_errors)
    if [ -n "$errs" ]; then
        say "RIG the guest's disks failed requests in the boot before cut $n: QEMU's fault, not the server's"
        head -n 20 <<< "$errs"
        return 1
    fi
    # The standby as the cut left it, read before the node comes back and
    # it follows again.
    if [ -n "$IS_NODE" ]; then
        for t in "${TENANTS[@]}"; do
            if ! client "$t" replica --cut "$n" --replica-url "http://$(cat "$VM/standby.addr")" > "$VM/replica-$n-$t.log" 2>&1; then
                cat "$VM/replica-$n-$t.log"
                say "STANDBY could not be read after cut $n: $(tail -n 1 "$VM/replica-$n-$t.log")"
                return 1
            fi
            say "$(cat "$VM/replica-$n-$t.log")"
        done
    fi
    if [ "$mode" = lost ]; then
        lost_disk "$n"
        # A node's disk as QEMU left it is not served: its standby would
        # follow it, and then hold writes the rebuilt disk never had.
        if [ -z "$IS_NODE" ]; then
            boot_check "$n" plain "$cur" ""
            qemu_kill
        fi
        cur=$DISKS/lost-$n.qcow2
    fi
    log=
    if [ "$next" = log ]; then
        base=$cur
        echo "$base" > "$VM/base-$((n + 1))"
        cur=$DISKS/run-$((n + 1)).qcow2
        qemu-img create -q -f qcow2 -b "$base" -F qcow2 "$cur"
        log=$DISKS/log-$((n + 1)).bin
    fi
    echo "$cur" > "$VM/cur"
    boot_check "$n" "$mode" "$cur" "$log" --commit
}

summary() {
    local total rc=0 whole=
    total=$(awk '{ s += $1 } END { print s + 0 }' "$VM/putback.txt" 2>/dev/null || echo 0)
    # Only a run whose cuts all ran has a verdict on what it exercised: a
    # run that stopped early already failed for its own reason.
    if ! grep -q -E '^(RIG|BAD|VERDICT .* FAIL)' "$VM/summary.txt" && [ -s "$VM/putback.txt" ]; then
        whole=1
    fi
    # Under `--sync 250` a sync holds a quarter of a second's writes, past
    # the 64 KiB the sync log takes, and the file is fsynced itself: the
    # log is exercised under `--sync always`, a file's or a node's. Under
    # data=journal the file holds what the log does (`JOURNALED`): there a
    # cut must have found a live log naming the file with entries in it,
    # the durable writes having gone through it, and the file holding them.
    if [ -z "$SYNC_MS" ] && [ "$total" -eq 0 ] && [ -n "$whole" ]; then
        if [ -n "$JOURNALED" ] && grep -q -E '^SYNCLOG .*: a live log of generation [0-9]+ naming the file, from byte [0-9]+: [1-9][0-9]* entries whole' "$VM/summary.txt"; then
            say "SYNCLOG under data=journal: no cut left an entry for the open to put back, the file holding every one the log held, committed with it by the journal"
        else
            say "RIG the sync log was never exercised: no cut in the run left an entry for the open to put back"
            rc=1
        fi
    fi
    # A cut whose boot renumbered the data disk (`boot_check`) found a live
    # log naming the file under another device than it was written under:
    # under `--sync always` every cut finds one live.
    if [ -z "$SYNC_MS" ] && [ -n "$whole" ] && ! grep -q -E '^SYNCLOG .*; written under device [0-9]+, the file now on [0-9]+$' "$VM/summary.txt"; then
        say "RIG no cut found a log written under another device number than the file's: the spare disk renumbered nothing"
        rc=1
    fi
    # And `--sync 250`'s window, by a cut that took an acknowledged write:
    # one that took none held nothing to it.
    if [ -n "$SYNC_MS" ] && [ -n "$whole" ] && ! grep -q -E '^WINDOW .*: [0-9]+ acknowledged writes gone with the cut' "$VM/summary.txt"; then
        say "RIG --sync 250's window was never exercised: no cut took an acknowledged write"
        rc=1
    fi
    cat "$VM/summary.txt"
    if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
        { echo '```'; cat "$VM/summary.txt"; echo '```'; } >> "$GITHUB_STEP_SUMMARY"
    fi
    return $rc
}

# QEMU killed, the write log's server with it if one is left, and the
# standby stopped as a server stops (SIGTERM, the one shutdown), killed if
# it has not in 10 s: whatever the run left, nothing of it outlives the job.
stop() {
    local p
    if [ -f "$VM/qemu.pid" ]; then kill -9 "$(cat "$VM/qemu.pid")" 2>/dev/null || true; fi
    if [ -f "$VM/logd.pid" ]; then kill "$(cat "$VM/logd.pid")" 2>/dev/null || true; fi
    [ -f "$VM/standby.pid" ] || return 0
    p=$(cat "$VM/standby.pid")
    kill "$p" 2>/dev/null || true
    for _ in $(seq 1 50); do kill -0 "$p" 2>/dev/null || return 0; sleep 0.2; done
    kill -9 "$p" 2>/dev/null || true
}

case ${1:-} in
    boot | fennec | summary | stop) "$1" ;;
    cut) shift; power_cut "$@" ;;
    *) echo "usage: vm.sh boot | fennec | cut N plain|lost plain|log | summary | stop" >&2; exit 2 ;;
esac
