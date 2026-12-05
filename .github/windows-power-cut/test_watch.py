#!/usr/bin/env python3
"""The Windows rig's watch held to what it must tell apart (watch.py): a
guest that arrives; one whose screen stands still over drives that still
work, which the watch as it was gave up on after fifteen minutes and this
one waits for; one where nothing moves, as runs 47427477592 and 47445368342
left theirs, given up on with its state kept; one QEMU has stopped, given up
on at the look that sees it; one alive and never arriving, at the wait's
bound; QEMU gone; a monitor that does not answer. And vm.sh's own side of an
install that fails, which no run that passes walks: exit 3 and `NOT A CUT`,
never a check's exit 1.

    python3 .github/windows-power-cut/test_watch.py

The guest is a stand-in for QEMU's monitor on a unix socket, speaking QMP as
QEMU does, beside a stand-in for /proc; the clock and the sleep are the
test's, so fifteen minutes of nothing take none. The standard library
alone: ci.yml's fmt job runs it.
"""

import contextlib
import io
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import watch  # noqa: E402

PID = 4242
THREADS = {0: 101, 1: 102}
REGISTERS = """CPU#0
RAX=0000000000000000 RBX=0000000000000000 RCX=0000000000000000 RDX=0000000000000000
RIP={pc0} RFL=00000246 [---Z-P-] CPL=0 II=0 A20=1 SMM=0 HLT={hlt}
ES =0000 0000000000000000 ffffffff 00c00000
CPU#1
RAX=0000000000000001 RBX=0000000000000000 RCX=0000000000000000 RDX=0000000000000000
RIP={pc1} RFL=00000046 [---Z-P-] CPL=0 II=0 A20=1 SMM=0 HLT={hlt}
"""


class Guest:
    """QEMU's monitor and /proc, as far as the watch reads them."""

    def __init__(self, pid=PID):
        # Short: a unix socket's path holds 104 bytes on macOS.
        self.vm = tempfile.mkdtemp(prefix="w")
        self.pid = pid
        self.proc = os.path.join(self.vm, "proc")
        self.status = "running"
        self.screen = b"screen 0"
        self.ops = 0
        self.ticks = 0
        self.pc = 0xfffff80000001000
        self.halted = False
        self.keys = []
        self.nmis = 0
        self.answers_nmi = True
        self.silent = False
        self.asked = []
        with open(os.path.join(self.vm, "qemu.pid"), "w") as f:
            f.write(f"{pid}\n")
        self.burn(0)
        self.listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.listener.bind(os.path.join(self.vm, "qmp.sock"))
        self.listener.listen(8)
        self.thread = threading.Thread(target=self.serve, daemon=True)
        self.thread.start()

    def close(self):
        self.listener.close()
        shutil.rmtree(self.vm, ignore_errors=True)

    def burn(self, ticks):
        """Each vCPU thread's CPU time, as /proc/<pid>/task/<tid>/stat."""
        self.ticks += ticks
        for tid in THREADS.values():
            d = os.path.join(self.proc, str(self.pid), "task", str(tid))
            os.makedirs(d, exist_ok=True)
            with open(os.path.join(d, "stat"), "w") as f:
                f.write(f"{tid} (CPU 0/KVM) S 1 1 1 0 -1 4194368 0 0 0 0 {self.ticks} 0 0 0 20 0 9 0 100 0 0\n")

    def serve(self):
        while True:
            try:
                conn, _ = self.listener.accept()
            except OSError:
                return
            with conn:
                if self.silent:
                    continue
                try:
                    conn.sendall(b'{"QMP": {"version": {"qemu": {"major": 10}}, "capabilities": ["oob"]}}\n')
                    buf = b""
                    while True:
                        more = conn.recv(1 << 16)
                        if not more:
                            break
                        buf += more
                        while b"\n" in buf:
                            line, buf = buf.split(b"\n", 1)
                            # An event before the answer, as QEMU may send.
                            conn.sendall(b'{"event": "RTC_CHANGE", "data": {"offset": 0}}\n')
                            conn.sendall(json.dumps(self.answer(json.loads(line))).encode() + b"\n")
                except OSError:
                    pass

    def answer(self, message):
        execute, args = message["execute"], message.get("arguments", {})
        self.asked.append(execute)
        if execute == "qmp_capabilities":
            return {"return": {}}
        if execute == "query-status":
            return {"return": {"status": self.status, "running": self.status == "running"}}
        if execute == "screendump":
            with open(args["filename"], "wb") as f:
                f.write(self.screen)
            return {"return": {}}
        if execute == "query-blockstats":
            return {"return": [
                {"device": "", "node-name": "d0", "qdev": "/machine/unattached/device[23]",
                 "stats": {"rd_operations": 7, "wr_operations": self.ops, "flush_operations": 3,
                           "rd_bytes": 7 << 12, "wr_bytes": self.ops << 20, "failed_rd_operations": 0,
                           "failed_wr_operations": 0, "failed_flush_operations": 0, "idle_time_ns": 5_000_000}},
                {"device": "cd0", "stats": {"rd_operations": 11, "wr_operations": 0, "flush_operations": 0,
                                            "rd_bytes": 11 << 11, "wr_bytes": 0}},
            ]}
        if execute == "query-cpus-fast":
            return {"return": [{"cpu-index": i, "thread-id": t, "target": "x86_64"} for i, t in THREADS.items()]}
        if execute == "human-monitor-command":
            line = args["command-line"]
            if line == "info registers -a":
                return {"return": REGISTERS.format(pc0=f"{self.pc:016x}", pc1=f"{self.pc + 16:016x}",
                                                   hlt=int(self.halted))}
            return {"return": f"said to `{line}`" + (f" of cpu {args['cpu-index']}" if "cpu-index" in args else "")}
        if execute == "send-key":
            self.keys.append(args["keys"][0]["data"])
            return {"return": {}}
        if execute == "inject-nmi":
            self.nmis += 1
            if self.answers_nmi:
                self.screen = b"a bug check's screen"
            return {"return": {}}
        return {"error": {"class": "CommandNotFound", "desc": f"The command {execute} has not been found"}}


class World:
    """The test's clock: a sleep takes no time and the guest lives through it."""

    def __init__(self, guest, live=None, arrives=None, gone=None):
        self.guest, self.live, self.arrives, self.gone = guest, live, arrives, gone
        self.el = 0
        self.out = []

    def clock(self):
        return 1_800_000_000.0 + self.el

    def sleep(self, seconds):
        for _ in range(int(seconds)):
            self.el += 1
            if self.live:
                self.live(self.guest, self.el)

    def watch(self, tag="install"):
        return watch.Watch(self.guest.vm, tag, probe=lambda: self.arrives is not None and self.el >= self.arrives,
                           clock=self.clock, sleep=self.sleep, alive=lambda: self.gone is None or self.el < self.gone,
                           proc=self.guest.proc, out=self.out.append)

    def summary(self):
        try:
            with open(os.path.join(self.guest.vm, "summary.txt")) as f:
                return f.read()
        except OSError:
            return ""

    def said(self):
        return "\n".join(self.out)


def installing(guest, el):
    """Setup at work: a screen a minute, the disk written, the CPUs busy."""
    guest.screen = f"screen {el // 50}".encode()
    guest.ops += 40
    guest.burn(150)


class Waits(unittest.TestCase):
    def setUp(self):
        self.guest = Guest()
        self.addCleanup(self.guest.close)

    def stall(self, tag="install"):
        with open(os.path.join(self.guest.vm, f"stall-{tag}.txt")) as f:
            return f.read()

    def test_a_guest_that_arrives(self):
        world = World(self.guest, installing, arrives=290)
        self.assertEqual(world.watch().wait(limit=1800, every=60, stuck=900), 0)
        self.assertIn("ssh up after 290s", world.said())
        pulses = [line for line in world.out if line.startswith("PULSE install ")]
        self.assertEqual([p.split()[2] for p in pulses], ["+0s", "+60s", "+120s", "+180s", "+240s"])
        self.assertIn("status=running", pulses[1])
        self.assertIn("moved=screen,disk quiet=0s", pulses[1])
        # What the disks did between two looks and what the CPUs used.
        self.assertIn("io=2421(+2400) written=2400MiB", pulses[1])
        self.assertIn("cpu=180.0s(+180.0s)x2", pulses[1])
        with open(os.path.join(self.guest.vm, "pulse.log")) as f:
            self.assertEqual(f.read().splitlines(), pulses)
        self.assertTrue(os.path.exists(os.path.join(self.guest.vm, "shots", "install-00240.png")))
        self.assertFalse(os.path.exists(os.path.join(self.guest.vm, "stall-install.txt")))
        self.assertEqual(world.summary(), "")

    def test_a_still_screen_over_working_drives_is_waited_for(self):
        """The watch as it was gave this guest up at 900 s: a slow install's
        screen may stand still while its disk is written."""
        def slow(guest, el):
            guest.ops += 1
            guest.burn(100)

        world = World(self.guest, slow, arrives=1500)
        self.assertEqual(world.watch().wait(limit=1800, every=60, stuck=900), 0)
        self.assertIn("ssh up after 1500s", world.said())
        self.assertNotIn("STALL", world.said())
        self.assertIn("moved=disk quiet=0s", [line for line in world.out if "+1440s" in line][0])
        self.assertEqual(self.guest.nmis, 0)

    def test_nothing_moving_is_a_stuck_guest_and_its_state_is_kept(self):
        """Run 47427477592's guest: its screen and its disk stop three
        minutes in, its CPUs spin on."""
        def hung(guest, el):
            if el <= 181:
                installing(guest, el)
            else:
                guest.burn(200)

        world = World(self.guest, hung)
        self.assertEqual(world.watch().wait(limit=1800, every=60, stuck=900), 1)
        # The look at 240 s is the last that saw anything change.
        line = [s for s in world.summary().splitlines() if s.startswith("STALL install: ")]
        self.assertEqual(len(line), 1)
        self.assertIn("nothing moved for 900s, 1140s in: the guest is stuck, not slow", line[0])
        self.assertIn("the screen at +180s, the drives' counters at +240s, the serial log at +0s", line[0])
        self.assertIn("QEMU says the guest is `running`; over 10 s its 2 CPUs ran 40.0 cpu-s "
                      "(0 halted, 2 at the instruction they were at) and its drives completed 0 I/Os.", line[0])
        self.assertIn("After an NMI the screen changed.", line[0])
        self.assertIn("stall-install.txt", line[0])
        kept = self.stall()
        self.assertEqual(kept.count("RIP=fffff80000001000"), 3)  # twice, and after the NMI
        self.assertIn("== info registers -a, first", kept)
        self.assertIn("== info registers -a, 10 s later", kept)
        self.assertIn("d0 first: rd 7 (28672 B) wr 7240", kept)
        self.assertIn("cd0 then : rd 11", kept)
        self.assertIn("cpu 1 thread 102:", kept)
        self.assertIn("said to `info lapic -a`", kept)
        self.assertIn("said to `x/12i $pc` of cpu 1", kept)
        self.assertIn("AFTER NMI: the screen changed: the guest's CPUs still ran code", kept)
        self.assertEqual(self.guest.nmis, 1)
        # The report is in the log too: a run's log outlives its artifact.
        self.assertIn("::group::stall-install.txt", world.out)
        self.assertIn("== info registers -a, first", world.out)

    def test_a_stuck_guest_that_answers_no_nmi(self):
        self.guest.answers_nmi = False
        self.guest.halted = True
        world = World(self.guest)
        self.assertEqual(world.watch().wait(limit=1800, every=60, stuck=900), 1)
        self.assertIn("nothing moved for 900s, 900s in", world.summary())
        self.assertIn("over 10 s its 2 CPUs ran 0.0 cpu-s (2 halted, 2 at the instruction they were at)",
                      world.summary())
        self.assertIn("After an NMI the screen did not change.", world.summary())
        self.assertIn("the guest's CPUs ran nothing that could answer", self.stall())

    def test_a_guest_qemu_stopped_ends_the_wait_at_the_look_that_sees_it(self):
        def stopped(guest, el):
            if el < 185:
                installing(guest, el)
            else:
                guest.status = "internal-error"

        world = World(self.guest, stopped)
        self.assertEqual(world.watch().wait(limit=1800, every=60, stuck=900), 1)
        self.assertIn("STALL install: QEMU stopped the guest 240s in: its status is `internal-error`", world.summary())
        self.assertIn("QEMU says the guest is `internal-error`;", self.stall())
        self.assertEqual(self.guest.nmis, 0)

    def test_alive_and_never_arriving_ends_at_the_bound(self):
        def idle(guest, el):
            guest.ops += 1

        world = World(self.guest, idle)
        self.assertEqual(world.watch("boot3-plain").wait(limit=600, every=10, stuck=240), 1)
        self.assertIn("STALL boot3-plain: no command over SSH after 605s, the wait's bound, and 5s after "
                      "the last thing moved", world.summary())
        self.assertTrue(os.path.exists(os.path.join(self.guest.vm, "stall-boot3-plain.txt")))
        self.assertEqual(self.guest.nmis, 0)

    def test_a_still_screen_gets_one_enter(self):
        """A boot at a prompt after a cut: Enter once, sixty seconds in, and
        the guest it lets through arrives."""
        def prompted(guest, el):
            guest.ops += 1
            if guest.keys:
                guest.screen = b"booting"

        world = World(self.guest, prompted)
        world.arrives = 90
        self.assertEqual(world.watch("boot1-plain").wait(limit=600, every=10, stuck=240, press=60), 0)
        self.assertEqual(self.guest.keys, ["ret"])
        self.assertIn("MANUAL Enter pressed at 60s of boot1-plain: screen unchanged since 0s", world.summary())

    def test_enter_is_pressed_once_and_a_guest_it_does_not_move_is_stuck(self):
        world = World(self.guest)
        self.assertEqual(world.watch("boot1-plain").wait(limit=600, every=10, stuck=240, press=60), 1)
        self.assertEqual(self.guest.keys, ["ret"])
        self.assertIn("STALL boot1-plain: nothing moved for 240s, 240s in", world.summary())

    def test_qemu_gone(self):
        with open(os.path.join(self.guest.vm, "qemu.log"), "w") as f:
            f.write("qemu-system-x86_64: ../block/io.c:1: assertion failed\n")
        world = World(self.guest, installing, gone=30)
        self.assertEqual(world.watch().wait(limit=1800, every=60, stuck=900), 1)
        self.assertIn("QEMU exited after 30s of install", world.summary())
        self.assertIn("  qemu-system-x86_64: ../block/io.c:1: assertion failed", world.out)

    def test_a_monitor_that_does_not_answer_moves_nothing(self):
        self.guest.silent = True
        world = World(self.guest)
        self.assertEqual(world.watch().wait(limit=1800, every=60, stuck=900), 1)
        self.assertIn("PULSE install +0s status=? screen=? moved=serial quiet=0s monitor: the monitor did not answer",
                      world.out[0])
        self.assertIn("nothing moved for 900s, 900s in", world.summary())
        self.assertIn("QEMU's monitor did not answer.", world.summary())
        self.assertEqual(self.guest.nmis, 0)

    def test_the_serial_log_is_shown_once_and_is_a_sign_of_life(self):
        """A guest whose screen and disk stand still while it writes to its
        serial port is not stuck."""
        def talks(guest, el):
            if el % 100 == 0:
                with open(os.path.join(guest.vm, "serial.log"), "ab") as f:
                    f.write(f"GUEST at {el} \r\n".encode())

        world = World(self.guest, talks, arrives=1200)
        self.assertEqual(world.watch().wait(limit=1800, every=60, stuck=900), 0)
        shown = [line for line in world.out if line.startswith("serial ")]
        self.assertEqual(shown[0], "serial +100s: GUEST at 100 ")
        self.assertEqual(len(shown), 12)
        with open(os.path.join(self.guest.vm, "serial.seen")) as f:
            self.assertEqual(f.read(), "12\n")


class Parts(unittest.TestCase):
    def setUp(self):
        self.guest = Guest()
        self.addCleanup(self.guest.close)

    def test_the_monitor_reads_past_events_and_names_an_error(self):
        monitor = watch.Monitor(os.path.join(self.guest.vm, "qmp.sock"))
        self.addCleanup(monitor.close)
        self.assertEqual(monitor.ask("query-status")["status"], "running")
        self.assertEqual(monitor.human("info pic", cpu=1), "said to `info pic` of cpu 1")
        with self.assertRaisesRegex(watch.MonitorError, "query-nothing: The command query-nothing has not been found"):
            monitor.ask("query-nothing")

    def test_a_look_keeps_what_was_answered_when_a_part_is_not(self):
        os.remove(os.path.join(self.guest.proc, str(PID), "task", "102", "stat"))
        seen = watch.look(self.guest.vm, os.path.join(self.guest.vm, "shot.png"), self.guest.proc)
        self.assertEqual(seen["status"], "running")
        self.assertEqual(seen["disk"], 7 + 0 + 3 + 11)
        self.assertEqual(seen["drives"]["d0"]["idle_ms"], 5)
        self.assertIsNone(seen["drives"]["cd0"]["idle_ms"])
        self.assertIsNone(seen["cpu"])
        self.assertIn("query-cpus-fast: FileNotFoundError", seen["error"])

    def test_a_command_unanswered_ends_the_conversation(self):
        """A screen's answer that comes after the wait for it would be read
        as the drives' -- no drive, no I/O, a count of nothing where there
        was one, which is a movement. Nothing is asked after it, and the
        parts not asked stay unread, which moves no sign."""
        class Line:
            def __init__(self):
                self.sent = []
                self.answers = [b'{"return": {"status": "running", "running": true}}\n', TimeoutError("timed out"),
                                b'{"return": {}}\n', b'{"return": []}\n']

            def sendall(self, data):
                self.sent.append(json.loads(data)["execute"])

            def recv(self, _):
                answer = self.answers.pop(0)
                if isinstance(answer, Exception):
                    raise answer
                return answer

            def close(self):
                pass

        monitor = watch.Monitor.__new__(watch.Monitor)
        monitor.sock, monitor.buf, monitor.lost = Line(), b"", None
        with mock.patch.object(watch, "Monitor", lambda path: monitor):
            seen = watch.look("/nowhere", "/nowhere/shot.png")
        self.assertEqual(seen["status"], "running")
        self.assertEqual((seen["screen"], seen["disk"], seen["cpu"]), (None, None, None))
        self.assertEqual(seen["error"], "screendump: TimeoutError: timed out")
        self.assertEqual(monitor.sock.sent, ["query-status", "screendump"])
        with self.assertRaisesRegex(watch.MonitorError, "query-status: not asked, `screendump` went unanswered"):
            monitor.ask("query-status")
        # An error QEMU answers with is an answer: the conversation goes on.
        guest = Guest()
        self.addCleanup(guest.close)
        monitor = watch.Monitor(os.path.join(guest.vm, "qmp.sock"))
        self.addCleanup(monitor.close)
        with self.assertRaises(watch.MonitorError):
            monitor.ask("no-such-command")
        self.assertEqual(monitor.ask("query-status")["status"], "running")

    def test_still(self):
        still = watch.Still()
        self.assertEqual(still.see(0, {"screen": "a", "disk": 1, "serial": 0}), ["screen", "disk", "serial"])
        self.assertEqual(still.see(60, {"screen": "a", "disk": 2, "serial": 0}), ["disk"])
        # A part that could not be read is no movement, and forgets nothing.
        self.assertEqual(still.see(120, {"screen": None, "disk": None, "serial": 0}), [])
        self.assertEqual(still.see(180, {"screen": "a", "disk": 2, "serial": 0}), [])
        self.assertEqual((still.since("screen"), still.since("disk"), still.last()), (0, 60, 60))

    def test_each_cpus_pc_and_halt(self):
        got = watch.pcs(REGISTERS.format(pc0="fffff80000001000", pc1="fffff80000001010", hlt=1))
        self.assertEqual(got, {"CPU#0": {"pc": "fffff80000001000", "halted": True},
                               "CPU#1": {"pc": "fffff80000001010", "halted": True}})

    def test_the_command_line(self):
        """As vm.sh calls it: the probe after `--`, its own options with it,
        and QEMU alive by the pid its file names -- this test's own."""
        guest = Guest(os.getpid())
        self.addCleanup(guest.close)
        vm = guest.vm
        base = ["wait", "--vm", vm, "--tag", "boot", "--limit", "60", "--every", "10", "--proc", guest.proc]
        with contextlib.redirect_stdout(io.StringIO()) as out, mock.patch.object(watch, "APART", 0), \
                mock.patch.object(watch, "NMI_WAIT", 0):
            self.assertEqual(watch.main(base + ["--stuck", "30", "--", "sh", "-c", "echo ok"]), 0)
            self.assertEqual(watch.main(["state", "--vm", vm, "--tag", "end", "--proc", guest.proc]), 0)
            self.assertEqual(guest.nmis, 0)
            # The drill every run ends with: the same report, and the NMI.
            self.assertEqual(watch.main(["state", "--vm", vm, "--tag", "drill", "--nmi", "--note", "a healthy guest",
                                         "--proc", guest.proc]), 0)
            self.assertEqual(guest.nmis, 1)
            self.assertEqual(out.getvalue().splitlines()[-1],
                             "STATE drill: QEMU says the guest is `running`; over 0 s its 2 CPUs ran 0.0 cpu-s "
                             "(0 halted, 2 at the instruction they were at) and its drives completed 0 I/Os. "
                             "After an NMI the screen changed.")
            # A probe that never answers, and no patience: stuck at the first look.
            self.assertEqual(watch.main(base + ["--stuck", "0", "--", "sh", "-c", "exit 1"]), 1)
        self.assertIn("ssh up after 0s", out.getvalue())
        self.assertIn("STALL boot: nothing moved for 0s, 0s in", out.getvalue())
        with open(os.path.join(vm, "state-end.txt")) as f:
            kept = f.read()
        self.assertIn("STATE end: the guest as the rig's failed step left it", kept)
        self.assertIn("QEMU says the guest is `running`;", kept)
        self.assertNotIn("AFTER NMI", kept)
        with open(os.path.join(vm, "state-drill.txt")) as f:
            self.assertIn("AFTER NMI: the screen changed", f.read())
        self.assertEqual(guest.nmis, 2)


class Install(unittest.TestCase):
    """vm.sh's side of an install that fails. The runs that pass never walk
    it, and it is what keeps a red run from being read as lost writes: the
    step exits 3 where a check exits 1, and the summary begins `NOT A CUT`.
    The tools the install calls are stand-ins on PATH; QEMU is one that is
    gone the moment it is started, the wait's one ending that takes no time."""

    # Past the kernel's largest pid (2^22 on Linux, 99 999 on macOS): no
    # process has it, and none will while the test runs.
    GONE = (1 << 22) + 1
    STAND_INS = {
        "genisoimage": "exit 0",
        "qemu-img": "exit 0",
        "sshpass": "exit 1",
        "qemu-system-x86_64": 'while [ $# -gt 1 ]; do if [ "$1" = -pidfile ]; then echo "$GONE" > "$2"; fi; shift; done',
    }

    def setUp(self):
        self.vm = tempfile.mkdtemp(prefix="w")
        self.addCleanup(shutil.rmtree, self.vm, ignore_errors=True)
        self.bin = os.path.join(self.vm, "bin")
        os.mkdir(self.bin)
        for name, body in self.STAND_INS.items():
            path = os.path.join(self.bin, name)
            with open(path, "w") as f:
                f.write(f"#!/bin/sh\n{body}\n")
            os.chmod(path, 0o755)

    def vm_sh(self, *args):
        env = dict(os.environ, VM=self.vm, GONE=str(self.GONE), PATH=self.bin + os.pathsep + os.environ["PATH"],
                   GITHUB_STEP_SUMMARY=os.path.join(self.vm, "page.md"))
        return subprocess.run(["bash", os.path.join(os.path.dirname(os.path.abspath(__file__)), "vm.sh"), *args],
                              env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                              timeout=120, text=True)

    def read(self, name):
        with open(os.path.join(self.vm, name)) as f:
            return f.read()

    def test_an_install_that_fails_exits_3_and_says_not_a_cut(self):
        done = self.vm_sh("install")
        self.assertEqual(done.returncode, 3, done.stdout)
        said = [line for line in self.read("summary.txt").splitlines() if line.startswith("NOT A CUT")]
        self.assertEqual(len(said), 1, done.stdout)
        self.assertIn("the guest was not installed (the guest never ran a command", said[0])
        self.assertIn("says nothing of fennec-server", said[0])
        self.assertIn(f"::error title=The rig failed before any cut (no fennec code ran)::{said[0]}", done.stdout)
        self.assertIn("QEMU exited after 0s of install", done.stdout)
        self.assertFalse(os.path.exists(os.path.join(self.vm, "installed")))
        # The summary's page says it first, and says it once.
        done = self.vm_sh("summary")
        self.assertEqual(done.returncode, 0, done.stdout)
        page = self.read("page.md")
        self.assertTrue(page.startswith("### The rig failed before any cut: this run says nothing of fennec-server"),
                        page)
        self.assertIn("QEMU exited after 0s of install", page.split("```")[0])
        self.assertEqual(self.read("summary.txt").count("NOT A CUT"), 1)

    def test_an_install_the_runner_stopped_is_said_by_the_summary(self):
        """A step the runner's timeout ends leaves no line of its own."""
        with open(os.path.join(self.vm, "summary.txt"), "w") as f:
            f.write("TIMING iso_download=128s\n")
        done = self.vm_sh("summary")
        self.assertEqual(done.returncode, 0, done.stdout)
        self.assertIn("NOT A CUT: the guest's install did not finish (its step was stopped or timed out)",
                      self.read("summary.txt"))
        self.assertTrue(self.read("page.md").startswith("### The rig failed before any cut"))

    def test_a_run_whose_guest_installed_is_not_called_the_rigs(self):
        with open(os.path.join(self.vm, "summary.txt"), "w") as f:
            f.write("TIMING install_to_first_command=298s\nVERDICT cut 1 plain FAIL\n")
        open(os.path.join(self.vm, "installed"), "w").close()
        done = self.vm_sh("summary")
        self.assertEqual(done.returncode, 0, done.stdout)
        self.assertNotIn("NOT A CUT", self.read("summary.txt"))
        self.assertTrue(self.read("page.md").startswith("```\nTIMING install_to_first_command=298s"))


if __name__ == "__main__":
    unittest.main()
