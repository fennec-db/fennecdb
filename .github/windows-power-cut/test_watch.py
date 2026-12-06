#!/usr/bin/env python3
"""The Windows rig's watch held to what it must tell apart (watch.py): a
guest that arrives; one whose screen stands still over drives that still
work, which the watch as it was gave up on after fifteen minutes and this
one waits for; one where nothing moves, as runs 47427477592 and 47445368342
left theirs, given up on with its state kept; one QEMU has stopped, given up
on at the look that sees it; one alive and never arriving, at the wait's
bound; QEMU gone; a monitor that does not answer, or that leaves unanswered
what needs the guest's vCPUs. And vm.sh's own side of what no run that passes
walks: an install that fails (exit 3 and `NOT A CUT`, never a check's exit
1), a drill whose report is not whole (exit 3, and nothing said of an NMI
that was not sent), a cut whose files do not come out of the guest (its
check run all the same, its verdict said), and a cut that loses the disk's
cache whose write log the replay refuses (exit 3 and a `RIG` line, never a
check's exit 1 with nothing in the summary).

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
import tarfile
import tempfile
import threading
import unittest
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import watch  # noqa: E402

# The replay is `../power-cut/`'s, Linux's rig's too: its test's write logs,
# in blklogwrites' format, and its stand-in for qemu-nbd.
SHARED = os.path.join(os.path.dirname(os.path.abspath(__file__)), os.pardir, "power-cut")
sys.path.insert(0, SHARED)
import test_replay  # noqa: E402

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
        # QEMU's own refusals, by command; and a monitor gone with the NMI.
        self.refuses = set()
        self.dies_at_nmi = False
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
        self.asked.append(args.get("command-line", execute))
        if execute in self.refuses:
            return {"error": {"class": "GenericError", "desc": f"{execute} is not for this machine"}}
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
            if self.dies_at_nmi:
                self.silent = True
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


class Deaf(watch.Monitor):
    """A monitor whose QEMU does not answer what needs every vCPU's state,
    as one whose vCPU never hands it over would not: the wait for the answer
    is the test's, and takes no time."""

    NEEDS_VCPUS = ("info registers", "info lapic", "x/")
    unanswered = False
    # What every conversation asked, in order (the stand-in's own list
    # misses a command whose asker hung up before it was read).
    asked = []

    def ask(self, execute, **arguments):
        self.unanswered = arguments.get("command-line", "").startswith(self.NEEDS_VCPUS)
        if not self.lost:
            self.asked.append(arguments.get("command-line", execute))
        return super().ask(execute, **arguments)

    def _read(self):
        if self.unanswered:
            raise TimeoutError("timed out")
        return super()._read()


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

    def test_what_needs_the_vcpus_is_asked_last_and_costs_the_report_nothing_else(self):
        """A guest whose vCPU does not come back from KVM: QEMU answers for
        its drives and its threads and never for its registers, and the
        command unanswered ends the conversation. Asked second, the
        registers took the drives' counters and the thread ids with them."""
        def hung(guest, el):
            guest.burn(200)

        world = World(self.guest, hung)
        Deaf.asked.clear()
        with mock.patch.object(watch, "Monitor", Deaf):
            lines = ["STALL install: a test's"]
            digest, unread = watch.report(self.guest.vm, lines, self.guest.proc, world.sleep, nmi=True)
        kept = "\n".join(lines)
        self.assertEqual(digest, "QEMU says the guest is `running`; over 10 s its 2 CPUs ran 40.0 cpu-s "
                         "(0 halted, 0 at the instruction they were at) and its drives completed 0 I/Os. "
                         "After an NMI the screen changed.")
        self.assertIn("d0 first: rd 7 (28672 B) wr 0", kept)
        self.assertIn("cd0 then : rd 11", kept)
        self.assertIn("cpu 1 thread 102: 20.00s (+20.00s)", kept)
        self.assertEqual(kept.count("not read: registers: TimeoutError: timed out"), 2)
        self.assertNotIn("not asked", kept.split("== info registers -a, first")[0])
        # Once: the devices before the local APICs, and nothing asked of a
        # conversation the APICs ended.
        self.assertIn("said to `info chardev`", kept)
        self.assertIn("== info lapic -a\n(not read: TimeoutError: timed out)", kept)
        self.assertIn("== x/12i $pc (cpu 0)\n(not read: MonitorError: human-monitor-command: not asked", kept)
        # The NMI is sent and its answer read from the screen; the registers
        # after it are the last thing asked, and only they are lost.
        self.assertEqual(self.guest.nmis, 1)
        self.assertIn("AFTER NMI: the screen changed", kept)
        self.assertIn("(the registers after the NMI were not read: TimeoutError: timed out)", kept)
        self.assertEqual([u.split(":")[0] for u in unread],
                         ["registers", "registers", "info lapic -a", "x/12i $pc", "x/12i $pc",
                          "the registers after the NMI"])
        # In each conversation, what does not need the vCPUs came first.
        asked = [a for a in Deaf.asked if a != "qmp_capabilities"]
        self.assertEqual(asked[:4], ["query-status", "query-blockstats", "query-cpus-fast", "info registers -a"])
        self.assertEqual(asked[asked.index("info lapic -a") - 1], "info chardev")
        self.assertEqual(asked[-4:], ["inject-nmi", "screendump", "query-status", "info registers -a"])

    def test_an_nmi_sent_and_not_looked_at_after_is_not_one_not_sent(self):
        """The guest the NMI reached is not the guest the report was made
        of: a look after it that fails must not read as no NMI."""
        self.guest.dies_at_nmi = True
        world = World(self.guest)
        lines = []
        digest, unread = watch.report(self.guest.vm, lines, self.guest.proc, world.sleep, nmi=True)
        self.assertEqual(self.guest.nmis, 1)
        self.assertTrue(digest.endswith(" An NMI was sent, and the guest after it could not be looked at."), digest)
        self.assertIn("(an NMI was sent, and the guest after it was not looked at: MonitorError: "
                      "the monitor closed the connection)", lines)
        self.assertNotIn("not sent", "\n".join(lines))
        self.assertEqual(unread, ["the guest after the NMI: MonitorError: the monitor closed the connection"])

    def test_an_nmi_qemu_refuses_was_not_sent(self):
        self.guest.refuses = {"inject-nmi"}
        world = World(self.guest)
        lines = []
        digest, unread = watch.report(self.guest.vm, lines, self.guest.proc, world.sleep, nmi=True)
        self.assertEqual(self.guest.nmis, 0)
        self.assertTrue(digest.endswith(" The NMI could not be sent."), digest)
        self.assertIn("(the NMI was not sent: MonitorError: inject-nmi: inject-nmi is not for this machine)", lines)
        self.assertNotIn("AFTER NMI", "\n".join(lines))
        self.assertEqual(unread, ["the NMI: not sent, MonitorError: inject-nmi: inject-nmi is not for this machine"])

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

    def state(self, *more):
        with contextlib.redirect_stdout(io.StringIO()) as out, mock.patch.object(watch, "APART", 0), \
                mock.patch.object(watch, "NMI_WAIT", 0):
            code = watch.main(["state", "--vm", self.guest.vm, "--tag", "drill", "--proc", self.guest.proc, *more])
        return code, out.getvalue().splitlines()

    def test_a_report_held_whole_fails_for_what_the_monitor_did_not_give(self):
        """The drill's exit: a report printed for a reader is exit 0 whatever
        it holds, and one held whole is exit 1 with what is missing named."""
        code, said = self.state("--nmi", "--whole")
        self.assertEqual(code, 0, said)
        self.assertFalse([line for line in said if line.startswith("MISSING")])
        # QEMU refuses one command of the report, as a release that dropped it would.
        self.guest.refuses = {"query-blockstats"}
        code, said = self.state("--nmi", "--whole")
        self.assertEqual(code, 1)
        self.assertEqual(said[-2], "MISSING drill: drives: MonitorError: query-blockstats: query-blockstats is not "
                         "for this machine")
        self.assertTrue(said[-1].startswith("STATE drill: QEMU says the guest is `running`;"), said[-1])
        # Not held whole, the same report is a reader's.
        self.assertEqual(self.state("--nmi")[0], 0)
        # A monitor that does not answer: nothing read, no NMI sent, and no word of one.
        self.guest.refuses = set()
        self.guest.silent = True
        nmis = self.guest.nmis
        code, said = self.state("--nmi", "--whole")
        self.assertEqual(code, 1)
        self.assertEqual(self.guest.nmis, nmis)
        self.assertIn("MISSING drill: the monitor did not answer (MonitorError: the monitor closed the connection); "
                      "the NMI: not sent, QEMU did not say whether it runs the guest", said)
        self.assertEqual(said[-1], "STATE drill: QEMU's monitor did not answer.")
        self.assertEqual(self.state("--nmi")[0], 0)


class Rig(unittest.TestCase):
    """vm.sh run as the workflow runs it, the tools it calls stand-ins on
    PATH. `rigged` lays it out beside stand-ins for its own neighbours too:
    watch.py with the report's two waits taken out and a test's /proc, and
    the load and check (`../power-cut/client.py`)."""

    STAND_INS = {}
    # The watch as vm.sh calls it, the real one behind it.
    WATCH = """import sys
sys.path.insert(0, {here!r})
import watch
watch.APART = watch.NMI_WAIT = 0
sys.exit(watch.main(sys.argv[1:2] + ["--proc", {proc!r}] + sys.argv[2:]))
"""
    # The load acknowledges one write; the check says what $CHECK has it say.
    CLIENT = """import os, sys
args = sys.argv[1:]
cut = args[args.index("--cut") + 1]
if "load" in args:
    with open(os.path.join(args[args.index("--state") + 1], f"events-{cut}.jsonl"), "a") as f:
        f.write('{"ev": "ack"}\\n')
elif os.environ.get("CHECK") in ("fail", "fail-" + args[args.index("--label") + 1]):
    print("BAD single put 40001229 acknowledged and gone")
    print("BAD docs 40001229 was acknowledged and is gone")
    print("LOST 1 acknowledged writes gone, answered 96 to 96 ms before the cut")
    print(f"VERDICT cut {cut} {args[args.index('--label') + 1]} FAIL")
    sys.exit(1)
else:
    print(f"VERDICT cut {cut} {args[args.index('--label') + 1]} PASS")
"""
    HERE = os.path.dirname(os.path.abspath(__file__))

    def setUp(self):
        self.vm = tempfile.mkdtemp(prefix="w")
        self.addCleanup(shutil.rmtree, self.vm, ignore_errors=True)
        self.script = os.path.join(self.HERE, "vm.sh")
        self.bin = os.path.join(self.vm, "bin")
        os.mkdir(self.bin)
        for name, body in self.STAND_INS.items():
            path = os.path.join(self.bin, name)
            with open(path, "w") as f:
                f.write(f"#!/bin/sh\n{body}\n")
            os.chmod(path, 0o755)

    def rigged(self, proc):
        rig = os.path.join(self.vm, "rig")
        os.makedirs(os.path.join(rig, "windows-power-cut"))
        os.mkdir(os.path.join(rig, "power-cut"))
        self.script = os.path.join(rig, "windows-power-cut", "vm.sh")
        shutil.copy(os.path.join(self.HERE, "vm.sh"), self.script)
        shutil.copy(os.path.join(self.HERE, "ntfs.ps1"), os.path.join(rig, "windows-power-cut"))
        with open(os.path.join(rig, "windows-power-cut", "watch.py"), "w") as f:
            f.write(self.WATCH.format(here=self.HERE, proc=proc))
        with open(os.path.join(rig, "power-cut", "client.py"), "w") as f:
            f.write(self.CLIENT)

    def vm_sh(self, *args, vm=None, **env):
        env = dict(os.environ, VM=vm or self.vm, PATH=self.bin + os.pathsep + os.environ["PATH"],
                   GITHUB_STEP_SUMMARY=os.path.join(self.vm, "page.md"), PYTHONDONTWRITEBYTECODE="1", **env)
        return subprocess.run(["bash", self.script, *args], env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                              stderr=subprocess.STDOUT, timeout=120, text=True)

    def read(self, name, vm=None):
        with open(os.path.join(vm or self.vm, name)) as f:
            return f.read()


class Install(Rig):
    """vm.sh's side of an install that fails. The runs that pass never walk
    it, and it is what keeps a red run from being read as lost writes: the
    step exits 3 where a check exits 1, and the summary's page is headed by
    it, `NOT A CUT` beneath. QEMU is a stand-in that is gone the moment it
    is started, the wait's one ending that takes no time."""

    # Past the kernel's largest pid (2^22 on Linux, 99 999 on macOS): no
    # process has it, and none will while the test runs.
    GONE = (1 << 22) + 1
    STAND_INS = {
        "genisoimage": "exit 0",
        "qemu-img": "exit 0",
        "sshpass": "exit 1",
        "qemu-system-x86_64": 'while [ $# -gt 1 ]; do if [ "$1" = -pidfile ]; then echo "$GONE" > "$2"; fi; shift; done',
    }

    def test_an_install_that_fails_exits_3_and_says_not_a_cut(self):
        done = self.vm_sh("install", GONE=str(self.GONE))
        self.assertEqual(done.returncode, 3, done.stdout)
        said = [line for line in self.read("summary.txt").splitlines() if line.startswith("NOT A CUT")]
        self.assertEqual(len(said), 1, done.stdout)
        self.assertIn("the guest was not installed (the guest never ran a command", said[0])
        self.assertIn("says nothing of fennec-server", said[0])
        self.assertIn(f"::error title=The rig failed before any cut (no fennec code ran)::{said[0]}", done.stdout)
        self.assertIn("QEMU exited after 0s of install", done.stdout)
        self.assertFalse(os.path.exists(os.path.join(self.vm, "installed")))
        # The summary's page is headed by it, what ended the wait and `NOT A
        # CUT` beneath in the order they were said, and it is said once.
        done = self.vm_sh("summary")
        self.assertEqual(done.returncode, 0, done.stdout)
        head = self.read("page.md").split("```")[0].splitlines()
        self.assertEqual(head[0], "### The rig failed before any cut: this run says nothing of fennec-server")
        self.assertTrue(head[2].startswith("QEMU exited after 0s of install"), head)
        self.assertEqual(head[3], said[0])
        self.assertEqual(self.read("summary.txt").count("NOT A CUT"), 1)

    def test_an_install_the_runner_stopped_is_said_by_the_summary(self):
        """A step the runner's timeout ends leaves no line of its own."""
        with open(os.path.join(self.vm, "summary.txt"), "w") as f:
            f.write("TIMING iso_download=128s\n")
        open(os.path.join(self.vm, "install.begun"), "w").close()
        done = self.vm_sh("summary")
        self.assertEqual(done.returncode, 0, done.stdout)
        self.assertIn("NOT A CUT: the guest's install did not finish (its step was stopped or timed out)",
                      self.read("summary.txt"))
        self.assertTrue(self.read("page.md").startswith("### The rig failed before any cut"))

    def test_a_run_that_failed_before_the_install_is_not_sent_to_look_for_a_stall(self):
        """The ISO's link failing or its hash changed: no install began, and
        the page must not say one was stopped."""
        with open(os.path.join(self.vm, "summary.txt"), "w") as f:
            f.write("TIMING iso_download=128s\n")
        done = self.vm_sh("summary")
        self.assertEqual(done.returncode, 0, done.stdout)
        said = self.read("summary.txt")
        self.assertIn("NOT A CUT: the run failed before the guest's install began", said)
        self.assertIn("says nothing of fennec-server", said)
        self.assertNotIn("stopped or timed out", said)
        self.assertTrue(self.read("page.md").startswith("### The rig failed before any cut"))

    def test_a_run_whose_guest_installed_is_not_called_the_rigs(self):
        with open(os.path.join(self.vm, "summary.txt"), "w") as f:
            f.write("TIMING install_to_first_command=298s\nVERDICT cut 1 plain FAIL\n")
        open(os.path.join(self.vm, "installed"), "w").close()
        done = self.vm_sh("summary")
        self.assertEqual(done.returncode, 0, done.stdout)
        self.assertNotIn("NOT A CUT", self.read("summary.txt"))
        self.assertTrue(self.read("page.md").startswith("```\nTIMING install_to_first_command=298s"))


class Drill(Rig):
    """`vm.sh drill` over the stand-in for QEMU's monitor: green only for a
    report the monitor gave whole and an NMI sent and looked at after. The
    drill as it was passed with nothing read, and said of an NMI never sent
    that a healthy guest had not answered it."""

    def setUp(self):
        super().setUp()
        self.guest = Guest()
        self.addCleanup(self.guest.close)
        self.rigged(self.guest.proc)

    def drill(self):
        done = self.vm_sh("drill", vm=self.guest.vm)
        return done, self.read("summary.txt", self.guest.vm).splitlines()

    def test_a_healthy_guests_report_is_whole_and_its_nmi_answered(self):
        done, said = self.drill()
        self.assertEqual(done.returncode, 0, done.stdout)
        self.assertEqual(said, ["DRILL STATE drill: QEMU says the guest is `running`; over 0 s its 2 CPUs ran 0.0 "
                                "cpu-s (0 halted, 2 at the instruction they were at) and its drives completed 0 "
                                "I/Os. After an NMI the screen changed."])
        self.assertEqual(self.guest.nmis, 1)
        self.assertIn("::group::state-drill.txt", done.stdout)

    def test_a_healthy_guest_that_does_not_answer_the_nmi_is_said_and_no_failure(self):
        self.guest.answers_nmi = False
        done, said = self.drill()
        self.assertEqual(done.returncode, 0, done.stdout)
        self.assertEqual(self.guest.nmis, 1)
        self.assertEqual(len(said), 2, said)
        self.assertTrue(said[0].endswith("After an NMI the screen did not change."), said[0])
        self.assertTrue(said[1].startswith("DRILL a healthy guest did not answer the NMI with a screen of its own"))

    def test_a_monitor_that_does_not_answer_fails_the_drill_as_the_rigs_own(self):
        self.guest.silent = True
        done, said = self.drill()
        self.assertEqual(done.returncode, 3, done.stdout)
        self.assertEqual(self.guest.nmis, 0)
        self.assertEqual(len(said), 1, said)
        self.assertTrue(said[0].startswith("RIG the drill of the stall report failed: the monitor did not answer"),
                        said[0])
        self.assertIn("the NMI: not sent", said[0])
        self.assertIn("The cuts above stand: this failure is the rig's own, and says nothing of fennec-server.",
                      said[0])

    def test_a_command_qemu_no_longer_takes_fails_the_drill(self):
        for refused, missing in (("inject-nmi", "the NMI: not sent, MonitorError: inject-nmi:"),
                                 ("query-cpus-fast", "threads: MonitorError: query-cpus-fast:")):
            with self.subTest(refused):
                self.guest.refuses = {refused}
                with open(os.path.join(self.guest.vm, "summary.txt"), "w"):
                    pass
                done, said = self.drill()
                self.assertEqual(done.returncode, 3, done.stdout)
                self.assertEqual(len(said), 1, said)
                self.assertIn(f"RIG the drill of the stall report failed: {missing}", said[0])


class Cut(Rig):
    """A cut's check with the files the cut left taken out of the guest
    first (`take_files`): evidence, and no condition of the verdict it is
    evidence for. As it was, a guest's `tar` or a copy that failed ended the
    step with a check's exit 1, no server opened and no verdict said. QEMU
    is a process to kill, the guest a stand-in for sshpass. And a cut that
    loses the disk's cache (`lost_disk`): replay.py itself over a write log
    written here, the disk behind a stand-in for qemu-nbd."""

    STAND_INS = {
        # QEMU: a process, its pid in the file vm.sh reads it from.
        # One at a time, as the host's ports allow: a QEMU started beside a
        # live one fails, as its port forwards would.
        "qemu-system-x86_64": 'for p in $(cat "$VM/qemus" 2>/dev/null); do\n'
                              '    kill -0 "$p" 2>/dev/null && { echo "QEMU started beside a live one" >&2; exit 1; }\n'
                              'done\n'
                              'while [ $# -gt 1 ]; do if [ "$1" = -pidfile ]; then pidfile=$2; fi; shift; done\n'
                              'sleep 120 > /dev/null 2>&1 < /dev/null &\n'
                              'echo $! > "$pidfile"; echo $! >> "$VM/pids"; echo $! >> "$VM/qemus"',
        # qemu-img create, and what check and map say of an image.
        "qemu-img": 'case $1 in check) echo "No errors were found on the image." ;; map) echo "[]" ;; esac',
        # qemu-nbd --socket=S ... FILE: a disk on S for replay.py and
        # verify.py, gone when its one client is (`NBD`), holding what FILE
        # holds where the test wrote one.
        "qemu-nbd": 'for a; do case $a in --socket=*) s=${a#--socket=} ;; esac; f=$a; done\n'
                    'exec python3 -B "$VM/nbd.py" "$s" "$f"',
        # sshpass -p PW ssh|scp ...: the guest, by the command it is given.
        "sshpass": 'kind=$3; for last; do :; done\n'
                   'if [ "$kind" = scp ]; then\n'
                   '    [ "${SCP:-ok}" = ok ] || { echo "scp: Connection closed" >&2; exit 1; }\n'
                   '    cp "$VM/guest-files.tgz" "$last"; exit\n'
                   'fi\n'
                   'case $last in\n'
                   '    "echo ok") echo ok ;;\n'
                   '    "dir /b"*) printf "t.fennec\\r\\nt.fennec.lock\\r\\n" ;;\n'
                   '    tar*) [ "${TAR:-ok}" = ok ] || { echo "tar: files.tgz: Cannot write" >&2; exit 1; } ;;\n'
                   # ntfs.ps1 as the command line: what it was sent kept, and
                   # what NTFS would say of the files, or nothing.
                   '    "powershell -NoProfile -EncodedCommand "*)\n'
                   '        printf %s "${last##* }" | base64 -d | iconv -f UTF-16LE -t UTF-8 > "$VM/ntfs-sent.ps1"\n'
                   '        [ "${NTFS:-ok}" = ok ] || exit 1\n'
                   '        printf "FILE t.fennec 4096 bytes, created x, written x, File ID is 0x0000000000000000000b000000000173\\r\\n"\n'
                   '        printf "JOURNAL Next Usn         : 0x000000000017ff10\\r\\n"\n'
                   '        printf \'USN 1530320,"t.fennec",16,0x0000e103,"Rename: new name","12/6/2026 13:07:58"\\r\\n\' ;;\n'
                   '    *"--sync always") echo $$ >> "$VM/pids"; echo "opened: t.fennec, 5 collections"; exec sleep 120 ;;\n'
                   '    *"--http 127.0.0.1:0") echo "error: t.fennec: it is open already" ;;\n'
                   'esac',
        # /_health answers once the server has said `opened:`.
        "curl": 'if grep -q "^opened: " "$VM"/server-*.log 2>/dev/null; then printf 200; else printf 000; fi',
        # Linux's own, as far as vm.sh uses them: the tests run on macOS too.
        "setsid": 'exec "$@"',
        "timeout": 'shift; exec "$@"',
        "stat": 'wc -c < "$3" | tr -d " "',
    }

    # Listening before the name vm.sh waits for is there: a socket bound
    # and not yet listening refuses its client.
    NBD = """import os, sys
sys.path.insert(0, {shared!r})
import test_replay
image = None
if os.path.exists(sys.argv[2]):
    with open(sys.argv[2], "rb") as f:
        image = f.read()
disk = test_replay.Disk(sys.argv[1] + ".up", image)
os.rename(sys.argv[1] + ".up", sys.argv[1])
disk.join(60)
"""

    def setUp(self):
        super().setUp()
        self.rigged(os.path.join(self.vm, "proc"))
        os.mkdir(os.path.join(self.vm, "state"))
        for name, text in (("token", "t"), ("cur", os.path.join(self.vm, "disk.qcow2") + "\n")):
            with open(os.path.join(self.vm, name), "w") as f:
                f.write(text)
        # What the guest's tar makes of C:\d.
        files = os.path.join(self.vm, "d")
        os.mkdir(files)
        for name in ("t.fennec", "t.fennec.lock"):
            with open(os.path.join(files, name), "wb") as f:
                f.write(b"\0" * 4096)
        with tarfile.open(os.path.join(self.vm, "guest-files.tgz"), "w:gz") as tar:
            tar.add(files, arcname=".")
        # The QEMU the cut kills: this test's child, reaped as it dies, so
        # that vm.sh sees it gone whatever reaps orphans here.
        self.qemu = subprocess.Popen(["sleep", "120"], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
        threading.Thread(target=self.qemu.wait, daemon=True).start()
        with open(os.path.join(self.vm, "qemu.pid"), "w") as f:
            f.write(f"{self.qemu.pid}\n")
        self.addCleanup(self.stop)

    def stop(self):
        """The stand-ins the cut left running: the QEMU it booted, the server."""
        if self.qemu.poll() is None:
            self.qemu.kill()
        try:
            pids = [int(pid) for pid in self.read("pids").split()]
        except OSError:
            pids = []
        for pid in pids:
            with contextlib.suppress(OSError):
                os.kill(pid, 9)

    def cut(self, **env):
        done = self.vm_sh("cut", "3", "plain", "plain", SEED="1", WINDOW_LO="0", WINDOW_HI="0", **env)
        return done, self.read("summary.txt")

    def lost(self, *parts, nr, n=2, mode="lost", disk=None, verify=None, **env):
        """Cut 2, which loses the disk's cache too: replay.py as it is, over
        a write log of `parts` whose superblock counts `nr` entries, the
        file QEMU's blklogwrites left of the boot before; verify.py as it
        is, over that log and the image QEMU left, which holds `disk`
        (test_replay.image's), or what the log's writes up to its last flush
        leave, over a disk the boot began from of `BLANK`. `verify`: the
        text of a verify.py in place of the one there is."""
        for script in ("replay.py", "verify.py", "torn.py", "fua.py"):
            shutil.copy(os.path.join(SHARED, script), os.path.join(self.vm, "rig", "power-cut"))
        if verify is not None:
            with open(os.path.join(self.vm, "rig", "power-cut", "verify.py"), "w") as f:
                f.write(verify)
        with open(os.path.join(self.vm, "nbd.py"), "w") as f:
            f.write(self.NBD.format(shared=SHARED))
        with open(os.path.join(self.vm, f"log-{n}.bin"), "wb") as f:
            f.write(test_replay.superblock(nr) + b"".join(parts))
        if disk is None:
            image = os.path.join(self.vm, "replayed.bin")
            server = test_replay.Disk(os.path.join(self.vm, "replay.sock"))
            argv = sys.argv
            sys.argv = ["replay.py", os.path.join(self.vm, f"log-{n}.bin"), os.path.join(self.vm, "replay.sock")]
            try:
                with contextlib.redirect_stdout(io.StringIO()), contextlib.suppress(SystemExit):
                    test_replay.replay.main()
            finally:
                sys.argv = argv
            server.join(10)
            disk = bytes(server.disk)
        with open(os.path.join(self.vm, "disk.qcow2"), "wb") as f:
            f.write(disk)
        with open(os.path.join(self.vm, "base.qcow2"), "wb") as f:
            f.write(test_replay.image())
        with open(os.path.join(self.vm, f"base-{n}"), "w") as f:
            f.write(os.path.join(self.vm, "base.qcow2") + "\n")
        done = self.vm_sh("cut", str(n), mode, "plain", SEED="1", WINDOW_LO="0", WINDOW_HI="0", **env)
        # Every boot after a QEMU killed first: a step under `||` goes on
        # past a QEMU that failed to start, and checks the guest before it.
        self.assertNotIn("QEMU started beside a live one", done.stdout)
        return done, self.read("summary.txt")

    def kept(self):
        """What the cut kept of the files it left; what NTFS says of them is
        kept at every check (`ntfs`)."""
        return sorted(f for f in os.listdir(os.path.join(self.vm, "evidence")) if not f.startswith("ntfs-"))

    def ntfs(self):
        return sorted(f for f in os.listdir(os.path.join(self.vm, "evidence")) if f.startswith("ntfs-"))

    def test_a_cut_keeps_what_ntfs_says_of_the_files_it_left(self):
        """ntfs.ps1, its comments left out, is what the guest runs; what it
        says is kept and its files and last records are in the log."""
        done, said = self.cut()
        self.assertEqual(done.returncode, 0, done.stdout)
        self.assertIn("NTFS cut 3-plain: 1 journal records name t.fennec*, their last 12 below; t.fennec is "
                      "0x0000000000000000000b000000000173", said)
        self.assertIn('NTFS cut 3-plain: USN 1530320,"t.fennec",16,0x0000e103,"Rename: new name"', done.stdout)
        self.assertIn("TIMING cut3_plain_ntfs=", said)
        self.assertEqual(self.ntfs(), ["ntfs-3-plain.txt"])
        with open(os.path.join(self.HERE, "ntfs.ps1")) as f:
            script = "".join(line for line in f if not line.startswith("#"))
        self.assertEqual(self.read("ntfs-sent.ps1"), script)
        self.assertIn("fsutil usn readjournal C: csv", script)

    def test_what_ntfs_says_not_read_is_the_rigs_own_after_a_pass(self):
        """As files that do not come out: the verdict said, then exit 3."""
        done, said = self.cut(NTFS="fail")
        self.assertEqual(done.returncode, 3, done.stdout)
        first = said.index("RIG what NTFS says of the files cut 3-plain left was not read whole")
        verdict = said.index("VERDICT cut 3 plain PASS")
        last = said.index("RIG cut 3 passed its check, above, and the files it left, or what NTFS says of them, "
                          "were not taken out of the guest (3-plain-ntfs)")
        self.assertLess(first, verdict)
        self.assertLess(verdict, last)

    def test_a_cut_that_passes_keeps_no_file(self):
        done, said = self.cut()
        self.assertEqual(done.returncode, 0, done.stdout)
        self.assertIn("TIMING cut3_imaged=", said)
        self.assertIn("FILES cut 3 plain: t.fennec t.fennec.lock", said)
        self.assertIn("TIMING cut3_plain_files_out=", said)
        self.assertIn("VERDICT cut 3 plain PASS", said)
        self.assertNotIn("RIG", said)
        self.assertNotIn("KEPT", said)
        self.assertEqual(self.kept(), [])

    def test_a_cut_that_fails_keeps_the_files_it_left(self):
        done, said = self.cut(CHECK="fail")
        self.assertEqual(done.returncode, 1, done.stdout)
        self.assertIn("BAD single put 40001229 acknowledged and gone", said)
        self.assertIn("LOST 1 acknowledged writes gone, answered 96 to 96 ms before the cut", said)
        self.assertIn("VERDICT cut 3 plain FAIL", said)
        self.assertIn("KEPT the files cut 3-plain left, before the server opened them: "
                      "evidence/files-3-plain.tar.gz, ", said)
        self.assertNotIn("RIG", said)
        # What the image the kill left was, before its boot (`imaged`).
        self.assertIn("KEPT what places cut 3's loss: its plain image's check and map (no write log)", said)
        self.assertEqual(self.kept(), ["files-3-plain.tar.gz", "map-3.json.gz", "qcow-3.txt"])
        with open(os.path.join(self.vm, "evidence", "qcow-3.txt")) as f:
            self.assertEqual(f.read(), "No errors were found on the image.\nqemu-img check exited 0\n")

    def test_files_that_do_not_come_out_do_not_keep_the_check_from_running(self):
        """The verdict is said, and the step then fails as the rig's own."""
        done, said = self.cut(TAR="fail")
        self.assertEqual(done.returncode, 3, done.stdout)
        first = said.index("RIG the files cut 3-plain left were not taken out of the guest (the guest's tar failed)")
        verdict = said.index("VERDICT cut 3 plain PASS")
        last = said.index("RIG cut 3 passed its check, above, and the files it left, or what NTFS says of them, "
                          "were not taken out of the guest (3-plain): the verdict stands. This failure is the "
                          "rig's own, and says nothing of fennec-server.")
        self.assertLess(first, verdict)
        self.assertLess(verdict, last)
        self.assertNotIn("KEPT", said)
        self.assertEqual(self.kept(), [])

    def test_a_cut_that_fails_without_its_files_is_still_the_checks_failure(self):
        done, said = self.cut(SCP="fail", CHECK="fail")
        self.assertEqual(done.returncode, 1, done.stdout)
        self.assertIn("RIG the files cut 3-plain left were not taken out of the guest (the copy out of the guest "
                      "failed)", said)
        self.assertIn("BAD single put 40001229 acknowledged and gone", said)
        self.assertIn("VERDICT cut 3 plain FAIL", said)
        self.assertIn("KEPT nothing of the files cut 3-plain left: they did not come out of the guest", said)
        self.assertNotIn("passed its check", said)

    def test_an_archive_without_the_database_is_kept_as_what_came(self):
        with tarfile.open(os.path.join(self.vm, "guest-files.tgz"), "w:gz") as tar:
            tar.add(os.path.join(self.vm, "d", "t.fennec.lock"), arcname="./t.fennec.lock")
        done, said = self.cut()
        self.assertEqual(done.returncode, 3, done.stdout)
        self.assertIn("(the archive that came holds no t.fennec: ./t.fennec.lock ; what came is "
                      "evidence/files-3-plain.tar.gz.partial)", said)
        self.assertIn("VERDICT cut 3 plain PASS", said)
        self.assertEqual(self.kept(), ["files-3-plain.tar.gz.partial"])

    def test_a_lost_cut_whose_log_is_whole_checks_both_disks(self):
        r = test_replay
        done, said = self.lost(r.write(8, 8, 1), r.FLUSH, r.write(300, 4, 3), nr=3)
        self.assertEqual(done.returncode, 0, done.stdout)
        self.assertIn("REPLAY cut 2: 3 entries whole in the log (its superblock counted 3), 1 flushes; 1 writes", said)
        self.assertLess(said.index("VERDICT cut 2 plain PASS"), said.index("VERDICT cut 2 lost PASS"))
        self.assertNotIn("RIG", said)

    def test_a_lost_cut_whose_log_the_replay_refuses_is_the_rigs_own(self):
        """A megabyte's place never written, a torn entry and a flush beyond
        it, in a file QEMU wrote itself (test_replay.py's): no disk is
        rebuilt, and the cut ends as the rig's. As it was, `replay.py | tee`
        under `set -e` ended the step with a check's exit 1 and no line in
        the summary but the cut's own."""
        r = test_replay
        torn = r.head(500, 2048, 0) + r.data(6, 256) + bytes(1792 * r.S)
        done, said = self.lost(r.write(8, 8, 1), r.FLUSH, r.never(1 + 2048), torn, r.write(300, 4, 3), r.FLUSH, nr=6)
        self.assertEqual(done.returncode, 3, done.stdout)
        self.assertIn("RIG cut 2: could not rebuild the disk as of its last flush: the place of entry 3, sector 11 of "
                      "the log, was never written and a flush is among the 3 entries beyond it", said)
        self.assertIn("; the rig's failure, not the server's; nothing replayed. Neither disk of this cut was checked. "
                      "This failure is the rig's own, and says nothing of fennec-server.", said)
        self.assertNotIn("VERDICT", said)
        self.assertNotIn("REPLAY cut 2:", said)
        self.assertIn("REPLAY could not rebuild the disk as of its last flush", self.read("replay-2.log"))

    def test_a_replay_that_ends_before_it_reads_its_log_is_the_rigs_own_too(self):
        """A qemu-nbd that left its socket and is gone: the replay ends at
        its first word to it, with nothing of its own to quote."""
        with open(os.path.join(self.bin, "qemu-nbd"), "w") as f:
            # Its socket by its option wherever it stands: `held`'s calls
            # put --read-only first, and a socket of that name in the cwd.
            f.write('#!/bin/sh\nfor a; do case $a in --socket=*) s=${a#--socket=} ;; esac; done\n'
                    'exec python3 -c "import socket, sys; socket.socket(socket.AF_UNIX).bind(sys.argv[1])" "$s"\n')
        done, said = self.lost(test_replay.write(8, 8, 1), test_replay.FLUSH, nr=2)
        self.assertEqual(done.returncode, 3, done.stdout)
        self.assertIn("RIG cut 2: replay.py failed before it read the log. Neither disk of this cut was checked.", said)
        self.assertNotIn("VERDICT", said)

    def test_a_lost_cut_holds_its_plain_disk_to_its_log_before_any_boot(self):
        r = test_replay
        done, said = self.lost(r.write(8, 8, 1), r.FLUSH, r.write(300, 4, 3), nr=3)
        self.assertEqual(done.returncode, 0, done.stdout)
        self.assertIn("VERIFY cut 2: HELD: 1 writes up to the log's last flush (entry 2 of 3 whole, 1 flushes) leave 8 "
                      "sectors (0.0 MB) the image must hold; every one is there", said)
        self.assertIn("TIMING cut2_verify=", said)
        self.assertIn("UNFLUSHED cut 2: 1 writes logged after the last flush: 0 on the image whole, 0 in part, 1 not "
                      "at all", said)
        self.assertLess(said.index("VERIFY cut 2: HELD"), said.index("FILES cut 2 plain"))
        self.assertNotIn("KEPT", said)
        self.assertEqual(self.kept(), [])
        self.assertFalse(os.path.exists(os.path.join(self.vm, "log-2.bin")))

    def test_a_plain_disk_without_a_write_its_guest_flushed_is_the_rigs(self):
        """Both disks checked and both pass: the image QEMU left is what
        failed, and the step is the rig's, with what places it kept."""
        r = test_replay
        done, said = self.lost(r.write(8, 8, 1), r.FLUSH, r.write(300, 4, 3), nr=3, disk=r.image())
        self.assertEqual(done.returncode, 3, done.stdout)
        self.assertIn("VERIFY cut 2: MISSING: ", said)
        self.assertIn("DIFFER cut 2: disk sector 8 +8: last written by entry 1 (the 2nd write from the log's end, "
                      "1 flushes after it); the image holds before", said)
        self.assertLess(said.index("VERDICT cut 2 plain PASS"), said.index("VERDICT cut 2 lost PASS"))
        self.assertIn("RIG cut 2: the disk QEMU left lacks writes its guest flushed (VERIFY, above), so the plain "
                      "disk's verdict says nothing of fennec-server; the disk as of the last flush, rebuilt from the "
                      "log, passed its check.", said)
        self.assertIn("TAIL cut 2: kept 0 MiB of the log's 0 MiB, from entry 1 of the log's 3 places", said)
        self.assertIn("TIMING cut2_placed=", said)
        self.assertNotIn("was not held to its write log", said)
        # verify.py's whole output in the step's log, the summary's first lines.
        self.assertIn("\nDIFFER disk sector 8 +8: last written by entry 1", done.stdout)
        self.assertEqual(self.kept(), ["log-tail-2.bin.gz", "map-2.json.gz", "qcow-2.txt", "verify-2.log"])
        self.assertFalse(os.path.exists(os.path.join(self.vm, "log-2.bin")))

    def test_a_disk_as_of_the_flush_that_fails_beside_it_is_the_checks(self):
        r = test_replay
        done, said = self.lost(r.write(8, 8, 1), r.FLUSH, nr=2, disk=r.image(), CHECK="fail-lost")
        self.assertEqual(done.returncode, 1, done.stdout)
        self.assertIn("the disk as of the last flush, rebuilt from the log, failed its check, above.", said)

    def test_a_disk_as_of_the_flush_that_fails_beside_a_plain_disk_held_is_the_checks(self):
        """What a lost cut is for: the plain disk held to its log and
        passing, the disk as of the flush failing."""
        r = test_replay
        done, said = self.lost(r.write(8, 8, 1), r.FLUSH, nr=2, CHECK="fail-lost")
        self.assertEqual(done.returncode, 1, done.stdout)
        self.assertIn("VERIFY cut 2: HELD", said)
        self.assertLess(said.index("VERDICT cut 2 plain PASS"), said.index("VERDICT cut 2 lost FAIL"))
        self.assertNotIn("RIG", said)

    def test_a_verify_that_dies_finds_no_write_missing(self):
        """Python ends a script that raises with exit 1, which is also
        verify.py's word for a flushed write missing: only its `VERIFY
        MISSING` line is read as one. As it was, a plain disk that failed
        beside a lost one that passed -- both real losses' shape -- read as
        the rig's, exit 3."""
        r = test_replay
        done, said = self.lost(r.write(8, 8, 1), r.FLUSH, nr=2, CHECK="fail-plain",
                               verify="raise SystemExit('Traceback: verify.py fell over')\n")
        self.assertEqual(done.returncode, 1, done.stdout)
        self.assertIn("VERIFY cut 2: verify.py said nothing, exit 1", said)
        self.assertLess(said.index("VERDICT cut 2 plain FAIL"), said.index("VERDICT cut 2 lost PASS"))
        self.assertNotIn("lacks writes its guest flushed", said)

    def test_a_lost_cut_whose_plain_disk_fails_checks_its_lost_disk_too(self):
        """As it was, the plain disk's failure ended the step: run
        47655139461's disk as of its last flush was never checked."""
        r = test_replay
        done, said = self.lost(r.write(8, 8, 1), r.FLUSH, nr=2, CHECK="fail-plain")
        self.assertEqual(done.returncode, 1, done.stdout)
        self.assertLess(said.index("VERDICT cut 2 plain FAIL"), said.index("VERDICT cut 2 lost PASS"))
        self.assertIn("2-plain: BODIES of the 1 gone writes the check names: 0 in the log ahead of its last flush, "
                      "0 after it only, 1 in no entry", said)
        self.assertIn("KEPT what places cut 2's loss: evidence/verify-2.log, log-tail-2.bin.gz", said)
        self.assertEqual(self.kept(), ["bodies-2-plain.txt", "files-2-plain.tar.gz", "log-tail-2.bin.gz",
                                       "map-2.json.gz", "qcow-2.txt", "verify-2.log"])
        self.assertNotIn("RIG", said)
        self.assertFalse(os.path.exists(os.path.join(self.vm, "log-2.bin")))

    def test_a_logged_plain_cut_that_fails_checks_its_disk_as_of_the_flush(self):
        r = test_replay
        done, said = self.lost(r.write(8, 8, 1), r.FLUSH, nr=2, n=3, mode="plain", CHECK="fail-plain")
        self.assertEqual(done.returncode, 1, done.stdout)
        self.assertIn("VERIFY cut 3: HELD", said)
        self.assertLess(said.index("VERDICT cut 3 plain FAIL"), said.index("REPLAY cut 3:"))
        self.assertLess(said.index("REPLAY cut 3:"), said.index("VERDICT cut 3 lost PASS"))
        self.assertIn("3-plain: BODIES of the 1 gone writes", said)
        self.assertIn("\nBODY docs 40001229: in no entry of the log", done.stdout)

    def test_a_logged_plain_cut_that_fails_and_whose_log_the_replay_refuses_is_the_checks(self):
        """The plain disk was checked, and failed: a log replay.py refuses
        leaves that failure unplaced, never the rig's, and what places it is
        kept all the same. As it was, the cut ended as the rig's, exit 3,
        saying neither disk was checked, and kept only the files."""
        r = test_replay
        torn = r.head(500, 2048, 0) + r.data(6, 256) + bytes(1792 * r.S)
        done, said = self.lost(r.write(8, 8, 1), r.FLUSH, r.never(1 + 2048), torn, r.write(300, 4, 3), r.FLUSH, nr=6,
                               n=3, mode="plain", disk=r.image((8, 8, 1), (500, 256, 6), (756, 1792, 0), (300, 4, 3)),
                               CHECK="fail-plain")
        self.assertEqual(done.returncode, 1, done.stdout)
        self.assertIn("VERDICT cut 3 plain FAIL", said)
        self.assertIn("UNPLACED cut 3: the disk as of the last flush was not rebuilt, and nothing holds its plain "
                      "disk's failed check, above, to one: could not rebuild the disk as of its last flush", said)
        self.assertNotIn("Neither disk", said)
        self.assertNotIn("RIG", said)
        self.assertNotIn("VERDICT cut 3 lost", said)
        self.assertIn("KEPT what places cut 3's loss", said)
        self.assertIn("verify-3.log", self.kept())
        self.assertFalse(os.path.exists(os.path.join(self.vm, "log-3.bin")))

    def test_a_plain_cut_missing_a_write_whose_check_fails_checks_its_disk_as_of_the_flush(self):
        r = test_replay
        done, said = self.lost(r.write(8, 8, 1), r.FLUSH, nr=2, n=3, mode="plain", disk=r.image(), CHECK="fail-plain")
        self.assertEqual(done.returncode, 3, done.stdout)
        self.assertIn("VERIFY cut 3: MISSING", said)
        self.assertIn("RIG cut 3: the disk QEMU left lacks writes its guest flushed (VERIFY, above), so the plain "
                      "disk's verdict says nothing of fennec-server; the disk as of the last flush, rebuilt from the "
                      "log, passed its check.", said)

    def test_a_log_verify_cannot_read_is_the_rigs_after_a_pass(self):
        r = test_replay
        done, said = self.lost(r.write(8, 8, 1), r.FLUSH, r.data(7, 1), nr=2, n=3, mode="plain", disk=r.image())
        self.assertEqual(done.returncode, 3, done.stdout)
        self.assertIn("VERIFY cut 3: could not hold the disk to its log: sector 11 of the log", said)
        self.assertIn("VERDICT cut 3 plain PASS", said)
        self.assertIn("RIG cut 3 passed its checks, above, and its plain disk was not held to its write log", said)

if __name__ == "__main__":
    unittest.main()
