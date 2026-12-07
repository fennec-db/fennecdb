#!/usr/bin/env bash
# The host's side of the Windows power-cut test (docs/design/windows.md,
# decision 9): a Windows Server 2025 evaluation guest under QEMU/KVM on a
# GitHub-hosted runner, reached over SSH and HTTP through QEMU's port
# forwards, running the release's fennec-server.exe under `--sync always`,
# and cut by `kill -9` of QEMU while client.py writes to it -- the guest's
# memory, Windows' cache and NTFS's unwritten log go with it; what the guest
# wrote to its disk (cache.direct=on: O_DIRECT on the host) stays. A cut
# marked `lost` also rebuilds the disk as of the last flush the guest asked
# for (blklogwrites, replay.py): a disk whose volatile write cache was lost,
# which is what `--sync always` and FlushFileBuffers must survive.
#
#   vm.sh install        install from $VM/win.iso, unattended, to the first
#                        command, then a clean restart
#   vm.sh fennec         the release's zip from this run's other job into the
#                        guest, the token, the server started, the collections
#   vm.sh cut N MODE NEXT  the load, a kill -9 at a random time in the
#                        window, the boot, the server on the same file, the
#                        check. MODE plain: the disk as QEMU left it; lost:
#                        that, then the disk as of its last flush, which the
#                        next cuts go on from. NEXT log: the boot after this
#                        cut logs its disk's writes, for a lost cut next.
#                        A cut whose boot logged them holds its plain disk
#                        to the log first (`held`), and checks its disk as
#                        of the last flush after a plain disk that failed.
#   vm.sh drill          the report a stuck guest leaves, made of the healthy
#                        one the cuts are done with, its NMI too (watch.py)
#   vm.sh state          what a guest a failed step left was doing, for the
#                        run's artifact
#   vm.sh summary        what every step found, for the run's summary page
#
# Exit 1 is a check's: a cut the server did not come through, or a step
# after the install that failed. Exit 3 is the rig's own: an install that
# never got the guest as far as fennec (`NOT A CUT` in the summary), a cut
# whose check passed and whose files did not come out of the guest, a `lost`
# cut whose write log replay.py refused to rebuild a disk from (a logged
# plain cut whose check failed first ends as that check and `held` say,
# `UNPLACED`), a plain disk that lacks a write its guest flushed or could not
# be held to its log (`held`), or a drill whose report the monitor left a
# part of unanswered --
# the rig's or the runner's failure, said so (`RIG`) and never to be read as
# lost writes.
set -euo pipefail
VM=${VM:?}
HERE=$(cd "$(dirname "$0")" && pwd)
# The host's files Linux's rig shares: the load and check, and the replay.
SHARED=$(cd "$HERE/../power-cut" && pwd)
PW='Fennec-PowerCut-2026!'
SEED=${SEED:-0}
WINDOW_LO=${WINDOW_LO:-2}
WINDOW_HI=${WINDOW_HI:-30}
# The checks whose files did not come out of the guest (`take_files`).
UNTAKEN=
SSHO=(-o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o ConnectTimeout=10
      -o LogLevel=ERROR -o PubkeyAuthentication=no
      -o PreferredAuthentications=password,keyboard-interactive)
gssh() { sshpass -p "$PW" ssh "${SSHO[@]}" -p 2222 Administrator@127.0.0.1 "$@"; }
gscp() { sshpass -p "$PW" scp "${SSHO[@]}" -P 2222 "$@"; }
now() { date +%s; }
T0=$(now)
CLIENT=(python3 "$SHARED/client.py" --token-file "$VM/token" --state "$VM/state")

# A line for the log and for the run's summary page.
say() { echo "$*"; echo "$*" >> "$VM/summary.txt"; }

# The serial lines not shown yet; the offset is kept in a file, the log
# appended by every boot.
serial_new() {
    local seen n
    seen=$(cat "$VM/serial.seen" 2>/dev/null || echo 0)
    n=$(wc -l < "$VM/serial.log" 2>/dev/null || echo 0)
    if [ "$n" -gt "$seen" ]; then
        sed -n "$((seen + 1)),${n}p" "$VM/serial.log" | tr -d '\r' | sed "s/^/serial +$(( $(now) - T0 ))s: /"
        echo "$n" > "$VM/serial.seen"
    fi
}

qemu_alive() { kill -0 "$(cat "$VM/qemu.pid" 2>/dev/null)" 2>/dev/null; }

# When the guest last booted, as Windows says; nothing while it is down.
boot_time() {
    timeout 30 sshpass -p "$PW" ssh "${SSHO[@]}" -p 2222 Administrator@127.0.0.1 \
        'powershell -NoProfile -Command "(Get-CimInstance Win32_OperatingSystem).LastBootUpTime.ToString(\"s\")"' 2>/dev/null |
        tr -d '\r' | grep -E '^[0-9]{4}-'
}

# Killed and gone: QEMU's own exit leaves nothing to wait for but the pid.
qemu_kill() {
    kill -9 "$(cat "$VM/qemu.pid")" 2>/dev/null || true
    for _ in $(seq 1 50); do qemu_alive || return 0; sleep 0.2; done
    echo "QEMU still there 10 s after kill -9"
    return 1
}

# $1 the disk (qcow2); $2 a file to log its writes to, or empty; the rest
# goes to QEMU. The disk is the same AHCI disk with a write cache the guest
# must flush (write-cache=on, as `cache=none` gave the install), logged or
# not: blklogwrites is a filter between it and the image, appending each
# write and each flush to $2 as it completes (block/blklogwrites.c). Its log
# needs no flush of its own -- kill -9 leaves the host's page cache whole.
start_vm() {
    local disk=$1 log=$2 qlog dflags
    shift 2
    rm -f "$VM/qemu.pid" "$VM/qmp.sock"
    # hunt-windows-torn: a logged boot's AHCI commands traced with their FUA
    # bits (fua.py) where TRACE is set; QEMU's log, then, is the trace file.
    qlog=$VM/qemu.log
    dflags=(-d guest_errors)
    if [ -n "${TRACE:-}" ] && [ -n "$log" ]; then
        qlog=${log%.bin}.trace
        dflags=(-msg timestamp=on -d "guest_errors,trace:process_ncq_command,trace:process_ncq_command_fua,trace:ncq_finish,trace:ide_bus_exec_cmd,trace:ahci_cmd_done")
    fi
    # QEMU's own stderr, which -daemonize sends to /dev/null unless a log is
    # asked for (-D, with any -d): what KVM says when it stops a guest, an
    # assertion before an exit. One file a boot, the boots before it kept.
    if [ -s "$VM/qemu.log" ]; then cat "$VM/qemu.log" >> "$VM/qemu-earlier.log"; fi
    : > "$VM/qemu.log"
    local drive=(-blockdev "driver=file,node-name=f0,filename=$disk,cache.direct=on")
    if [ -n "$log" ]; then
        : > "$log"
        drive+=(-blockdev "driver=qcow2,node-name=q0,file=f0"
                -blockdev "driver=file,node-name=l0,filename=$log,cache.no-flush=on"
                -blockdev "driver=blklogwrites,node-name=d0,file=q0,log=l0,log-sector-size=512")
    else
        drive+=(-blockdev "driver=qcow2,node-name=d0,file=f0")
    fi
    qemu-system-x86_64 -machine q35,accel=kvm \
        -cpu host,hv_relaxed,hv_spinlocks=0x1fff,hv_vapic,hv_time -smp 4 -m 6144 \
        "${drive[@]}" -device ide-hd,drive=d0,bus=ide.0,bootindex=0,write-cache=on \
        "$@" \
        -nic user,model=e1000e,hostfwd=tcp:127.0.0.1:2222-:22,hostfwd=tcp:127.0.0.1:8080-:8080 \
        -chardev file,id=com1,path="$VM/serial.log",append=on -serial chardev:com1 \
        -display none -vga std -rtc base=utc \
        -qmp unix:"$VM/qmp.sock",server=on,wait=off \
        -D "$qlog" "${dflags[@]}" \
        -pidfile "$VM/qemu.pid" -daemonize
    echo "qemu pid $(cat "$VM/qemu.pid"): $(basename "$disk")${log:+, its writes logged to $(basename "$log")}"
}

# Until a command runs over SSH, by watch.py: a look at the guest through
# QEMU's monitor every $2 seconds (its screen, its drives' counters, its
# CPUs, a `PULSE` line each), the serial log as it grows. $1 bounds the wait.
# A guest QEMU has stopped is given up at once; one where nothing has moved
# for $4 seconds -- screen, drives and serial log -- is stuck, not slow; a
# still screen over drives that work is waited for to the bound. With $5, a
# screen unchanged for that long gets one Enter (logged MANUAL: what a
# person at the console would have to do). A wait that ends without the
# guest leaves what it was doing in stall-$3.txt.
wait_ssh() {
    local limit=$1 every=$2 tag=$3 stuck=$4 press=${5:-}
    T0=$(now)
    python3 "$HERE/watch.py" wait --vm "$VM" --tag "$tag" --limit "$limit" --every "$every" --stuck "$stuck" \
        ${press:+--press "$press"} -- \
        sshpass -p "$PW" ssh "${SSHO[@]}" -p 2222 Administrator@127.0.0.1 "echo ok"
}

# Why the install failed, for the log and for `not_a_cut`.
why() { echo "$*"; echo "$*" > "$VM/install.why"; }

# The install's exit, whatever ended it: a guest that was never ready ran no
# fennec code, so its failure is the rig's or the runner's and is told apart
# from a cut's -- a line the summary keeps, an annotation on the run's page,
# and exit 3 where a failed check exits 1.
not_a_cut() {
    local code=$?
    [ "$code" -eq 0 ] && return
    say "NOT A CUT: the guest was not installed ($(cat "$VM/install.why" 2>/dev/null || echo "vm.sh install exited $code")). No fennec code ran and no cut was made: this failure is the rig's or the runner's, and says nothing of fennec-server."
    echo "::error title=The rig failed before any cut (no fennec code ran)::$(tail -n 1 "$VM/summary.txt")"
    exit 3
}

install() {
    trap not_a_cut EXIT
    mkdir -p "$VM/shots" "$VM/cfg" "$VM/state"
    # For `summary`: a run that stopped before this step made no install to
    # speak of.
    : > "$VM/install.begun"
    cp "$HERE/autounattend.xml" "$HERE/firstlogon.ps1" "$VM/cfg/"
    genisoimage -quiet -J -joliet-long -r -V CONFIG -o "$VM/config.iso" "$VM/cfg"
    qemu-img create -q -f qcow2 "$VM/disk.qcow2" 40G
    echo "$VM/disk.qcow2" > "$VM/cur"
    local t0 tr
    t0=$(now)
    start_vm "$VM/disk.qcow2" "" \
        -drive if=none,id=cd0,file="$VM/win.iso",media=cdrom,readonly=on \
        -device ide-cd,drive=cd0,bus=ide.1,bootindex=1 \
        -drive if=none,id=cd1,file="$VM/config.iso",media=cdrom,readonly=on \
        -device ide-cd,drive=cd1,bus=ide.2
    # Bounded at 1800 s, five times the slowest install seen (359 s, run
    # 47455370767; 325 s among the 27 runs to 2026-12-03) and inside the
    # step's forty minutes: a guest alive and never arriving is given up
    # here, with its state, not by the step's timeout with nothing said (the
    # 3600 s before could not be reached). Stuck after 900 s in which
    # nothing moved.
    wait_ssh 1800 60 install 900 || { why "the guest never ran a command: STALL install or QEMU exited, above"; return 1; }
    say "TIMING install_to_first_command=$(( $(now) - t0 ))s"
    gssh 'powershell -NoProfile -Command "(Get-CimInstance Win32_OperatingSystem).Caption + \" \" + (Get-CimInstance Win32_OperatingSystem).Version"' | tr -d '\r' | sed 's/^/GUEST /'
    # The first logon sets the boot up; wait for it, bounded.
    for _ in $(seq 1 60); do
        grep -q 'firstlogon done' "$VM/serial.log" && break
        serial_new
        sleep 5
    done
    serial_new
    grep -q 'firstlogon done' "$VM/serial.log" || { why "the first logon did not finish"; return 1; }
    # A clean restart before any cut: the spike found the boot policy the
    # first logon set gone after a cut 29 s after bcdedit; after a clean
    # restart it is on disk. Held to a new boot time: run 4's restart
    # answered SSH again 13 s after `shutdown /r`, where others took 137 s.
    local booted again=
    booted=$(boot_time)
    tr=$(now)
    gssh 'shutdown /r /t 0' >/dev/null 2>&1 || true
    for _ in $(seq 1 120); do
        again=$(boot_time || true)
        [ -n "$again" ] && [ "$again" != "$booted" ] && break
        sleep 5
    done
    wait_ssh 600 10 restart 240 || { why "the guest did not come back from its clean restart: STALL restart or QEMU exited, above"; return 1; }
    again=$(boot_time)
    if [ "$again" = "$booted" ]; then
        why "the guest did not restart: it booted at $booted still"
        return 1
    fi
    say "TIMING clean_restart_to_first_command=$(( $(now) - tr ))s"
    gssh 'bcdedit /enum {default}' | tr -d '\r' | grep -E 'bootstatuspolicy|recoveryenabled' | sed 's/^/BCD /' || true
    : > "$VM/installed"
}

# What the file held when a server could not open it, into a log the run
# uploads: its length, and its last 64 KiB and the 4 KiB around the byte the
# error names ("... at <n>") as hex (dump.ps1). Run 42533808035 kept no file
# and said "unknown record kind 0" alone. Never fails the step itself.
file_dump() {
    local tag=$1
    local out=$VM/server-$tag-file.log at name
    at=$(tr -d '\r' < "$VM/server-$tag.log" | grep -oE ' at [0-9]+' | tail -1 | grep -oE '[0-9]+' || true)
    {
        gscp "$HERE/dump.ps1" Administrator@127.0.0.1:dump.ps1 &&
            gssh "powershell -NoProfile -ExecutionPolicy Bypass -File dump.ps1 ${at:+-At $at}" | tr -d '\r'
        for name in tail at; do
            gscp "Administrator@127.0.0.1:$name.bin" "$VM/$name.bin" 2>/dev/null || continue
            echo "== $name.bin"
            od -A d -t x1z "$VM/$name.bin"
            rm -f "$VM/$name.bin"
        done
    } > "$out" 2>&1 || true
    echo "FILE what the server found: $out"
}

# The files a cut left beside the database, as they were before the server
# opened them -- before its open cuts a torn tail or removes a stopped
# compact's image -- out of the guest at every check, so the path a failure
# needs is one every run has walked: `keep` leaves them in the run's
# artifact if the check fails, and a check that passes removes them. Run
# 45255618401 lost acknowledged writes at its fourth cut and kept no file;
# which file the name named after the cut was the thing to read.
#
# The evidence is no condition of the verdict it is evidence for: files that
# do not come out -- the guest's `tar`, the copy, an archive without the
# database -- are a `RIG` line and the check goes on (`untaken` then fails
# the step as the rig's own, once the verdict is said). Each step is asked
# for its own failure: called with `||`, bash runs this without `set -e`.
take_files() {
    local tag=$1 out=$VM/evidence/files-$1.tar.gz list=$VM/evidence/files-$1.list t0 why=
    t0=$(now)
    mkdir -p "$VM/evidence"
    rm -f "$out"
    if ! gssh 'tar -C C:\d -czf files.tgz .'; then
        why="the guest's tar failed"
    elif ! gscp Administrator@127.0.0.1:files.tgz "$out"; then
        why="the copy out of the guest failed"
    # Listed into a file: a `grep -q` on the pipe would end tar by SIGPIPE.
    elif ! tar -tzf "$out" > "$list"; then
        why="the archive that came does not list"
    elif ! grep -q 't\.fennec$' "$list"; then
        why="the archive that came holds no t.fennec: $(tr '\n' ' ' < "$list")"
    fi
    gssh 'del files.tgz' || echo "files.tgz was not deleted in the guest"
    rm -f "$list"
    if [ -n "$why" ]; then
        # What came, if anything, stays for a reader, under a name that is
        # not the whole archive's: `keep` and a passing check go by that one.
        if [ -s "$out" ]; then
            mv "$out" "$out.partial"
            why="$why; what came is evidence/files-$tag.tar.gz.partial"
        fi
        rm -f "$out"
        UNTAKEN="$UNTAKEN $tag"
        say "RIG the files cut $tag left were not taken out of the guest ($why): its check goes on without them, and if it fails there is no file of this cut to read."
        return 1
    fi
    say "TIMING cut${tag/-/_}_files_out=$(( $(now) - t0 ))s $(( $(stat -c %s "$out") >> 10 ))KiB"
}

# What NTFS says of the files a cut left, before the server opens them
# (ntfs.ps1): each file's id and times, and the change journal's records
# naming the database's files -- which say whether the name names the image
# the last compact renamed in or the file before it, the reading run
# 45255618401 could not make. evidence/ntfs-<tag>.txt at every check, kept
# whatever its verdict (the cuts before a failed one are what it is read
# against), its files, the journal's state and its last records in the log.
# Evidence as take_files' is: a record that is not made is a `RIG` line,
# the check run all the same, and the step the rig's own failure after a
# check that passes (`untaken`).
take_ntfs() {
    local out=$VM/evidence/ntfs-$1.txt t0
    t0=$(now)
    mkdir -p "$VM/evidence"
    # Sent as the command line itself, its comments left out (UTF-16LE,
    # base64: 1.6 KB of cmd's 8 KB), nothing copied into the guest for it.
    if ! gssh "powershell -NoProfile -EncodedCommand $(grep -v '^#' "$HERE/ntfs.ps1" | iconv -f UTF-8 -t UTF-16LE | base64 | tr -d '\n')" |
            tr -d '\r' > "$out" || ! grep -q '^FILE t\.fennec ' "$out" || ! grep -q '^USN ' "$out"; then
        UNTAKEN="$UNTAKEN $1-ntfs"
        say "RIG what NTFS says of the files cut $1 left was not read whole (ntfs.ps1, $(wc -l < "$out" | tr -d ' ') lines in evidence/ntfs-$1.txt): its check goes on without it."
        return 1
    fi
    grep -E '^(FILE|JOURNAL (Usn Journal ID|Next Usn|Maximum Size))' "$out" | sed "s/^/NTFS cut $1: /" || true
    say "NTFS cut $1: $(grep -c '^USN ' "$out") journal records name t.fennec*, their last 12 below; t.fennec is $(sed -n 's/^FILE t\.fennec .*File ID is //p' "$out")"
    grep '^USN ' "$out" | tail -n 12 | sed "s/^/NTFS cut $1: /" || true
    say "TIMING cut${1/-/_}_ntfs=$(( $(now) - t0 ))s"
}

keep() {
    if [ -s "$VM/evidence/files-$1.tar.gz" ]; then
        say "KEPT the files cut $1 left, before the server opened them: evidence/files-$1.tar.gz, $(stat -c %s "$VM/evidence/files-$1.tar.gz") bytes"
    else
        say "KEPT nothing of the files cut $1 left: they did not come out of the guest (RIG, above)"
    fi
}

# A cut whose check passed and whose files did not come out: the verdict is
# said and stands, and the step fails as the rig's own -- the path a failed
# cut's evidence takes is broken, and a green run would not show it.
untaken() {
    [ -n "$UNTAKEN" ] || return 0
    say "RIG cut $1 passed its check, above, and the files it left, or what NTFS says of them, were not taken out of the guest (${UNTAKEN# }): the verdict stands. This failure is the rig's own, and says nothing of fennec-server."
    exit 3
}

# The server over a session of its own, its output the host's file: the
# session ends with QEMU. The token comes from the file the host copied in,
# never the command line (argv shows up in a process listing) nor the log.
serve() {
    local tag=$1 t0 code sp
    t0=$(now)
    setsid sshpass -p "$PW" ssh "${SSHO[@]}" -p 2222 Administrator@127.0.0.1 \
        'set /p FENNEC_HTTP_TOKEN=<C:\ci\token & C:\ci\fennec-server.exe --file C:\d\t.fennec --http 0.0.0.0:8080 --sync always' \
        > "$VM/server-$tag.log" 2>&1 < /dev/null &
    sp=$!
    for _ in $(seq 1 120); do
        if ! kill -0 "$sp" 2>/dev/null; then
            echo "SERVER $tag exited before it answered"
            tr -d '\r' < "$VM/server-$tag.log"
            file_dump "$tag"
            return 1
        fi
        code=$(curl -s -o /dev/null -w '%{http_code}' --max-time 5 http://127.0.0.1:8080/_health || true)
        if [ "$code" = 200 ]; then
            say "SERVER $tag answered /_health $(( $(now) - t0 ))s after its start"
            tr -d '\r' < "$VM/server-$tag.log" | sed "s/^/SERVER $tag: /"
            grep -q '^opened: ' "$VM/server-$tag.log" || { echo "no \`opened:\` line"; return 1; }
            return 0
        fi
        sleep 1
    done
    echo "SERVER $tag: no answer from /_health in 120 s"
    tr -d '\r' < "$VM/server-$tag.log"
    return 1
}

fennec() {
    local t0 ok= zip
    t0=$(now)
    for _ in $(seq 1 120); do
        if gh run download "$GITHUB_RUN_ID" -R "$GITHUB_REPOSITORY" -n fennec-windows-zip -D "$VM/zip" >/dev/null 2>&1; then
            ok=1
            break
        fi
        if [ "$(gh run view "$GITHUB_RUN_ID" -R "$GITHUB_REPOSITORY" --json jobs \
                -q '.jobs[] | select(.name | startswith("fennec-server.exe")) | .conclusion' 2>/dev/null)" = failure ]; then
            echo "the release zip's build failed"
            return 1
        fi
        sleep 15
    done
    [ -n "$ok" ] || { echo "no release zip after $(( $(now) - t0 ))s"; return 1; }
    say "TIMING zip_wait=$(( $(now) - t0 ))s"
    zip=$(ls "$VM"/zip/*.zip)
    say "ZIP $(basename "$zip") $(wc -c < "$zip") bytes"
    gscp "$zip" Administrator@127.0.0.1:fennec.zip
    gscp "$VM/token" Administrator@127.0.0.1:token
    gssh 'powershell -NoProfile -Command "Expand-Archive -Force fennec.zip C:\ci\zip; Copy-Item (Get-ChildItem C:\ci\zip -Recurse -Filter fennec-server.exe).FullName C:\ci\fennec-server.exe; Move-Item -Force token C:\ci\token; New-Item -ItemType Directory -Force C:\d | Out-Null"'
    say "FENNEC $(gssh 'C:\ci\fennec-server.exe --version' | tr -d '\r')"
    # What the guest's disk says of its cache: a volatile one, enabled, that
    # Windows flushes -- what the lost cuts take away.
    gssh 'powershell -NoProfile -Command "Get-PhysicalDisk | Get-StorageAdvancedProperty | Format-List"' | tr -d '\r' |
        grep -E 'Cache|Power' | sed 's/^ */DISK /' | while read -r l; do say "$l"; done || true
    serve 0
    "${CLIENT[@]}" setup
    # The rig's own files on disk before any cut: run 4 lost the token,
    # copied in a minute before its first cut and never flushed, and the
    # server rightly refused to listen without one.
    gssh 'powershell -NoProfile -Command "Write-VolumeCache -DriveLetter C"'
}

# The server that opened the file after the cut holds its lock: a second
# one over the file is refused, naming it. Bounded: one that is not refused
# would serve.
lock_held() {
    local out
    out=$(timeout 60 sshpass -p "$PW" ssh "${SSHO[@]}" -p 2222 Administrator@127.0.0.1 \
        'C:\ci\fennec-server.exe --file C:\d\t.fennec --http 127.0.0.1:0' 2>&1 | tr -d '\r' || true)
    if ! grep -q 'it is open already' <<< "$out"; then
        echo "LOCK $1: a second server over the file was not refused: $out"
        return 1
    fi
    say "LOCK $1: a second server over the file refused: $out"
}

# The disk as of the last flush cut N's log holds: an overlay on the image
# the logged boot began from, the log replayed into it through qemu-nbd;
# `rebuilt` set once it is. With $2, after a plain disk that failed its check.
lost_disk() {
    local n=$1 after=${2:-} base lost np t0 why
    rebuilt=
    base=$(cat "$VM/base-$n")
    lost=$VM/lost-$n.qcow2
    qemu-img create -q -f qcow2 -b "$base" -F qcow2 "$lost"
    rm -f "$VM/nbd.sock"
    qemu-nbd --socket="$VM/nbd.sock" --format=qcow2 --cache=writeback "$lost" &
    np=$!
    for _ in $(seq 1 100); do [ -S "$VM/nbd.sock" ] && break; sleep 0.1; done
    t0=$(now)
    # A log replay.py refuses rebuilds no disk -- in a file QEMU wrote
    # itself, as this log is, one with a flush beyond a place never written
    # (docs/design/durability.md#a-place-taken-and-not-yet-written). The
    # cut ends here as the rig's own, in the summary's words and with exit
    # 3, neither disk checked: never a pass and never the server's failure.
    # As it was, the pipe's status ended the step with a check's exit 1 and
    # no line in the summary. After a plain disk that failed its check, the
    # cut ends as that check and `held` say, as before any disk was rebuilt,
    # and keeps what places it: as it was, it ended here as the rig's, saying
    # neither disk was checked, and kept nothing of the log.
    if ! python3 "$SHARED/replay.py" "$VM/log-$n.bin" "$VM/nbd.sock" | tee "$VM/replay-$n.log"; then
        kill "$np" 2>/dev/null || true
        why=$(grep '^REPLAY could not' "$VM/replay-$n.log" | sed 's/^REPLAY //' | grep . || echo 'replay.py failed before it read the log')
        if [ -n "$after" ]; then
            say "UNPLACED cut $n: the disk as of the last flush was not rebuilt, and nothing holds its plain disk's failed check, above, to one: $why."
            return 0
        fi
        say "RIG cut $n: $why. Neither disk of this cut was checked. This failure is the rig's own, and says nothing of fennec-server."
        exit 3
    fi
    wait "$np"
    rebuilt=1
    say "$(grep '^REPLAY [0-9]' "$VM/replay-$n.log" | sed "s/^REPLAY/REPLAY cut $n:/")"
    say "TIMING cut${n}_replay=$(( $(now) - t0 ))s log=$(( $(stat -c %s "$VM/log-$n.bin") >> 20 ))MiB"
}

# What the image cut N left is, before anything boots it: `qemu-img check`
# and its map (`qemu-img map --output=json`), kept if a check of the cut
# fails. Run 47655139461's plain disk failed and nothing said what it was;
# booted, its overlay is no longer what the kill left.
imaged() {
    local n=$1 disk=$2 code=0 t0
    t0=$(now)
    mkdir -p "$VM/held"
    qemu-img check "$disk" > "$VM/held/qcow-$n.txt" 2>&1 || code=$?
    # 3 is leaked clusters, what a kill leaves of allocations it cut short.
    echo "qemu-img check exited $code" >> "$VM/held/qcow-$n.txt"
    qemu-img map --output=json "$disk" > "$VM/held/map-$n.json" 2> "$VM/held/map-$n.err" || true
    say "TIMING cut${n}_imaged=$(( $(now) - t0 ))s map=$(( $(stat -c %s "$VM/held/map-$n.json") >> 10 ))KiB"
}

# The plain disk of cut N as the kill left it, held to the log its boot kept
# (verify.py): the last write logged before the log's last flush, at each
# sector, is what the image holds, unless a write after the flush covers
# it. The disk every check of this cut reads is held so, before anything
# boots it: run 47655139461's plain disk lost writes its guest had flushed,
# and whether QEMU's image held them -- the rig's disk, then, and no
# server's -- nothing kept could say. Its exit is verify.py's: 0 held, 1 a
# flushed write missing, 2 not held for a log or a disk it could not read --
# and 1 only beside the line that says a write is missing: a verify.py that
# dies exits 1 too, and is a disk not held, never one found short.
held() {
    local n=$1 disk=$2 base np bp t0 code=0
    base=$(cat "$VM/base-$n")
    t0=$(now)
    rm -f "$VM/held.sock" "$VM/base.sock"
    qemu-nbd --read-only --socket="$VM/held.sock" --format=qcow2 "$disk" &
    np=$!
    qemu-nbd --read-only --socket="$VM/base.sock" --format=qcow2 "$base" &
    bp=$!
    for _ in $(seq 1 100); do [ -S "$VM/held.sock" ] && [ -S "$VM/base.sock" ] && break; sleep 0.1; done
    python3 "$SHARED/verify.py" held "$VM/log-$n.bin" "$VM/held.sock" --base "$VM/base.sock" \
        --map "$VM/held/map-$n.json" > "$VM/held/verify-$n.log" 2>&1 || code=$?
    # Each ends with its one client; one never reached is ended here.
    kill "$np" "$bp" 2>/dev/null || true
    wait "$np" "$bp" 2>/dev/null || true
    cat "$VM/held/verify-$n.log"
    say "$(grep -m 1 '^VERIFY' "$VM/held/verify-$n.log" | sed "s/^VERIFY/VERIFY cut $n:/" | grep . || echo "VERIFY cut $n: verify.py said nothing, exit $code")"
    grep '^DIFFER' "$VM/held/verify-$n.log" | head -n 8 | sed "s/^DIFFER/DIFFER cut $n:/" >> "$VM/summary.txt" || true
    grep '^UNFLUSHED' "$VM/held/verify-$n.log" | head -n 4 | sed "s/^UNFLUSHED/UNFLUSHED cut $n:/" >> "$VM/summary.txt" || true
    if [ "$code" = 1 ] && ! grep -q '^VERIFY MISSING' "$VM/held/verify-$n.log"; then code=2; fi
    say "TIMING cut${n}_verify=$(( $(now) - t0 ))s"
    return "$code"
}

# What places a failed cut's loss, kept before its log goes: the plain
# image's check and map, verify.py's whole output, the log's last entries,
# and where in the log the texts of the writes each failed check names gone
# lie -- before the last flush, after it, or nowhere. Each tells one layer
# from another: a write in the log the image lacks (QEMU's), in the image
# and gone from the volume (NTFS's), or never handed the disk before the
# flush that answered it (the guest's flush).
placed() {
    local n=$1 c t0
    t0=$(now)
    mkdir -p "$VM/evidence"
    cp "$VM/held/qcow-$n.txt" "$VM/evidence/" 2>/dev/null || true
    if [ -s "$VM/held/map-$n.json" ]; then gzip -c "$VM/held/map-$n.json" > "$VM/evidence/map-$n.json.gz"; fi
    [ -f "$VM/log-$n.bin" ] || { say "KEPT what places cut $n's loss: its plain image's check and map (no write log)"; return 0; }
    cp "$VM/held/verify-$n.log" "$VM/evidence/" 2>/dev/null || true
    python3 "$SHARED/verify.py" tail "$VM/log-$n.bin" "$VM/evidence/log-tail-$n.bin" | sed "s/^TAIL/TAIL cut $n:/" | tee -a "$VM/summary.txt" || true
    gzip -f -1 "$VM/evidence/log-tail-$n.bin" || true
    for c in "$VM"/check-"$n"-*.log; do
        grep -q '^BAD' "$c" 2>/dev/null || continue
        c=${c##*/check-}
        c=${c%.log}
        python3 "$SHARED/verify.py" bodies "$VM/log-$n.bin" "$VM/check-$c.log" "$VM/state/events-$n.jsonl" \
            > "$VM/evidence/bodies-$c.txt" 2>&1 || true
        cat "$VM/evidence/bodies-$c.txt"
        say "$(tail -n 1 "$VM/evidence/bodies-$c.txt" | sed "s/^/$c: /")"
    done
    say "KEPT what places cut $n's loss: evidence/verify-$n.log, log-tail-$n.bin.gz, qcow-$n.txt, map-$n.json.gz, bodies-$n-*.txt"
    say "TIMING cut${n}_placed=$(( $(now) - t0 ))s"
}

# Boot $3 (logging to $4 when given), the server on the same file, the
# check of cut $1 as $2, kept as what the next cut is held to with $5.
boot_check() {
    local n=$1 label=$2 disk=$3 log=$4 commit=${5:-} t0
    t0=$(now)
    start_vm "$disk" "$log"
    wait_ssh 600 10 "boot$n-$label" 240 60
    say "TIMING cut${n}_${label}_boot_to_first_command=$(( $(now) - t0 ))s"
    # What the cut left beside the file: its lock, and the image a compact
    # it stopped was writing (`.beside`, which the server's open below
    # removes). Windows keeps no sync log (docs/design/windows.md, decision
    # 3), so nothing else. Taken out of the guest before the server opens
    # them, and what NTFS says of them.
    gssh 'dir /b C:\d' | tr -d '\r' | grep -v '^$' > "$VM/files-$n-$label.txt"
    say "FILES cut $n $label: $(tr '\n' ' ' < "$VM/files-$n-$label.txt")"
    take_files "$n-$label" || true
    take_ntfs "$n-$label" || true
    if grep -v -x -E 't\.fennec|t\.fennec\.lock|t\.fennec\.beside' "$VM/files-$n-$label.txt"; then
        echo "a file the server does not keep is beside the database"
        keep "$n-$label"
        return 1
    fi
    if ! gssh 'powershell -NoProfile -Command "if ((Get-Item C:\ci\token).Length -gt 0 -and (Test-Path C:\ci\fennec-server.exe)) { exit 0 } else { exit 1 }"'; then
        echo "the rig's own files did not survive the cut: the token or fennec-server.exe in C:\\ci"
        return 1
    fi
    if ! serve "$n-$label"; then
        keep "$n-$label"
        return 1
    fi
    if ! lock_held "$n-$label"; then
        keep "$n-$label"
        return 1
    fi
    t0=$(now)
    # A failed check's verdict, findings and when the writes it found gone
    # were answered (`LOST`) reach the summary too: under `set -e` a
    # `check | tee` ended the step before they were copied.
    if ! "${CLIENT[@]}" check --cut "$n" --label "$label" --cut-time "$(tr '\n' ' ' < "$VM/cut-$n.time")" $commit \
            > "$VM/check-$n-$label.log" 2>&1; then
        cat "$VM/check-$n-$label.log"
        grep -E '^(VERDICT|BAD|RIG|LOST|LOAD|INFLIGHT)' "$VM/check-$n-$label.log" >> "$VM/summary.txt" || true
        keep "$n-$label"
        return 1
    fi
    cat "$VM/check-$n-$label.log"
    grep -E '^(VERDICT|DOCS|CHURN|SPILL|IDEM|LOAD|BATCH|INFLIGHT|PROBE)' "$VM/check-$n-$label.log" >> "$VM/summary.txt"
    rm -f "$VM/evidence/files-$n-$label.tar.gz"
    say "TIMING cut${n}_${label}_check=$(( $(now) - t0 ))s"
}

power_cut() {
    local n=$1 mode=$2 next=$3 lp delay cur base log
    cur=$(cat "$VM/cur")
    if [ "$mode" = lost ] && [ ! -f "$VM/log-$n.bin" ]; then
        echo "cut $n is to lose the disk's cache, and its boot logged no writes"
        return 1
    fi
    "${CLIENT[@]}" load --cut "$n" --seed "$SEED" > "$VM/load-$n.log" 2>&1 &
    lp=$!
    for _ in $(seq 1 120); do
        grep -q '"ev": "ack"' "$VM/state/events-$n.jsonl" 2>/dev/null && break
        sleep 0.5
    done
    if ! grep -q '"ev": "ack"' "$VM/state/events-$n.jsonl" 2>/dev/null; then
        echo "no write acknowledged in 60 s"
        cat "$VM/load-$n.log"
        kill "$lp" 2>/dev/null || true
        return 1
    fi
    delay=$(python3 -c 'import random, sys; print(f"{random.Random(sys.argv[1]).uniform(float(sys.argv[2]), float(sys.argv[3])):.3f}")' \
        "$SEED-$n" "$WINDOW_LO" "$WINDOW_HI")
    say "CUT $n ($mode) ${delay}s into the writes (seed $SEED, a window of ${WINDOW_LO} to ${WINDOW_HI}s)"
    sleep "$delay"
    # hunt: aimed, the kill AIM ms after the next compact the load is answered
    # (run 47655139461's cut came 44 ms after one, its loss the writes
    # answered after that compact's swap).
    if [ -n "${AIM_HI:-}" ]; then
        aim=$(python3 -c 'import random, sys; print(int(random.Random(sys.argv[1] + "-aim").uniform(float(sys.argv[2]), float(sys.argv[3]))))' \
            "$SEED-$n" "${AIM_LO:-0}" "$AIM_HI")
        python3 "$HERE/aimed.py" "$VM/state/events-$n.jsonl" "$aim" 10 > "$VM/aim-$n.txt" || true
    fi
    # hunt-windows-torn: aimed at NTFS's log -- the kill once a write of
    # many pages there is done and a write after it, no flush between, as
    # QEMU's trace of this boot shows them (aimlog.py; TRACE with AIM_LOG).
    rm -f "$VM/cut-$n.time"
    if [ -n "${AIM_LOG:-}" ] && [ -f "$VM/log-$n.trace" ]; then
        python3 "$SHARED/aimlog.py" "$VM/log-$n.trace" "$VM/qemu.pid" "$VM/cut-$n.time" "${AIM_LOG_LIMIT:-20}" \
            > "$VM/aim-$n.txt" 2>&1 || true
    fi
    if [ "$(wc -l < "$VM/cut-$n.time" 2>/dev/null || echo 0)" -lt 2 ]; then
        date +%s.%N > "$VM/cut-$n.time"
        kill -9 "$(cat "$VM/qemu.pid")"
        date +%s.%N >> "$VM/cut-$n.time"
    fi
    qemu_kill
    if [ -s "$VM/aim-$n.txt" ]; then say "AIM cut $n: $(cat "$VM/aim-$n.txt")"; fi
    # The load's threads each stop at their first error, which the cut is.
    for _ in $(seq 1 120); do kill -0 "$lp" 2>/dev/null || break; sleep 0.5; done
    kill -9 "$lp" 2>/dev/null || true
    wait "$lp" 2>/dev/null || true
    imaged "$n" "$cur"
    # lost: empty while that disk is unchecked, then 0 or 1 as its check went.
    local logged= verify=0 plain=0 lost=
    modeled=
    if [ -f "$VM/log-$n.bin" ]; then
        logged=1
        held "$n" "$cur" || verify=$?
        torn "$n" "$cur"
        fua "$n"
    fi
    if [ "$mode" = lost ]; then
        lost_disk "$n"
        # Its verdict said, the disk as of the last flush is checked all the
        # same: the two together place a loss (`placed`). As it was, a plain
        # disk that failed ended the step, and run 47655139461's lost disk
        # went unchecked.
        boot_check "$n" plain "$cur" "" || plain=1
        qemu_kill
        cur=$VM/lost-$n.qcow2
    fi
    log=
    if [ "$next" = log ]; then
        base=$cur
        echo "$base" > "$VM/base-$((n + 1))"
        cur=$VM/run-$((n + 1)).qcow2
        qemu-img create -q -f qcow2 -b "$base" -F qcow2 "$cur"
        log=$VM/log-$((n + 1)).bin
    fi
    echo "$cur" > "$VM/cur"
    if [ "$mode" = lost ]; then
        lost=0
        boot_check "$n" lost "$cur" "$log" --commit || lost=1
    else
        boot_check "$n" plain "$cur" "$log" --commit || plain=1
        if [ "$plain" = 1 ] && [ -n "$logged" ]; then
            # A plain cut whose boot logged its writes and whose disk failed:
            # its disk as of the last flush too. No cut follows a failed one.
            qemu_kill
            lost_disk "$n" after-plain
            if [ -n "$rebuilt" ]; then
                lost=0
                boot_check "$n" lost "$VM/lost-$n.qcow2" "" || lost=1
            fi
        fi
    fi
    if [ "$plain" = 1 ] || [ "$lost" = 1 ] || [ "$verify" != 0 ]; then
        placed "$n"
    fi
    # hunt-windows-torn (a): the plain disk as the log and the map make it,
    # booted wherever the plain disk failed: it must fail the same way.
    if [ "$plain" = 1 ] && [ -n "${modeled:-}" ]; then
        qemu_kill || true
        torn_boot "$n" model "$VM/torn-$n-model.qcow2"
    fi
    rm -f "$VM"/torn-"$n"-*.qcow2
    # Gigabytes, and of no use once held, replayed and placed.
    rm -f "$VM/log-$n.bin"
    if [ "$verify" = 1 ]; then
        case $lost in 1) lost="failed its check, above" ;; 0) lost="passed its check" ;; *) lost="was not checked" ;; esac
        say "RIG cut $n: the disk QEMU left lacks writes its guest flushed (VERIFY, above), so the plain disk's verdict says nothing of fennec-server; the disk as of the last flush, rebuilt from the log, $lost."
        # The disk rebuilt from the log is sound where QEMU's image is not.
        [ "$lost" = "failed its check, above" ] && exit 1
        exit 3
    fi
    [ "$plain" = 0 ] && [ "$lost" != 1 ] || exit 1
    if [ "$verify" != 0 ]; then
        say "RIG cut $n passed its checks, above, and its plain disk was not held to its write log (VERIFY, above): the verdicts stand. This failure is the rig's own, and says nothing of fennec-server."
    fi
    untaken "$n"
    [ "$verify" = 0 ] || exit 3
}

# hunt-windows-torn (never a pull request): at every logged cut, before
# anything boots its plain disk (`torn` names the disk the kill left):
# (a) the plain disk as the log and the map make it -- the disk as of the
# last flush with each write logged after it only where the overlay's map
# holds it (depth 0) -- compared with the image over every sector the log
# wrote after the flush; (b) the disk as of the flush with every write
# logged after it but a part of one write of NTFS's log (`RCRD` pages) with
# a later write after it -- its sectors past its first cluster boundary
# (the shape qcow2 made at runs 47693121692 and 47695812371), all of it, its
# first part -- and every write (the control), each booted and checked as
# the cut's own disks are, NTFS's record taken. At most TORN_DISKS disks a
# cut, none begun past TORN_SECONDS.
torn() {
    modeled=
    local n=$1 plain=$2 base flush np bp mp t0 spec e b first=1 specs=() disks=0
    t0=$(now)
    mkdir -p "$VM/torn"
    base=$(cat "$VM/base-$n")
    flush=$VM/torn-$n-flush.qcow2
    qemu-img create -q -f qcow2 -b "$base" -F qcow2 "$flush"
    rm -f "$VM/torn.sock"
    qemu-nbd --socket="$VM/torn.sock" --format=qcow2 --cache=writeback "$flush" &
    np=$!
    for _ in $(seq 1 100); do [ -S "$VM/torn.sock" ] && break; sleep 0.1; done
    if ! python3 "$SHARED/replay.py" "$VM/log-$n.bin" "$VM/torn.sock" > "$VM/torn/replay-$n.log" 2>&1; then
        kill "$np" 2>/dev/null || true
        wait "$np" 2>/dev/null || true
        say "TORN cut $n: no disk as of the flush was built ($(grep -m 1 '^REPLAY' "$VM/torn/replay-$n.log" || echo 'replay.py failed')), no torn disk"
        rm -f "$flush"
        return 0
    fi
    wait "$np" 2>/dev/null || true
    # (a) the model, and the image it should be over the writes after the flush.
    torn_build "$n" model
    modeled=1
    rm -f "$VM/model.sock" "$VM/plainr.sock" "$VM/baser.sock"
    qemu-nbd --read-only --socket="$VM/model.sock" --format=qcow2 "$VM/torn-$n-model.qcow2" &
    mp=$!
    qemu-nbd --read-only --socket="$VM/plainr.sock" --format=qcow2 "$plain" &
    np=$!
    qemu-nbd --read-only --socket="$VM/baser.sock" --format=qcow2 "$base" &
    bp=$!
    for _ in $(seq 1 100); do [ -S "$VM/model.sock" ] && [ -S "$VM/plainr.sock" ] && [ -S "$VM/baser.sock" ] && break; sleep 0.1; done
    python3 "$SHARED/torn.py" compare "$VM/log-$n.bin" "$VM/model.sock" "$VM/plainr.sock" \
        --map "$VM/held/map-$n.json" --base "$VM/baser.sock" > "$VM/torn/compare-$n.log" 2>&1 || true
    kill "$mp" "$np" "$bp" 2>/dev/null || true
    wait "$mp" "$np" "$bp" 2>/dev/null || true
    grep -m 1 '^COMPARE' "$VM/torn/compare-$n.log" | sed "s/^COMPARE/COMPARE cut $n:/" >> "$VM/summary.txt" || true
    grep '^COMPARE disk' "$VM/torn/compare-$n.log" | head -n 8 | sed "s/^COMPARE/COMPARE cut $n:/" >> "$VM/summary.txt" || true
    head -n 12 "$VM/torn/compare-$n.log"
    # (b) the torn disks.
    python3 "$SHARED/torn.py" pick "$VM/log-$n.bin" --map "$VM/held/map-$n.json" > "$VM/torn/pick-$n.log" 2>&1 || true
    grep -E '^TORN [0-9]' "$VM/torn/pick-$n.log" | sed "s/^TORN/TORN cut $n:/" >> "$VM/summary.txt" || true
    grep -E '^TORN write' "$VM/torn/pick-$n.log" | grep -E 'RCRD|RSTR' | head -n 12 | sed "s/^TORN/TORN cut $n:/" >> "$VM/summary.txt" || true
    grep -E '^(TORN [0-9]|PICK)' "$VM/torn/pick-$n.log" || true
    specs=(complete)
    while read -r _ e _ _ b; do
        if [ "$b" != 0 ]; then
            # cut and upto: the same tear and the write whole, with none of
            # the writes after it -- what a disk that keeps the order of its
            # writes leaves (the review of #778: every disk built before
            # kept the later write).
            [ -z "$first" ] || specs+=("cut:$e" "upto:$e")
            specs+=("tail:$e" "whole:$e")
            [ -z "$first" ] || specs+=("head:$e")
        else
            specs+=("whole:$e")
        fi
        first=
    done < <(grep '^PICK' "$VM/torn/pick-$n.log" || true)
    for spec in "${specs[@]}"; do
        if [ "$disks" -ge "${TORN_DISKS:-6}" ] || [ $(( $(now) - t0 )) -ge "${TORN_SECONDS:-600}" ]; then
            say "TORN cut $n: $spec not built, the cut's bound reached ($disks disks, $(( $(now) - t0 ))s)"
            continue
        fi
        disks=$((disks + 1))
        torn_build "$n" "$spec"
        torn_boot "$n" "${spec/:/-}" "$VM/torn-$n-${spec/:/-}.qcow2"
        rm -f "$VM/torn-$n-${spec/:/-}.qcow2"
    done
    say "TIMING cut${n}_torn=$(( $(now) - t0 ))s disks=$disks"
}

# An overlay on cut N's disk as of the flush with SPEC's writes (torn.py).
torn_build() {
    local n=$1 spec=$2 disk np
    disk=$VM/torn-$n-${spec/:/-}.qcow2
    qemu-img create -q -f qcow2 -b "$VM/torn-$n-flush.qcow2" -F qcow2 "$disk"
    rm -f "$VM/torn.sock"
    qemu-nbd --socket="$VM/torn.sock" --format=qcow2 --cache=writeback "$disk" &
    np=$!
    for _ in $(seq 1 100); do [ -S "$VM/torn.sock" ] && break; sleep 0.1; done
    python3 "$SHARED/torn.py" build "$VM/log-$n.bin" "$VM/torn.sock" "$spec" --map "$VM/held/map-$n.json" \
        2>&1 | sed "s/^BUILT/BUILT cut $n:/" | tee -a "$VM/summary.txt" || true
    kill "$np" 2>/dev/null || true
    wait "$np" 2>/dev/null || true
}

# Boot a torn disk, check it as the cut's own, and say what NTFS made of it.
torn_boot() {
    local n=$1 label=torn-$2 disk=$3 ntfs
    boot_check "$n" "$label" "$disk" "" || true
    qemu_kill || true
    ntfs=$VM/evidence/ntfs-$n-$label.txt
    say "TORN cut $n $2: $(grep -m 1 '^VERDICT' "$VM/check-$n-$label.log" 2>/dev/null || echo 'no verdict (the guest or the server did not come up)')$(grep -m 1 '^LOST' "$VM/check-$n-$label.log" 2>/dev/null | sed 's/^/; /'); $(grep -E '^FILE t\.fennec(\.beside)? ' "$ntfs" 2>/dev/null | sed -E 's/, created [^,]*//; s/, written [^,]*//' | tr '\n' ' '); $(grep -c '^USN ' "$ntfs" 2>/dev/null || echo 0) journal records name t.fennec*"
    # The files, gigabytes over a run: what NTFS says of them is kept.
    rm -f "$VM/evidence/files-$n-$label.tar.gz"
}

# What the guest asked of its disk at cut N, where its boot was traced.
fua() {
    local n=$1 t0
    [ -s "$VM/log-$n.trace" ] || return 0
    t0=$(now)
    python3 "$SHARED/fua.py" "$VM/log-$n.trace" "$VM/log-$n.bin" --excerpt "$VM/torn/trace-$n-tail.txt" \
        > "$VM/torn/fua-$n.log" 2>&1 || true
    grep -E '^FUA (the|after)' "$VM/torn/fua-$n.log" | sed "s/^FUA/FUA cut $n:/" >> "$VM/summary.txt" || true
    grep -E '^FUA write' "$VM/torn/fua-$n.log" | grep -E 'RCRD|RSTR|FUA,' | head -n 16 | sed "s/^FUA/FUA cut $n:/" >> "$VM/summary.txt" || true
    head -n 40 "$VM/torn/fua-$n.log"
    gzip -f -1 "$VM/torn/trace-$n-tail.txt" || true
    gzip -c -1 "$VM/log-$n.trace" > "$VM/torn/trace-$n.txt.gz" || true
    rm -f "$VM/log-$n.trace"
    say "TIMING cut${n}_fua=$(( $(now) - t0 ))s"
}

# What Windows believes of its disk (disk.ps1), once a run.
diskinfo() {
    mkdir -p "$VM/torn"
    { gscp "$HERE/disk.ps1" Administrator@127.0.0.1:disk.ps1 &&
        gssh 'powershell -NoProfile -ExecutionPolicy Bypass -File disk.ps1' | tr -d '\r'; } > "$VM/torn/disk.txt" 2>&1 || true
    grep -E '^(OS|CONTROLLER|ADVANCED|WRITECACHE|CACHESETTING|CACHEINFO|IDENTIFY|REGISTRY|PARTITION|LOGFILE)' "$VM/torn/disk.txt" | sed 's/^/DISK /' | tee -a "$VM/summary.txt" || true
    grep -E 'failed:' "$VM/torn/disk.txt" | sed 's/^/DISK /' | tee -a "$VM/summary.txt" || true
}

# hunt (never a pull request): the boot cut 1's load runs on, its writes
# logged as every cut's are here, so that cut 1's plain disk is held to its
# log too. A clean power-off, then the same disk under an overlay.
relog() {
    local t0
    t0=$(now)
    gssh 'shutdown /s /t 0' >/dev/null 2>&1 || true
    for _ in $(seq 1 180); do qemu_alive || break; sleep 1; done
    if qemu_alive; then echo "the guest did not power off in 180 s"; return 1; fi
    cat "$VM/cur" > "$VM/base-1"
    qemu-img create -q -f qcow2 -b "$(cat "$VM/base-1")" -F qcow2 "$VM/run-1.qcow2"
    echo "$VM/run-1.qcow2" > "$VM/cur"
    start_vm "$VM/run-1.qcow2" "$VM/log-1.bin"
    wait_ssh 600 10 relog 240 60
    serve 0b
    diskinfo
    say "TIMING relog=$(( $(now) - t0 ))s"
}

# The report a guest that did not arrive is read from, made of this one once
# its cuts are done: every run walks the path a stall needs -- the monitor's
# commands, the host's, the NMI -- and leaves a healthy guest's state in its
# log to read a stuck one's against. A healthy Windows answers the NMI with a
# bug check's screen, which is what makes a stuck guest's unchanged screen
# mean its CPUs ran nothing; a run where one was sent and the screen stood
# says so, and is no failure. The guest does not come back from it. A report
# the monitor left a part of unanswered, or whose NMI was not sent or not
# looked at after (`--whole`: watch.py's exit 1 and its `MISSING` line), is
# the rig's own failure -- the path is broken, and the run says that and
# nothing of an NMI that was never sent.
drill() {
    local code=0 what
    python3 "$HERE/watch.py" state --vm "$VM" --tag drill --nmi --whole \
        --note "a healthy guest after its last cut: the report a stuck one leaves, walked on it" > "$VM/drill.out" 2>&1 || code=$?
    cat "$VM/drill.out"
    if [ "$code" -ne 0 ]; then
        what=$(sed -n 's/^MISSING drill: //p' "$VM/drill.out" | tail -n 1)
        say "RIG the drill of the stall report failed: ${what:-watch.py exited $code, above}. A stall on this runner would be left without that part. The cuts above stand: this failure is the rig's own, and says nothing of fennec-server."
        exit 3
    fi
    say "DRILL $(tail -n 1 "$VM/drill.out")"
    if tail -n 1 "$VM/drill.out" | grep -q 'After an NMI the screen did not change'; then
        say "DRILL a healthy guest did not answer the NMI with a screen of its own: on this runner a stuck guest's unchanged screen after one says nothing."
    fi
}

# What a guest some step gave up on was doing, where watch.py's own wait did
# not already say: a step the runner's timeout ended, a load that found no
# server. Nothing to say of a guest that is gone or already told.
state() {
    qemu_alive || { echo "no QEMU to ask"; return 0; }
    if ls "$VM"/stall-*.txt >/dev/null 2>&1; then echo "told already: $(ls "$VM"/stall-*.txt | tr '\n' ' ')"; return 0; fi
    python3 "$HERE/watch.py" state --vm "$VM" --tag end
}

# The page says first whether this run says anything of fennec-server: a
# guest that was not installed made no cut. An install that failed says so
# itself (`not_a_cut`); a step the runner stopped leaves no line of its own,
# and a run that failed before the install began -- QEMU and the tools, the
# ISO's download, its hash -- stalled nowhere, and is not sent to look for a
# stall. The page is headed by it, the `STALL`, `QEMU exited` and `NOT A
# CUT` lines beneath in the order they were said.
summary() {
    touch "$VM/summary.txt"
    if [ ! -f "$VM/installed" ] && ! grep -q '^NOT A CUT' "$VM/summary.txt"; then
        if [ -f "$VM/install.begun" ]; then
            say "NOT A CUT: the guest's install did not finish (its step was stopped or timed out). No fennec code ran and no cut was made: this failure is the rig's or the runner's, and says nothing of fennec-server."
        else
            say "NOT A CUT: the run failed before the guest's install began (a step before it: QEMU and the tools, the ISO's download or its hash). No guest was started, no fennec code ran and no cut was made: this failure is the rig's or the runner's, and says nothing of fennec-server."
        fi
    fi
    cat "$VM/summary.txt"
    if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
        {
            if [ ! -f "$VM/installed" ]; then
                echo "### The rig failed before any cut: this run says nothing of fennec-server"
                echo
                grep -E '^(NOT A CUT|STALL|QEMU exited)' "$VM/summary.txt" || true
                echo
            fi
            echo '```'; cat "$VM/summary.txt"; echo '```'
        } >> "$GITHUB_STEP_SUMMARY"
    fi
}

case ${1:-} in
    install | fennec | relog | drill | state | summary) "$1" ;;
    cut) shift; power_cut "$@" ;;
    *) echo "usage: vm.sh install | fennec | cut N plain|lost plain|log | drill | state | summary" >&2; exit 2 ;;
esac
