# fennec studio, desktop (beta)

[fennec studio](../../site/content/docs/studio.html) as a desktop app, on
macOS, Windows and Linux: open a `.fennec` file with nothing to start, make a
new database, serve one to the apps on this computer or your network, back it
up and restore it, or keep saved connections to servers. It is **a window on
a studio a `fennec-server` serves**, not a second implementation of it: the
app bundles `fennec-server`
and the `fennec` shell, starts a server per open or served file, and shows its
own `/_studio/` page, so what the window does is what the studio does in a
browser. Nothing of a database is written by the app itself: a server makes a
new file, `fennec backup` takes an image, `fennec restore` makes a file of one.

Beta, macOS on Apple silicon, Windows and Linux (x64 and arm64 each). The
shell is [Electrobun](https://electrobun.dev) 2.0.4 (a Bun main process and the
system's WKWebView, WebView2 on Windows, WebKitGTK 4.1 on Linux); its build
tool ships no Intel Mac build. On Windows and Linux CI builds the app, runs its
unit tests and the checks that pass there, and makes and checks the download
([Windows and Linux](#windows-and-linux)); a `.fennec` opens there from
Explorer or a file manager ([A file from the desktop](#a-file-from-the-desktop)),
and what is still missing is under [Not yet](#not-yet).
A release's DMG is unsigned, signed ad hoc and not notarized
([Download](#download)), until a maintainer adds the secrets
([below](#signing-and-notarization)); an app you build here opens as it is.

```
 fennec studio.app
 ├─ Bun main process ── src/bun/*   windows, menu, servers, Keychain
 │    ├─ main window                databases, servers, connections, backups, serve sheet  (bundled page, RPC)
 │    ├─ new-database window        name, folder, first collection, sync, from a backup    (bundled page, RPC)
 │    ├─ notice windows             every failure, in words       (bundled page, event bridge only)
 │    └─ one window per open thing  <server>/_studio/             (the server's page, event bridge only)
 ├─ fennec-server --file F --http H:P --sync S ... --exit-on-stdin-close
 │       one a file at most: a window's (127.0.0.1:0), a served database's (its port and
 │       reach), or one for a backup alone; its tokens in its environment
 └─ fennec backup | verify | restore | key     backups; the replication token in its environment
```

## Download

A release carries the app as `fennec-studio-v<version>-macos-arm64.dmg`
(24.2 MB), listed in its `SHA256SUMS`, once a maintainer has run
`desktop.yml` for it (RELEASING.md), a candidate's from `v1.0.0-rc.2` on. Two
ways to install it:

* **The one-liner**, which needs no click in System Settings:

  ```bash
  curl -fsSL https://fennecdb.com/install.sh | sh -s -- --app
  ```

  It downloads the latest release's DMG (`FENNEC_VERSION=X.Y.Z` before `sh`
  names another, `X.Y.Z-rc.N` a candidate), checks it against the release's
  `SHA256SUMS` before it attaches
  it, read-only and out of Finder's sight, copies the app into
  `~/Applications` (made if missing; no `sudo`), lets the image go, checks the
  copy's signature and only then renames it over the one there. A file `curl`
  downloads carries no quarantine, so macOS opens the app without asking. It
  refuses, installing nothing, any platform but macOS on Apple silicon, and
  an app running from where it would go.
* **The DMG from the release page**: open it and drag fennec studio onto
  Applications. A browser's download is quarantined, and the app has no
  Developer ID, so the first open is refused ("Apple could not verify ...");
  then System Settings, Privacy & Security, **Open Anyway** beside fennec
  studio, once. From a terminal, `xattr -cr "/Applications/fennec studio.app"`
  takes the quarantine off instead.

On **Windows and Linux** a release carries the app as
`fennec-studio-v<version>-windows-<x64|arm64>.zip` and
`fennec-studio-v<version>-linux-<x64|arm64>.tar.xz`, in its `SHA256SUMS` too:
one folder, `fennec-studio`, the app unpacked, which runs where it is unpacked
(`bin\launcher.exe`, `bin/launcher`). The one-liners put it where Electrobun's
own installer would, with a Start-menu shortcut or a menu entry, no
administrator and no `sudo`, refusing an app running from there:

```powershell
& ([scriptblock]::Create((irm https://fennecdb.com/install.ps1))) -App   # %LOCALAPPDATA%\dev.fennecdb.studio\stable\app
```

```bash
curl -fsSL https://fennecdb.com/install.sh | sh -s -- --app   # ~/.local/share/dev.fennecdb.studio/stable/app
```

Linux needs glibc 2.38 and WebKitGTK 4.1 (Ubuntu 24.04, Debian 13, Fedora 39
and later), which the script asks for before it downloads anything, saying what
to install where one is missing. Neither download is signed: `install.ps1`
takes the zip with no mark of the web, where a browser's copy is stopped once
by SmartScreen (More info, Run anyway) and refused where Smart App Control is
on. Electrobun's own installers are not shipped: Windows' `Setup.exe` did not
end on the runners, and both keep the whole payload again for an updater the
app does not have (the design file has the rest).

```bash
make studio-desktop-dist   # on Windows (Git's bash) or Linux: the zip or tarball in artifacts/dist/, then checks/dist.mjs on it
```

There `scripts/checks/dist.mjs` hands over to `dist-archive.mjs`: the one
folder, a launcher that is not the extractor, no test hook, started where it
is unpacked, then installed through `install.ps1 -App` or `install.sh --app`
from a release laid out on the machine and started by the shortcut's or the
menu entry's own target, unchanged by either run but for the launcher's own
log, `bin\app.log`, which Electrobun writes beside itself on Windows. On
Windows it also holds `bin\bun.exe` (which owns every window, so the taskbar
button and Alt-Tab) and `bin\launcher.exe` (the shortcuts' target) to the app's
icon: `scripts/checks/icons.mjs` reads their PE icon groups and fails without
16, 32, 48 and 256 pixel images, an entry whose image is not the size it
declares, or an image that is not `icon/icon.ico`'s. Electrobun's `build.win.icon`
reached neither (Bun's own dumpling, one 256-pixel image, in `bun.exe`; none in
the launcher), so `scripts/dist.sh` writes the .ico into both with
`scripts/set-exe-icon.mjs` before it zips them (`test/exe-icon.test.ts`).

**What the DMG holds.** Electrobun's stable build is a self-extractor: a
launcher and the app as a `.tar.zst` in its Resources, which the first launch
unpacks into the bundle itself ([below](#the-checks)). That cannot be
downloaded unsigned. Its signature does not hold (`codesign --verify --deep
--strict`: "code has no resources but signature indicates they must be
present"), and macOS calls a quarantined app whose signature does not hold
damaged, with no Open Anyway; and a quarantined app opened where Finder did
not move it runs translocated, from a read-only mount, where an extractor
cannot write into its bundle. So the DMG's app is the build already unpacked
(the payload untarred: what the first launch leaves, file for file), each
Mach-O file in it and then the bundle signed ad hoc, which names no one but
holds, in an LZMA image beside a link to `/Applications`
(`scripts/dist.sh`). Nothing writes into it when it runs.

```bash
make studio-desktop-dist   # integrations/studio-desktop/artifacts/dist/fennec-studio-macos-arm64.dmg, then checks/dist.mjs on it
```

`scripts/checks/dist.mjs` holds that very file as it ships, and `make
studio-desktop-test` runs it first: the image verifies and holds the app and
the link alone; the app's signature holds, ad hoc, for `dev.fennecdb.studio`,
its resources sealed, and so does each of its Mach-O files; it is unpacked
(no payload, a launcher that is not the extractor) and holds no test hook
(`release.mjs`); it launches **from the image's own read-only mount**, as a
translocated copy runs (its instance socket made, a window of its process on
screen), and quits on SIGTERM through its own handler, exit 0, nothing of it
left; and a copy taken out with `ditto`, as Finder and the one-liner take it,
launches and quits the same way, every file of it unchanged by the run and
its signature still holding. It starts the shipped app, under its real
identifier, with a `HOME` and a `TMPDIR` of its own; WebKit and macOS still
keep a store in `~/Library/WebKit/dev.fennecdb.studio` and, at times,
`~/Library/Preferences/dev.fennecdb.studio.plist`, which the check removes
where it made them and leaves where a real install had them. On CI the `app` job makes
and checks the DMG on every run, runs `install.sh --app` on it
(`site/test_install.sh`), and keeps it as the `fennec-studio-unsigned-dmg`
artifact.

**Not verified here:** what a person meets opening a quarantined copy from
Finder, the refusal and Open Anyway, which needs a person at a Mac (a terminal
is exempt from Gatekeeper as a developer tool, so `open` started a quarantined
copy without asking); and whether the Keychain asks again for a saved server's
token after an update to an ad hoc build, since an item's access is granted to
the program by its code's identity, which for ad hoc code is a hash of it.

## Build, run, test

You need a Mac with the Xcode command line tools (`sips`, `iconutil`,
`hdiutil`), Node 22 or later with npm, and Rust (`rustup`, for the server).
Nothing is installed globally and no shell file is touched.

```bash
make studio-desktop        # the unsigned .app and .dmg
make studio-desktop-dist   # the DMG a release ships, held as it ships (Download, above)
make studio-desktop-test   # that, type check, unit tests, every scripted check
```

`make studio-desktop` builds `fennec-server` and the `fennec` shell from this
checkout (`scripts/get-server.sh`), makes the icon, and builds. The results:

```
integrations/studio-desktop/build/stable-macos-arm64/fennec studio.app
integrations/studio-desktop/artifacts/macos-arm64-fennecstudio.dmg
```

`make studio-desktop STUDIO_SERVER=0.2.0` bundles that release's server and
shell instead: it downloads `fennec-v0.2.0-<target>.tar.gz`, which holds both,
and checks its SHA-256 against the release's own `SHA256SUMS` (the same
script, `scripts/get-server.sh 0.2.0`). Either way a server without the two
flags the app starts it with, `--studio` and `--exit-on-stdin-close`, is
refused with a message saying so: the first release with `--studio` is 0.1.11
and the first with both is 0.1.12, and every release before them (up to
0.1.10) has neither. A shell without `fennec verify` and `--key-file`, which the
backups use, is refused the same way (0.2.0, the first release whose files and
programs are named fennec, has both).

The app's version is that server's (`fennec-server --version`, which
`scripts/electrobun.mjs` asks as it builds), so an app says the release it
comes with, a candidate's whole, and nothing here is moved at a release. On
macOS `scripts/bundle-version.mjs` writes it before the app is signed: whole
in `CFBundleShortVersionString`, which the About panel and Finder show, and its
three numbers in `CFBundleVersion`, out of which Launch Services reads numbers.

By hand, from this directory:

```bash
npm ci --ignore-scripts      # electrobun (the bootstrap) and typescript, pinned
sh scripts/get-server.sh     # bin/fennec-server and bin/fennec, built from this checkout
npm run dev                  # the app, from source, in the dev channel
npm run build                # the stable build, as `make studio-desktop` does
npm run typecheck && npm run test:unit
```

### Windows and Linux

Built, checked and shipped from CI: `desktop.yml`'s `other-systems` job builds
the shipped app and the test variant on `windows-latest`, `windows-11-arm`,
`ubuntu-24.04` and `ubuntu-24.04-arm`, with a release's server and shell, runs
the type check, the unit tests and the scripted checks that pass there, and
makes and checks the download ([Download](#download)), which a release
dispatch attaches. The same by hand, from this directory (on Windows in Git's
bash):

```bash
npm ci --ignore-scripts
sh scripts/get-server.sh 0.2.0            # the release's Windows zip or Linux tarball, checked against its SHA256SUMS
npm run build                              # the shipped build, an installer
npm run typecheck && npm run test:unit
FENNEC_DESKTOP_TEST_BUILD=1 npm run build  # the test variant
npm run checks                             # Linux: on an X display, a session bus and an unlocked Secret Service
sh scripts/dist.sh && node scripts/checks/dist.mjs   # the download, and held as it ships (Linux: xdotool)
```

Linux takes WebKitGTK 4.1 and glibc 2.38 (Ubuntu 24.04, Debian 13, Fedora 39
and later): `libwebkit2gtk-4.1-0`, `libgtk-3-0t64`, `libayatana-appindicator3-1`
and `librsvg2-2` (and `xdg-utils`, which opens a link or a folder), and for the
checks `xvfb`, `dbus-x11`, `gnome-keyring` and `libsecret-tools`, run as CI runs
them: `dbus-run-session -- sh -c 'printf
<password> | gnome-keyring-daemon --unlock --components=secrets && xvfb-run -a
node scripts/checks/run.mjs'`. Windows takes WebView2 (part of Windows 11). The
`make` targets but `studio-desktop-dist` are the Mac's (the icon, the DMG).

A stable build there is an installer, not an app that runs where it is: on
Windows `build/stable-win-<arch>/fennec studio-Setup.exe` (and
`artifacts/win-<arch>-fennecstudio-Setup.zip`), on Linux
`build/stable-linux-<arch>/fennecstudio/bin/launcher` (and
`artifacts/linux-<arch>-fennecstudio-Setup.tar.gz`). Run, it installs the app
for the user alone, into `%LOCALAPPDATA%\dev.fennecdb.studio\stable\app` or
`~/.local/share/dev.fennecdb.studio/stable/app`, and on Linux starts it (on the
Windows runners it said it was done and started nothing).

What does not run there is skipped by name, never silently, each with its
reason, and where a later phase of the plan (#578) brings it, that phase: the
checks' list is in `scripts/checks/run.mjs` and a run prints each as SKIP
(`opener` and `keyring`, Linux's alone; `latepreload`, Windows' alone;
`menu`, Windows' and Linux's, macOS's File menu being the menu bar's). A unit test that cannot hold on a system says why beside it: the tree
digest's executable bit (Windows keeps none), a Unix socket's leftovers and
folder modes on Windows, and D-Bus off Linux.

What the app does otherwise there (phase 2):

* **A server is stopped by the end of its stdin on Windows**, not by SIGTERM,
  which libuv and Bun make TerminateProcess there: the server ended in 1 to 3
  ms with no checkpoint, and a new database's first collection, still
  buffered, was lost. The end of stdin is its one shutdown (exit 0); a server
  that has not ended 30 s later is still terminated.
* **The server's environment** is the same allowlist, its names compared
  case-blind on Windows (`Path`), with Windows' own names for the system's,
  temporary and user's folders.
* **One instance a user**: a socket in `$XDG_RUNTIME_DIR` on Linux (never
  `/tmp`), and on Windows a named pipe named by the user's SID, made the user's
  alone once it listens; a pipe of that name someone else made is never
  obeyed (the app runs unguarded rather than quit).
* **No link or folder goes through a shell**: on Linux the app starts
  `xdg-open` itself, the address one argument, never Electrobun's
  `openExternal` or `showItemInFolder`, which run `system("xdg-open ...")`.
* **The credential store**: Windows' Credential Manager, the item kept on the
  machine (Bun's own write roams it with a domain profile), its calls one at a
  time (one beside another loses a delete); on Linux a Secret
  Service with a login keyring, asked first and bounded, so no store is said
  in words within seconds, never taken for "no token", and a token is kept
  in no file instead.
* **A page's request for a new window** is taken by the app on Windows, in
  every frame, whichever way the page names one (`window.open`, `document.open`
  with three arguments, a link or a form with a target, `<base target>`, a
  script's click or submit): Electrobun leaves it to WebView2, which opens a
  window of its own, held to no address and alive after the app quit. A studio
  window's goes to the browser through the same filter as on macOS.
* **WebView2 reads other origins' answers for a page** on Windows: Electrobun
  starts it with `--disable-web-security`, and a variable can only add to its
  switches. The studio's own CSP keeps the studio from such reads (the
  `sandbox` check holds it there); a saved server's page that has none is not
  kept from them there. Until Electrobun
  lets the switch go (or the app moves to its CEF renderer, about 170 MB more),
  connect the Windows app to servers you trust. No `WEBVIEW2_*` variable the app
  was started with reaches WebView2.
* **A studio page that lost its script or its stylesheet as it loaded** is
  loaded again on Windows, at most three times a window: the studio draws
  nothing without its script and a browser asks for a lost file no second time,
  so the window stayed blank until it was closed and opened again.
* **WebView2 keeps each window's store in a folder** and Electrobun's clear
  there empties another window's: the app removes a removed connection's
  folder, and a file window's, once no window is in it.

And what it does on the desktop there (phase 3): a `.fennec` double-clicked in
Explorer or a file manager opens in it, read back from its launcher, and the
app registers itself for that at every start ([A file from the
desktop](#a-file-from-the-desktop); [Uninstall](#uninstall)); the File menu's
keys are Ctrl, taken by the main window's page (WebView2 keeps them from the
menu bar), and on Linux, which has no application menu, the main window's
buttons are the File menu; closing the last window quits the app, every
server stopped first as File, Quit stops them (there is no Dock to keep it
running with none; macOS's stays); the main window says "This PC" or "This
computer" where macOS's says "This Mac", and Show in Explorer or Open its folder
for Reveal in Finder; the icon is `icon/icon.ico` and
`icon/icon.png`, made from `icon/icon.svg` on a Mac (`sh scripts/make-icon.sh
rasters`) and kept in git, since neither system has an SVG renderer of its own
(`test/icon.test.ts` holds them to the SVG).

### The toolchain stays in this directory

Electrobun's builds are driven by Hutch, a build tool its `electrobun` npm
package downloads (from Electrobun's GitHub release) and which, left alone,
installs itself in `~/.hutch` and, if that download fails, runs an installer
that appends a line to your shell's rc file. `scripts/electrobun.mjs` is how
everything here runs it instead: `HUTCH_HOME` is `.hutch-home/` (ignored by
git; Hutch, its Bun and the Electrobun runtime, about 210 MB), and the resolver
is handed an installer that refuses, so no path ends in the global one.
`electrobun` and `typescript` are exact versions in `package.json`, held by
`package-lock.json`; Hutch's and Electrobun's by `hutch.config.ts`. Set
`HUTCH_HOME` yourself to keep the toolchain elsewhere.

**The tool and what it fetches are held to `hutch-pin.json`**, in this
repository, a pin for each system the app is built on (macOS on Apple silicon,
Windows and Linux on x64 and arm64: Hutch builds only for the system it runs
on), and `scripts/electrobun.mjs` checks it on every run, cached or fresh,
before it builds anything; a system with no pin, or with Hutch pinned and not
what it fetches, is refused:

* **Hutch**: the SHA-256 of the archive as it is downloaded, and of the two
  binaries in it. The release's own index sits in the same place as the archive
  and proves little against that place; a CI cache of `.hutch-home/` is not
  trusted for being one. The resolver's fallback to a Hutch that is already at
  `.hutch-home/bin` (which would be a cache's, unpinned) and
  `ELECTROBUN_HUTCH_BINARY` are switched off.
* **What Hutch fetches** (`sync`, which runs nothing of the app's, goes first): a
  digest of every file of the **Electrobun runtime** (the native library, the
  launcher, the main process's API sources and the preloads, all of which ship
  inside the app), of the **Bun** it bundles and runs, and of **Cottontail**
  (`scripts/tree-digest.mjs`: path, executable bit and content of each file,
  hidden ones too). Hutch checks these only against a lock it writes beside the
  project (`.hutch/dependencies.lock`, not in git, with no hash for its Bun), so
  a changed file there would pass it; here it stops the build, before it
  starts, naming the directory. (A changed byte of the preload, of the native
  library and of the Bun were each refused, and a changed `bin/hutch` in the
  cache is not run.)

A different Electrobun is a change to `hutch-pin.json`, which a pull request
shows: `node scripts/electrobun.mjs --print-runtime-pin` prints the digests of
every runtime directory Hutch fetched for this system (pinned or not: a new
Electrobun, Bun or system is a directory the pin does not name yet), and the
script says which hashes a mismatch is.

### The checks

`make studio-desktop-test` runs, in order:

1. `tsc` over the sources, the unit tests and the config, then `test/*.test.ts`
   under `node --test` (names and a first collection's statement, the remote
   probe against stand-in servers, a redirect that must not carry a token, the
   wording of every failure, the token hand-off script run as a page would, the
   server's environment, what a file is before a server is started on it, the
   token hand-off run through the studio's own `connect.js`, the signing
   switches in `electrobun.config.ts`, the pin, `get-server.sh` against a
   release laid out in a directory, a server's arguments and the command the
   serve sheet shows, a served token kept in a stand-in Keychain, the figures
   read from a server's `/_metrics`), and two that drive **the real binaries
   in `bin/` through the app's own code**, Node's spawn in place of Bun's:
   `process.test.ts` (a server on port 0, its token in its environment and not
   its arguments, a stop that is exit 0, a held file, a port another program
   answers on) and `backups.test.ts` (a backup, verify, a restore into a new
   file and never over one, sealed with a key). Where `bin/` is empty they are
   skipped, saying why.
2. The **test variant**: the same app built with `FENNEC_DESKTOP_TEST_BUILD=1`,
   which adds `src/bun/testhooks.ts` and gives it an identifier of its own
   (`dev.fennecdb.studio.test`), so a run touches none of a real install's
   recent files, saved servers or Keychain items. The hooks read
   `FENNEC_DESKTOP_REPORT` (a file the app appends facts to) and
   `FENNEC_DESKTOP_CONTROL` (a file of commands it reads as it grows); a page
   reports through the event-only bridge a sandboxed window keeps. They, and
   `FENNEC_SERVER_BIN` (which names the server to start), are bundled only when
   `__TESTABLE__` is true, a build-time constant, and
   `scripts/checks/release.mjs` reads the shipped app's main bundle and fails if
   any of them is in it. **An environment variable the shipped app reads for
   itself is a hook, unless it is read behind `__TESTABLE__`.**
3. `scripts/checks/run.mjs`, which needs a window server (a logged-in Mac, a
   Windows desktop session, an X display on Linux, or a CI runner's) and runs
   each in a process of its own, killing what one leaves behind; on Windows
   and Linux it skips, by name and with the reason, what does not run there
   ([above](#windows-and-linux)), and `warmup` installs the test variant with
   the build's installer and starts the installed copy, which every other
   check runs:

   | check | what it holds |
   |---|---|
   | `release` | the shipped bundle has none of the hooks |
   | `warmup` | the first launch of a build (below) |
   | `files` | open, edit through the studio's own form, a second open only shows the window, close stops the server with exit 0, reopen has the edit (also at once, while the first server is still stopping); a file another program holds is a message and **Try again** works once it lets go; a missing file, a folder, a file that is not a database and an empty one are said before any server is started, and nothing is written beside them; a quit right after a close waits for that server, and it ends with exit 0 |
   | `server-dies` | `kill -9` the server under a window: a message, the window closed, **Open again** works |
   | `lastwindow` | a file's window closed with a notice left, and that notice closed by its **Try again**, the last window then, quit nothing: the file it was about opens; then the last window closed: on macOS the app stays, a served database still running; on Windows and Linux the app quits, the window's server and a served database's each stopped by its own shutdown with exit 0, and nothing of the app is left |
   | `orphan` | the app killed with two files open, one opened after the other, and a third served: **the descriptor tables, read while the app is alive (lsof on macOS, `/proc` and `ss` on Linux), say the write end of each server's stdin is the app's alone** (a control starts a process that does hold another's and requires the reading to find it), then every server ends by itself (the end of its stdin), the served one too, and every file is free for another program. On Windows, which has no table a check reads, the kill, the ending and the free files alone. A process is not stopped: on a hosted macOS runner a SIGSTOPped server made `ps` hang, and the job with it |
   | `sandbox` | the session is `window.fennecHost`, frozen, in the page's own world, and in no storage; the studio has no sign-in form and no Sign out; only the event bridge in a studio window, no navigating off its origin; **the studio reads no answer of another origin**, one that allows any reader neither, by fetch, XHR or a frame, and that origin is asked nothing (its CSP refuses each before it leaves; the studio's own origin answers, the control), on Windows too, where WebView2 runs with `--disable-web-security`; **a non-web address is dropped by the app** (the page asked, and nothing reached the system) and the first web link is handed to the browser, which the rate limit of one in three seconds does not explain. WebKitGTK raises nothing for a script's `window.open`, so on Linux the page-to-app step is not shown: nothing is opened and the window stays, and the app's filter is asked directly (`open-link`); on Windows the app's preload takes the request (`link-out`) and **no window of WebView2's own is opened** |
   | `hostile` | a saved server's page that has no CSP (a stand-in that answers the app's probe as fennec-server does): **it reads no answer of another origin that does not allow it** (fetch, XHR, a frame's document; one that allows any reader is read, the control), on macOS and Linux; on Windows, where Electrobun starts WebView2 with `--disable-web-security`, that the switch is there still, so the check fails once it is gone. **No window is opened for it**, whichever way it asks, from its document or any frame it makes: `window.open` and `document.open` with three arguments; a link with a target, outside the document, in a shadow root clicked by script (at it or its text), under `<base target>`, an image map's area, SVG's link; a form with a target by `submit()`, `requestSubmit()` with a `formtarget`, its button's `click()`, one in a shadow root; and a frame at once, by its index, of about:blank, srcdoc (its own script too), `document.write`, a data: or a blob: address, its own origin or another, a frame in a frame, a frame's own detached link, form and `document.open`. Each asks for an address of the stand-in's, which no window loads; on Windows no window of WebView2's own is drawn. On Windows the app is started with three `WEBVIEW2_*` variables: none is left in its environment block, and no window gets the store one names |
   | `latepreload` | Windows: a studio window whose first document has no bridge (made so by the test variant, as a preload WebView2 added late leaves it) is loaded again and shows the studio with its bridge and session; with the guard turned off, the control, the same window stays silent |
   | `lostfile` | a studio window whose page lost its script, its server reached through a proxy that closes each request for it unanswered: on Windows it is loaded again and shows the studio, and one that loses it every time is loaded again three times and no more; on macOS and Linux it is left blank, their WebKit handing the next page the preload that failed; and on each what a wait for a window left blank says of it: the main process answers, what the page lost and threw, what its server answers |
   | `pages` | the main window in the system's words: "This Mac", "This PC" or "This computer", Reveal in Finder, Show in Explorer or Open its folder, Finder, Explorer or your file manager, and on Windows and Linux no Mac, Finder or Keychain left in any of its sections; **no database yet**: Databases says so, its list and search hidden, its New database, Open a .fennec file…, Connect to a server and Start from a backup each a button 40 px tall or more, and each does what it says (the new-database window; the file the dialog is answered with opened, then listed and the empty state gone; Remote connections; Backups, which says where a folder of backups becomes a database); the launcher, the new-database window and a notice window cannot be navigated anywhere else (a web page, a file, another of the app's pages): without the rule, the launcher goes to example.com; their CSP refuses a string the page itself would eval (a string timer, compiled after the check's script returned: WebView2 lets the check's own script eval) and inline script; the one instance listens where its user alone can (on Windows a pipe whose DACL, read back, is one entry for its user's SID), and a second asks it to show itself and quits; on Windows the launcher's `window.open` opens no window of WebView2's own |
   | `storage` | what a window keeps (the studio's history, theme) is its own, **read from a second window on the same origin** (`store-window`, a test hook): a window in another store does not see a file window's, one in the same store does (the control); two saved servers on one address do not share it; a saved server's survives its window; **a removed connection's store, opened again under its id, is empty**, whether or not a window was open on it; on Windows each store's folder is gone once it was taken away, a closed file window's too |
   | `environment` | the server is started with the allowlist and its token, whatever the app was started with (`OTEL_*`, `FENNEC_JWT_SECRET`, and the checks' own variables stay out), read back by a stand-in server: a shell script, or on Windows a program built by the Bun Hutch fetched (the app's own copy carries its icon, which Bun refuses as a program's base); there `Path` and `SystemRoot` reach it, and what Windows sets in any process (a control started with `SystemRoot` alone says what: `PROCESSOR_ARCHITECTURE` on arm64) is allowed |
   | `remote` | saved servers: token in the system's credential store (asked by name: `security`, `secret-tool`, `cmdkey`; on Windows kept on this machine) and in no `state.json` or process argument; the studio signed in; every failure in words (wrong token, no token, studio off, unreachable, a redirect that the token does not follow); an address changed without a token forgets the saved one, and nothing is sent to the new address; edit; Check now, with no window; two clicks open one window; remove deletes the store's item |
   | `newdb` | the folder dialog (answered by the check), a name, the file made and opened; an existing name refused, case-insensitively, the file untouched; bad names; a first collection and `--sync always`, made by a server; a field list that could close itself, refused with no file made; "Serve it" hands over to the serve sheet, the file a database already; Cancel |
   | `serve` | the main window draws one section at a time; the serve sheet from the Databases list: its command holds no token, Show shows the Keychain's; Start: any free port, the token from the Keychain and in no argument or `state.json`, 401 without it; Open is a window on that server, not a second one, and closing it leaves the server running; its output and figures; Restart with a port and the network (the same token); New token taken at the next start; a port another program answers on and a file another program serves, each said, and **kept in Servers**: the row and the chip say Did not start, a callout (`role="status"`) says why (the port, with no server's words; the file held, with the server's own line ending its output), its buttons 40 px tall or more, **Start again** tries again with the same settings, **Change the port** opens the serve sheet on it and another port starts it, the callout gone; the notice's "What the server said" is a fold, open as it comes, that its summary closes and opens; a failed start still said after a relaunch; a server killed under it, said, and **Start again**; Stop is exit 0 and the file free; a quit stops it; **a relaunch starts nothing** and lists it stopped; Remove deletes the Keychain item |
   | `backups` | a backup with nothing running (a server for it alone, stopped with exit 0, no window) and one through the window's own server; verify; a restore into a new file that opens with the rows; never over a file there or the open one; a key made with `fennec key` (0600, never written over), a sealed backup that is no database in the clear, verified and restored; a new database from a folder of backups; a database served with `--sync off`, refused with the reason |
   | `opener` | Linux: a link and a folder whose names run `touch` in a shell (the control: through `sh -c`, as Electrobun hands them, the marker is made): handed to a stand-in `xdg-open`, each is one argument, made inert, and no marker; handed to the real one, which can start nothing (its default for links asked first, `xdg-mime`), no marker |
   | `keyring` | Linux: on a session bus with no Secret Service, and on one whose keyring has no default collection, saving a token is refused in words within seconds (libsecret alone waited 25 s), kept in no file, and a connection saved before is refused, nothing sent to its server |
   | `finder` | macOS: `open -a <app> <file>` with the app not running: the file arrives as `open-url`, spaces and non-ASCII letters included; and handed over late (the test variant holds it until the launcher is up), the launcher is closed and the file's window opens, its own blank view kept (a removal of it crashed the app here once, on a hosted runner). Windows and Linux: a double-click as close as a runner allows (the shell's ShellExecuteEx on the file; `gio open`): **with the registration taken away as [Uninstall](#uninstall) says, it starts nothing** (the control; on Windows "Open with" asks, and it and its picker are closed as a person closes them, no dimming of the screen left); a start of the app registers it, as the system then reads it back (the ProgID's command, `.fennec`'s default; the entry, the type GIO gives a `.fennec`), and a second start writes nothing; with the app not running, the double-click starts it with the file, which opens with no main window over it, its own arguments Bun's and `main.js` alone and the file read back from the launcher whole; with it running, a second file's is handed by the instance it starts to the one there, which quits; a `.fennec` that is not a database is said in words, nothing written beside it; on Linux, the app run from a folder whose name would run a command in a shell is started there by the double-click, the name whole and nothing run, and once that copy is gone its entry is ignored; removed again, the double-click starts nothing |
   | `menu` | Windows and Linux. Windows, the keys pressed as a person's (each key through the system's input, a click as a mouse's; nothing of the check's own brings a window forward, moves its focus or dispatches a key in the page), the app started with the check's file among its recent ones (the search box is shown only over a list): text typed into the main window as it opened, with no click into its page, arrives in its search box (where it opened behind another program's window, which the app leaves there, a click on its title bar brings it forward first), then a click into its page reaches it and text typed after it arrives (the control; either failing fails the check, saying where the input went), then Ctrl+N opens the new-database window, Ctrl+O the file the dialog is answered with, Ctrl+Shift+O Remote connections, each once, saying whether the menu bar or the page took it, and no window of WebView2's own opens. Linux, with no application menu: New database, Open file… (the dialog answered by the check), a file's Open in the Databases list and Remote connections, each the main window's own button, then the same three keys dispatched in the page; the main window closed while a file's is open, and shown again by starting the app a second time |

   `ONLY=files,remote npm run checks` runs a subset (with the test variant
   built: `FENNEC_DESKTOP_TEST_BUILD=1 npm run build`). A failure's logs are in
   `$SD_DIR` (default `fennec-desktop-checks` in the temp directory):
   `<check>.log` and the app's own `<check>.app.log`, and for a check that
   failed, what the app cannot say for itself: `<check>.unified.log` (the
   system log of the app and of WebKit's processes since the check started,
   in which WebKit writes each load's steps), a `sample` of the app while it
   still runs and any crash report written meanwhile (`keepEvidence`). A wait
   for a studio window that failed asks, too, who of the app still answers, and
   prints it last (`whoAnswers`: the main process, the window's page and the
   files it lost, its server); and a window the app loaded again is named after
   its check, one that passed too, with the files it had lost.

**What running the checks does to a Mac.** The test variant is a second app
with a bundle identifier of its own, and LaunchServices may list it among the
programs that can open a `.fennec` file (the `finder` check needs the document
type). Before each check `run.mjs` deletes what the test variant keeps
(`freshState`): its `state.json` in
`~/Library/Application Support/dev.fennecdb.studio.test` (the saved
connections, the databases it served; the folder itself, Electrobun's
unpacked copy of the app among it, once a run, before `warmup`), its WebKit data stores in
`~/Library/WebKit/dev.fennecdb.studio.test` and every Keychain item of its
service, `dev.fennecdb.studio.test`, so a check that failed half-way, with a
connection it never removed, fails alone and never the ones after it. The
checks remove their items as they go as well (a served database's,
`serve:<id>`, by `forgetServeItems` at the end of each check that serves one).
On Windows `run.mjs` also says what dims the screen when the run starts and
after each check (a prompt of the shell's on Windows 11, as "Open with" or the
firewall asking about a program listening on the network, lies over every
window and takes every click), asks it to close as a person would, and fails a
check that left one; CI's Windows runners are told not to ask about listening
programs (`desktop.yml`).
Nothing of a real install (`dev.fennecdb.studio`) is read or written. To take the test variant out of the "Open With" list, delete
`build-test/`.

**On Windows and Linux** `warmup` installs the test variant, as its installer
installs it for a user, into its own folder: `%LOCALAPPDATA%\dev.fennecdb.studio.test`
with a Desktop and a Start-menu shortcut and an uninstall entry under HKCU, or
`~/.local/share/dev.fennecdb.studio.test` with a `.desktop` file in
`~/.local/share/applications`. `run.mjs` deletes that folder once a run, and
`freshState` before each check deletes its `state.json`, the pages' stores
(WebView2's in `...\stable\WebView2`; WebKitGTK's in
`~/.local/share/dev.fennecdb.studio.test/stable/WebKit` and
`~/.cache/dev.fennecdb.studio.test/stable/WebKit`) and every item of its
service in the credential store (`cmdkey`'s `dev.fennecdb.studio.test/...`
targets; `secret-tool clear service dev.fennecdb.studio.test`). The shortcuts
and the uninstall entry stay; Windows' uninstall entry removes them.

`scripts/measure.mjs` times the launch to the studio, idle memory and quit of
the test variant (not run by the checks or CI: a shared runner's figures say
nothing); `scripts/mkdata.mjs` makes the file it opens.

**The first launch of a build is not like the others.** A stable Electrobun
build is a self-extractor: the first run unpacks the app next to itself (about
2 s, with an installer window), starts it as a process of its own, and the
first process stays in its own event loop afterwards, so quitting the app
leaves it running (Electrobun 2.0.4; seen unsigned, in place and from `open`).
`warmup` does that launch and ends the helper, so the other checks start from
a build that has been launched once. Whether a signed and notarized bundle,
which must not change after it is signed, survives the unpacking is the one
thing in the list below that has to be looked at with a real certificate.

## How it works

| | |
|---|---|
| `src/bun/server.ts`, `process.ts` | **the one place a server is started**: `fennec-server --file F --http H:P --sync S [...] --exit-on-stdin-close` (`serving.ts` writes the arguments) with a random 32-byte token in `FENNEC_HTTP_TOKEN` (a served database's: the Keychain's) and, for a file whose backups are set up or a server started to take one, another in `FENNEC_REPLICATION_TOKEN`, and **a pipe on its stdin that the app holds for the server's life**, found by the `fennec-http <version> listening on: http://<host>:<port>` line on stderr (the whole line, anchored, on the host and port that were asked for: a line that merely contains the words, or another address, is refused and the server stopped; `listening.ts`) and, served with `--metrics`, by its `metrics on:` line too, which that listener's own thread writes before or after the other: the start waits for every line its plan asked for, within its 30 s, and fails naming the one that never came; stderr is read, with stdout, for as long as it runs into a ring of its last 1 000 lines; SIGTERM to stop it (sync and checkpoint on the way down), on Windows the end of its stdin (there SIGTERM is TerminateProcess, no checkpoint), SIGKILL after 30 s; given a few variables (`env.ts`: `HOME`, `PATH`, `TMPDIR`, `LANG`, `LC_*`, `USER`, `LOGNAME`, `TZ`, on Windows compared case-blind and with its own names for the system's, temporary and user's folders) and nothing else of the app's environment. `process.ts` takes the spawn it is handed, so `node --test` drives the real binary through it |
| `src/bun/session.ts` | **the one place a token reaches a page**: the preload that defines `window.fennecHost` (below) |
| `src/bun/windows.ts` | what a studio window is held to; the notice window; `holdTo`, which holds every window of the app to its address (on Windows a page that loaded before Electrobun added its preload is loaded again) |
| `src/bun/app.ts` | open a file or a saved server, make a new database, serve, stop and restart a database, take and restore backups, keep the lists; **one server a file**, whatever starts or stops one going through the file's lane one after another; one window per `file:<real path>` or `remote:<id>`; one open of a thing at a time; what a quit waits for |
| `src/bun/serving.ts`, `metrics.ts`, `backups.ts` | a server's arguments, the command the serve sheet shows, a served database's facts and the snippets an app connects with; the figures read from a server's `/_metrics`; `fennec backup`, `verify`, `restore` and `key` run with the app's environment rules, and a restore put in place without writing over a file: pure, or over a runner handed in, unit-tested |
| `src/bun/pages.ts` | the main window (`launcher` in the code, as it began) and the new-database window and what they may ask (`src/shared/rpc.ts`) |
| `src/bun/messages.ts`, `remote.ts`, `names.ts`, `dbfile.ts`, `env.ts`, `token.ts`, `listening.ts` | every failure in words, the probe of a saved server, the check of a new name and of a first collection, what a file is, the environment of what the app starts, a token and the address (or the file) it is for, the lines of a server's stderr the app acts on: pure, unit-tested |
| `src/bun/secrets.ts`, `store.ts` | the system's credential store (`Bun.secrets`; on Windows written by the app, kept on the machine, `win32.ts`; on Linux asked first, `secretservice.ts`) and `state.json` |
| `src/bun/opener.ts` | a link and a folder handed to the system, never through a shell (on Linux `xdg-open` with an argument vector), and on Windows the preload, in every document of a window, that takes each way a page names a new window before WebView2 opens one of its own: pure but for the spawn, unit-tested |
| `src/bun/webview2.ts` | Windows: the `WEBVIEW2_*` variables taken out of the app's environment before its first window, and the guard that loads a page again where WebView2 ran it before its preload: pure, unit-tested |
| `src/bun/firstload.ts`, `lostfile.ts` | a studio window's page loaded again, on the event that says so and at most three times: on Linux a first load WebKitGTK dropped before anything committed, on Windows one an address of the machine changed under, and a page that lost its script or its stylesheet as it loaded: pure, unit-tested |
| `src/bun/stores.ts` | which data store a window gets, and on Windows the store folders removed once no window is in them: pure but for the files, unit-tested |
| `src/bun/instance.ts`, `clipboard.ts` | one instance of the app at a time; a token copied to the clipboard cleared a minute later: pure but for a socket (a pipe on Windows) and a clipboard handed in, unit-tested |
| `src/launcher`, `src/newdb`, `src/notice`, `src/ui` | the app's own pages |

**One app at a time.** Two instances would each keep `state.json` and the
Keychain items as if alone: one's **Remove** would delete the token under a
server the other runs, and each would write the other's lists over. macOS opens
the running app rather than a second from Finder, the Dock and `open`, but not
from `open -n` or the binary run by hand, and Electrobun 2.0.4 has no
single-instance switch; so the first instance listens where only its user can
reach -- a socket in the user's temporary folder on macOS
(`$TMPDIR/<identifier>.instance`), in `$XDG_RUNTIME_DIR` on Linux, and on
Windows a named pipe named by the user's SID (`\\.\pipe\<identifier>.instance.<SID>`),
made with no other instance of that name and then given a DACL of its user
alone -- and a later one binds there first: refused, it asks the instance
there to show its main window and quits before it reads a list or the
credential store. A socket an instance that ended left answers nothing and is
taken over; a pipe another user made first under that name is never asked, and
the app runs unguarded rather than quit for it (`instance.ts`,
`test/instance.test.ts`). The test variant's identifier is
its own, so a check never meets an installed app.

**Open…** takes `.fennec` files (the panel is limited to them) and, whatever
is picked, looks at the file before a server is started on it
(`dbfile.ts`): `fennec-server` makes an empty file into a database and leaves
`<file>.lock` beside any file it opens, which a file picked by mistake should
not get. A file that does not start with the fennecdb signature, or is empty,
is a message, and nothing is written beside it. The one empty file that opens
is one **New database…** has just made.

A **saved server** is a window on that server's own `/_studio/`: same origin,
so no CORS to set up, and the studio is the one that server was built with.
Before the window opens the app asks the server two things (`remote.ts`) and
says what is wrong in words instead of opening a blank window: is there a
studio at `/_studio/` (served before any token), and does `/_whoami` take the
saved token. The token goes out last: `/_whoami` is asked without it first and
the token is sent only if fennecdb's own 401 (a JSON body naming an error) comes
back, and no request follows a redirect, since an `Authorization` header goes
wherever a redirect says; a redirect is a message, not a place to go. A
connection's URL, name and tenant are in `state.json` under the app's data
folder (`~/Library/Application Support/dev.fennecdb.studio/stable/`); its token
is in the Keychain, service `dev.fennecdb.studio`, name `connection:<id>`, and
nowhere else. **A token is for the address it was saved with**: the Keychain
item holds the token *and that address* (`token.ts`), and a token read back is
used only for the address it names, so a connection edited between the Keychain's
answer and the window (or an item left from before an edit) sends nothing to a
new address; and the connection is read again after the Keychain answers, and
the open stops if it changed. Changing a connection's address with no token
typed is refused as well, with the reason; **Forget token** in the edit form
takes a saved token away without a new one (a blank token field only ever means
"keep it"). A second click on a saved server while
the first is being looked at (up to a few seconds) waits for it: one window.

Each window has **a store of its own** for what a page keeps (the studio's
query history, saved queries and theme). Electrobun makes a window's page in
one store shared by every window and told apart by origin alone, and a file's
server listens on a port the system picks, so a later window on a port used
before would show the earlier file's history. So the window is made empty and
its page's view is made in it (`windows.ts`) with a store of its own: a name
without `persist:` for a file (a store that exists for the window), and
`persist:remote-<id>` for a saved server (kept between runs, apart from every
other saved server's, and cleared when the connection is removed). Electrobun's
own view of the window, blank and in the shared store, is removed on Windows
and Linux and kept on macOS, where it loads nothing and may navigate nowhere:
Electrobun 2.0.4 there makes the view on the main thread after the window
returns and removes it at once on the app's own thread, so a removal straight
after the window mostly did nothing and, falling while the view was being
made, crashed the app; removed once surely made, it cost an open about 28 ms
and freed no memory. The test variant reports it (`own-view`), and every check
that waits for a studio window holds it to that (`waitStudio`).

**New database…** is a small window of the app's own (Electrobun has no save
panel): the folder from the folder dialog, a name, and the app creates the
file with `open(..., "wx")`, which fails if the name exists (so no file is ever
made over), and starts a server on it for a moment, which takes an empty file
as a new database and, if one is asked for, runs its first collection's
`create collection` through `/query` with that server's token. A name is
checked as a file name (no `/`, `\`, `:`, no control character, no leading
dot, 255 bytes, and none of the controls that change the direction of text,
which would show `invoice<U+202E>slx.fennec` as `invoicenef.xls`), `.fennec`
is added once, and a server that then fails to start does not leave the empty
file behind. A first collection is held to a narrow grammar (`names.ts`: a
name, then fields of a known type and an optional index), so nothing typed can
close the field list and say something else; one the server still refuses (a
keyword for a name) leaves the database made and says so. The window also
takes when a write is safe on disk (`--sync`, kept for the file and used by
every server the app starts on it), a folder of backups to start from instead
(a restore, below), and **Serve it for my apps**, which hands the new file,
already a database, to the main window's serve sheet instead of a studio
window. (SQLite and PostgreSQL, which the design offers here too, are not
built yet: `fennec import` writes a file itself, and the app would have to hold
it to the single-writer rule another way.)

### A file from the desktop

A `.fennec` double-clicked in Finder, Explorer or a file manager opens in a
window of the app, started for it if it is not running; the main window is not
shown over it.

* **macOS** hands the file over as an `open-url` event, from the document type
  Electrobun writes into Info.plist (`app.fileAssociations`).
* **Windows and Linux** start the program a registration names, with the file
  as its argument. Electrobun 2.0.4 writes no registration there, and its
  launcher, the one program a registration can name, starts the app's main
  process with none of its own arguments (upstream #483, #554). It stays that
  process's parent for as long as the app runs, waiting on it, so **the app
  reads the file back from its launcher** (`handover.ts`): `/proc/<parent>/cmdline`
  on Linux; on Windows the launcher's command line, through the system, split
  by the rules the launcher's own runtime splits it by. Only a parent that is
  the `launcher` beside the app's own Bun is read. Each argument is a path,
  opened as Open… opens one (a file that is not a database is said in words);
  nothing of it is run or read as a command, and no shell is on the way.
* **The app registers itself** (`associate.ts`), at every start of the one
  instance, for its user alone, writing only what differs: so a copy unpacked
  anywhere, a copy moved and started again, and an installed one each point it
  at themselves. On Windows, under `HKEY_CURRENT_USER\Software\Classes`, a
  ProgID `dev.fennecdb.studio.fennec` whose open command is `"<launcher>" "%1"`,
  with the app's icon, listed in `.fennec\OpenWithProgids` and made `.fennec`'s
  default only where there is none, it is the app's already, or it names a
  program that is gone; a program you picked yourself ("Always use this app")
  is Explorer's own record and wins. On Linux, under `~/.local/share`, the
  shared-mime-info type `application/x-fennecdb` for `*.fennec` and a desktop
  entry for it (`MimeType=`, `Exec="<launcher>" %f`, hidden from the menus,
  which show Electrobun's own entry, and `TryExec=<launcher>`, so an entry
  whose launcher is gone is ignored), then `update-mime-database` and
  `update-desktop-database` where they are installed; nothing is made the
  type's default, which stays yours to pick. [Uninstall](#uninstall) says what
  it leaves.
* **With the app running**, a double-click starts a second instance, which
  hands the paths to the one there over the single-instance channel (only its
  user can reach it; one line of JSON) and quits before it reads a list.

**The menus.** The File menu's accelerators are CmdOrCtrl: Command on macOS,
Ctrl in the menu bar Electrobun gives each window on Windows. There they reach
no menu item while a page has the focus, which is always (WebView2's page is a
window of another process, and Electrobun 2.0.4 takes none of its keys), so
the main window takes Ctrl+N, Ctrl+O and Ctrl+Shift+O in its own page, on
Linux too; a studio window's menu bar works with the mouse. The page has the
focus because the app puts it there: Windows gives an activated window's
focus to the window itself, where no key reaches a page, so once a window's
page loads, whenever the window is activated, and when a window that was
behind another program's comes forward, the app moves the focus into the
page, only for a window already in front, never bringing one forward. Linux has no
application menu (Electrobun 2.0.4), so the main window's own buttons do what
macOS's File menu does: New database, Open file…, the Databases list (Open
Recent), Remote connections (Connect to a Server…); with the main window
closed and a file's still open, starting the app again shows it.

**The last window.** On macOS the app stays when its last window closes, in
the Dock, as a document app does, a served database still running, until
File, Quit. Windows and Linux have no Dock to keep an app with no window, so
there closing the last window quits the app, as their apps do: the quit File,
Quit is, every server stopped first by its own shutdown (the end of its stdin
on Windows, SIGTERM on Linux, each writing its checkpoint), a served
database's too, so serve a database with a window of the app left open. A
window closed while something is opening (a notice's **Try again**) quits
nothing: that open makes a window of its own. Every window the app makes is
counted (`counted`, windows.ts); `lastwindow` holds both.

## Serving a database

The main window's serve sheet (Databases, **Serve…**) starts a server on a
file for the apps on this computer or the network:

* **A port**, empty for any free one (port 0, named by the server's
  `listening on:` line; the apps then need the address again after each start),
  and **who can reach it**: 127.0.0.1, or 0.0.0.0 with a warning that plain
  http crosses the network unencrypted. A port is refused when **anything
  answers on 127.0.0.1 there**, which a bind does not show: the server binds
  with SO_REUSEADDR, under which macOS let a second server bind 127.0.0.1:P
  beside a first's 0.0.0.0:P (`process.test.ts` hit it), and the app and its
  windows reach every server on 127.0.0.1, with the token. The sheet asks as the
  port is typed ("Free now", "Taken").
* **The token** is made once (32 random bytes) and kept in the Keychain under
  `serve:<id>`, sealed for `file:<real path>` (`token.ts`), before any server
  is started with it, so the apps that hold it keep working across restarts;
  a file moved is another file and gets its own. The server gets it in its
  environment, never in argv, a URL, `state.json` or a log. **Show** asks the
  main process for it (the main window is the app's own page, held to
  `views://launcher/`); **Copy** puts it on the clipboard from the main
  process and takes it off a minute later, if the clipboard still holds it
  (something copied since is left alone; a quit takes it off at once,
  `clipboard.ts`); **New token** keeps a new one, taken at the next start.
* **Beside the data**: `--studio`, `--auto-compact off` when compaction is
  unticked (on by default, 0.5, the server's own), `--mcp`, `--metrics
  127.0.0.1:0` (on this computer whoever reaches the data), and **when a write is
  safe on disk**. "What the app runs" is the command, its secrets as dots.
* **One server a file.** Serving a file open in a window closes the window
  (its server stops), starts the served one and opens the window again on it;
  opening a served file opens a window on its server with its token. A file
  another program serves is refused by the server's `<file>.lock` and said.

**How long a served server runs, decided:** until it is stopped or the app
quits. A quit stops every one, the one shutdown (SIGTERM, then the server's
sync and checkpoint), and its stdin's end stops it if the app is killed, so
**no server outlives the app** (a run of the shell is another matter: below). After a relaunch the Servers list shows each
served database **stopped**, with the settings and the port it ran with and
why it stopped (stopped, the app quit, exited), and **Start** starts it again
with them; nothing starts by itself. One whose last start failed says **Did not
start**, its row, its chip and the sidebar, and a callout (a status: the notice
was the alert) says why in words, with **Change the port** (the serve sheet on
it, where the port was the reason) and **Start again**; its output shows the
last lines the server wrote, its error the last of them. Why is kept with its
last run in `state.json` (`StartFailure`, `messages.ts`'s `startFailure`), so a
relaunch still says it: only what the app knows, so a port something answers on
before any server is started is said as that, with no server's words, and the
port notice then has no "What the server said". A server that started at launch would
take a port and a file's lock nobody asked for this time (the file may be open
in another program now), and one served to the network would be exposed again
without a decision. The design's **Start it when I log in** is not built: a
login item outlives the app, so its server would be one with nobody holding its
stdin, its token would have to sit where launchd reads it (a plist's
environment, which the token never goes in), and a later app would have to find
and adopt it, the registry and reaper this app was rid of.

The **Servers** list shows each served database, running or stopped: its
statements a second and median answer (between two reads of the server's own
`/_metrics`, every 2 s while it is in view), connections and file size, its
settings in words, where another machine reaches it and its metrics, how to
connect from curl, JavaScript, Python or a `.env` (the token left out), and the
server's output (stderr and stdout, its last lines, all 1 000 on **Show full
log**). Open studio, Settings (the sheet again: Restart server with what
changed), Restart, Stop, and for a stopped one Start and Remove (its settings
and its Keychain item go).

## Backups

Each database's backups go to a folder the user picks (Backups, **Set up**),
sealed with a key file or not, and are taken by the bundled shell:

* **Back up now**: `fennec backup http://127.0.0.1:<port> <folder>` adds an image
  of the database, taken while it runs, to the folder (`fennec archive`'s layout,
  so the shell's `verify`, `restore` and `prune` read it). It speaks the
  replication stream, so a server the app starts on a file **whose backups are
  set up** has a replication token in its environment (random, for that start,
  never stored) and `--replication-buffer 1` (1 MiB: an image needs none of the
  writes a replica that falls behind is sent, and the default is 64); the shell
  is given the token in its environment as well. **Only those:** a replication
  token also turns the server's change feed on, and `/_changes` answers every
  write to the data token, from the network for a database served there, which
  a file with no backups has no reason to offer. It is taken from the server
  serving the file, the one behind its window, or one started for the backup
  alone and stopped after (exit 0), whose `<file>.lock` refuses a file another
  program has; a server started before the backups were set up has no stream,
  and the backup says to restart it (Set up says so too). A server under
  `--sync off` serves no stream (it refuses a replication token): its backup is
  refused with the reason.
* **Sealed**: `--key-file` names a key **Make a new key…** writes with `fennec
  key` (0600, never over a file). A key **anywhere under the folder that was
  picked** is refused (the backups' folder, or the one above it when that is
  named after the database, as Choose… names it: the folder a user copies or
  syncs whole), compared as real paths, through links; so is one **on the disk
  the backups go to, when that is not the database's** (whoever takes the
  drive has both). A key others on the Mac may read is said, not refused, with
  its mode: one copied in may have lost `fennec key`'s 0600 (`keyPlacement`).
  Only the key's path is in `state.json`.
* **Verify**: `fennec verify`, what the folder can restore.
* **Restore…**: `fennec restore <folder> <new file> [--to-change n]`, from the
  newest image or any listed. **`fennec restore` writes over whatever is at the
  name it is given, a file a server is serving included** (tried: it did, exit
  0), so it writes into a folder of its own made for that restore beside the
  new file (`mkdtemp`, `.<name>.restoring-XXXXXX/db.fennec`), and the result is
  put in place with `link`, which fails if the name is taken (on a disk without
  hard links, exFAT or FAT32, a copy with `COPYFILE_EXCL`, fsynced before it is
  said to be done): never over a file. **A folder, not a name:** the shell
  writes beside its output too (`<out>.restoring`, `<out>.saving`, its
  lock), so two restores to one name shared those and broke each other; the folder goes whole
  once the restore ends, however it ends. Two restores to one name also wait
  for each other in the app, so the second finds the first's file and is
  refused, and the Restore button is off while one runs
  (`test/backups.test.ts` runs three at once). The new file opens in a window.
  New database's **A backup** is the same restore.
* **The shell's runs end with the app's quit, not its death.** `fennec backup`,
  `verify`, `restore` and `key` do not read their stdin, so a pipe the app held
  would not stop one, and macOS has no parent-death signal. A quit stops every
  run (SIGTERM, which a one-shot command takes as its end) and waits for its
  caller to see it end, before the servers stop: a backup stopped so leaves no
  image (an image is written as `.tmp` and renamed once whole), a restore
  nothing at the new name, its folder removed; no run starts after (`stopCli`).
  An app **killed** (not quit) leaves a run under way to finish on its own: a
  backup adds its image, and a restore's file stays in its hidden folder,
  `.<name>.restoring-XXXXXX`, beside where it was going.
* Not built, each for a reason: a **continuous archive** (`fennec archive`, the
  design's "written as the server writes") runs until interrupted and has no
  `--exit-on-stdin-close`, so killing the app would leave it running; and
  `prune` from the app.

## The security model of the token hand-off

A studio is "a page with no authority of its own": it holds a token and sends
it. So a window that shows one gets:

* **A token that is never in a URL, a query, a fragment or argv.** For a file
  the app makes 32 random bytes per server start, gives them to that server in
  its environment (`ps` shows every user's processes' arguments, not their
  environment), and hands the page the same token in its preload.
  For a saved server, and a served database, the token comes from the Keychain. The preload is a user
  script that runs at document start, in the page's own world and before its
  modules, and defines **`window.fennecHost`**, frozen, with the session
  `{server, token, tenant}` in it, **only if `location.origin` is the server's
  own** (site/content/docs/studio.html#host): it runs in every page the window
  loads, a redirect's or a sign-in page's, and a page of another origin that
  found `fennecHost` would read the token. The studio takes the session only
  frozen and naming the origin that served it, **never stores it** (the token
  is in no storage of the page's), shows no sign-in form and no Sign out (the
  app holds the connection), and says the app handed it none, without sending
  anything, if it finds no session. `test/session.test.ts` runs the script as a
  page would and then asks the studio's own `studio/connect.js` what it makes of
  it: with another origin, a lookalike host, a token that tries to break out of
  the string, and an attempt to redefine or change what was handed over;
  `checks/sandbox.mjs` asks the running window (the preload does run in the
  page's world: an isolated one would leave the studio with nothing).
* **No call into the main process from a page a server serves.** A studio
  window is `sandbox: true`: the RPC bridge to Bun is not injected, only the
  event-only `__electrobunSendToHost` a window keeps, which carries a message
  one way and calls nothing (`checks/sandbox.mjs` lists every global and fails
  on any other). It does not answer for `views://` either
  (`allowedProtocols`), whose handler would let the page read the app's own
  pages. A notice window is sandboxed too, and draws what it is told with
  `textContent`, so what a server said is text there, never markup.
* **Every window is held to where it is.** The windows with the RPC bridge, the
  launcher and the new-database window, have Electrobun's full preload added to
  every document they load, so a link or a file dropped on one would load a
  page that is handed `openPath`, `openConnection` and the saved servers: each
  is held by navigation rules to its own `views://` folder, as a notice window
  is (`holdTo`; `checks/pages.mjs` fails without it). A studio window is held
  to its server's origin (the constructor's option did not take in 2.0.4;
  `setNavigationRules` does), and an address that is a glob (`*` in a host) is
  refused, being the rule's pattern. A link out of a studio window, `window.open`
  included, goes to the default browser as a web address, never as a `file:` or
  a custom scheme, and at most one in three seconds from a window (see below).
* **One process per file, never two over a file.** `fennec-server` takes
  `<file>.lock`; a second program is refused and the app says so. The app
  never starts a second server on a file it is still starting one for, nor one
  on a file whose server is still stopping.
* **No environment of the app's for the server**, but the allowlist: the server
  reads `OTEL_EXPORTER_OTLP_*` (trace export), `FENNEC_JWT_SECRET` and more, and
  an app started from a shell must not hand them to a database it opens.

**What is not covered, said as it is:**

* **The system's credential store keeps the token from other users and from
  pages, not from other programs of the same user** (the Keychain here; Windows'
  Credential Manager and Linux's Secret Service bind an item to no program
  either). The Keychain's client here is the bundled
  `bun`, a general-purpose runtime that any program running as that user can
  run with a script of its own (`Bun.secrets.get({service, name})`, the service
  being the app's identifier and the name `connection:<id>` from `state.json`),
  and nothing in the app makes the Keychain ask first; it is likely not to. Whether
  a signed build's items are bound to the signing identity so that the system
  asks for another program is to be looked at with the first signed build
  (below). A program that can run as the user can also read the files and the
  memory of the app: the app is as exposed as the Mac it runs on to what
  already runs as its user.
* The token of a local server lives in the app's and the server's memory and in
  the page's (`window.fennecHost`, readable by any script of the studio's own
  page, which is the studio) until the window closes; it is in no storage.
* A saved server on plain `http://` to another machine sends its token
  unencrypted: the launcher warns where the address is typed.
* **A chosen port is looked at, not held, until the server binds it.** The app
  refuses a port something answers on at 127.0.0.1 (Serving, above), then
  starts the server, which binds it a moment later: a program that binds
  127.0.0.1 on that port in between gets the app's and its windows'
  connections, the token with them (after the start, a server on 0.0.0.0 is
  the case under Not yet). It takes a program already running on this Mac,
  and one running as you can read the token anyway (above). A window's
  server, on 127.0.0.1 and a port the system picks, has no such moment.
* **A token copied to the clipboard** is there for a minute, as anything
  copied is: for every program of yours to read, and for Universal Clipboard to
  carry to your other devices where it is on. It is taken off then if the
  clipboard still holds it, and at a quit.
* **A server's page can start a download into `~/Downloads` without a prompt**
  (a `Content-Disposition: attachment`, a link with `download`): Electrobun 2.0.4
  lets any download through whatever the navigation rules say, and gives the app
  only `download-started`, `-progress`, `-completed` and `-failed` events after
  the fact, no hook that could refuse one. The file is the server's to name and
  to fill, as a browser's download is a site's; macOS puts the quarantine flag on
  it, and Gatekeeper checks what is opened from it. The page is the studio of a
  server you chose to open, and no studio route sends one that it was not asked
  for. If a later Electrobun has a decision hook, studio windows should deny.
* **A page can ask for a link to open in your browser without a click**
  (`window.open` from a script): Electrobun 2.0.4 does not say whether a click
  made the request. The app hands over only web addresses, and at most one in
  three seconds from a window, so a server's page cannot open tabs without end;
  the page is the studio of a server you chose to open.

### No server outlives the app

macOS has no parent-death signal, so a child is not told when its app is
killed (not quit). But the system closes every descriptor a dead process held,
and each server's stdin is a pipe the app holds the write end of
(`--exit-on-stdin-close`, site/content/docs/server.html): the server sees it
end, **`kill -9` too** (TerminateProcess on Windows), and shuts down as on SIGTERM (sync, checkpoint, its lock
let go, exit 0) instead of running on holding the file with nobody to answer.
Nothing is noted on disk and nothing is stopped at the next launch: an earlier
app's registry and reaper are gone, since no release of this app ever held a
server that would need them. The write end must stay in the app alone: a child
that inherited it would keep the server's stdin open after the app was gone
(`checks/orphan.mjs` opens two files one after the other, reads the descriptor
tables -- lsof on macOS, `/proc` on Linux -- to see that each server's stdin is
written to by the app alone, kills the app, and needs both to end and both
files to be free; Windows has no table it reads). On Windows the end of that
stdin is also how the app stops a server: its SIGTERM is TerminateProcess. A quit waits for every server, one
being started and one whose window closed a moment ago included.

A run of the `fennec` shell is not a server, and is not held so: a quit stops
it, and a killed app leaves it to finish alone (Backups, above).

## What a failure looks like

Every one is a window of the app's own, never a native alert (a native message
box is a synchronous call that stops the main process, and with it every
server's supervision, until someone clicks): its title and message, what to do,
and what the server said in a fold, open as it comes (a `<details>`, "What the
server said"; an error of the app's own is named as that). A served database
that did not start also says so in Servers until it starts
([Serving a database](#serving-a-database)).

| | message | button |
|---|---|---|
| the file is open in another program | "This database is open in another program: close it there first; two programs over one file would corrupt it", with what the server said | Try again |
| the file is not a database, or is empty | said before a server is started; nothing is written beside it | |
| the server could not start | "Could not open the database", with what it said (exit 1) | Try again |
| the server refuses how the app starts it (exit 2) | "This app's database server is out of step with it": the app and its server were built apart; rebuild | |
| the server dies under a window | "The database server stopped; nothing written before it stopped is lost", the exit and its last lines | Open again |
| a served database's server exits unasked | "A database server stopped", the exit and its last lines; its windows closed | Start again |
| a port another program answers on | "Port 8080 is taken", before any server is started (no server's words then), or with what the server said | Change the port |
| a saved server is unreachable | "Could not reach the server": nothing is listening, the name does not resolve, no answer in 6 seconds, its certificate is not accepted | Edit connection |
| it has no studio | "This server has no studio: start it with `--studio`" | |
| it redirects | "The server sent us somewhere else", and where; the token is not sent on | Edit connection |
| the token is refused, or none is saved and one is needed | "The server refused the saved token" / "asks for a token" | Edit connection |
| a file that is gone, a folder | said, nothing opens | |

## Signing and notarization

`make studio-desktop` signs and notarizes when `ELECTROBUN_DEVELOPER_ID` is set
(the certificate's name, `Developer ID Application: Name (TEAMID)`, in a
keychain on the machine) and, for notarization, either an App Store Connect API
key (`ELECTROBUN_APPLEAPIKEY`, `ELECTROBUN_APPLEAPIISSUER`,
`ELECTROBUN_APPLEAPIKEYPATH`, the path of the `.p8`) or an Apple ID
(`ELECTROBUN_APPLEID`, `ELECTROBUN_APPLEIDPASS`, `ELECTROBUN_TEAMID`); an empty
variable is unset. Hutch signs the nested Mach-O files (the bundled
`fennec-server` among them), the app and the DMG, submits, staples and
validates. The test variant is never signed.

`.github/workflows/desktop.yml` signs **only by hand, from `main`, in a GitHub
Environment that holds the secrets**, so that a pull request, a push or a
dispatch of another branch never reaches one and the code that is signed is
main's.

**It is not ready for a release: no secret goes in yet.** What the job signs is
Electrobun's own DMG, the self-extractor, under the name Electrobun gives it,
where a release ships the app unpacked ([what the DMG holds](#download)) under
the name the installers and the download page look for. `scripts/attach.sh`
refuses it, so a release dispatched with the secrets in place gets no DMG, signed
or not. The job has first to sign, notarize and staple the DMG `scripts/dist.sh`
makes, and to hold it with `scripts/checks/dist.mjs`.

**A maintainer then sets it up once, in this order** (RELEASING.md has the `gh`
commands):

1. **First**, Settings, Environments, New environment: **`desktop-signing`**,
   with a required reviewer (a dispatch then waits for a person) and the
   deployment branch limited to `main`. **No secret goes in before this is
   done**: a secret in an Environment with no rules yet is readable by a job from
   any branch that names it.
2. **Then**, in that Environment (not in the repository's secrets, where any job
   could read them):

   | secret | what |
   |---|---|
   | `ELECTROBUN_DEVELOPER_ID` | the certificate's name |
   | `MACOS_CERTIFICATE_P12`, `MACOS_CERTIFICATE_PASSWORD` | the Developer ID Application certificate and its key as a `.p12`, base64, and its password (a runner has no keychain to read the certificate from) |
   | `ELECTROBUN_APPLEAPIKEY`, `ELECTROBUN_APPLEAPIISSUER` | the App Store Connect API key's id and issuer |
   | `ELECTROBUN_APPLEAPIKEY_P8` | its `AuthKey_<id>.p8`, base64 |

The `sign` job's first step reads the Environment's rules back with the job's own
token and fails, before it uses anything, unless it has a required reviewer and
deployment branches limited to `main` alone. Whether that token may read them is
GitHub's to say (the Environments API asks for administration rights, which a
workflow token is not given as far as the permissions go): where it may not, the
step warns and goes on, and the order above is what stands behind it. Without
the secrets the job ends at its second step with a notice. With them,
Actions, desktop, Run workflow, with a release's tag (`vX.Y.Z`, or
`vX.Y.Z-rc.N` for a candidate): the job
bundles that release's server (SHA-256 checked), signs and notarizes with the
certificate in a keychain of its own that only `codesign` and `security` may
use (and no cache restored in it), holds the result to the same hook check the
unsigned build passes and to `codesign --verify --deep --strict`, the hardened
runtime and the Developer ID on the bundled server, `spctl` and `stapler
validate` (app and DMG), and uploads the DMG. A separate job, which has the
workflow's write permission and none of the secrets, then runs
`scripts/attach.sh` on it, as on the unsigned ones, for the release. Where the
Environment holds no secrets, the unsigned DMG
([Download](#download)) is attached instead, by a job of the same kind; a
signed one wins, and a signing job that fails attaches nothing. The tag is
held to that form, the one `release.yml` takes, before it reaches `make`, which
expands what it is given.

**Not exercised (this repository had no Developer ID certificate when this
was written), to look at with the first signed build:** that the bundled
`fennec-server` carries a valid signature with the hardened runtime
(notarization fails otherwise; the job greps for it); that the first launch's
unpacking (above) does not break the seal of a signed and notarized bundle, and
what a Gatekeeper check says about the app afterwards; whether the Keychain
items, once the app is signed, are readable only by it or by `bun` run by any
program of the user (above); that they keep their access across an update,
which needs the signing identity and bundle id to stay fixed.

## Uninstall

On macOS, move `fennec studio.app` to the Trash; Info.plist was its `.fennec`
registration, and it goes with it.

On Windows and Linux removing the app's folder (`stable\app` or `stable/app`
below, or wherever a zip or tarball was unpacked) and the shortcut or menu
entry `install.ps1 -App` or `install.sh --app` made, as they print, leaves the
`.fennec` registration the app writes itself at each start, for its user
alone ([A file from the desktop](#a-file-from-the-desktop)), and the app has no
uninstall of its own yet ([Not yet](#not-yet)). Nothing else on the machine
writes or removes it. What it is, exactly, and how to take it away:

* **Windows**, three things under `HKEY_CURRENT_USER\Software\Classes`, nothing
  of the machine's:
  - the key `dev.fennecdb.studio.fennec` (the ProgID: its name, its
    `DefaultIcon`, and `shell\open\command` naming the launcher);
  - the value `dev.fennecdb.studio.fennec` in `.fennec\OpenWithProgids`;
  - `.fennec`'s default value, where it took it (it names the ProgID: `reg
    query HKCU\Software\Classes\.fennec /ve` says so).

  Left alone, a double-clicked `.fennec` says Windows cannot find the launcher.
  From a Command Prompt or PowerShell:

  ```
  reg delete HKCU\Software\Classes\dev.fennecdb.studio.fennec /f
  reg delete HKCU\Software\Classes\.fennec\OpenWithProgids /v dev.fennecdb.studio.fennec /f
  reg delete HKCU\Software\Classes\.fennec /ve /f
  ```

  (the last only where the query above names the ProgID: another program's is
  not the app's to remove). A program you picked for `.fennec` ("Always use
  this app") is Explorer's own record, under
  `Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\.fennec`,
  never written by the app, and stays Explorer's.
* **Linux**, two files under `~/.local/share` (`$XDG_DATA_HOME` where that is
  set): `applications/dev.fennecdb.studio.desktop` (hidden from the menus;
  `install.sh`'s menu entry is `applications/fennecstudio.desktop`) and
  `mime/packages/dev.fennecdb.studio.xml`, then the two caches made again
  without them. The entry's `TryExec` names the launcher, so once that is gone
  the desktop ignores it and nothing points nowhere; to take both away:

  ```bash
  rm ~/.local/share/applications/dev.fennecdb.studio.desktop ~/.local/share/mime/packages/dev.fennecdb.studio.xml
  update-mime-database ~/.local/share/mime; update-desktop-database ~/.local/share/applications
  ```

What else the app keeps is its user's data, left on purpose: the folder above
the app (`%LOCALAPPDATA%\dev.fennecdb.studio`, `~/.local/share/dev.fennecdb.studio`:
the recent files, saved connections and served databases in `stable/state.json`,
and the pages' stores; on Linux WebKit's cache in `~/.cache/dev.fennecdb.studio`
too), and the tokens in the credential store (Windows: `cmdkey /list`, the
targets that start `dev.fennecdb.studio/`, each removed by `cmdkey
/delete:<target>`; Linux: `secret-tool clear service dev.fennecdb.studio`).
Your database files are wherever you made them, and nothing of the app removes
them.

The registration names the copy that started last: a copy moved elsewhere and
started there points it at itself. So while any copy runs there is nothing
stale for it to drop, and once the last is removed none runs to drop it: the
lines above are the uninstall until the app has one of its own. The test
variant's (`dev.fennecdb.studio.test`) is removed by `run.mjs` at the start and
the end of every run.

## Not yet

* From the design: import from SQLite or PostgreSQL, a folder of tenants
  (`--dir`) served as a node, folders watched for databases, continuous
  archives and Start it when I log in (both above, for their reasons).

* Updates: Electrobun makes bsdiff patches against a release it can download,
  and nothing is published; a new version is a new DMG, zip or tarball.
* Intel Macs. And on Windows and Linux: a signing hook on Windows (Hutch does
  not sign there: Authenticode is the owner's sixth decision in
  docs/design/windows.md), an uninstall of the app's own (removing its folder
  leaves the `.fennec` registration: [Uninstall](#uninstall)), a `.deb` or
  `.rpm`.
* On Linux the app does not start from a folder whose path holds a `$` or a
  backslash (seen: Electrobun's core could not load its native library under
  `$(...)`, and Bun 1.4.0 reads a backslash in its script's path as a
  separator), nor, by the loader's rules for the `LD_LIBRARY_PATH` its
  launcher sets, a `:` or a `;`; and it does not register one holding a `%`,
  which GIO would look for as `%%`. The installed places hold none of them.
* On Windows a file handed to the app while it runs opens in a window that
  may not come to the front (the shell lets the program it starts take the
  foreground, and that is the second instance, which quits); not seen on CI,
  which has no one at the screen.
* A stable origin for a file: the server listens on a port the system picks.
  A window's store is its own, so nothing a file's page keeps (its theme, its
  history) carries to the next open of the file.
* A `<file>.lock` stays beside every file the app opens, holding the last
  holder's `<pid> <program>` line, which a refusal names it by; that is
  `fennec-server`'s, not the app's.
* A database served to the network is reached by the app's own windows on
  127.0.0.1. A program of another user that binds 127.0.0.1 on that port after
  the server started would take those connections, as one could in the moment
  between the check before the start and the server's bind (What is not
  covered, above); the Mac's own rules on binding a port another user holds
  decide whether it can.
