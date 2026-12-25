// What every check shares: starting the test variant of the app, driving it
// through its control file and reading what it reports.
//
// The test variant (FENNEC_DESKTOP_TEST_BUILD=1, `make studio-desktop-test`)
// holds src/bun/testhooks.ts, which a shipped app does not. It reads
//   FENNEC_DESKTOP_REPORT  a file it appends one JSON fact a line to
//   FENNEC_DESKTOP_CONTROL a file of commands, one JSON object a line
//   FENNEC_DESKTOP_OPEN / _LAUNCHER  what to show at start
// and has its own identifier (dev.fennecdb.studio.test), so userData and the
// Keychain service are its own too.
//
// The same checks drive it on macOS, Linux and Windows: what differs by system
// is here -- where the app is and how it is installed, its folders, the
// processes on the machine, the credential store, a killed program's exit
// code, a path's separator and whether the file system tells case apart. Which
// checks a system does not run yet, and why, is run.mjs's list.
//
// Environment:
//   FENNEC_DESKTOP_APP  the test variant (default: macOS build-test/stable-macos-arm64/fennec studio test.app;
//                       Windows and Linux the copy `warmup` installs into its folder)
//   FENNEC_SERVER_BIN   a fennec-server to start by hand (default bin/fennec-server, .exe on Windows)
//   SD_DIR              where data, logs and reports go (default a fresh directory under the system's temp one)
import { execSync, spawn, spawnSync } from 'node:child_process';
import { appendFileSync, closeSync, copyFileSync, existsSync, mkdirSync, openSync, readdirSync, readFileSync, realpathSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { delimiter, join, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

export const MAC = process.platform === 'darwin';
export const WIN = process.platform === 'win32';
export const LINUX = process.platform === 'linux';

/** This directory (integrations/studio-desktop), with a separator at its end. A URL's pathname is /D:/a/... on Windows. */
export const HERE = fileURLToPath(new URL('../..', import.meta.url));
export const IDENTIFIER = 'dev.fennecdb.studio.test';
/** A list of paths in one variable (FENNEC_DESKTOP_OPEN), as PATH is one: ";" on Windows, where a path holds a ":". */
export const LIST = delimiter;

/**
 * The test variant's folder, Electrobun's `<appData>/<identifier>`: its userData
 * (`stable/`, state.json in it) on every system, and on Windows and Linux the
 * installed app (`stable/app`) and the pages' stores too.
 */
export const APP_DATA = MAC
  ? join(homedir(), 'Library', 'Application Support', IDENTIFIER)
  : WIN
    ? join(process.env.LOCALAPPDATA ?? join(homedir(), 'AppData', 'Local'), IDENTIFIER)
    : join(process.env.XDG_DATA_HOME || join(homedir(), '.local', 'share'), IDENTIFIER);
/** Where the test variant keeps its state.json. */
export const USER_DATA = join(APP_DATA, 'stable');

/** The test variant's builds: what runs from here is the test variant's, its installer on Windows and Linux. */
const BUILT = join(HERE, 'build-test');
/**
 * What installs the test variant on Windows and Linux, where a stable build is
 * an installer and not an app that runs in place: on Windows the build's
 * `<name>-Setup.exe` beside its payload (the build folder's own
 * `bin/launcher.exe` answers "Not a valid self-extracting installer"); on Linux
 * the build folder's `bin/launcher`, a self-extractor that installs the app into
 * USER_DATA/app and starts it -- and, run again, installs it again over the app
 * it started. So `warmup` runs it once, and every other check runs the
 * installed app. None on macOS, where the build unpacks itself in place.
 */
function installer() {
  const dir = join(BUILT, `stable-${WIN ? 'win' : 'linux'}-${process.arch}`);
  const names = existsSync(dir) ? readdirSync(dir).sort() : [];
  const found = WIN ? names.find((n) => /-Setup\.exe$/.test(n)) : names.find((n) => existsSync(join(dir, n, 'bin', 'launcher')));
  if (!found) return join(dir, 'no-installer-here-build-the-test-variant');
  return WIN ? join(dir, found) : join(dir, found, 'bin', 'launcher');
}
export const INSTALLER = MAC ? null : installer();
export const APP = process.env.FENNEC_DESKTOP_APP ?? (MAC ? `${HERE}build-test/stable-macos-arm64/fennec studio test.app` : join(USER_DATA, 'app'));
export const EXE = MAC ? `${APP}/Contents/MacOS/launcher` : join(APP, 'bin', WIN ? 'launcher.exe' : 'launcher');
export const SERVER = process.env.FENNEC_SERVER_BIN ?? join(HERE, 'bin', `fennec-server${WIN ? '.exe' : ''}`);

/**
 * Whether the exit code a server reported is that of a process killed from
 * outside (`kill -9`): no code and the signal on a Unix (137 where a shell
 * reports it), 1 on Windows, where Node's and Bun's SIGKILL is
 * TerminateProcess(handle, 1).
 */
export const killedCode = (code) => (WIN ? code === 1 : code === null || code === 137);
/** How the app says so in a notice. */
export const KILLED_SAID = WIN ? /code 1\b/ : /killed by a signal|code 137/;

// Resolved, so a separator SD_DIR was given with (Git's bash writes D:\a\_temp/x) is the system's.
export const D = resolve(process.env.SD_DIR ?? join(tmpdir(), 'fennec-desktop-checks'));
mkdirSync(join(D, 'data'), { recursive: true });
mkdirSync(join(D, 'logs'), { recursive: true });
/** D as the app sees it (realpath: /tmp is /private/tmp on macOS), for the keys of its windows. */
export const R = realpathSync(D);
export const REPORT = join(D, 'report.jsonl');
export const CONTROL = join(D, 'control.jsonl');

/**
 * Whether the file system the checks write on tells `a` from `A`: APFS by
 * default and NTFS do not, ext4 does. Asked of the folder itself, not assumed
 * by system (APFS can be made case-sensitive).
 */
export const CASE_BLIND = (() => {
  const probe = join(R, `case-probe-${process.pid}`);
  writeFileSync(probe, '');
  try {
    return existsSync(join(R, `CASE-PROBE-${process.pid}`));
  } finally {
    rmSync(probe, { force: true });
  }
})();

export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
export const now = () => Date.now();
export const log = (...a) => console.log(...a);
export const step = (title) => console.log(`\n-- ${title}`);

export function sh(cmd) {
  try {
    return execSync(cmd, { stdio: ['ignore', 'pipe', 'ignore'], maxBuffer: 1 << 26 }).toString().trim();
  } catch {
    return '';
  }
}

/**
 * The PowerShell that asks WMI on Windows: PowerShell 7 (`pwsh`) where there is
 * one, else Windows PowerShell. On windows-11-arm the latter runs emulated and
 * took 42 to 45 s a query (its CIM module loading), `pwsh` 0.6 s; on
 * windows-latest both 0.4 s.
 */
export const POWERSHELL = WIN ? ((process.env.PATH ?? '').split(delimiter).some((d) => d && existsSync(join(d, 'pwsh.exe'))) ? 'pwsh.exe' : 'powershell.exe') : null;

/**
 * Every process on the machine: {pid, ppid, rss (KB), command}, and on Windows
 * `started` (ms since 1970): a parent pid there is the one the creator had,
 * never changed after it ends, and pids are handed out again, so a parent is
 * the one its pid names only if it started first (checks/tree.mjs). It throws
 * where the system has not listed them within `ms`.
 */
export function procs(ms = 30000) {
  if (WIN) {
    // No ps: the command lines are WMI's. A program's path comes quoted, and is taken out of its quotes.
    const ps = "Get-CimInstance Win32_Process | ForEach-Object { '{0} {1} {2} {3} {4}' -f $_.ProcessId, $_.ParentProcessId, [int64]($_.WorkingSetSize / 1024), $(if ($_.CreationDate) { ([DateTimeOffset]$_.CreationDate).ToUnixTimeMilliseconds() } else { 0 }), $_.CommandLine }";
    return execSync(`${POWERSHELL} -NoProfile -NonInteractive -Command "${ps}"`, { maxBuffer: 1 << 26, timeout: ms })
      .toString()
      .split(/\r?\n/)
      .map((l) => /^\s*(\d+)\s+(\d+)\s+(\d+)\s+(\d+)\s+(.+)$/.exec(l))
      .filter(Boolean)
      .map((m) => ({ pid: +m[1], ppid: +m[2], rss: +m[3], started: +m[4] || undefined, command: m[5].replace(/^"([^"]*)"/, '$1') }));
  }
  // A bound: a `ps` that hangs would otherwise hang the check, and a hosted runner's own cleanup with it.
  // procps' `args` is BSD's `command`, the whole command line.
  return execSync(MAC ? 'ps -axww -o pid=,ppid=,rss=,command=' : 'ps axww -o pid=,ppid=,rss=,args=', { maxBuffer: 1 << 26, timeout: ms })
    .toString()
    .split('\n')
    .map((l) => /^\s*(\d+)\s+(\d+)\s+(\d+)\s+(.*)$/.exec(l))
    .filter(Boolean)
    .map((m) => ({ pid: +m[1], ppid: +m[2], rss: +m[3], command: m[4] }));
}
/**
 * Windows: the shell's dimming windows (class Shell_SystemDim) there now, each
 * as its process, the program's name, when it started, whether it is visible
 * and its rectangle. A picker of the shell's ("Open with", PickerHost.exe)
 * dims the whole screen under itself, and a click anywhere lands on the dim:
 * on the windows-11-arm runner the firewall's prompt for a program listening
 * on 0.0.0.0 (desktop.yml now turns it off) lay over every window, and `menu`'s
 * click into its main window's page landed on it.
 */
export function dimWindows() {
  return screenNow().dims;
}

/**
 * Windows: what is on the screen that a check's input meets, through one
 * PowerShell: the dimming windows (`dimWindows`) and the window in front, by
 * its process, the program's name, when it started and its title.
 */
export function screenNow() {
  const ps = [
    `Add-Type -Namespace FennecCheck -Name Dim -MemberDefinition '[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindowExW(IntPtr parent, IntPtr after, string cls, string title); [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h); [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid); [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, int[] r); [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow(); [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr h, System.Text.StringBuilder s, int n);'`,
    `function Started($p) { if ($p.StartTime) { $p.StartTime.ToUniversalTime().ToString('o') } else { '-' } }`,
    `$h = [IntPtr]::Zero`,
    `while (($h = [FennecCheck.Dim]::FindWindowExW([IntPtr]::Zero, $h, 'Shell_SystemDim', $null)) -ne [IntPtr]::Zero) { $o = 0; [void][FennecCheck.Dim]::GetWindowThreadProcessId($h, [ref]$o); $r = New-Object int[] 4; [void][FennecCheck.Dim]::GetWindowRect($h, $r); $p = Get-Process -Id $o -ErrorAction SilentlyContinue; 'D {0} {1} {2} {3} {4}' -f $o, $p.ProcessName, (Started $p), [FennecCheck.Dim]::IsWindowVisible($h), ($r -join ',') }`,
    `$f = [FennecCheck.Dim]::GetForegroundWindow(); $o = 0; [void][FennecCheck.Dim]::GetWindowThreadProcessId($f, [ref]$o); $t = New-Object System.Text.StringBuilder 256; [void][FennecCheck.Dim]::GetWindowTextW($f, $t, 256); $p = Get-Process -Id $o -ErrorAction SilentlyContinue; 'F {0} {1} {2} {3}' -f $o, $p.ProcessName, (Started $p), $t.ToString()`,
  ].join('; ');
  const out = (spawnSync(POWERSHELL, ['-NoProfile', '-NonInteractive', '-Command', ps], { encoding: 'utf8', timeout: 60000 }).stdout ?? '').split(/\r?\n/).map((l) => l.trim());
  const dims = out.map((l) => /^D (\d+) (\S*) (\S+) (True|False) (.*)$/.exec(l)).filter(Boolean).map((m) => ({ pid: +m[1], name: m[2], started: m[3], visible: m[4] === 'True', rect: m[5] }));
  const f = out.map((l) => /^F (\d+) (\S*) (\S+) ?(.*)$/.exec(l)).find(Boolean);
  return { dims, front: f ? { pid: +f[1], name: f[2], started: f[3], title: f[4] } : null };
}

/**
 * Windows: program `pid`'s window asked to close, as a person closes it
 * (CloseMainWindow, WM_CLOSE). What it answered: `asked`, `no window` or
 * `gone`.
 */
export function closeWindowOf(pid) {
  const said = spawnSync(POWERSHELL, ['-NoProfile', '-NonInteractive', '-Command', '$p = Get-Process -Id ([int]$env:FENNEC_CHECK_PID) -ErrorAction SilentlyContinue; if ($p) { $p.CloseMainWindow() } else { "gone" }'], { encoding: 'utf8', timeout: 60000, env: { ...process.env, FENNEC_CHECK_PID: String(pid) } }).stdout.trim();
  return said === 'gone' ? 'gone' : said === 'True' ? 'asked' : 'no window';
}

/**
 * Windows: a program the checks started closed as a person closes it, and
 * killed only where it has no window or does not end within 15 s. Says how it
 * ended.
 */
export async function closeProgram(pid) {
  const asked = closeWindowOf(pid);
  if (asked === 'gone') return 'gone before it was asked';
  const ended = asked === 'asked' && (await until(() => !procs().some((p) => p.pid === pid), 15000, `${pid} closed by its window`).then(() => true, () => false));
  if (ended) return 'closed by its window';
  try {
    process.kill(pid, 'SIGKILL');
  } catch {
    // gone
  }
  return asked === 'asked' ? 'asked to close, did not end in 15 s, killed' : 'no window to close, killed';
}

/**
 * Windows: the dimming windows on the screen, each program that shows one
 * asked to close its window (`closeWindowOf`), never killed: the shell's
 * picker hosts outlive their windows. What was there, what each answered, and
 * whether the screen was clear within 15 s; null where nothing dimmed it.
 */
export async function clearDimming() {
  const there = dimWindows().filter((w) => w.visible);
  if (!there.length) return null;
  const how = {};
  for (const pid of new Set(there.map((w) => w.pid))) how[pid] = closeWindowOf(pid);
  const clear = await until(() => !dimWindows().some((w) => w.visible), 15000, 'the dimming gone').then(() => true, () => false);
  return { there, how, clear };
}

/** Paths compare as the system does: Windows' are case-blind (a command line may spell the drive or a folder otherwise). */
const same = WIN ? (s) => s.toLowerCase() : (s) => s;
/** A server started by hand on one of this run's files (`fennec-server.exe --file D:\...` on Windows). */
const handServer = (command) =>
  MAC
    ? command.includes(`fennec-server --file ${R}/`) || command.includes(`fennec-server --file ${D}/`)
    : /fennec-server(\.exe)? --file /i.test(command) && [R, D].some((dir) => same(command).includes(same(`--file ${dir}${sep}`)));
/**
 * The test variant's processes (the launcher, Bun, the servers it bundles) and
 * servers started by hand on this run's files. On Windows and Linux also what
 * runs from its build (the installer) and, on Windows, from its folder:
 * WebView2's processes are told the store they use there (`--user-data-dir`),
 * and outlive the app by a moment.
 */
export const mine = (ms) =>
  procs(ms).filter((p) =>
    MAC
      ? p.command.startsWith(APP) || handServer(p.command)
      : same(p.command).includes(same(APP)) || same(p.command).includes(same(USER_DATA)) || same(p.command).includes(same(BUILT)) || handServer(p.command),
  );
export const describe = (list) => list.map((p) => `${p.pid} (ppid ${p.ppid}) ${p.command.replace(APP, "<APP>").slice(0, 200)}`).join('\n');

export function lines() {
  if (!existsSync(REPORT)) return [];
  // Whole lines alone: the app may be writing the last one as it is read (seen on Linux arm64,
  // a page's text cut at byte 1127).
  const text = readFileSync(REPORT, 'utf8');
  return text.slice(0, text.lastIndexOf('\n') + 1).split('\n').filter(Boolean).map((l) => JSON.parse(l));
}
/**
 * Sends the app a command. The lines one look of the app finds run in turn,
 * but the next look's lines start beside them (testhooks.ts's `boot`), so a
 * check that sends several waits for each one's report, never the last one's
 * alone.
 */
export function cmd(o) {
  appendFileSync(CONTROL, JSON.stringify(o) + '\n');
}

let current = '';
/** Names the log a failure prints the tail of, for a check that starts the app some other way than startApp. */
export const logName = (name) => void (current = name);
/**
 * What a failure prints: the tail of the app's own log and of what it reported,
 * and whether the app still runs. An app LaunchServices started (`open -a`,
 * checks/finder.mjs) writes no log here, so a crash showed as a timeout and
 * nothing else; run.mjs keeps the crash report beside the logs. The app's log
 * is not the record of its last seconds: Electrobun's native layer writes its
 * lines with printf, which a file takes a block at a time (on Windows the log
 * of a failed `newdb` ended about 30 s before its failure, its last lines
 * another window's); the reports are.
 */
function context() {
  const tail = (file, n) => (existsSync(file) ? readFileSync(file, 'utf8').split('\n').slice(-n).join('\n') : '(none)');
  let running;
  try {
    running = describe(mine()) || '(none: the app has exited, or crashed; a crash report, if one was written, is kept as <check>.crash-*)';
  } catch (e) {
    running = `(not listed: ${e.message})`;
  }
  return `\n--- app log (${current}; buffered: its last seconds may be missing) ---\n${tail(`${D}/logs/${current}.app.log`, 25)}\n--- last reports ---\n${lines().slice(-12).map((l) => JSON.stringify(l).slice(0, 220)).join('\n')}\n--- the app's processes ---\n${running}`;
}

/**
 * The first report line `pred` accepts, waiting for it as long as `ms`: an event is waited for, never slept to.
 * A command the app could not carry out while it waits (`cmd-failed`, testhooks.ts) fails the
 * wait at once with what the app said: the answer waited for cannot come after it. One that
 * failed before is an earlier step's, which that step answered for.
 */
export async function waitFor(pred, ms = 30000, label = 'a report') {
  // A label may be a function, called at a failure: what it says is read then (`waitStudio`).
  const said = () => (typeof label === 'function' ? label() : label);
  const t0 = now();
  const from = lines().length;
  for (;;) {
    const all = lines();
    const hit = all.find(pred);
    if (hit) return hit;
    const refused = all.slice(from).find((l) => l.what === 'cmd-failed');
    if (refused) throw new Error(`waiting for ${said()}: the app could not carry out ${refused.cmd}: ${refused.message}${context()}`);
    if (now() - t0 > ms) throw new Error(`timeout waiting for ${said()}${context()}`);
    await sleep(40);
  }
}
/** Polls `fn` (which may be async) until it returns something truthy, which is returned. */
export async function until(fn, ms = 10000, label = 'a condition') {
  const t0 = now();
  for (;;) {
    const v = await fn();
    if (v) return v;
    if (now() - t0 > ms) throw new Error(`timeout waiting for ${label}${context()}`);
    await sleep(80);
  }
}
/** Asserts nothing arrives within `ms`: the one place a check has to wait for a thing that must not happen. */
export async function waitNone(pred, ms, label) {
  const t0 = now();
  while (now() - t0 < ms) {
    const hit = lines().find(pred);
    if (hit) throw new Error(`${label}: ${JSON.stringify(hit)}${context()}`);
    await sleep(40);
  }
}

let evals = 0;
/** Sends the window `key` a script (`evalIn` says which), and returns the id its answer is reported under. */
function sendEval(key, js) {
  // A script reaches the page as one line (executeJavascript), where a `//`
  // comment would swallow what follows it: the eval would never answer.
  if (/(^|\n)\s*\/\//.test(js)) throw new Error('an eval script holds a // comment: use /* */ or none');
  const id = `e${++evals}`;
  const wrapped = `(async()=>{try{const v=await (async()=>{${js}})();window.__electrobunSendToHost({type:"eval",id:${JSON.stringify(id)},ok:true,value:v})}catch(e){window.__electrobunSendToHost({type:"eval",id:${JSON.stringify(id)},ok:false,value:String(e)})}})()`;
  cmd({ cmd: 'eval', key, js: wrapped });
  return id;
}
/**
 * Runs `js` (statements; `return` a value) in the window `key` -- a studio
 * window's key, `launcher`, `newdb` or `notice:<n>` -- through
 * executeJavascript, not the page's own eval(): the studio's CSP forbids that.
 * The result comes back through the event-only bridge.
 */
export async function evalIn(key, js, ms = 15000) {
  const id = sendEval(key, js);
  const hit = await waitFor((l) => l.detail?.type === 'eval' && l.detail.id === id, ms, `eval ${id} in ${key}`);
  return hit.detail;
}

/** A page's visible text, whitespace squeezed. */
export const textOf = async (key) => (await evalIn(key, `return document.body.innerText.replace(/\\s+/g,' ')`)).value;

/**
 * How long a check waits for a studio window's page asked for (`waitWindow`) or
 * loaded (`waitStudio`): what must happen, bounded only so that one that will
 * not fails. A wait returns at the report, so a pass takes as long as the load
 * and no longer, whatever the bound. On Windows each studio window is a WebView2
 * browser of its own, started cold in a new store on the system disk, whose
 * request waits on that browser: 1.3 to 2.4 s from the window made to the
 * commit in 65 of 66 windows looped idle, beside a busy loop on every core and
 * beside an fsyncing writer (run 49267065541), 7.0 s in the one whose start met
 * a 4.9 s fsync on that disk; on runners slow for a while 24.0, 25.7 and 30.7 s
 * from the navigation's start to the commit, and in 22 of about 750 Windows
 * jobs from 22 November to 14 December past 30 s, the old bound
 * (docs/design/integrations.md#studio-desktop). 90 s is three times the slowest
 * seen to the end. Elsewhere 30 s stays: no macOS or Linux check failed waiting
 * for a studio's load in that time.
 */
export const STUDIO_MS = WIN ? 90_000 : 30_000;

/**
 * Where the load of studio window `key` stood, from its reports after the
 * `after`th: each step and when, in seconds after the app started, where
 * the first state says its request's time went, and the page's last title (a
 * page that could not reach its server says so there). What a wait for its studio
 * that failed says first: the last reports it prints may all be another
 * window's (in a `serve` that failed, the launcher's page text, every few
 * seconds while its servers ran).
 */
export function loadSteps(key, after = 0) {
  const its = lines().slice(after).filter((l) => l.key === key);
  const at = (pred) => {
    const l = its.find(pred);
    return l ? `${(l.since / 1000).toFixed(1)} s` : 'not yet';
  };
  const nav = its.find((l) => l.detail?.type === 'state' && l.detail.nav)?.detail.nav;
  const last = its.filter((l) => l.detail?.type === 'state').pop()?.detail;
  const steps = [
    `opened ${at((l) => l.what === 'window-opened' || l.what === 'store-window-opened')}`,
    `asked for ${at((l) => l.what === 'will-navigate')}`,
    `committed ${at((l) => l.what === 'did-commit-navigation')}`,
    `first state ${at((l) => l.detail?.type === 'state')}`,
    `loaded ${at((l) => l.detail?.type === 'state' && l.detail.loaded)}`,
  ];
  return `${steps.join(', ')}${nav ? `; its request left ${nav.request} ms after its navigation began` : ''}${last ? `; its page last titled ${JSON.stringify(last.title)}` : ''}`;
}

/** The files a page said it lost as it loaded (src/bun/lostfile.ts), in its reports `its`, each with what named it (`script` for any module of its script too) and when. */
const lostIn = (its) => its.filter((l) => l.detail?.type === 'file-lost').map((l) => `${l.detail.url.replace(/^https?:\/\/[^/]+/, '') || 'a script of its own text'} (${l.detail.by}) at ${l.detail.ms} ms`).join(', ');

/**
 * What each studio window's page was loaded again for, in the reports there
 * are, a line a window. The app mends such a window, so its check passes: said
 * by none, how often it comes and which files go with it would not be known
 * (`dropReport` says it of what it drops, run.mjs of what a check leaves).
 */
export function loadsAgain() {
  const all = lines();
  return [...new Set(all.filter((l) => l.what === 'load-again').map((l) => l.key))].map((key) => {
    const its = all.filter((l) => l.key === key);
    const lost = lostIn(its);
    const again = its.filter((l) => l.what === 'load-again');
    const why = again.some((l) => l.moved) ? 'an address of the machine changed before its first page came' : 'its first load ended with nothing committed';
    return `${key}: its page was loaded again (${again.length}), ${lost ? `having lost ${lost}` : why}`;
  });
}

/**
 * The app's reports so far, gone: before a check starts it again, or needs it
 * not to start. Which windows it had loaded again is said first, as run.mjs
 * reads a check's last report alone.
 */
export function dropReport() {
  for (const l of loadsAgain()) log(l);
  rmSync(REPORT, { force: true });
}

/** The first report `pred` accepts, or null once `ms` have passed: an answer that may never come, which fails nothing. */
async function heard(pred, ms) {
  const t0 = now();
  for (;;) {
    const hit = lines().find(pred);
    if (hit || now() - t0 > ms) return hit ?? null;
    await sleep(20);
  }
}

let pings = 0;
/** Whether the app's main process answers a command, in words, and null where it does not within `ms`. */
async function ping(ms) {
  const id = `p${++pings}`;
  const t0 = now();
  cmd({ cmd: 'ping', id });
  const pong = await heard((l) => l.what === 'pong' && l.id === id, ms);
  return pong && `answered in ${pong.at - t0} ms, never held longer than ${pong.held.ms} ms (${(pong.held.since / 1000).toFixed(1)} s in)`;
}

/**
 * Run in a studio window's page (`whoAnswers`): its address and the start of
 * what it shows, as the browser's own error page is drawn too and names the
 * network's error; and which of the files it asked for came, which the server
 * refused, which were lost, and which of those it names the engine counts as
 * none of these (one still out, or lost on WebKit, which lists no failed one).
 */
const PAGE_FILES = `const name = (u) => u.replace(location.origin, '');
const got = performance.getEntriesByType('resource').map((e) => ({ file: name(e.name), status: e.responseStatus, ms: Math.round(e.responseEnd) }));
const named = [...document.querySelectorAll('script[src], link[href]:not([rel=icon])')].map((e) => name(e.src || e.href));
return { at: location.href, ready: document.readyState, text: document.body.innerText.replace(/\\s+/g, ' ').trim().slice(0, 300), came: got.filter((f) => f.status !== 0 && !(f.status >= 400)).map((f) => f.file), refused: got.filter((f) => f.status >= 400), lost: got.filter((f) => f.status === 0), neither: [...new Set(named)].filter((n) => !got.some((f) => f.file === n)) };`;

/**
 * Windows: each thread of process `pid`: running, or what it waits on, and the
 * seconds it has worked (none for one that ended as it was asked). No stack:
 * the runners have no tool that reads another process's.
 */
export function threads(pid, run = runPowershell) {
  const ps = `(Get-Process -Id ${Number(pid)}).Threads | ForEach-Object { $worked = try { $_.TotalProcessorTime.TotalSeconds } catch { 0 }; '{0} {1} {2} {3:n2} s' -f $_.Id, $_.ThreadState, $(if ($_.ThreadState -eq 'Wait') { $_.WaitReason }), $worked }`;
  return askPowershell(`the threads of ${pid} were not listed`, ps, run);
}

/** Whether `p`, of the app's processes on Windows, is its main one: Bun itself, whose name each WebView2 browser it started carries too (`--webview-exe-name=bun.exe`). */
export const isMain = (p) => /[\\/]bun\.exe(\s|$)/i.test(p.command);
/**
 * How long `whoAnswers` gives each PowerShell it asks, which holds the check
 * while it runs. A listing of the processes took 8.3 s on one slow arm64 runner
 * and did not end in 30 s later in its job (156707767460); in the 18 other jobs
 * kept, 1.1 s at the most.
 */
const ASKED_MS = 15000;

/**
 * Who of the app still answers, asked once the wait for studio window `key`
 * (its reports after the `after`th) has failed: a line each. A window whose
 * page never drew was read as the whole app gone silent, twice in two days
 * (`backups`, Windows arm64, December 2026): nothing had been due to report,
 * a page saying only what changes, and nothing had asked. The answers tell
 * the causes apart: the main process held (no answer, and on Windows what
 * its threads wait on), the page's script lost or still out, a page that has
 * every file and drew nothing (it threw, or waits for its server's answer),
 * and a server that does not answer. Each is given `ms`; where the main process
 * gives no answer, Windows is asked for the app's processes and then for its
 * threads, ASKED_MS each.
 */
export async function whoAnswers(key, after = 0, ms = 5000) {
  const all = lines();
  const its = all.slice(after).filter((l) => l.key === key);
  const t0 = now();
  const last = new Map(all.filter((l) => l.key).map((l) => [l.key, l]));
  const said = [`last heard: ${[...last].map(([k, l]) => `${k}, ${l.detail?.type ?? l.what}, ${((t0 - l.at) / 1000).toFixed(1)} s before`).join('; ') || 'nothing of any window'}`];

  const main = await ping(ms);
  said.push(`the main process: ${main ?? `no answer in ${ms / 1000} s`}`);
  if (main && !its.some((l) => l.what === 'did-commit-navigation')) {
    // The window still holds its first, blank document, which has no bridge to answer over: asked, it read as a stuck page.
    said.push('its page: nothing of it committed, so there is none to ask');
  } else if (main) {
    const id = sendEval(key, PAGE_FILES);
    const page = (await heard((l) => l.detail?.type === 'eval' && l.detail.id === id, ms))?.detail;
    const threw = its.filter((l) => l.detail?.type === 'page-error').map((l) => l.detail.message);
    const lost = lostIn(its);
    if (page?.ok) {
      const v = page.value;
      const files = (list) => (list.length ? list.join(', ') : 'none');
      said.push(`its page: ${v.at}, ${v.ready}, ${v.text ? `drawn: ${JSON.stringify(v.text)}` : 'nothing drawn'}; came: ${files(v.came)}; refused: ${files(v.refused.map((f) => `${f.file} (${f.status})`))}; lost: ${files(v.lost.map((f) => `${f.file} at ${f.ms} ms`))}; neither: ${files(v.neither)}`);
    } else {
      // Electrobun runs a script on the window's thread and holds the main process till it has: asked again, it says which of the two is stuck.
      said.push(`its page: ${page ? `answered with ${page.value}` : `no answer in ${ms / 1000} s; the main process, asked again: ${(await ping(ms)) ?? 'no answer'}`}`);
    }
    if (lost) said.push(`its page said it lost: ${lost}; loaded again ${its.filter((l) => l.what === 'load-again').length} times`);
    if (threw.length) said.push(`its page threw: ${threw.join('; ')}`);
  } else if (WIN) {
    try {
      for (const p of mine(ASKED_MS).filter(isMain)) said.push(`its threads (${p.pid}): ${threads(p.pid, (script) => runPowershell(script, ASKED_MS)).join('; ')}`);
    } catch (e) {
      said.push(e.message);
    }
  }

  const origin = /(https?:\/\/[^/"\\]+)\/_studio\//.exec(its.filter((l) => l.what === 'will-navigate').pop()?.data ?? '')?.[1];
  if (origin) {
    const asked = now();
    const answer = await fetch(`${origin}/_studio/app.js`, { signal: AbortSignal.timeout(ms) }).then(
      async (r) => `${r.status} with ${(await r.arrayBuffer()).byteLength} bytes`,
      (e) => `no answer (${e.cause?.code ?? e.name})`,
    );
    said.push(`its server, asked for app.js by this check: ${answer}, in ${now() - asked} ms`);
  }
  return said.join('\n');
}

/** The report `wait` waits for in studio window `key`; a wait that failed says who of the app still answers, too. */
async function orWhoAnswers(wait, key, after) {
  try {
    return await wait;
  } catch (e) {
    // Said before any answer is waited for: a check killed meanwhile (run.mjs's LIMIT_MS) said nothing of what had failed.
    log(e.message.split('\n', 1)[0]);
    const answers = await whoAnswers(key, after).catch((x) => `not all asked: ${x.message}`);
    throw new Error(`${e.message}\n--- asked once the wait had failed ---\n${answers}`);
  }
}

/**
 * The studio in window `key` showing a database, signed in, in a report after
 * the `after`th; and that window's own view where the app leaves it (`ownViewHeld`).
 */
export async function waitStudio(key, after = 0, ms = STUDIO_MS) {
  const loaded = (l, i) => i >= after && l.detail?.type === 'state' && l.detail.loaded && l.key === key;
  const hit = await orWhoAnswers(waitFor(loaded, ms, () => `the studio loaded in ${key} (${loadSteps(key, after)})`), key, after);
  ownViewHeld(key, lines().findIndex(loaded));
  return hit;
}

/**
 * The studio window `key` made and its page asked for, in a report after the
 * `after`th: its view's navigation to the studio, allowed (`will-navigate`).
 * By then the window's engine runs (on Windows a WebView2 browser of its own,
 * whose first NavigationStarting this is) and its page's load is still to
 * come. What a check waits for when it needs the window and its processes
 * there but tests nothing of its page, which `waitStudio` waits for: on
 * Windows each studio window is a cold browser in a store of its own, whose
 * first request left 1.1 to 1.5 s after the navigation began (2.2 to 3.4 s
 * with two windows opening at once) in the loops of runs 43680100667 and
 * 43681265858, up to 9.7 s on x64, and 25.5 s in job 132701210526, where
 * `orphan` waited for both its windows' studios and timed out with both
 * committed (docs/design/integrations.md#studio-desktop).
 */
export async function waitWindow(key, after = 0, ms = STUDIO_MS) {
  const asked = (l, i) => i >= after && l.what === 'will-navigate' && l.key === key && /allowed[^,}]*true/.test(l.data ?? '');
  return orWhoAnswers(waitFor(asked, ms, () => `the studio asked for in ${key} (${loadSteps(key, after)})`), key, after);
}

/**
 * Where the load of the app's own page `key` (`launcher`, `newdb`) stood, from
 * its reports after the `after`th: made, asked for, committed, its text first
 * drawn (the HTML's own, before its script runs) and loaded (the document's
 * `load`, reported as dom-ready: its stylesheet and script fetched and run).
 */
export function pageSteps(key, after = 0) {
  const its = lines().slice(after).filter((l) => l.key === key);
  const at = (what) => {
    const l = its.find((x) => x.what === what);
    return l ? `${(l.since / 1000).toFixed(1)} s` : 'not yet';
  };
  return `made ${at('window-created')}, asked for ${at('will-navigate')}, committed ${at('did-commit-navigation')}, drawn ${at('page-text')}, loaded ${at('dom-ready')}`;
}

/**
 * The main window drawn with the main process's answer, in a report after the
 * `after`th. Its page asks for what it shows (`overview`) once its own script
 * runs, and only that answer fills in the bundled server's version; before it a
 * click went nowhere on Windows. Two events, each waited for: the page loaded,
 * bounded as a cold browser's first load is (STUDIO_MS), then the answer,
 * bounded from that load. On a check's first launch the main window is a
 * WebView2 browser of its own in a new store too, and its stylesheet and
 * script, which the main process serves over views://, were asked for 0 to 5 s
 * after its HTML in 111 of 120 first launches, 6 to 30 s in seven, and not
 * within the 20 s `newdb` gave the whole in one (job 155871639444: committed
 * at 1.1 s, its HTML's text at 1.8 s, unstyled and unanswered to the end); in
 * the same store again, 0 s in 13 of 13. The answer came 41 to 326 ms after
 * the load in the seven kept reports that have both
 * (docs/design/integrations.md#studio-desktop).
 */
export async function waitLauncher(after = 0) {
  const its = (l, i) => i >= after && l.key === 'launcher';
  await waitFor((l, i) => its(l, i) && l.what === 'dom-ready', STUDIO_MS, () => `the main window's page loaded (${pageSteps('launcher', after)})`);
  return waitFor((l, i) => its(l, i) && l.what === 'page-text' && /Bundled server fennec-server/.test(l.text), 20000, "the main window drawn with the main process's answer, after its page loaded");
}

/**
 * The blank view Electrobun made for the studio window `key` (`own-view`, the
 * last one for `key` before the `before`th report: that window's): kept on
 * macOS, removed on Windows and Linux (src/bun/windows.ts). On macOS a removal
 * of it, asked from Bun's thread while the main thread still made it, crashed
 * the app (the finder check, once, on a hosted runner), and asked earlier did
 * nothing; read once the window is made, so the order is the code's, never
 * the scheduler's.
 */
export function ownViewHeld(key, before = Infinity) {
  const own = lines()
    .slice(0, before)
    .filter((l) => l.what === 'own-view' && l.key === key)
    .pop();
  if (!own) throw new Error(`no own-view report for ${key}${context()}`);
  if (MAC && !own.kept) throw new Error(`${key}: its own view was removed; on macOS a removal races the main thread making the view, and crashed the app${context()}`);
  if (!MAC && own.kept) throw new Error(`${key}: its own view was kept; Windows and Linux remove it${context()}`);
}
/** The last state a studio window reported. */
export const lastState = (key) => lines().filter((l) => l.detail?.type === 'state' && l.key === key).pop()?.detail;

/** The notice window the app showed next (after `after` reports), as its report, once its page has drawn it. */
export async function waitNotice(title, ms = 15000, after = 0) {
  const shown = await waitFor((l, i) => i >= after && l.what === 'notice' && (title instanceof RegExp ? title.test(l.title) : l.title === title), ms, `a notice "${title}"`);
  await waitFor((l) => l.what === 'notice-ready' && l.key === shown.key, ms, `${shown.key} drawn`);
  return shown;
}
/**
 * Presses a notice's button, as a click would. Every button closes the notice,
 * and the main process closes it on the click's own message: what a script in
 * it would report after the click may not leave the window before it goes (a
 * `serve` run lost it), so the notice's closing is what is waited for.
 */
export async function pressNotice(notice, id) {
  const n = lines().length;
  cmd({ cmd: 'eval', key: notice.key, js: `document.getElementById(${JSON.stringify(`notice-${id}`)}).click()` });
  await waitFor((l, i) => i >= n && l.what === 'notice-closed' && l.key === notice.key, 15000, `${notice.key} closed by ${id}`);
}

/**
 * The test variant, started with `env` added to the hooks' own. Its output
 * goes to logs/<name>.app.log, which a failing run keeps.
 */
export function startApp(name, env = {}) {
  current = name;
  dropReport();
  writeFileSync(CONTROL, '');
  if (!existsSync(EXE)) throw new Error(`no app at ${APP}: build it with \`make studio-desktop-test\`${MAC ? '' : ' (on Windows and Linux the warmup check installs it)'}`);
  const fd = openSync(`${D}/logs/${name}.app.log`, 'w');
  const child = spawn(EXE, [], {
    // A stable Windows launcher is a program with no console, which drops the
    // app's output unless told to keep one (Electrobun's ELECTROBUN_CONSOLE).
    env: { ...process.env, ...(WIN ? { ELECTROBUN_CONSOLE: '1' } : {}), FENNEC_DESKTOP_REPORT: REPORT, FENNEC_DESKTOP_CONTROL: CONTROL, ...env },
    stdio: ['ignore', fd, fd],
  });
  closeSync(fd);
  const exited = new Promise((r) => child.on('exit', (code, signal) => r({ code, signal })));
  return { child, exited, name };
}

/** Asks the app to quit and waits until none of its processes is left. Throws if any is. */
export async function quit(app, ms = 40000) {
  cmd({ cmd: 'quit' });
  const t0 = now();
  while (mine().length && now() - t0 < ms) await sleep(100);
  const left = mine();
  if (left.length) {
    for (const p of left) {
      try {
        process.kill(p.pid, 'SIGKILL');
      } catch {
        // gone already
      }
    }
    throw new Error(`the app left processes behind after quit:\n${describe(left)}`);
  }
  await Promise.race([app.exited, sleep(5000)]);
}

/** A fennec-server started by hand, as another program holding a file or a remote server would be. */
export async function startServer(args, env = {}, bin = SERVER) {
  const child = spawn(bin, args, { env: { ...process.env, ...env }, stdio: ['ignore', 'ignore', 'pipe'] });
  let err = '';
  child.stderr.on('data', (b) => {
    err += b;
  });
  const exited = new Promise((r) => child.on('exit', (code) => r(code)));
  let poll;
  const origin = await Promise.race([
    new Promise((resolve) => {
      poll = setInterval(() => {
        const m = /listening on: (http:\/\/\S+)/.exec(err);
        if (m) resolve(m[1]);
      }, 10);
    }),
    exited.then((code) => {
      throw new Error(`the server exited ${code}: ${err}`);
    }),
  ]).finally(() => clearInterval(poll));
  return {
    child,
    origin,
    exited,
    err: () => err,
    async stop() {
      if (child.exitCode === null) child.kill('SIGTERM');
      await exited;
    },
  };
}

/** The data file `name` the checks open. */
export const file = (name) => join(R, 'data', `${name}.fennec`);

/** A fresh data file `name` of `rows` orders (the collections the studio's own tests use), replacing any. */
export function data(name, rows = 50) {
  const path = file(name);
  const r = spawnSync(process.execPath, [join(HERE, 'scripts', 'mkdata.mjs'), path, String(rows)], {
    env: { ...process.env, FENNEC_SERVER_BIN: SERVER },
    stdio: ['ignore', 'ignore', 'pipe'],
    encoding: 'utf8',
  });
  if (r.status !== 0) throw new Error(`could not make ${path}: ${r.stderr}`);
  return path;
}

/**
 * The Keychain items of the databases a check served (`serve:<id>`, under the
 * test variant's own service), deleted: a check that ends with one served
 * leaves its token behind otherwise, and the next run's ids are new ones.
 */
export function forgetServeItems() {
  let databases = [];
  try {
    databases = JSON.parse(readFileSync(`${USER_DATA}/state.json`, 'utf8')).databases ?? [];
  } catch {
    return;
  }
  for (const d of databases) {
    if (MAC) spawnSync('security', ['delete-generic-password', '-s', IDENTIFIER, '-a', `serve:${d.id}`], { stdio: 'ignore' });
    else forgetCredentials(`serve:${d.id}`);
  }
}

/**
 * Where the pages' data stores are, a saved server's `persist:remote-<id>`
 * among them: WebKit's for the identifier on macOS; on Linux Electrobun's under
 * `$HOME/.local/share` and `$HOME/.cache` (it reads HOME, not XDG_DATA_HOME);
 * on Windows WebView2's user data folder in the test variant's own.
 */
export const STORES = MAC
  ? [join(homedir(), 'Library', 'WebKit', IDENTIFIER)]
  : LINUX
    ? [join(homedir(), '.local', 'share', IDENTIFIER, 'stable', 'WebKit'), join(homedir(), '.cache', IDENTIFIER, 'stable', 'WebKit')]
    : [join(USER_DATA, 'WebView2')];
/** Where WebKit keeps the test variant's data stores on macOS. */
export const WEBKIT = STORES[0];
/** Windows: the folder WebView2 keeps the persistent partition `persist:<name>` in (src/bun/stores.ts, Electrobun's own naming for the plain names the app gives). */
export const partitionDir = (partition) => join(USER_DATA, 'WebView2', 'Partitions', partition.replace(/^persist:/, ''));

/** A script of the checks' own through PowerShell, as Node's spawnSync answers it. */
const runPowershell = (script, ms = 60000) => spawnSync(POWERSHELL, ['-NoProfile', '-NonInteractive', '-Command', script], { encoding: 'utf8', timeout: ms });

/**
 * Windows: the lines `script` writes. A script that failed throws, saying
 * `what` (what was not done), how PowerShell ended and both its streams. It
 * stops at its first error: left alone, PowerShell writes the error and goes
 * on, its exit code the last statement's, so a WMI that refused was an empty
 * answer. `run` is runPowershell, or a unit test's stand-in for it.
 */
function askPowershell(what, script, run) {
  const r = run(`$ErrorActionPreference = 'Stop'; ${script}`);
  if (r.error || r.status !== 0) {
    const ended = [`exit code ${r.status}`, r.signal, r.error?.message].filter(Boolean).join(', ');
    throw new Error(`${what}: PowerShell's ${ended}; stderr: ${r.stderr?.trim() || 'nothing'}; stdout: ${r.stdout?.trim() || 'nothing'}`);
  }
  return r.stdout.trim().split(/\r?\n/).filter(Boolean);
}

/** Windows, in PowerShell: the test variant's WebView2 processes, as WMI has them (the one place a process's command line is). */
const webviewProcesses = () => `Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" | Where-Object { $_.CommandLine -and $_.CommandLine.Contains('${USER_DATA.replace(/'/g, "''")}') }`;

/**
 * Windows: the top-level windows of the app's WebView2 processes (the app's own
 * windows are bun.exe's), which a popup WebView2 opened by itself would be.
 *
 * The processes come from WMI and their windows from Get-Process, a moment
 * later, and one that ended between the two has no window: a studio window's
 * own browser ends a second or two after the window closed. So Get-Process is
 * asked for every process, and the app's are kept. Asked for them by id, it
 * makes an error of one that is gone, and an error silenced still makes
 * PowerShell's exit code 1, with nothing on either stream.
 */
export function webviewWindows(run = runPowershell) {
  const ps = `$ids = @(${webviewProcesses()} | ForEach-Object { $_.ProcessId }); Get-Process | Where-Object { $ids -contains $_.Id -and $_.MainWindowHandle -ne 0 } | ForEach-Object { '{0} {1}' -f $_.Id, $_.MainWindowTitle }`;
  return askPowershell("WebView2's windows were not listed", ps, run);
}

/**
 * Windows: the command lines of the test variant's WebView2 browser processes
 * (one an environment: a process with no --type=), each as its switches. What
 * the app's arguments reached, where WebView2 was started with them.
 */
export function webviewBrowserSwitches(run = runPowershell) {
  const ps = `${webviewProcesses()} | Where-Object { -not $_.CommandLine.Contains(' --type=') } | ForEach-Object { $_.CommandLine }`;
  return askPowershell("WebView2's processes were not listed", ps, run).map((cl) => cl.match(/--[A-Za-z0-9-]+(=("[^"]*"|\S*))?/g) ?? []);
}

/** The Bun the test variant bundles: what a check runs a script of the app's own with (src/bun/win32.ts), or builds a stand-in program with. */
export const BUN = MAC ? `${APP}/Contents/MacOS/bun` : join(APP, 'bin', WIN ? 'bun.exe' : 'bun');

/**
 * Whether the system's credential store holds the test variant's item `name`,
 * asked of the store by name and never for the secret: `security` on macOS
 * (attributes, no `-w`), `secret-tool` on Linux (libsecret's attributes
 * `service` and `account`, which Bun.secrets keeps), `cmdkey` on Windows (the
 * generic credential `<service>/<name>`). On Windows also how it is kept:
 * `local`, kept on this machine and never roamed with a profile.
 */
export function credential(name) {
  if (MAC) return { there: spawnSync('security', ['find-generic-password', '-s', IDENTIFIER, '-a', name], { stdio: 'ignore', timeout: 30000 }).status === 0 };
  if (LINUX) {
    const r = spawnSync('secret-tool', ['lookup', 'service', IDENTIFIER, 'account', name], { stdio: ['ignore', 'ignore', 'pipe'], encoding: 'utf8', timeout: 30000 });
    if (r.error || (r.status !== 0 && r.status !== 1)) throw new Error(`secret-tool lookup: ${r.error?.message ?? `status ${r.status}: ${r.stderr}`}`);
    return { there: r.status === 0 };
  }
  const r = spawnSync('cmdkey', [`/list:${IDENTIFIER}/${name}`], { encoding: 'utf8', timeout: 30000 });
  if (r.error || r.status !== 0) throw new Error(`cmdkey /list: ${r.error?.message ?? `status ${r.status}`}`);
  const there = /Target:/.test(r.stdout);
  return { there, local: there && /Local machine persistence/i.test(r.stdout), said: r.stdout.replace(/\s+/g, ' ').trim() };
}

/**
 * The test variant's items in the system's credential store, every one or
 * `account`'s alone, gone; Linux and Windows (macOS's are `security`'s, in
 * freshState). Bun.secrets keeps an item by service and name: on Linux as
 * libsecret's attributes `service` and `account`, which `secret-tool clear`
 * matches exactly; on Windows as a generic credential named
 * `<service>/<name>`, which `cmdkey` lists as `LegacyGeneric:target=<that>`.
 * Either way a real install's service, `dev.fennecdb.studio`, is another.
 * One the store cannot answer stops the run rather than leave items unsaid.
 */
function forgetCredentials(account) {
  if (LINUX) {
    const r = spawnSync('secret-tool', ['clear', 'service', IDENTIFIER, ...(account ? ['account', account] : [])], { encoding: 'utf8', timeout: 30000 });
    // Status 1 and nothing said is no item matched (libsecret's clear returns FALSE
    // with no error); a store that cannot answer says why.
    const noneThere = r.status === 1 && (r.stderr ?? '').trim() === '';
    if (r.error || (r.status !== 0 && !noneThere)) {
      throw new Error(`secret-tool clear service ${IDENTIFIER}: ${r.error?.message ?? `status ${r.status}: ${r.stderr}`} (libsecret-tools has secret-tool, and a Secret Service must answer on the session bus)`);
    }
    return;
  }
  const listed = spawnSync('cmdkey', ['/list'], { encoding: 'utf8', timeout: 30000 });
  if (listed.error || listed.status !== 0) throw new Error(`cmdkey /list: ${listed.error?.message ?? `status ${listed.status}`}`);
  for (const m of listed.stdout.matchAll(/^\s*Target:\s*(\S.*?)\s*$/gm)) {
    const name = m[1].replace(/^LegacyGeneric:target=/, '');
    if (account ? name !== `${IDENTIFIER}/${account}` : !name.startsWith(`${IDENTIFIER}/`)) continue;
    const r = spawnSync('cmdkey', [`/delete:${m[1]}`], { encoding: 'utf8', timeout: 30000 });
    if (r.error || r.status !== 0) throw new Error(`cmdkey /delete:${m[1]}: ${r.error?.message ?? `status ${r.status}: ${r.stdout}`}`);
  }
}

/**
 * What the test variant keeps between runs, gone: its userData (state.json:
 * the recent files, the saved connections, the databases it served), every
 * item of its service in the credential store (a connection's token, a served
 * database's) and its pages' data stores. run.mjs does this before each check,
 * so one that failed half-way (a connection it never removed) is not in the
 * next one's state: `remote` once failed for a connection `storage` had left.
 * Only the test variant's own: its identifier is its own, and the store is
 * asked for its service exactly (`dev.fennecdb.studio`, a real install's, is
 * another).
 */
export function freshState() {
  // state.json alone: the rest of userData is Electrobun's (its self-extraction cache, its uninstall
  // notes, and on Windows and Linux the installed app), no check's state, and goes once a run,
  // before `warmup` (run.mjs).
  rmSync(join(USER_DATA, 'state.json'), { force: true });
  // What the check before was told by its app: run.mjs has read it, and kept it where that check failed.
  rmSync(REPORT, { force: true });
  for (const store of STORES) rmSync(store, { recursive: true, force: true });
  if (!MAC) return forgetCredentials(null);
  // `security` deletes the first item it finds, so it is asked until none is left (44: none found);
  // bounded, as `ps` is, and one it could not answer stops the run rather than leave items unsaid.
  for (let i = 0; ; i++) {
    if (i === 1000) throw new Error(`more than 1000 Keychain items under ${IDENTIFIER}`);
    const r = spawnSync('security', ['delete-generic-password', '-s', IDENTIFIER], { stdio: 'ignore', timeout: 30000 });
    if (r.status === 0) continue;
    if (r.status === 44) break;
    throw new Error(`security delete-generic-password -s ${IDENTIFIER}: ${r.error ?? `status ${r.status}, signal ${r.signal}`}`);
  }
}

/**
 * What a failed check leaves beside its output, in logs/<name>.*: every fact
 * the app reported (`<name>.report.jsonl`, each window's load step by step,
 * on every system), the unified
 * log of the app and of WebKit's processes since `since` (WebKit logs each
 * load's steps in the app's own `bun`: the page made, the web process
 * launched, the policy decided, the commit), a sample of the app while it
 * still runs, and the crash reports written since. A window whose page never
 * loads says nothing else: Electrobun 2.0.4 reports no failed navigation and
 * no web process that ended. run.mjs calls it before it kills what is left.
 *
 * Linux and Windows keep less: WebKitGTK writes its warnings to the app's own
 * output (the check's app log); what is kept is what was running at the
 * failure, the app's processes and the web engine's (WebKitGTK's helpers,
 * WebView2's msedgewebview2), and on Linux gnome-keyring's own lines in the
 * journal (`<name>.keyring.log`).
 */
export function keepEvidence(name, since) {
  // Every fact the app reported, which a failure prints the last 12 of: the next check's start
  // empties the file, and a window's load is told by its steps from the open on.
  if (existsSync(REPORT)) copyFileSync(REPORT, `${D}/logs/${name}.report.jsonl`);
  if (LINUX) {
    // What gnome-keyring said meanwhile (it logs to syslog once it is a daemon): on the arm64
    // runner it answered ReadAlias("default") with "/" right after a token was kept or cleared,
    // and the app's refusal in words is all that showed of it.
    const from = `@${Math.floor(since / 1000) - 1}`;
    const args = ['--no-pager', '-o', 'short-precise', '--since', from, '-t', 'gnome-keyring-daemon', '-t', 'gnome-keyring-d'];
    let j = spawnSync('journalctl', args, { encoding: 'utf8', timeout: 30000 });
    if (j.status !== 0 || !j.stdout.trim()) j = spawnSync('sudo', ['-n', 'journalctl', ...args], { encoding: 'utf8', timeout: 30000 });
    writeFileSync(`${D}/logs/${name}.keyring.log`, j.stdout || `journalctl: ${j.error?.message ?? j.stderr}`);
  }
  if (!MAC) {
    const engine = procs().filter((p) => /WebKit(Web|Network)Process|msedgewebview2/i.test(p.command));
    writeFileSync(`${D}/logs/${name}.processes.txt`, `the app's, ${new Date().toISOString()} (the check began ${new Date(since).toISOString()}):\n${describe(mine())}\n\nthe web engine's:\n${describe(engine)}\n`);
    return;
  }
  const local = (t) => {
    const d = new Date(t);
    const p = (n) => String(n).padStart(2, '0');
    return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
  };
  const out = `${D}/logs/${name}`;
  const predicate = 'process == "bun" OR process == "launcher" OR process BEGINSWITH "com.apple.WebKit" OR process == "fennec-server"';
  const shown = spawnSync('/usr/bin/log', ['show', '--style', 'compact', '--start', local(since - 1000), '--predicate', predicate], { encoding: 'utf8', maxBuffer: 1 << 28, timeout: 120000 });
  writeFileSync(`${out}.unified.log`, shown.stdout || `log show: ${shown.error ?? shown.stderr}`);
  for (const p of mine().filter((p) => /\/Contents\/MacOS\/bun /.test(p.command))) {
    spawnSync('/usr/bin/sample', [String(p.pid), '2', '-file', `${out}.sample-${p.pid}.txt`], { stdio: 'ignore', timeout: 60000 });
  }
  const reports = join(homedir(), 'Library', 'Logs', 'DiagnosticReports');
  let names = [];
  try {
    names = readdirSync(reports).filter((f) => /^(bun|launcher|fennec|com\.apple\.WebKit)/.test(f));
  } catch {
    // none
  }
  for (const f of names) {
    if (statSync(join(reports, f)).mtimeMs >= since) copyFileSync(join(reports, f), `${out}.crash-${f}`);
  }
}

/** Every process of the app and of the servers on this run's files must be gone before a check starts. */
export function assertClean(when) {
  const left = mine();
  if (left.length) throw new Error(`${when}: processes left behind:\n${describe(left)}`);
}

/**
 * Windows and Linux: what the test variant's registration of `.fennec` is
 * (src/bun/associate.ts writes it at each start), by the names the README's
 * "Uninstall" gives a user to remove it by.
 */
export const PROG_ID = `${IDENTIFIER}.fennec`;
export const MIME_TYPE = 'application/x-fennecdb';
const DATA_HOME = process.env.XDG_DATA_HOME && process.env.XDG_DATA_HOME.startsWith('/') ? process.env.XDG_DATA_HOME : join(homedir(), '.local', 'share');
export const DESKTOP_FILE = join(DATA_HOME, 'applications', `${IDENTIFIER}.desktop`);
export const MIME_FILE = join(DATA_HOME, 'mime', 'packages', `${IDENTIFIER}.xml`);

/** `reg` with an argument vector, its output and status: Windows' own registry tool, which the README's removal uses too. */
export function reg(args) {
  const r = spawnSync('reg', args, { encoding: 'utf8', timeout: 30000 });
  if (r.error) throw new Error(`reg ${args.join(' ')}: ${r.error.message}`);
  return { status: r.status, out: `${r.stdout ?? ''}${r.stderr ?? ''}` };
}

/** A REG_SZ of HKCU (`name` null: the key's default), or null where there is none. */
export function regValue(key, name) {
  const r = reg(['query', `HKCU\\${key}`, ...(name === null ? ['/ve'] : ['/v', name])]);
  if (r.status !== 0) return null;
  const m = /REG_SZ[ \t]*(.*?)\r?$/m.exec(r.out);
  return m ? m[1] : null;
}

/**
 * The test variant's registration, as the system holds it: on Windows the
 * values under HKCU\Software\Classes; on Linux the two files, and what GIO
 * makes of them (a `.fennec` file's type, the programs for that type).
 */
export function registration(sample) {
  if (WIN) {
    return {
      progId: regValue(`Software\\Classes\\${PROG_ID}`, null),
      icon: regValue(`Software\\Classes\\${PROG_ID}\\DefaultIcon`, null),
      command: regValue(`Software\\Classes\\${PROG_ID}\\shell\\open\\command`, null),
      listed: regValue(`Software\\Classes\\.fennec\\OpenWithProgids`, PROG_ID) !== null,
      default: regValue('Software\\Classes\\.fennec', null),
    };
  }
  const read = (p) => (existsSync(p) ? readFileSync(p, 'utf8') : null);
  const gio = (args) => {
    const r = spawnSync('gio', args, { encoding: 'utf8', timeout: 30000 });
    return r.error ? `gio: ${r.error.message}` : `${r.stdout ?? ''}${r.stderr ?? ''}`.trim();
  };
  return {
    desktop: read(DESKTOP_FILE),
    mime: read(MIME_FILE),
    type: sample ? gio(['info', '-a', 'standard::content-type', sample]).match(/standard::content-type: (\S+)/)?.[1] ?? null : null,
    programs: gio(['mime', MIME_TYPE]),
  };
}

/** Runs one of the system's tools on the registration and says how it ended; one not installed is said, not failed. */
function tool(argv) {
  const r = spawnSync(argv[0], argv.slice(1), { encoding: 'utf8', timeout: 60000 });
  if (r.error?.code === 'ENOENT') return `${argv[0]}: not installed`;
  if (r.error || r.status !== 0) throw new Error(`${argv.join(' ')}: ${r.error?.message ?? `status ${r.status}: ${r.stderr}`}`);
  return `${argv[0]}: done`;
}

/**
 * The test variant's registration gone, as the README tells a user to remove
 * the app's: on Windows its ProgID, its line in `.fennec`'s list, and
 * `.fennec`'s default where that is its own (`reg delete`); on Linux its two
 * files, and the system's caches made again without them. What another
 * program registered is left.
 */
export function forgetRegistration() {
  if (MAC) return [];
  if (WIN) {
    const done = [];
    if (reg(['delete', `HKCU\\Software\\Classes\\${PROG_ID}`, '/f']).status === 0) done.push(PROG_ID);
    if (reg(['delete', 'HKCU\\Software\\Classes\\.fennec\\OpenWithProgids', '/v', PROG_ID, '/f']).status === 0) done.push('.fennec\\OpenWithProgids');
    if (regValue('Software\\Classes\\.fennec', null) === PROG_ID && reg(['delete', 'HKCU\\Software\\Classes\\.fennec', '/ve', '/f']).status === 0) done.push('.fennec default');
    return done;
  }
  const done = [];
  for (const f of [DESKTOP_FILE, MIME_FILE]) {
    if (existsSync(f)) {
      rmSync(f);
      done.push(f);
    }
  }
  // Each made again where the app could have made it: on a folder that is not there, update-mime-database fails.
  if (existsSync(join(DATA_HOME, 'mime', 'packages'))) done.push(tool(['update-mime-database', join(DATA_HOME, 'mime')]));
  if (existsSync(join(DATA_HOME, 'applications'))) done.push(tool(['update-desktop-database', join(DATA_HOME, 'applications')]));
  return done;
}

/**
 * A double-click on `path`, as close as a runner allows: on Windows the
 * shell's own ShellExecuteEx on the file (.NET's Process.Start with
 * UseShellExecute, which Explorer's double-click is, with no dialog on a
 * failure), on Linux `gio open`, GNOME's (GDesktopAppInfo, the program the
 * file's type names). The hooks' variables go along in the environment, which
 * a program the system starts from here inherits. The path goes as data: in
 * the environment on Windows, an argument on Linux.
 */
export function doubleClick(path, env = {}) {
  const all = { ...process.env, FENNEC_DESKTOP_REPORT: REPORT, FENNEC_DESKTOP_CONTROL: CONTROL, ...env };
  if (WIN) {
    const ps = "$i = New-Object System.Diagnostics.ProcessStartInfo; $i.FileName = $env:FENNEC_CHECK_OPEN; $i.UseShellExecute = $true; [void][System.Diagnostics.Process]::Start($i)";
    const r = spawnSync(POWERSHELL, ['-NoProfile', '-NonInteractive', '-Command', ps], { env: { ...all, FENNEC_CHECK_OPEN: path }, encoding: 'utf8', timeout: 60000 });
    return { status: r.status, said: `${r.stdout ?? ''}${r.stderr ?? ''}${r.error ? r.error.message : ''}`.trim() };
  }
  // gio's output goes to a file of its own, not a pipe: the app it starts inherits gio's stdout and
  // stderr, and spawnSync waits for a pipe's every writer, so with pipes each double-click that
  // started the app returned only at the timeout, a minute on, gio long gone.
  const out = join(D, 'logs', `double-click-${++clicks}.log`);
  const fd = openSync(out, 'w');
  let r;
  try {
    r = spawnSync('gio', ['open', path], { env: all, stdio: ['ignore', fd, fd], timeout: 60000 });
  } finally {
    closeSync(fd);
  }
  return { status: r.status, said: `${readFileSync(out, 'utf8')}${r.error ? r.error.message : ''}`.trim() };
}
let clicks = 0;
