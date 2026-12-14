#!/usr/bin/env python3
"""deploy/systemd/'s units under a real systemd: two machines in Docker,
each booting systemd, the units and environment files installed as
deploy/RUNBOOK.md installs them, and every one started.

    make deploy-check                 # builds the image, then runs this
    python3 deploy/test/units.py      # the image built already (UNITS_IMAGE)

    m1: fennec-global, fennec-router (eu), fennec-node (eu-a, zone eu-1),
        fennec-archive@eu-b, cloudflared, and fennec-archive@eu-a's standby
    m2: fennec-global-standby, fennec-router-standby, fennec-node (eu-b, zone
        eu-2), fennec-archive@eu-a
    bucket: SeaweedFS, the S3-compatible store the archivers write

What it holds:
  - `systemd-analyze verify` passes every unit, quietly;
  - each starts under its sandbox, and the deployment works through it: a
    region, two nodes and a tenant made through the global router, rows
    written through the router and its standby, a compact (a file renamed
    under the system call filter), a vector graph checkpointed at the stop;
  - no token is on any process's command line (`ps`), and no other user --
    another role's among them -- reads one out of /proc/<pid>/environ;
  - each runs as its role's user; LimitNOFILE and TasksMax reach the
    process; /proc/meminfo reads in the node's namespace (the compact
    before a file outgrows the page cache asks it); `systemd-analyze
    security` puts each fennecdb unit at 2.0 or below;
  - a stop syncs the node within its timeout and exits clean, and the data
    are there after the start; the archiver writes the node's root into the
    bucket itself, its images' scratch in its state directory, while rows
    are written to its tenant as fast as it takes them -- the root sealed,
    verified and restored with the key the unit hands it, refused without
    it -- and stops clean; the same unit on the other machine waits as a
    standby and takes the root once the first stops; given another address
    of the node it refuses and stays stopped (exit 2), and goes on once
    told the node moved, as the runbook does it; the tunnel finds its
    credentials (cloudflared is a stand-in:
    deploy/test/stub.py; its rules are deploy/test/ingress.py's);
  - the runbook's router promotion, by the units: the standby promoted, its
    unit switched, the old router back as its standby.

Every container and the network carry the run's label and are removed at
the end. The standard library alone.
"""

import json
import os
import re
import secrets
import shlex
import subprocess
import sys
import time

IMAGE = os.environ.get("UNITS_IMAGE", "fennec-kit-systemd")
HERE = os.path.dirname(os.path.abspath(__file__))
DEPLOY = os.path.dirname(HERE)
RUN = "funits-" + secrets.token_hex(3)
LABEL = f"fennec-units={RUN}"
NET = RUN
T0 = time.monotonic()

TOKENS = {
    "data": secrets.token_hex(16),
    "admin-eu-a": secrets.token_hex(16),
    "admin-eu-b": secrets.token_hex(16),
    "repl": secrets.token_hex(16),
    "root": secrets.token_hex(16),
    "dirs": secrets.token_hex(16),
    "entry": secrets.token_hex(16),
}

FENNEC_UNITS = ["fennec-node.service", "fennec-router.service", "fennec-router-standby.service",
               "fennec-global.service", "fennec-global-standby.service"]


class Failed(Exception):
    pass


def say(msg):
    print(f"[{time.monotonic() - T0:6.1f}s] {msg}", flush=True)


def check(ok, msg):
    if not ok:
        raise Failed(msg)


def docker(*args, check_=True, timeout=180, input=None):
    p = subprocess.run(["docker", *args], capture_output=True, text=True, timeout=timeout, input=input)
    if check_ and p.returncode != 0:
        raise Failed(f"docker {' '.join(args[:4])}: {(p.stderr or p.stdout).strip()[-3000:]}")
    return p


def sh(m, script, check_=True, timeout=180):
    """A shell script run as root on machine `m`; its stdout."""
    p = docker("exec", f"{RUN}-{m}", "sh", "-c", script, check_=False, timeout=timeout)
    if check_ and p.returncode != 0:
        raise Failed(f"on {m}: {script}\n{(p.stdout + p.stderr).strip()[-3000:]}")
    return p.stdout


def ask(m, method, url, envkey="", body=None):
    """An HTTP request from `m`, its token read there out of an env file."""
    args = ["exec", f"{RUN}-{m}", "python3", "/kit/test/ask.py", method, url, envkey]
    if body is not None:
        args.append(body if isinstance(body, str) else json.dumps(body))
    p = docker(*args, check_=False)
    if p.returncode != 0:
        return 0, p.stderr
    status, _, rest = p.stdout.partition("\n")
    return int(status), rest.strip()


def until(ok, what, within=60.0):
    end = time.monotonic() + within
    while time.monotonic() < end:
        got = ok()
        if got:
            return got
        time.sleep(0.2)
    raise Failed(f"waited {within} s for {what}")


def active(m, unit):
    return sh(m, f"systemctl is-active {unit} || true").strip()


def journal(m, unit):
    return sh(m, f"journalctl -u {unit} --no-pager -o cat || true")


def show(m, unit, prop):
    return sh(m, f"systemctl show -p {prop} --value {unit}").strip()


# ---------------------------------------------------------------- machines


def boot(m):
    docker("run", "-d", "--name", f"{RUN}-{m}", "--label", LABEL, "--privileged",
           "--cgroupns=private", "--network", NET, "--network-alias", m, "--hostname", m, IMAGE)
    docker("cp", DEPLOY + "/.", f"{RUN}-{m}:/kit")
    until(lambda: sh(m, "systemctl is-system-running 2>/dev/null || true").strip() in ("running", "degraded"),
          f"{m}'s systemd to boot")


def envfile(name, values):
    """deploy/env/<name> with the test's values in place of the examples'."""
    text = open(os.path.join(DEPLOY, "env", name)).read()
    for key, value in values.items():
        text, n = re.subn(rf"^{key}=.*$", f"{key}={value}", text, flags=re.M)
        check(n == 1, f"{name} has no {key} line")
    return text


def install(m, files):
    """The units, the user, the environment files (0600, root's) and the
    stand-ins, as the runbook installs them."""
    sh(m, "mkdir -p /etc/sysusers.d /etc/fennecdb /etc/cloudflared /usr/local/share/doc/fennecdb && "
          "cp /kit/systemd/fennecdb.sysusers /etc/sysusers.d/fennecdb.conf && systemd-sysusers && "
          "cp /kit/systemd/*.service /etc/systemd/system/ && "
          "cp /kit/RUNBOOK.md /usr/local/share/doc/fennecdb/ 2>/dev/null; "
          "install -m 0755 /kit/test/stub.py /usr/bin/cloudflared")
    for path, text in files.items():
        # Secrets 0600 root's; cloudflared's config, which names none, is
        # read by its DynamicUser and so 0644, as the unit says.
        mode = "0644" if path.endswith("config.yml") else "0600"
        docker("exec", "-i", f"{RUN}-{m}", "sh", "-c", f"cat > {path} && chmod {mode} {path}", input=text)
    sh(m, "systemctl daemon-reload")


def node_env(name):
    return envfile("node.env", {
        "FENNEC_LISTEN": "0.0.0.0:8081",
        "FENNEC_HTTP_TOKEN": TOKENS["data"],
        "FENNEC_ADMIN_TOKEN": TOKENS[f"admin-{name}"],
        "FENNEC_REPLICATION_TOKEN": TOKENS["repl"],
    })


def router_env(primary):
    return envfile("router.env", {
        "FENNEC_LISTEN": "0.0.0.0:8090",
        "FENNEC_REGION": "eu",
        "FENNEC_GLOBAL": "http://m1:8091,http://m2:8091",
        "FENNEC_LEASE": "5",
        "FENNEC_UPSTREAM_TIMEOUT": "10",
        "FENNEC_PRIMARY": f"http://{primary}:8090",
        "FENNEC_SHARD_TOKEN": TOKENS["root"],
        "FENNEC_SHARD_REPLICATION_TOKEN": TOKENS["dirs"],
        "FENNEC_SHARD_ENTRY_TOKEN": TOKENS["entry"],
        "FENNEC_ROUTER_FLAGS": "--http-cors https://app.example.com",
    })


def global_env():
    return envfile("global.env", {
        "FENNEC_LISTEN": "0.0.0.0:8091",
        "FENNEC_UPSTREAM_TIMEOUT": "10",
        "FENNEC_PRIMARY": "http://m1:8091",
        "FENNEC_SHARD_TOKEN": TOKENS["root"],
        "FENNEC_SHARD_REPLICATION_TOKEN": TOKENS["dirs"],
        "FENNEC_SHARD_ENTRY_TOKEN": TOKENS["entry"],
        "FENNEC_GLOBAL_FLAGS": "--default-region eu",
    })


def archive_env():
    return envfile("archive.env", {"FENNEC_REPLICATION_TOKEN": TOKENS["repl"]})


# SeaweedFS, as .github/workflows/s3-compat.yml pins it: the bucket the
# archivers write, on the run's network as `bucket`, its S3 API checking
# signatures with a key pair of the run's.
SEAWEEDFS = ("chrislusf/seaweedfs:4.57@sha256:"
             "ac75168c58bd25cb9a01ae7e41647373c53a20894ed5696f3aa2d17f12a29e6f")
S3_KEY = ("fennec" + secrets.token_hex(8), secrets.token_hex(20))
BUCKET = "fennecdb-archive"


def store():
    """SeaweedFS started, and the bucket made in it by its own shell."""
    identities = json.dumps({"identities": [{"name": "fennec", "credentials": [
        {"accessKey": S3_KEY[0], "secretKey": S3_KEY[1]}], "actions": ["Admin", "Read", "List", "Write"]}]})
    docker("run", "-d", "--name", f"{RUN}-bucket", "--label", LABEL, "--network", NET,
           "--network-alias", "bucket", "--entrypoint", "sh", SEAWEEDFS, "-c",
           f"printf '%s' '{identities}' > /tmp/s3.json && "
           "exec weed server -s3 -s3.config=/tmp/s3.json -dir=/data", timeout=600)

    def made():
        docker("exec", f"{RUN}-bucket", "sh", "-c", f"echo 's3.bucket.create -name {BUCKET}' | weed shell",
               check_=False)
        listed = docker("exec", f"{RUN}-bucket", "sh", "-c", "echo 's3.bucket.list' | weed shell", check_=False)
        return BUCKET in listed.stdout
    until(made, "SeaweedFS to make the bucket", within=120)


def archive_s3_env():
    return envfile("archive-s3.env", {
        "FENNEC_ARCHIVE_BUCKET": f"{BUCKET}/eu",
        "AWS_ENDPOINT_URL_S3": "http://bucket:8333",
        "AWS_ACCESS_KEY_ID": S3_KEY[0],
        "AWS_SECRET_ACCESS_KEY": S3_KEY[1],
    })


def archive_node_env(machine):
    return envfile("archive-node.env", {"FENNEC_NODE_URL": f"http://{machine}:8081"})


def start(m, unit):
    sh(m, f"systemctl enable --now {unit}", check_=False)
    try:
        until(lambda: active(m, unit) == "active" and (
            "listening on: http://" in journal(m, unit)
            or not unit.startswith(("fennec-node", "fennec-router", "fennec-global"))),
            f"{unit} on {m} to start", within=30)
    except Failed as e:
        status = sh(m, f"systemctl status {unit} --no-pager -l || true")
        raise Failed(f"{e}\n{status}\n{journal(m, unit)[-3000:]}")


# ------------------------------------------------------------------- steps


def verify_units():
    """`systemd-analyze verify` over every unit, templates by an instance:
    exit 0 and nothing said about any of ours."""
    units = FENNEC_UNITS + ["fennec-archive@eu-a.service", "cloudflared.service"]
    p = docker("exec", f"{RUN}-m2", "systemd-analyze", "verify", *units, check_=False)
    said = [l for l in (p.stdout + p.stderr).splitlines()
            if any(u.split("@")[0].split(".")[0] in l for u in units)]
    check(p.returncode == 0 and not said, f"systemd-analyze verify: exit {p.returncode}\n" + "\n".join(said))
    say(f"systemd-analyze verify: {len(units)} units, nothing to say")


def wire_up():
    s, b = ask("m1", "PUT", "http://m1:8091/_shard/regions/eu", "/etc/fennecdb/global.env:FENNEC_SHARD_TOKEN",
               {"routers": ["http://m1:8090", "http://m2:8090"]})
    check(s == 200, f"region eu: {s} {b}")
    for m in ["m1", "m2"]:
        until(lambda: '"name":"eu"' in ask(m, "GET", f"http://{m}:8090/_shard/regions",
                                            "/etc/fennecdb/router.env:FENNEC_SHARD_TOKEN")[1],
              f"{m}'s router to hear of region eu")
    for name, m, zone in [("eu-a", "m1", "eu-1"), ("eu-b", "m2", "eu-2")]:
        s, b = ask("m1", "PUT", f"http://m1:8091/_shard/nodes/{name}", "/etc/fennecdb/global.env:FENNEC_SHARD_TOKEN",
                   {"addr": f"{m}:8081", "token": TOKENS[f"admin-{name}"], "region": "eu", "zone": zone})
        check(s in (200, 201), f"node {name}: {s} {b}")
    s, b = ask("m1", "PUT", "http://m1:8091/_shard/tenants/acme", "/etc/fennecdb/global.env:FENNEC_SHARD_TOKEN",
               {"region": "eu", "schema": "create collection notes (n int, title text, e vector<2> @hnsw(cosine))"})
    check(s == 201 and "replica_on" in b, f"tenant acme: {s} {b}")
    until(lambda: "fennec_router_following 1" in ask("m2", "GET", "http://m2:8091/_metrics",
                                                     "/etc/fennecdb/global.env:FENNEC_SHARD_TOKEN")[1],
          "the global standby to follow")
    say(f"wired up through the global router: region eu, nodes eu-a and eu-b, tenant acme ({b})")


def write(m, first, n):
    for i in range(first, first + n):
        s, b = ask(m, "POST", f"http://{m}:8090/t/acme/query", "/etc/fennecdb/node.env:FENNEC_HTTP_TOKEN",
                   {"query": "put notes {id: $1, n: $1, e: $2}", "params": [i, [1.0, i / 100]]})
        check(200 <= s < 300, f"a write through {m}'s router: {s} {b}")


def count(m, port=8090):
    """The rows of the test's own ids (under 1000; the writes beside the
    bucket sync take ids from 1000) through `m`'s router, or None while it
    does not answer 200 -- a node just started holds no lease until the
    router's next round."""
    s, b = ask(m, "POST", f"http://{m}:{port}/t/acme/query", "/etc/fennecdb/node.env:FENNEC_HTTP_TOKEN",
               {"query": "get notes select count() as c where id < 1000"})
    return json.loads(b)[0]["c"] if s == 200 else None


ROLES = {"fennec-node": "fennec-node", "fennec-router": "fennec-router", "fennec-router-standby": "fennec-router",
         "fennec-global": "fennec-router", "fennec-global-standby": "fennec-router",
         "fennec-archive@eu-a": "fennec-archive", "fennec-archive@eu-b": "fennec-archive"}
USERS = ["nobody", "fennec-node", "fennec-router", "fennec-archive"]


def secrets_kept():
    """No token on any command line; no other user reads the environment."""
    for m in ["m1", "m2"]:
        args = sh(m, "ps -eo args")
        for name, t in TOKENS.items():
            check(t not in args, f"token {name} is on a command line on {m}:\n{args}")
        for unit, role in ROLES.items():
            pid = sh(m, f"systemctl show -p MainPID --value {unit} 2>/dev/null || echo 0").strip()
            if pid in ("", "0"):
                continue
            check(show(m, unit, "User") == role, f"{unit} runs as {show(m, unit, 'User')}, not {role}")
            # Every other role's user too: a process reads the environment
            # of its own user's processes, ProtectProc or not, so the roles
            # sharing a machine are users of their own.
            for user in USERS:
                if user == role:
                    continue
                out = sh(m, f"setpriv --reuid={user} --regid={'nogroup' if user == 'nobody' else user} "
                            f"--init-groups cat /proc/{pid}/environ >/dev/null 2>&1 && echo READ || echo REFUSED")
                check(out.strip() == "REFUSED", f"{user} read {unit}'s environment on {m}")
        # The secrets' files, the bucket's keys among them.
        modes = sh(m, "stat -c '%a %U %n' /etc/fennecdb/*.env /etc/fennecdb/*.key")
        check(all(l.startswith("600 root") for l in modes.splitlines()), f"env files on {m}:\n{modes}")
    say("no token on a command line, each unit its role's user, no environment readable by another user "
        "or role, env files and archive key 0600 root's")


def limits_and_exposure():
    pid = sh("m1", "systemctl show -p MainPID --value fennec-node").strip()
    lim = sh("m1", f"grep 'Max open files' /proc/{pid}/limits")
    check("65536" in lim, f"the node's LimitNOFILE: {lim}")
    check(show("m1", "fennec-node", "TasksMax") == "16384", "the node's TasksMax")
    # ProcSubset=pid took /proc/meminfo away, and with it the room the page
    # cache has (cache::room): the compact before a file outgrows it was off.
    meminfo = sh("m1", f"nsenter -t {pid} -m head -1 /proc/meminfo || true")
    check(meminfo.startswith("MemTotal:"), f"/proc/meminfo in the node's namespace: {meminfo!r}")
    scores = {}
    for m, units in [("m1", ["fennec-node", "fennec-router", "fennec-global", "fennec-archive@eu-b"]),
                     ("m2", ["fennec-router-standby", "fennec-global-standby", "fennec-archive@eu-a"])]:
        for u in units:
            out = sh(m, f"systemd-analyze security {u}.service --no-pager | tail -1")
            score = float(re.search(r"level for .*: ([0-9.]+)", out).group(1))
            scores[u] = score
            check(score <= 2.0, f"{u}'s exposure {score}: {out}")
    say("LimitNOFILE 65536 and TasksMax 16384 on the node, /proc/meminfo readable in its namespace; exposure "
        + ", ".join(f"{u} {s}" for u, s in scores.items()))


def node_stop_and_start():
    began = time.monotonic()
    sh("m1", "systemctl stop fennec-node", timeout=200)
    took = time.monotonic() - began
    j = journal("m1", "fennec-node")
    check("shutting down: " in j and "open tenant(s) synced" in j, f"the node's stop said:\n{j[-2000:]}")
    result = show("m1", "fennec-node", "Result")
    status = show("m1", "fennec-node", "ExecMainStatus")
    check(result == "success", f"the node's stop: Result={result} ExecMainStatus={status}")
    start("m1", "fennec-node")
    say(f"the node stopped in {took:.2f} s (timeout 120), synced, exit {status}, and started again")


# A shell on an archiver's machine that reaches the bucket as the unit does:
# its environment from the unit's files, the key the unit is handed.
S3_ENV = "set -a && . /etc/fennecdb/archive-s3.env && set +a && "
S3 = S3_ENV + "FENNEC_KEY_FILE=/etc/fennecdb/archive.key "
ROOT = f"s3://{BUCKET}/eu/eu-a"


def restored_rows():
    """acme's rows as `fennec restore --tenants` brings them back from the
    bucket, -1 where it brought none."""
    sh("m2", "rm -rf /tmp/restored")
    sh("m2", S3 + f"fennec restore --tenants {ROOT} /tmp/restored >/dev/null 2>&1 || true")
    n = sh("m2", "fennec /tmp/restored/acme.fennec -c 'get notes select count() as c' 2>&1 || true")
    m_ = re.search(r"\d+", n)
    return int(m_.group(0)) if m_ else -1


def every_row(m):
    """acme's rows through `m`'s router, the writes beside the archiver's
    among them."""
    s, b = ask(m, "POST", f"http://{m}:8090/t/acme/query", "/etc/fennecdb/node.env:FENNEC_HTTP_TOKEN",
               {"query": "get notes select count() as c"})
    check(s == 200, f"acme's rows: {s} {b}")
    return json.loads(b)[0]["c"]


def archive_checks():
    unit = "fennec-archive@eu-a"
    until(lambda: "holding generation" in journal("m2", unit), "the archiver of eu-a to hold its root")
    until(lambda: "acme:" in sh("m2", S3 + f"fennec verify --tenants {ROOT} 2>&1 || true"),
          "the root of eu-a to hold acme's line")
    # The images' scratch is the state directory's, not PrivateTmp's.
    pid = sh("m2", f"systemctl show -p MainPID --value {unit}").strip()
    env = sh("m2", f"tr '\\0' '\\n' < /proc/{pid}/environ")
    check("TMPDIR=/var/lib/fennecdb/archive/eu-a" in env.splitlines(), "the archiver's TMPDIR is not its state directory")
    # The root is sealed: verified with the key, refused without it.
    without = docker("exec", f"{RUN}-m2", "sh", "-c", S3_ENV + f"fennec verify --tenants {ROOT}", check_=False)
    check(without.returncode != 0, "a sealed root verified without its key")
    # Rows of 64 KB written as fast as the tenant takes them, the archiver
    # putting them meanwhile; then every one of them restored from the
    # bucket.
    writer = subprocess.Popen(
        ["docker", "exec", f"{RUN}-m1", "python3", "/kit/test/writes.py", "http://m1:8090/t/acme/query",
         "/etc/fennecdb/node.env:FENNEC_HTTP_TOKEN", "/tmp/stop-writes", "120", "1000"],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    try:
        time.sleep(5)
    finally:
        sh("m1", "touch /tmp/stop-writes", check_=False)
        out, err = writer.communicate(timeout=60)
    check(writer.returncode == 0 and int(out.strip() or 0) > 10, f"the writes beside the archiver: {out} {err}")
    live = every_row("m1")
    until(lambda: restored_rows() == live, f"the bucket's root to restore acme's {live} rows")
    verified = sh("m2", S3 + f"fennec verify --tenants {ROOT}")
    check("acme:" in verified and ", 0 failed" in verified, f"fennec verify --tenants: {verified}")
    # The same unit on the other machine, the same key and node: a standby,
    # asking nothing, which takes the root once the first stops.
    install("m1", {"/etc/fennecdb/archive-eu-a.env": archive_node_env("m1")})
    start("m1", unit)
    until(lambda: "waiting as a standby" in journal("m1", unit), "m1's archiver of eu-a to wait as a standby")
    began = time.monotonic()
    sh("m2", f"systemctl stop {unit}")
    took = time.monotonic() - began
    check(show("m2", unit, "Result") == "success", "the archiver's stop")
    until(lambda: "holding generation" in journal("m1", unit), "m1's standby to take the root")
    sh("m1", f"systemctl stop {unit}")
    # Another address of the same node: refused, exit 2, the unit stopped
    # rather than restarted into the refusal.
    ip = sh("m2", "getent hosts m1").split()[0]
    moved = f"http://{ip}:8081"
    sh("m2", f"sed -i 's|^FENNEC_NODE_URL=.*|FENNEC_NODE_URL={moved}|' /etc/fennecdb/archive-eu-a.env")
    sh("m2", f"systemctl start {unit}", check_=False)
    until(lambda: show("m2", unit, "ExecMainStatus") == "2" and active("m2", unit) != "active",
          "the archiver given another address of its node to refuse", within=90)
    time.sleep(7)
    check(active("m2", unit) != "active" and show("m2", unit, "NRestarts") == "0",
          f"the refusing archiver restarted: NRestarts={show('m2', unit, 'NRestarts')}")
    j = journal("m2", unit)
    check("--node-moved" in j and f"{ip}:8081" in j and "m1:8081" in j, f"the refusal's words:\n{j[-2000:]}")
    # Both machines' archivers on the root's address again, m2 holding the
    # root and m1 its standby: what a move finds.
    sh("m2", "sed -i 's|^FENNEC_NODE_URL=.*|FENNEC_NODE_URL=http://m1:8081|' /etc/fennecdb/archive-eu-a.env && "
             f"systemctl reset-failed {unit} && systemctl start {unit}")
    until(lambda: "holding generation" in this_start("m2", unit), "m2's archiver back on the root's address to hold it")
    sh("m1", f"systemctl start {unit}")
    until(lambda: "waiting as a standby" in this_start("m1", unit), "m1's archiver to wait as m2's standby")
    # The node moves to `moved`, by the runbook's own lines: every machine's
    # archiver stopped, the holder last, so no standby on the old address
    # takes the root; the flag on one start until it holds the root; the
    # other started after, its standby.
    steps = runbook_moved_node(moved)
    for m in ("m1", "m2"):
        held = steps[1][0]
        check(("holding generation" in sh(m, held)) == (m == "m2"), f"the runbook's look on {m} at who holds the root")
        sh(m, " && ".join(steps[1][1:]))
    for line in steps[2]:
        # Its `until` waits as long as it takes; here 120 s at most.
        sh("m2", f"timeout 120 sh -c {shlex.quote(line)}" if line.startswith("until ") else line)
    for line in steps[3]:
        sh("m1", line)
    until(lambda: "waiting as a standby" in this_start("m1", unit), "m1's archiver to wait as the moved root's standby")
    j = this_start("m2", unit)
    check("told it moved" in j and f"node at {moved} " in j, f"the moved root's holder:\n{j[-2000:]}")
    check("FENNEC_ARCHIVE_FLAGS=\n" in sh("m2", "cat /etc/fennecdb/archive-eu-a.env") + "\n",
          "the runbook's lines left the flag set")
    # The flag was for that start: m2's stop hands the root to m1, given
    # none, at the node's new address -- not refused.
    sh("m2", f"systemctl stop {unit}")
    until(lambda: "holding generation" in this_start("m1", unit), "m1's standby to take the moved root without the flag")
    j = this_start("m1", unit)
    check(f"node at {moved} " in j and "told it moved" not in j and active("m1", unit) == "active",
          f"the moved root's next holder:\n{j[-2000:]}")
    sh("m2", f"systemctl start {unit}")
    until(lambda: "waiting as a standby" in this_start("m2", unit), "m2's archiver to wait as m1's standby")
    write("m1", 2000, 5)
    until(lambda: restored_rows() == every_row("m1"), "the root after the move to restore every row")
    say(f"archive: the node's root written into SeaweedFS by the archiver, sealed -- verified and restored row "
        f"for row with the key, refused without it -- TMPDIR its state directory; stopped clean in {took:.2f} s, "
        f"the standby on m1 taking the root; another address of the node refused (exit 2, not restarted); the "
        f"node moved by the runbook's lines, both archivers running, the standby taking the moved root after "
        f"without --node-moved")


def this_start(m, unit):
    """What `unit` on `m` said since it last started."""
    return sh(m, f"journalctl -o cat --no-pager _SYSTEMD_INVOCATION_ID=$(systemctl show -p InvocationID --value "
                 f"{unit}) || true")


def runbook_moved_node(moved):
    """The runbook's lines that move eu-a's archivers to `moved`, by step
    (`# 1.`, `# 2.`, ...), its comments left out: what deploy-check runs is
    what the runbook gives."""
    with open(os.path.join(DEPLOY, "RUNBOOK.md")) as f:
        blocks = re.findall(r"```sh\n(.*?)```", f.read(), re.S)
    block = [b for b in blocks if "FENNEC_ARCHIVE_FLAGS=--node-moved" in b]
    check(len(block) == 1, f"the runbook's lines for a node that moved: {len(block)} blocks")
    steps, step = {}, None
    for line in block[0].splitlines():
        m = re.match(r"# (\d)\. ", line)
        if m:
            step = int(m.group(1))
            steps[step] = []
        elif line and not line.startswith("#"):
            check(step is not None, f"a runbook line before its step: {line}")
            steps[step].append(line.replace("http://10.1.0.12:8081", moved))
    check(sorted(steps) == [1, 2, 3] and all(steps.values()) and moved in "".join(steps[1]),
          f"the runbook's steps for a node that moved: {steps}")
    return steps


def tunnel():
    start("m1", "cloudflared")
    j = journal("m1", "cloudflared")
    check("cloudflared stub: ready" in j and "tunnel.json reads" in j, f"cloudflared:\n{j}")
    say("cloudflared: started (Type=notify) with its credentials handed over")


def promote():
    """The runbook's promotion of a region's standby router, by the units."""
    s, b = ask("m2", "POST", "http://m2:8090/_replication/promote",
               "/etc/fennecdb/router.env:FENNEC_SHARD_REPLICATION_TOKEN")
    check(s == 200, f"promote: {s} {b}")
    sh("m2", "systemctl enable fennec-router && systemctl disable fennec-router-standby && "
             "systemctl start fennec-router")
    until(lambda: active("m2", "fennec-router") == "active", "fennec-router on m2")
    check(active("m2", "fennec-router-standby") != "active", "the standby unit still runs beside the router's")
    until(lambda: "fennec_router_following 0" in ask("m2", "GET", "http://m2:8090/_metrics",
                                                     "/etc/fennecdb/router.env:FENNEC_SHARD_TOKEN")[1],
          "m2's router to be the primary")
    # The old router comes back as the new one's standby.
    sh("m1", "systemctl stop fennec-router && systemctl disable fennec-router && "
             "sed -i 's|^FENNEC_PRIMARY=.*|FENNEC_PRIMARY=http://m2:8090|' /etc/fennecdb/router.env && "
             "systemctl enable --now fennec-router-standby")
    until(lambda: "fennec_router_following 1" in ask("m1", "GET", "http://m1:8090/_metrics",
                                                     "/etc/fennecdb/router.env:FENNEC_SHARD_TOKEN")[1],
          "m1's router to follow m2's")
    say("promotion by the units: m2's standby promoted and switched to fennec-router, m1's router back as its standby")


def main():
    ok = False
    try:
        check(docker("image", "inspect", IMAGE, check_=False).returncode == 0,
              f"no image {IMAGE}: make deploy-check builds it")
        docker("network", "create", "--label", LABEL, NET)
        for m in ["m1", "m2"]:
            boot(m)
        say("two machines booted systemd")
        install("m1", {"/etc/fennecdb/node.env": node_env("eu-a"),
                       "/etc/fennecdb/router.env": router_env("m1"),
                       "/etc/fennecdb/global.env": global_env(),
                       "/etc/fennecdb/archive.env": archive_env(),
                       "/etc/fennecdb/archive-s3.env": archive_s3_env(),
                       "/etc/fennecdb/archive-eu-b.env": archive_node_env("m2"),
                       "/etc/cloudflared/config.yml": open(os.path.join(DEPLOY, "cloudflared", "config.yml")).read(),
                       "/etc/cloudflared/tunnel.json": '{"AccountTag":"test","TunnelID":"test","TunnelSecret":"test"}'})
        install("m2", {"/etc/fennecdb/node.env": node_env("eu-b"),
                       "/etc/fennecdb/router.env": router_env("m1"),
                       "/etc/fennecdb/global.env": global_env(),
                       "/etc/fennecdb/archive.env": archive_env(),
                       "/etc/fennecdb/archive-s3.env": archive_s3_env(),
                       "/etc/fennecdb/archive-eu-a.env": archive_node_env("m1")})
        # One key for the region's archives, so a standby on either machine
        # opens the root its peer sealed.
        sh("m2", "fennec key /etc/fennecdb/archive.key >/dev/null")
        key = docker("exec", f"{RUN}-m2", "cat", "/etc/fennecdb/archive.key").stdout
        docker("exec", "-i", f"{RUN}-m1", "sh", "-c",
               "cat > /etc/fennecdb/archive.key && chmod 0600 /etc/fennecdb/archive.key", input=key)
        store()
        say("SeaweedFS up, the bucket made")
        verify_units()

        start("m1", "fennec-global")
        start("m1", "fennec-router")
        start("m1", "fennec-node")
        start("m2", "fennec-global-standby")
        start("m2", "fennec-router-standby")
        start("m2", "fennec-node")
        say("started: the global router and the region's router and node on m1, their standbys and a node on m2")
        wire_up()
        start("m2", "fennec-archive@eu-a")
        start("m1", "fennec-archive@eu-b")

        write("m1", 1, 30)
        write("m2", 31, 30)
        until(lambda: count("m1") == 60 and count("m2") == 60, "60 rows through both routers")
        s, b = ask("m1", "POST", "http://m1:8090/t/acme/query", "/etc/fennecdb/node.env:FENNEC_HTTP_TOKEN",
                   {"query": "compact"})
        check(s == 200, f"a compact under the sandbox: {s} {b}")
        say("60 rows written through the router and its standby, read through both; a compact ran")

        secrets_kept()
        limits_and_exposure()
        node_stop_and_start()
        until(lambda: count("m1") == 60, "the rows after the node's restart")
        archive_checks()
        tunnel()
        promote()
        write("m1", 61, 10)
        until(lambda: count("m2") == 70, "70 rows through the promoted router")
        say("10 rows more through the old router, now a standby; 70 read through the promoted one")
        ok = True
    except (Failed, subprocess.TimeoutExpired) as e:
        say(f"FAILED: {e}")
        for m in ["m1", "m2"]:
            failed = sh(m, "systemctl --failed --no-legend || true", check_=False) if docker(
                "inspect", f"{RUN}-{m}", check_=False).returncode == 0 else ""
            if failed.strip():
                print(f"--- failed units on {m}:\n{failed}")
    finally:
        if os.environ.get("UNITS_KEEP") == "1":
            say(f"UNITS_KEEP=1: left running, label {LABEL}")
        else:
            ids = docker("ps", "-aq", "--filter", f"label={LABEL}", check_=False).stdout.split()
            if ids:
                docker("rm", "-f", *ids, check_=False)
            docker("network", "rm", NET, check_=False)
            say("cleaned up: both machines and the network removed")
    print(f"== units {RUN}: {'PASSED' if ok else 'FAILED'} ==")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
