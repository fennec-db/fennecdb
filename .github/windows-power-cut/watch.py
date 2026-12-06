#!/usr/bin/env python3
"""The Windows rig's watch over its guest while it installs or boots (vm.sh's
`wait_ssh`), and what it keeps of a guest that never arrives.

    watch.py wait --vm DIR --tag T --limit S --every S --stuck S [--press S] -- PROBE...
    watch.py state --vm DIR --tag T [--note TEXT] [--nmi] [--whole]

`wait` runs PROBE (a command over SSH) every five seconds until it prints
`ok`, and every `--every` seconds looks at the guest through QEMU's monitor
(`DIR/qmp.sock`): its screen, into `DIR/shots/`; whether QEMU still runs it;
the reads, writes and flushes its drives have completed; the CPU time its
vCPUs have used. Each look is a `PULSE` line, in the log and `DIR/pulse.log`.

A guest is waited for while something moves. Runs 47427477592 and
47445368342 stopped at Windows Setup's screen, unchanged for fifteen
minutes, and the watch as it was -- the screen alone -- could say neither
whether the guest was running nor what it was doing, and kept nothing but
the screens. Now:

- QEMU says the guest is not running (paused on an error of KVM's or the
  disk's, shut down): it will not move again, and the wait ends there.
- Neither the screen, nor the drives' counters, nor the serial log has moved
  for `--stuck` seconds: the guest is stuck. A screen that stands still over
  drives that still read and write is a slow guest or one at a prompt, and
  is waited for to `--limit`.
- With `--press`, a screen unchanged for that long gets one Enter, logged
  `MANUAL`: what a person at the console would have to do.

Whichever ends the wait without the guest, `DIR/stall-T.txt` holds what the
next reader needs and the run's artifact did not have: the monitor's state
(status, every CPU's registers twice, ten seconds apart, the interrupt
controllers, the drives' counters), the host's (kernel, QEMU's packages, its
threads' CPU time and kernel stacks, KVM's counters, memory, `dmesg`) and
QEMU's own stderr (`DIR/qemu.log`). What needs every vCPU's state -- the
registers, the local APICs, the code at each CPU -- is asked for after what
does not: a command QEMU leaves unanswered ends that conversation, and a
guest whose vCPU never hands its state over must not cost the report its
drives' counters and its threads. A stuck guest then gets an NMI, which a
kernel that still runs code answers with a screen of its own: the last line
says whether it did, or that one was sent and the guest could not be looked
at after. The report is printed too, since a run's log outlives its
artifact.

`state` writes that report (`DIR/state-T.txt`) of a guest no wait gave up
on: one some other step of the rig failed over, and, with `--nmi`, the
healthy guest every run ends with (vm.sh's `drill`) -- the path a stall
needs walked by every run, a healthy guest's state there to read a stuck
one's against, and the NMI's answer seen where one is known to be due. With
`--whole` a report the monitor left a part of unanswered, or whose NMI was
not sent or not looked at after, is a `MISSING` line and exit 1: the drill
is a check of the path, and a path that is broken must not pass for one a
reader was only shown. The standard library alone; test_watch.py holds it,
run by ci.yml's fmt job.
"""

import argparse
import hashlib
import json
import os
import socket
import subprocess
import sys
import time

# A look's parts, each a sign of life when it changes.
SIGNS = (("screen", "the screen"), ("disk", "the drives' counters"), ("serial", "the serial log"))
# Seconds between the report's two samples: long enough for a vCPU that
# runs to show CPU time and for a drive that works to complete an I/O.
APART = 10
# Seconds an NMI is given to reach the screen.
NMI_WAIT = 15


class MonitorError(Exception):
    pass


class Monitor:
    """One conversation with QEMU's monitor, opened for a look and closed
    after it: the socket serves one client at a time."""

    def __init__(self, path, timeout=15.0):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(timeout)
        self.buf = b""
        self.lost = None
        try:
            self.sock.connect(path)
            self._read()  # QEMU's greeting
            self.ask("qmp_capabilities")
        except BaseException:
            self.sock.close()
            raise

    def _read(self):
        while b"\n" not in self.buf:
            more = self.sock.recv(1 << 16)
            if not more:
                raise MonitorError("the monitor closed the connection")
            self.buf += more
        line, self.buf = self.buf.split(b"\n", 1)
        return json.loads(line)

    def ask(self, execute, **arguments):
        if self.lost:
            raise MonitorError(f"{execute}: not asked, `{self.lost}` went unanswered before it")
        message = {"execute": execute}
        if arguments:
            message["arguments"] = arguments
        try:
            self.sock.sendall(json.dumps(message).encode() + b"\n")
            while True:
                answer = self._read()
                if "return" in answer:
                    return answer["return"]
                if "error" in answer:
                    error = answer["error"]
                    raise MonitorError(f"{execute}: {error.get('desc', error) if isinstance(error, dict) else error}")
                # Anything else is an event (a RESET, a STOP), not the answer.
        except (OSError, ValueError):
            # An answer that did not come in time may come yet, and would be
            # read as the next command's -- a screen's empty answer taken for
            # the drives' counters is a count of nothing, which reads as a
            # movement. The conversation ends here; the next look opens one.
            self.lost = execute
            raise

    def human(self, line, cpu=None):
        arguments = {"command-line": line}
        if cpu is not None:
            arguments["cpu-index"] = cpu
        return self.ask("human-monitor-command", **arguments)

    def close(self):
        self.sock.close()


FAILS = (OSError, ValueError, KeyError, TypeError, MonitorError)


def md5(path):
    with open(path, "rb") as f:
        return hashlib.md5(f.read()).hexdigest()


def drives(stats):
    """`query-blockstats` as a line a drive: what each has completed."""
    out = {}
    for n, entry in enumerate(stats):
        s = entry.get("stats", {})
        name = entry.get("device") or entry.get("node-name") or entry.get("qdev") or f"drive{n}"
        out[name] = {
            "rd": s.get("rd_operations", 0), "wr": s.get("wr_operations", 0),
            "flush": s.get("flush_operations", 0),
            "rd_bytes": s.get("rd_bytes", 0), "wr_bytes": s.get("wr_bytes", 0),
            "failed": s.get("failed_rd_operations", 0) + s.get("failed_wr_operations", 0)
            + s.get("failed_flush_operations", 0),
            "idle_ms": s["idle_time_ns"] // 1_000_000 if "idle_time_ns" in s else None,
        }
    return out


def completed(by_drive):
    """The I/Os every drive has completed: the sign that the guest's disks work."""
    return sum(d["rd"] + d["wr"] + d["flush"] for d in by_drive.values())


def thread_seconds(proc, pid, tid):
    """The CPU time a thread has used, from /proc: utime and stime, the
    14th and 15th fields, counted after the name, which may hold spaces."""
    with open(os.path.join(proc, str(pid), "task", str(tid), "stat")) as f:
        fields = f.read().rsplit(")", 1)[1].split()
    return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")


def qemu_pid(vm):
    try:
        with open(os.path.join(vm, "qemu.pid")) as f:
            return int(f.read().split()[0])
    except (OSError, ValueError, IndexError):
        return None


def pid_alive(pid):
    if pid is None:
        return False
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def look(vm, shot, proc="/proc"):
    """One look at the guest through QEMU's monitor. Each part is asked for
    on its own: a monitor that answers one and not the next still says what
    it said; one that does not answer says so in `error`, and its parts stay
    None, which moves no sign."""
    seen = {"status": None, "screen": None, "disk": None, "drives": {}, "cpu": None, "cpus": 0, "error": None}
    try:
        monitor = Monitor(os.path.join(vm, "qmp.sock"))
    except FAILS as e:
        seen["error"] = f"the monitor did not answer ({type(e).__name__}: {e})"
        return seen
    try:
        def part(what, ask):
            try:
                ask()
            except FAILS as e:
                if seen["error"] is None:
                    seen["error"] = f"{what}: {type(e).__name__}: {e}"

        def status():
            seen["status"] = monitor.ask("query-status")["status"]

        def screen():
            # Answered once the file is written, so it is whole when hashed.
            monitor.ask("screendump", filename=shot, format="png")
            seen["screen"] = md5(shot)

        def disk():
            seen["drives"] = drives(monitor.ask("query-blockstats"))
            seen["disk"] = completed(seen["drives"])

        def cpu():
            pid = qemu_pid(vm)
            threads = [c["thread-id"] for c in monitor.ask("query-cpus-fast")]
            seen["cpus"] = len(threads)
            seen["cpu"] = sum(thread_seconds(proc, pid, t) for t in threads)

        part("query-status", status)
        part("screendump", screen)
        part("query-blockstats", disk)
        part("query-cpus-fast", cpu)
    finally:
        monitor.close()
    return seen


class Still:
    """What has moved, and since when nothing has. A sign first seen counts
    as moved then; one that could not be read (None) moves nothing."""

    def __init__(self, start=0):
        self.start = start
        self.value = {}
        self.at = {}

    def see(self, now, signs):
        moved = []
        for name, value in signs.items():
            if value is None:
                continue
            if self.value.get(name) != value:
                self.value[name] = value
                self.at[name] = now
                moved.append(name)
        return moved

    def since(self, name):
        return self.at.get(name, self.start)

    def last(self):
        return max(self.at.values(), default=self.start)

    def told(self):
        return ", ".join(f"{words} at +{self.since(name)}s" for name, words in SIGNS)


class Watch:
    """The wait, with what it reads the world through as arguments: the
    probe, the clock, the sleep and QEMU's pid's liveness are a test's to
    stand in for."""

    def __init__(self, vm, tag, probe, clock=time.time, sleep=time.sleep, alive=None, proc="/proc", out=None):
        self.vm, self.tag, self.probe = vm, tag, probe
        self.clock, self.sleep, self.proc = clock, sleep, proc
        self.alive = alive or (lambda: pid_alive(qemu_pid(vm)))
        self.out = out or (lambda line: print(line, flush=True))

    def say(self, line):
        """A line for the log and the run's summary page, as vm.sh's `say`."""
        self.out(line)
        with open(os.path.join(self.vm, "summary.txt"), "a") as f:
            f.write(line + "\n")

    def serial_new(self, el):
        """The serial lines not shown yet, by the count vm.sh's own
        `serial_new` keeps: the log is appended by every boot."""
        seen_path = os.path.join(self.vm, "serial.seen")
        try:
            with open(os.path.join(self.vm, "serial.log"), "rb") as f:
                data = f.read()
        except OSError:
            return 0
        try:
            with open(seen_path) as f:
                seen = int(f.read().strip() or 0)
        except (OSError, ValueError):
            seen = 0
        lines = data.split(b"\n")[:-1]
        for line in lines[seen:]:
            self.out(f"serial +{el}s: {line.decode('utf-8', 'replace').replace(chr(13), '')}")
        if len(lines) > seen:
            with open(seen_path, "w") as f:
                f.write(f"{len(lines)}\n")
        return len(data)

    def wait(self, limit, every, stuck, press=None):
        t0 = self.clock()
        still = Still()
        last = prev = None
        pressed = False
        os.makedirs(os.path.join(self.vm, "shots"), exist_ok=True)
        while True:
            el = int(self.clock() - t0)
            serial = self.serial_new(el)
            if not self.alive():
                self.say(f"QEMU exited after {el}s of {self.tag}; its last words (qemu.log):")
                for line in tail(os.path.join(self.vm, "qemu.log"), 40):
                    self.out(f"  {line}")
                return 1
            if last is None or el - last >= every:
                seen = look(self.vm, os.path.join(self.vm, "shots", f"{self.tag}-{el:05d}.png"), self.proc)
                moved = still.see(el, {"screen": seen["screen"], "disk": seen["disk"], "serial": serial})
                quiet = el - still.last()
                self.pulse(el, seen, prev, moved, quiet)
                prev, last = seen, el
                if seen["status"] not in (None, "running"):
                    return self.stall(el, still, f"QEMU stopped the guest {el}s in: its status is "
                                      f"`{seen['status']}`, and a guest QEMU has stopped does not go on", nmi=False)
                if press is not None and not pressed and el - still.since("screen") >= press:
                    self.say(f"MANUAL Enter pressed at {el}s of {self.tag}: "
                             f"screen unchanged since {still.since('screen')}s")
                    self.key("ret")
                    pressed = True
                elif quiet >= stuck:
                    return self.stall(el, still, f"nothing moved for {quiet}s, {el}s in: the guest is stuck, "
                                      "not slow", nmi=True)
            if self.probe():
                self.out(f"ssh up after {el}s")
                return 0
            if el > limit:
                return self.stall(el, still, f"no command over SSH after {el}s, the wait's bound, and "
                                  f"{el - still.last()}s after the last thing moved", nmi=False)
            self.sleep(5)

    def pulse(self, el, seen, prev, moved, quiet):
        parts = [f"status={seen['status'] or '?'}"]
        parts.append(f"screen={seen['screen'][:8] if seen['screen'] else '?'}")
        if seen["disk"] is not None:
            wrote = sum(d["wr_bytes"] for d in seen["drives"].values())
            step = f"(+{seen['disk'] - prev['disk']})" if prev and prev["disk"] is not None else ""
            parts.append(f"io={seen['disk']}{step} written={wrote >> 20}MiB")
        if seen["cpu"] is not None:
            step = f"(+{seen['cpu'] - prev['cpu']:.1f}s)" if prev and prev["cpu"] is not None else ""
            parts.append(f"cpu={seen['cpu']:.1f}s{step}x{seen['cpus']}")
        parts.append(f"moved={','.join(moved) or 'nothing'} quiet={quiet}s")
        if seen["error"]:
            parts.append(f"monitor: {seen['error']}")
        line = f"PULSE {self.tag} +{el}s " + " ".join(parts)
        self.out(line)
        with open(os.path.join(self.vm, "pulse.log"), "a") as f:
            f.write(line + "\n")

    def key(self, name):
        try:
            monitor = Monitor(os.path.join(self.vm, "qmp.sock"))
            try:
                monitor.ask("send-key", keys=[{"type": "qcode", "data": name}])
            finally:
                monitor.close()
        except FAILS as e:
            self.out(f"the key was not sent: {type(e).__name__}: {e}")

    def stall(self, el, still, why, nmi):
        """The wait ends without the guest: said in a line the summary
        keeps, and the state written where the artifact takes it."""
        path = os.path.join(self.vm, f"stall-{self.tag}.txt")
        lines = [f"STALL {self.tag}: {why}", f"last moved: {still.told()}"]
        digest, _ = report(self.vm, lines, self.proc, self.sleep, nmi)
        with open(path, "w") as f:
            f.write("\n".join(lines) + "\n")
        self.say(f"STALL {self.tag}: {why}. Last moved: {still.told()}. {digest} "
                 f"The monitor's and the host's state: {os.path.basename(path)}")
        self.out(f"::group::{os.path.basename(path)}")
        for line in lines:
            self.out(line)
        self.out("::endgroup::")
        return 1


def tail(path, n):
    try:
        with open(path, "rb") as f:
            return f.read().decode("utf-8", "replace").splitlines()[-n:]
    except OSError as e:
        return [f"({path}: {e.strerror})"]


def run(command, timeout=20):
    """A host command's output for the report; its failure is a line of it."""
    try:
        done = subprocess.run(command, shell=isinstance(command, str), stdin=subprocess.DEVNULL,
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=timeout)
        return done.stdout.decode("utf-8", "replace").splitlines() or ["(nothing)"]
    except (OSError, subprocess.SubprocessError) as e:
        return [f"({type(e).__name__}: {e})"]


def sample(vm, proc):
    """The monitor's state at one moment: the drives, the vCPU threads' CPU
    time, each CPU's registers, and KVM's counters for this guest. The
    registers are asked for last: QEMU answers them once every vCPU's thread
    has handed its state over (`cpu_synchronize_state`), so a guest whose
    vCPU does not come back from KVM may leave them unanswered, which ends
    the conversation -- and asked second, as they were, they took the
    drives' counters and the thread ids with them, and with the ids the
    threads' CPU time and kernel stacks: the part that tells that guest
    from one that spins or sleeps."""
    got = {"status": None, "registers": None, "drives": {}, "threads": {}, "kvm": {}, "errors": []}
    pid = qemu_pid(vm)
    try:
        monitor = Monitor(os.path.join(vm, "qmp.sock"))
    except FAILS as e:
        got["errors"].append(f"the monitor did not answer ({type(e).__name__}: {e})")
        monitor = None
    if monitor is not None:
        try:
            for what, ask in (
                ("status", lambda: monitor.ask("query-status")["status"]),
                ("drives", lambda: drives(monitor.ask("query-blockstats"))),
                ("threads", lambda: {c["cpu-index"]: c["thread-id"] for c in monitor.ask("query-cpus-fast")}),
                ("registers", lambda: monitor.human("info registers -a")),
            ):
                try:
                    got[what] = ask()
                except FAILS as e:
                    got["errors"].append(f"{what}: {type(e).__name__}: {e}")
        finally:
            monitor.close()
    got["cpu"] = {}
    for index, tid in got["threads"].items():
        try:
            got["cpu"][index] = thread_seconds(proc, pid, tid)
        except FAILS as e:
            got["errors"].append(f"cpu {index}'s thread {tid}: {type(e).__name__}: {e}")
    # KVM's counters for this guest (exits, halts, injected interrupts):
    # root's to read, and absent where debugfs is not mounted.
    if pid is not None and proc == "/proc":
        for line in run("sudo -n sh -c 'for f in /sys/kernel/debug/kvm/%d-*/*; do "
                        "[ -f \"$f\" ] && echo \"${f##*/} $(cat \"$f\")\"; done' 2>&1" % pid):
            name, _, value = line.partition(" ")
            if value.strip().lstrip("-").isdigit():
                got["kvm"][name] = int(value)
    return got


def pcs(registers):
    """Each CPU's instruction pointer and whether it is halted, from `info
    registers -a`: `CPU#0` starts a CPU, `RIP=... HLT=1` is in it."""
    out, cpu = {}, None
    for line in (registers or "").splitlines():
        words = line.split()
        if line.startswith("CPU#"):
            cpu = line.strip()
        elif cpu is not None:
            for word in words:
                if word.startswith(("RIP=", "EIP=")):
                    out.setdefault(cpu, {})["pc"] = word.split("=", 1)[1]
                elif word.startswith("HLT="):
                    out.setdefault(cpu, {})["halted"] = word.endswith("1")
    return out


def report(vm, lines, proc="/proc", sleep=time.sleep, nmi=False):
    """What a guest that did not arrive was doing, into `lines`; returns the
    sentence of it the summary keeps, and what of it the monitor did not
    give -- a command unanswered, an NMI not sent or not looked at after --
    which `state --whole` fails for."""
    pid = qemu_pid(vm)
    unread = []
    first = sample(vm, proc)
    sleep(APART)
    second = sample(vm, proc)
    status = second["status"] or first["status"]

    ran = {i: second["cpu"][i] - first["cpu"][i] for i in second["cpu"] if i in first["cpu"]}
    ios = completed(second["drives"]) - completed(first["drives"]) if first["drives"] and second["drives"] else None
    at_first, at_second = pcs(first["registers"]), pcs(second["registers"])
    same_pc = [c for c in at_second if c in at_first and at_first[c].get("pc") == at_second[c].get("pc")]
    halted = [c for c in at_second if at_second[c].get("halted")]

    if status is None:
        digest = "QEMU's monitor did not answer."
    else:
        digest = f"QEMU says the guest is `{status}`;"
        if ran:
            digest += (f" over {APART} s its {len(ran)} CPUs ran {sum(ran.values()):.1f} cpu-s"
                       f" ({len(halted)} halted, {len(same_pc)} at the instruction they were at)")
        if ios is not None:
            digest += f" and its drives completed {ios} I/Os."
        else:
            digest += "."

    lines.append(digest)
    for error in first["errors"] + second["errors"]:
        lines.append(f"not read: {error}")
        unread.append(error)
    lines.append("")
    lines.append(f"== the drives, {APART} s apart (reads, writes, flushes completed; failed; ms since the last)")
    for name in sorted(set(first["drives"]) | set(second["drives"])):
        for label, got in (("first", first), ("then ", second)):
            d = got["drives"].get(name)
            if d:
                lines.append(f"{name} {label}: rd {d['rd']} ({d['rd_bytes']} B) wr {d['wr']} ({d['wr_bytes']} B) "
                             f"flush {d['flush']} failed {d['failed']} idle {d['idle_ms']} ms")
    lines.append("")
    lines.append(f"== the vCPUs' threads, cpu-seconds used over {APART} s")
    for index in sorted(second["cpu"]):
        lines.append(f"cpu {index} thread {second['threads'][index]}: {second['cpu'][index]:.2f}s"
                     + (f" (+{ran[index]:.2f}s)" if index in ran else ""))
    if first["kvm"] or second["kvm"]:
        lines.append("")
        lines.append(f"== KVM's counters for this guest, and what each gained in {APART} s")
        for name in sorted(second["kvm"]):
            gained = second["kvm"][name] - first["kvm"].get(name, 0)
            lines.append(f"{name} {second['kvm'][name]}" + (f" (+{gained})" if gained else ""))
    for label, got in (("first", first), (f"{APART} s later", second)):
        lines.append("")
        lines.append(f"== info registers -a, {label}")
        lines.extend((got["registers"] or "(not read)").splitlines())

    # Once: the devices and the interrupt controller QEMU holds itself, then
    # what needs a vCPU's state, as `sample` asks last -- each CPU's local
    # APIC and the code it stands at.
    try:
        monitor = Monitor(os.path.join(vm, "qmp.sock"))
        try:
            asks = [("info status", None), ("info kvm", None), ("info cpus", None), ("info pic", None),
                    ("info irq", None), ("info block", None), ("info blockstats", None), ("info usernet", None),
                    ("info chardev", None), ("info lapic -a", None)]
            asks += [("x/12i $pc", index) for index in sorted(second["threads"])]
            for line, cpu in asks:
                lines.append("")
                lines.append(f"== {line}" + (f" (cpu {cpu})" if cpu is not None else ""))
                try:
                    lines.extend(monitor.human(line, cpu).splitlines())
                except FAILS as e:
                    lines.append(f"(not read: {type(e).__name__}: {e})")
                    unread.append(f"{line}: {type(e).__name__}: {e}")
        finally:
            monitor.close()
    except FAILS as e:
        lines.append("")
        lines.append(f"== the monitor did not answer ({type(e).__name__}: {e})")
        unread.append(f"the monitor did not answer ({type(e).__name__}: {e})")

    if proc == "/proc":
        host = [
            ("the host", "uname -srvm; uptime; nproc"),
            ("QEMU's packages", "dpkg-query -W -f '${Package} ${Version}\\n' 'qemu-system*' qemu-utils 2>&1"),
            ("memory", "free -m"),
            ("the rig's disk", f"df -h '{vm}'"),
            ("pressure (cpu, io, memory) and the host's CPU times", "grep . /proc/pressure/* 2>&1; head -n 1 /proc/stat"),
        ]
        if pid is not None:
            host += [
                ("QEMU's process", f"grep -E '^(State|VmPeak|VmSize|VmRSS|Threads)' /proc/{pid}/status; "
                 f"echo \"mappings $(wc -l < /proc/{pid}/maps) of vm.max_map_count $(cat /proc/sys/vm/max_map_count)\""),
                ("QEMU's threads (tid, name, state, utime, stime in ticks)",
                 f"for t in /proc/{pid}/task/*; do echo \"${{t##*/}} $(cat $t/comm) "
                 f"$(sed 's/.*) //' $t/stat | cut -d' ' -f1,12,13)\"; done"),
                ("the vCPU threads' kernel stacks", "; ".join(
                    f"echo cpu {index}; sudo -n cat /proc/{pid}/task/{tid}/stack 2>&1"
                    for index, tid in sorted(second["threads"].items())) or "echo none"),
            ]
        host += [
            ("dmesg's end", "sudo -n dmesg 2>&1 | tail -n 60"),
        ]
        for title, command in host:
            lines.append("")
            lines.append(f"== {title}")
            lines.extend(run(command))
    lines.append("")
    lines.append("== QEMU's stderr (qemu.log), its end")
    lines.extend(tail(os.path.join(vm, "qemu.log"), 60))

    if nmi and status != "running":
        why = f"QEMU says the guest is `{status}`" if status else "QEMU did not say whether it runs the guest"
        lines.append("")
        lines.append(f"== no NMI was sent: {why}")
        unread.append(f"the NMI: not sent, {why}")
    if nmi and status == "running":
        # A kernel that still runs code answers an NMI with a screen of its
        # own (Windows' bug check); one whose CPUs run nothing does not.
        # Each step says its own failure: an NMI QEMU was asked for is told
        # apart from one that was never sent, since a guest it reached is
        # not the guest the report above was made of.
        lines.append("")
        lines.append(f"== an NMI, and the screen {NMI_WAIT} s after it")
        shot = os.path.join(vm, "shots", "stall-before-nmi.png")
        after = os.path.join(vm, "shots", "stall-after-nmi.png")
        os.makedirs(os.path.join(vm, "shots"), exist_ok=True)
        before = sent = None
        try:
            monitor = Monitor(os.path.join(vm, "qmp.sock"))
            try:
                monitor.ask("screendump", filename=shot, format="png")
                before = md5(shot)
                try:
                    monitor.ask("inject-nmi")
                    sent = "sent"
                except (OSError, ValueError) as e:
                    # Asked and not answered: it may have reached the guest.
                    sent = "asked for"
                    lines.append(f"(QEMU did not answer `inject-nmi`: {type(e).__name__}: {e}; "
                                 "the guest is looked at all the same)")
                    unread.append(f"inject-nmi: {type(e).__name__}: {e}")
            finally:
                monitor.close()
        except FAILS as e:
            # No screen to hold the next against, or QEMU's own refusal.
            lines.append(f"(the NMI was not sent: {type(e).__name__}: {e})")
            unread.append(f"the NMI: not sent, {type(e).__name__}: {e}")
            digest += " The NMI could not be sent."
        if sent:
            sleep(NMI_WAIT)
            try:
                monitor = Monitor(os.path.join(vm, "qmp.sock"))
                try:
                    # The screen first, the verdict from it; the registers,
                    # which a guest may leave unanswered, after it is said.
                    monitor.ask("screendump", filename=after, format="png")
                    answered = before != md5(after)
                    verdict = ("the screen changed: the guest's CPUs still ran code, and what it waited on was inside it"
                               if answered else
                               "the screen did not change: the guest's CPUs ran nothing that could answer")
                    try:
                        now = monitor.ask("query-status")["status"]
                    except FAILS as e:
                        now = "?"
                        unread.append(f"the status after the NMI: {type(e).__name__}: {e}")
                    lines.append(f"AFTER NMI: {verdict} (status `{now}`; {os.path.basename(after)})")
                    digest += f" After an NMI {verdict.split(':')[0]}."
                    try:
                        lines.extend(monitor.human("info registers -a").splitlines())
                    except FAILS as e:
                        lines.append(f"(the registers after the NMI were not read: {type(e).__name__}: {e})")
                        unread.append(f"the registers after the NMI: {type(e).__name__}: {e}")
                finally:
                    monitor.close()
            except FAILS as e:
                lines.append(f"(an NMI was {sent}, and the guest after it was not looked at: {type(e).__name__}: {e})")
                unread.append(f"the guest after the NMI: {type(e).__name__}: {e}")
                digest += f" An NMI was {sent}, and the guest after it could not be looked at."
    return digest, unread

def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = parser.add_subparsers(dest="command", required=True)
    wait = sub.add_parser("wait")
    wait.add_argument("--vm", required=True)
    wait.add_argument("--tag", required=True)
    wait.add_argument("--limit", type=int, required=True)
    wait.add_argument("--every", type=int, required=True)
    wait.add_argument("--stuck", type=int, required=True)
    wait.add_argument("--press", type=int)
    wait.add_argument("probe", nargs="+")
    state = sub.add_parser("state")
    state.add_argument("--vm", required=True)
    state.add_argument("--tag", required=True)
    state.add_argument("--note", default="the guest as the rig's failed step left it")
    state.add_argument("--nmi", action="store_true")
    state.add_argument("--whole", action="store_true")
    for command in (wait, state):
        # The host's /proc, or a test's stand-in, which also keeps the
        # report from the host's own commands.
        command.add_argument("--proc", default="/proc", help=argparse.SUPPRESS)
    args = parser.parse_args(argv)

    if args.command == "state":
        lines = [f"STATE {args.tag}: {args.note}"]
        digest, unread = report(args.vm, lines, args.proc, nmi=args.nmi)
        with open(os.path.join(args.vm, f"state-{args.tag}.txt"), "w") as f:
            f.write("\n".join(lines) + "\n")
        print(f"::group::state-{args.tag}.txt", flush=True)
        print("\n".join(lines), flush=True)
        print("::endgroup::", flush=True)
        missing = args.whole and bool(unread)
        if missing:
            # What vm.sh's `drill` fails for, each part once.
            print(f"MISSING {args.tag}: {'; '.join(dict.fromkeys(unread))}", flush=True)
        # The last line is the one vm.sh's summary keeps.
        print(f"STATE {args.tag}: {digest}", flush=True)
        return 1 if missing else 0

    def probe():
        try:
            done = subprocess.run(args.probe, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL, timeout=30)
        except (OSError, subprocess.SubprocessError):
            return False
        return b"ok" in done.stdout

    return Watch(args.vm, args.tag, probe, proc=args.proc).wait(args.limit, args.every, args.stuck, args.press)


if __name__ == "__main__":
    sys.exit(main())
