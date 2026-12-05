#!/usr/bin/env python3
"""What keeping a database costs a page, in a real browser: `make file-bench`.

Serves the repository, opens crates/fennec-bench/browser/file.html in a
browser and prints what its worker measured, which the page posts back
here. Headless Chrome unless BROWSER says otherwise: BROWSER=safari opens a
Safari window (macOS; it is left open), BROWSER=firefox runs Firefox
headless. CHROME or FIREFOX (CHROME_PATH or FIREFOX_PATH, as
web/browser/run.mjs reads them) name the binary when it is not where it
usually is; puppeteer's cache (~/.cache/puppeteer, where web/browser's
`npx @puppeteer/browsers install firefox@stable --path ~/.cache/puppeteer`
puts one) is looked in after the system's.

`make browser-speed` (speed.py) serves its page with this server and
launches its browsers with `launch`.
"""

import http.server
import json
import os
import platform
import re
import shutil
import signal
import socketserver
import subprocess
import sys
import tempfile
import threading

ROOT = os.path.normpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", ".."))
PAGE = "crates/fennec-bench/browser/file.html"
RESULT = []
DONE = threading.Event()


class Handler(http.server.SimpleHTTPRequestHandler):
    extensions_map = {
        **http.server.SimpleHTTPRequestHandler.extensions_map,
        ".js": "text/javascript",
        ".mjs": "text/javascript",
        ".wasm": "application/wasm",
    }

    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=ROOT, **kwargs)

    def end_headers(self):
        # A page measured twice must not be handed the first run's module.
        self.send_header("Cache-Control", "no-store")
        # Cross-origin isolated, the page's clock is fine enough for what is
        # measured: without it Chrome rounds performance.now() to 0.1 ms
        # and Safari to 1 ms.
        self.send_header("Cross-Origin-Opener-Policy", "same-origin")
        self.send_header("Cross-Origin-Embedder-Policy", "require-corp")
        super().end_headers()

    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        # What the bench serving the page answers, None for nothing.
        reply = self.server.posted(self.path, json.loads(body) if body else None)
        if reply is None:
            self.send_response(204)
            self.end_headers()
            return
        data = json.dumps(reply).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *args):
        pass


def cached(kind, paths):
    """The newest of puppeteer's cached builds of `kind` holding one of `paths`."""
    cache = os.path.join(os.path.expanduser("~"), ".cache", "puppeteer", kind)
    if not os.path.isdir(cache):
        return None
    for build in sorted(os.listdir(cache), reverse=True):
        for p in paths:
            if os.path.exists(os.path.join(cache, build, p)):
                return os.path.join(cache, build, p)
    return None


def chrome():
    """Chrome: CHROME or CHROME_PATH, the system's, then puppeteer's Chrome
    for Testing. What is measured is the Chrome a visitor runs, so the
    system's comes before puppeteer's builds; its headless shell, another
    build, is not taken."""
    for name in [os.environ.get("CHROME"), os.environ.get("CHROME_PATH"), "google-chrome",
                 "google-chrome-stable", "chromium", "chromium-browser"]:
        if name and shutil.which(name):
            return shutil.which(name)
    mac = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
    if os.path.exists(mac):
        return mac
    return cached("chrome", ["chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
                             "chrome-mac-x64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
                             "chrome-linux64/chrome"])


def firefox():
    """Firefox: FIREFOX or FIREFOX_PATH, `firefox` on PATH, the system's,
    then puppeteer's."""
    for name in [os.environ.get("FIREFOX"), os.environ.get("FIREFOX_PATH"), "firefox"]:
        if name and shutil.which(name):
            return shutil.which(name)
    mac = "/Applications/Firefox.app/Contents/MacOS/firefox"
    if os.path.exists(mac):
        return mac
    return cached("firefox", ["Firefox.app/Contents/MacOS/firefox", "firefox/Firefox.app/Contents/MacOS/firefox",
                              "firefox/firefox"])


# A fresh Firefox profile's first run opens pages and asks questions of its
# own beside the one asked for; these keep it to that page.
FIREFOX_PREFS = {
    "browser.shell.checkDefaultBrowser": False,
    "browser.startup.homepage_override.mstone": "ignore",
    "browser.aboutwelcome.enabled": False,
    "datareporting.policy.dataSubmissionEnabled": False,
    "toolkit.telemetry.reportingpolicy.firstRun": False,
    "app.update.disabledForTesting": True,
}


def executable(which):
    """The binary BROWSER=`which` runs, or None (Safari is opened by name)."""
    if which == "safari":
        return None
    exe = firefox() if which == "firefox" else chrome()
    if not exe:
        sys.exit(f"no {which} (FIREFOX_PATH=/path/to/firefox)" if which == "firefox" else
                 "no Chrome (CHROME_PATH=/path/to/chrome), or BROWSER=safari|firefox")
    return exe


WARMED = set()


def warm(exe, mark):
    """A browser's own files read once before it first starts, as
    web/browser/run.mjs's `warm` reads them (docs/design/conventions.md
    #browsers): started cold, a browser faults its binary in a page and a
    readahead at a time, and on a fresh runner's disk its first launch has
    spent 5 to 20 s of it, inside the first step's bound. A directory that
    is not the browser's own -- a wrapper script's, /usr/bin's -- holds
    none of `mark`'s files and is passed over; an `.app` is read whole, its
    resources being in its framework."""
    real = os.path.realpath(exe)
    app = re.match(r"(.*?\.app)/", real)
    root = app.group(1) if app else os.path.dirname(real)
    if root in WARMED:
        return
    WARMED.add(root)
    if not app and not any(n.endswith(mark) for n in os.listdir(root)):
        return
    for d, _, names in os.walk(root):
        for n in names:
            path = os.path.join(d, n)
            if os.path.islink(path) or not os.path.isfile(path):
                continue
            try:
                with open(path, "rb") as f:
                    while f.read(1 << 20):
                        pass
            except OSError:
                continue  # not ours to read, and so not the browser's either


def ends_on_signals():
    """SIGTERM and SIGHUP end this process as Ctrl-C does, through its
    `finally`s, which stop the browser. `launch` starts the browser in a
    session of its own, which a signal to this process's group --
    bench_smoke.py's stop of a step, a closed terminal -- does not reach:
    ended by the default handler, the harness left it running, its profile
    held. A second signal while the `finally`s run is let pass, so that
    they stop the browser whole. Set from the main thread, where `launch`
    is called."""
    def end(sig, _):
        for s in (signal.SIGTERM, signal.SIGHUP):
            signal.signal(s, signal.SIG_IGN)
        sys.exit(128 + sig)

    if threading.current_thread() is threading.main_thread():
        for sig in (signal.SIGTERM, signal.SIGHUP):
            signal.signal(sig, end)


def launch(url, profile, which=None):
    """`url` opened in a browser, its profile in `profile`, its files read
    first (`warm`): the process, the leader of a session of its own so that
    `stop` ends every process it started -- and this process's end by a
    signal stops it (`ends_on_signals`) -- or None for Safari, which `open`
    hands the URL to and which is left open."""
    which = (which or os.environ.get("BROWSER", "chrome")).lower()
    if which == "safari":
        if platform.system() != "Darwin":
            sys.exit("BROWSER=safari needs macOS")
        subprocess.run(["open", "-a", "Safari", url], check=True)
        return None
    exe = executable(which)
    warm(exe, "omni.ja" if which == "firefox" else ".pak")
    ends_on_signals()
    if which == "firefox":
        with open(os.path.join(profile, "user.js"), "w") as f:
            for k, v in FIREFOX_PREFS.items():
                f.write(f"user_pref({json.dumps(k)}, {json.dumps(v)});\n")
        return subprocess.Popen([exe, "-headless", "-no-remote", "-profile", profile, url],
                                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
    # Linux runners keep user namespaces from Chrome's sandbox (Ubuntu 24.04's
    # AppArmor), and the page is the bench's own: web/browser/run.mjs runs
    # without it too.
    sandbox = ["--no-sandbox"] if platform.system() == "Linux" else []
    return subprocess.Popen([exe, "--headless=new", f"--user-data-dir={profile}", "--no-first-run",
                             "--no-default-browser-check", *sandbox, url],
                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)


def stop(proc):
    """A browser `launch` started, every process of its session."""
    if proc is None or proc.poll() is not None:
        return
    try:
        os.killpg(proc.pid, signal.SIGTERM)
    except ProcessLookupError:
        return
    try:
        proc.wait(timeout=10)
    except subprocess.TimeoutExpired:
        os.killpg(proc.pid, signal.SIGKILL)
        proc.wait()


def ms(x):
    return f"{x:.2f} ms" if x < 10 else f"{x:.0f} ms"


def spread(s):
    return f"p50 {ms(s['p50'])}, mean {ms(s['mean'])}, at most {ms(s['max'])}"


class Bound(http.server.ThreadingHTTPServer):
    # What a POST to `path` with the JSON `body` answers: a JSON value, or
    # None for an empty 204. Set by the bench serving the page.
    posted = staticmethod(lambda path, body: None)

    # HTTPServer.server_bind calls socket.getfqdn on the address it bound, a
    # reverse lookup nothing here reads. Where the resolver is slow it took
    # 35 s on a developer's Mac, and CI run 47369108230 gave up waiting 30 s
    # for the port file. Binding without it waits for the port alone.
    def server_bind(self):
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address[:2]


def file_posted(path, body):
    if path == "/progress":
        print("  " + body, flush=True)
    elif path == "/result":
        RESULT.append(body)
        DONE.set()


def main():
    server = Bound(("127.0.0.1", 0), Handler)
    server.posted = file_posted
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f"http://localhost:{server.server_address[1]}/{PAGE}"
    print(f"serving {url}", flush=True)
    with tempfile.TemporaryDirectory() as profile:
        proc = launch(url, profile)
        try:
            if not DONE.wait(timeout=900):
                sys.exit("no result in 15 minutes")
        finally:
            stop(proc)
    server.shutdown()
    r = RESULT[0]
    if "error" in r:
        sys.exit(f"the page failed: {r['error']}")
    mb = r["image_bytes"] / 1e6
    print()
    print(r["agent"])
    print(f"cross-origin isolated: {r['isolated']}, the clock's step {r['tick'] * 1000:.0f} us")
    print(f"{r['rows']} rows, vector<{r['dim']}>: a {mb:.1f} MB image")
    print(f"  the statement alone          {spread(r['statement'])}")
    print("  IndexedDB (persist)")
    print(f"    the image                  {ms(r['idb_image'])}")
    print(f"    a row after it             {spread(r['idb_row'])}")
    print(f"    restored                   {ms(r['idb_open'])} ({r['idb_rows']} rows)")
    print("  IndexedDB sealed (persist with a cryptoKey)")
    print(f"    the image                  {ms(r['sealed_image'])}")
    print(f"    a row after it             {spread(r['sealed_row'])}")
    print(f"    restored                   {ms(r['sealed_open'])}")
    print("  OPFS file (openFile)")
    print(f"    the image                  {ms(r['file_image'])}")
    print(f"    a row, with its statement  {spread(r['file_row'])}")
    print(f"    opened again               {ms(r['file_open'])} ({r['file_rows']} rows, {r['file_bytes'] / 1e6:.1f} MB)")
    print(f"  a small database ({r['small_bytes']} bytes)")
    print(f"    a row appended             {spread(r['small_append'])}")
    print(f"    a new image (compact)      {spread(r['small_image'])}")


if __name__ == "__main__":
    main()
