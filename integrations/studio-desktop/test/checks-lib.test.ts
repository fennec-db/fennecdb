// What a scripted check that waited for a studio window in vain says of that
// window's load (scripts/checks/lib.mjs, `loadSteps`): its own steps, from its
// own reports, when the reports it prints last are another window's. And the
// app's own pages' (`pageSteps`), and the wait for the main window's first
// answer (`waitLauncher`). And who of the app such a wait finds still
// answering (`whoAnswers`), over a stand-in for the app. And how the checks list WebView2's windows on
// Windows (`webviewWindows`), over stand-ins for PowerShell and, on Windows,
// for what PowerShell asks.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { appendFileSync, existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, test } from "node:test";

const dir = mkdtempSync(join(tmpdir(), "fennec-checks-lib-"));
after(() => rmSync(dir, { recursive: true, force: true }));
// Where the checks' library reads the app's reports, set before it is loaded (it makes its folders then).
process.env["SD_DIR"] = dir;
// @ts-expect-error: plain JavaScript, with no declarations
const lib = await import("../scripts/checks/lib.mjs");
const loadSteps: (key: string, after?: number) => string = lib.loadSteps;
const pageSteps: (key: string, after?: number) => string = lib.pageSteps;
const waitLauncher: (after?: number) => Promise<{ since: number; text: string }> = lib.waitLauncher;

const KEY = "file:D:\\data\\other.fennec";
const report = (lines: object[]) => writeFileSync(lib.REPORT, lines.map((l) => JSON.stringify(l) + "\n").join(""));
const asked = (key: string, since: number) => ({ since, what: "will-navigate", key, data: '{"detail":"{\\"url\\":\\"http://127.0.0.1:1/_studio/\\",\\"allowed\\":true}"}' });
/** The same file's window opened, loaded and closed once before, and the launcher's own steps throughout. */
const before = [
	{ since: 59, what: "window-created", key: "launcher" },
	asked("launcher", 544),
	{ since: 1404, what: "window-opened", key: KEY },
	asked(KEY, 1986),
	{ since: 3652, what: "did-commit-navigation", key: KEY },
	{ since: 3789, what: "page", key: KEY, detail: { type: "state", n: 1, loaded: true, nav: { request: 1610 } } },
	{ since: 3938, what: "window-close", key: KEY },
];

test("a window asked for and never answered: its steps from its own opening, an earlier window's and another window's left out", () => {
	report([
		...before,
		asked("notice:1", 15100),
		{ since: 15120, what: "did-commit-navigation", key: "notice:1" },
		{ since: 15151, what: "window-opened", key: KEY },
		asked(KEY, 21206),
		{ since: 26101, what: "page-text", key: "launcher", detail: { type: "page-text" } },
	]);
	assert.equal(loadSteps(KEY, before.length), "opened 15.2 s, asked for 21.2 s, committed not yet, first state not yet, loaded not yet");
});

test("a window that committed late: when, where its first state says its request's time went, and its page's last title", () => {
	report([
		...before,
		{ since: 14004, what: "window-opened", key: KEY },
		asked(KEY, 14230),
		{ since: 44888, what: "did-commit-navigation", key: KEY },
		{ since: 44998, what: "page", key: KEY, detail: { type: "state", n: 1, loaded: false, title: "fennec studio", nav: { fetch: 2, connect: 29918, request: 29921 } } },
		{ since: 45120, what: "page", key: KEY, detail: { type: "state", n: 2, loaded: false, title: "Not connected · fennec studio" } },
	]);
	assert.equal(
		loadSteps(KEY, before.length),
		'opened 14.0 s, asked for 14.2 s, committed 44.9 s, first state 45.0 s, loaded not yet; its request left 29921 ms after its navigation began; its page last titled "Not connected · fennec studio"',
	);
});

const whoAnswers: (key: string, after?: number, ms?: number) => Promise<string> = lib.whoAnswers;
const loadsAgain: () => string[] = lib.loadsAgain;
const dropReport: () => void = lib.dropReport;
const isMain: (p: { command: string }) => boolean = lib.isMain;

/** The app's half of what a check asks (testhooks.ts): each command it sends handed to `answer`, whose reports are written. */
async function withApp<T>(answer: (c: any) => object[], f: () => Promise<T>): Promise<T> {
	writeFileSync(lib.CONTROL, "");
	let read = 0;
	const looks = setInterval(() => {
		const text = readFileSync(lib.CONTROL, "utf8");
		const end = text.lastIndexOf("\n") + 1;
		for (const line of text.slice(read, end).split("\n").filter(Boolean)) for (const r of answer(JSON.parse(line))) appendFileSync(lib.REPORT, JSON.stringify({ at: Date.now(), ...r }) + "\n");
		read = end;
	}, 5);
	try {
		return await f();
	} finally {
		clearInterval(looks);
	}
}
/** A window whose page committed, was blank at its first state and said nothing more (`backups`, job 159720984985), its server `origin`. */
const blank = (origin: string) => {
	const at = Date.now() - 90_000;
	return [
		{ at, since: 14004, what: "window-opened", key: KEY },
		{ at, since: 14230, what: "will-navigate", key: KEY, data: JSON.stringify({ detail: JSON.stringify({ url: `${origin}/_studio/`, allowed: true }) }) },
		{ at, since: 15430, what: "did-commit-navigation", key: KEY },
		{ at, since: 15552, what: "page", key: KEY, detail: { type: "state", n: 1, loaded: false, title: "fennec studio", nav: { request: 1156 } } },
		{ at: at + 100, since: 15588, what: "page-text", key: "launcher", detail: { type: "page-text" } },
	];
};
const pong = (c: any) => ({ what: "pong", id: c.id, held: { ms: 37, since: 3100 } });
/** What a page answers `PAGE_FILES` with, under the id the script it was sent names. */
const files = (c: any, value: object) => ({ what: "page", key: c.key, detail: { type: "eval", id: /id:"(e\d+)"/.exec(c.js)![1], ok: true, value } });
/** A server on this machine that answers the studio's script, as a window's own does. */
async function withServer<T>(f: (origin: string) => Promise<T>): Promise<T> {
	const server = createServer((_q, r) => void r.end("export {}"));
	await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
	try {
		return await f(`http://127.0.0.1:${(server.address() as AddressInfo).port}`);
	} finally {
		server.closeAllConnections();
		server.close();
	}
}

test("a window left blank in an app that goes on: the app answers, the page names the file it lost, its server has it", async () => {
	await withServer(async (origin) => {
		report(blank(origin));
		const value = { at: `${origin}/_studio/`, ready: "complete", text: "", came: ["/_studio/app.css", "/_studio/dom.js"], refused: [], lost: [{ file: "/_studio/app.js", ms: 40 }], neither: ["/_studio/values.js"] };
		const said = await withApp((c) => (c.cmd === "ping" ? [pong(c)] : [files(c, value)]), () => whoAnswers(KEY));
		const [last, main, page, server, ...more] = said.split("\n");
		const ago = /^last heard: file:D:\\data\\other\.fennec, state, (\d+\.\d) s before; launcher, page-text, (\d+\.\d) s before$/.exec(last!);
		assert.ok(ago && Number(ago[1]) >= 90 && Number(ago[2]) >= 89.9, last);
		assert.match(main!, /^the main process: answered in \d+ ms, never held longer than 37 ms \(3\.1 s in\)$/);
		assert.equal(page, `its page: ${origin}/_studio/, complete, nothing drawn; came: /_studio/app.css, /_studio/dom.js; refused: none; lost: /_studio/app.js at 40 ms; neither: /_studio/values.js`);
		assert.match(server!, /^its server, asked for app\.js by this check: 200 with 9 bytes, in \d+ ms$/);
		assert.deepEqual(more, []);
	});
});

test("a page the browser drew itself is told by its address and its words, and a file the server refused by its status", async () => {
	report(blank("http://127.0.0.1:1"));
	const value = { at: "chrome-error://chromewebdata/", ready: "complete", text: "This page isn’t working ERR_EMPTY_RESPONSE", came: [], refused: [{ file: "/_studio/app.js", status: 503 }], lost: [], neither: [] };
	const said = await withApp((c) => (c.cmd === "ping" ? [pong(c)] : [files(c, value)]), () => whoAnswers(KEY, 0, 100));
	assert.match(said, /^its page: chrome-error:\/\/chromewebdata\/, complete, drawn: "This page isn’t working ERR_EMPTY_RESPONSE"; came: none; refused: \/_studio\/app\.js \(503\); lost: none; neither: none$/m);
});

test("a window nothing of which committed has no page to ask, and none is said to be stuck", async () => {
	report(blank("http://127.0.0.1:1").filter((l) => l.what === "window-opened" || l.what === "will-navigate"));
	const sent: string[] = [];
	const said = await withApp((c) => (sent.push(c.cmd), c.cmd === "ping" ? [pong(c)] : []), () => whoAnswers(KEY, 0, 100));
	assert.match(said, /^its page: nothing of it committed, so there is none to ask$/m);
	assert.deepEqual(sent, ["ping"]);
});

test("the app's main process is told from the browsers it started, which name it (job 159720984985's, each cut as it was kept)", () => {
	const app = "C:\\Users\\runneradmin\\AppData\\Local\\dev.fennecdb.studio.test\\stable\\app";
	const webview = "C:\\Program Files (x86)\\Microsoft\\EdgeWebView\\Application\\159.0.4402.55\\msedgewebview2.exe";
	const main = `${app}\\bin\\bun.exe ${app}\\bin\\..\\Resources\\main.js`;
	const kept = [
		main,
		`${webview} --embedded-browser-webview=1 --webview-exe-name=bun.exe --webview-exe-version=1.4.0 --user-data-dir="C:\\Users\\`,
		`${webview} --type=crashpad-handler --user-data-dir=C:\\Users\\runneradmin\\AppData\\Local\\dev.fennecdb.studio.test\\stable\\Web`,
		`${app}\\Resources\\app\\bin\\fennec-server.exe --file D:\\a\\_temp\\fennec-desktop-checks\\data\\bk.fennec --http 127.0.0.1:0 --sync 250 --studio --replication-buffer 1 --exit-on-stdin-close`,
	];
	assert.deepEqual(kept.filter((command) => isMain({ command })), [main]);
});

test("an app held for good, its server gone: each said, within its bound", async () => {
	report(blank("http://127.0.0.1:1"));
	const t0 = Date.now();
	const said = await withApp(() => [], () => whoAnswers(KEY, 0, 100));
	assert.match(said, /the main process: no answer in 0\.1 s/);
	assert.doesNotMatch(said, /its page/, "a page's answer comes through the main process: it is not asked");
	assert.match(said, /its server, asked for app\.js by this check: no answer/);
	assert.ok(Date.now() - t0 >= 100);
});

test("a page that does not answer: the main process is asked again, which says which of the two is stuck", async () => {
	report(blank("http://127.0.0.1:1"));
	let pings = 0;
	const once = await withApp((c) => (c.cmd === "ping" && pings++ === 0 ? [pong(c)] : []), () => whoAnswers(KEY, 0, 100));
	assert.match(once, /its page: no answer in 0\.1 s; the main process, asked again: no answer/);
	const both = await withApp((c) => (c.cmd === "ping" ? [pong(c)] : []), () => whoAnswers(KEY, 0, 100));
	assert.match(both, /its page: no answer in 0\.1 s; the main process, asked again: answered in \d+ ms/);
});

/** What the page's preload says of a file that did not come (src/bun/lostfile.ts), as the test variant reports it. */
const fileLost = (file: string, by: string, again: boolean, ms: number) => ({ at: Date.now(), what: "page", key: KEY, detail: { type: "file-lost", url: file && `http://127.0.0.1:1${file}`, by, again, ms } });
const again = (tries: number) => ({ at: Date.now(), what: "load-again", key: KEY, tries });

test("a page loaded again and lost each time says every file, and what its script threw", async () => {
	report([...blank("http://127.0.0.1:1"), fileLost("/_studio/dom.js", "modulepreload", false, 39), fileLost("/_studio/app.js", "script", true, 40), again(1), { at: Date.now(), what: "page", key: KEY, detail: { type: "page-error", message: "x is not defined" } }]);
	const said = await withApp((c) => (c.cmd === "ping" ? [pong(c)] : []), () => whoAnswers(KEY, 0, 50));
	assert.match(said, /its page said it lost: \/_studio\/dom\.js \(modulepreload\) at 39 ms, \/_studio\/app\.js \(script\) at 40 ms; loaded again 1 times/);
	assert.match(said, /its page threw: x is not defined/);
});

test("a window the app mended is named with the files it had lost, though its check passed; a healthy run names none", () => {
	report([...before, fileLost("/_studio/app.js", "script", true, 40), fileLost("/_studio/dom.js", "modulepreload", false, 41), again(1), { ...again(1), key: "store:dropped" }, { ...again(1), key: "store:moved", moved: true }]);
	assert.deepEqual(loadsAgain(), [
		`${KEY}: its page was loaded again (1), having lost /_studio/app.js (script) at 40 ms, /_studio/dom.js (modulepreload) at 41 ms`,
		"store:dropped: its page was loaded again (1), its first load ended with nothing committed",
		"store:moved: its page was loaded again (1), an address of the machine changed before its first page came",
	]);
	report([...before, fileLost("", "script", false, 12)]);
	assert.deepEqual(loadsAgain(), []);
});

test("a report dropped between two starts of the app names the windows mended in it first: run.mjs reads the last one alone", (t) => {
	const log = t.mock.method(console, "log", () => {});
	report([...before, fileLost("", "script", true, 12), again(1)]);
	dropReport();
	assert.deepEqual(log.mock.calls.map((c) => c.arguments), [[`${KEY}: its page was loaded again (1), having lost a script of its own text (script) at 12 ms`]]);
	assert.equal(existsSync(lib.REPORT), false);
	dropReport();
	assert.equal(log.mock.callCount(), 1, "with none there, nothing");
});

test("a wait for a studio that failed says where its load stood, before it asks anyone, then who answered", async (t) => {
	report(blank("http://127.0.0.1:1"));
	const log = t.mock.method(console, "log", () => {});
	let first: unknown;
	const answer = (c: any) => {
		first ??= log.mock.calls[0]?.arguments[0];
		return c.cmd === "ping" ? [pong(c)] : [files(c, { at: "", ready: "complete", text: "", came: [], refused: [], lost: [], neither: [] })];
	};
	await assert.rejects(
		withApp(answer, () => lib.waitStudio(KEY, 0, 50)),
		(e: Error) => /timeout waiting for the studio loaded in .*first state 15\.6 s, loaded not yet[^]*--- asked once the wait had failed ---\nlast heard: [^]*the main process: answered/.test(e.message),
	);
	assert.match(String(first), /^timeout waiting for the studio loaded in .*first state 15\.6 s, loaded not yet[^\n]*$/, "one line, there when the app was first asked");
});

/** The main window's HTML drawn as it comes, before its script has run: its words macOS's, no version. */
const unanswered = "This Mac Databases Servers Elsewhere Remote connections Backups Bundled server Databases Files on this Mac.";

test("the main window committed and drawn, its own files never loaded (job 155871639444): its steps, an earlier launch's and another page's left out", () => {
	const earlier = [
		{ since: 50, what: "window-created", key: "launcher" },
		{ since: 900, what: "dom-ready", key: "launcher" },
		{ since: 950, what: "window-close", key: "launcher" },
	];
	report([
		...earlier,
		{ since: 53, what: "window-created", key: "launcher" },
		{ since: 1012, what: "will-navigate", key: "launcher", data: '{"detail":"{\\"url\\":\\"views://launcher/index.html\\",\\"allowed\\":true}"}' },
		{ since: 1086, what: "did-commit-navigation", key: "launcher" },
		{ since: 1500, what: "dom-ready", key: "newdb" },
		{ since: 1757, what: "page-text", key: "launcher", text: unanswered },
	]);
	assert.equal(pageSteps("launcher", earlier.length), "made 0.1 s, asked for 1.0 s, committed 1.1 s, drawn 1.8 s, loaded not yet");
});

test("the main window loaded and answered: the wait returns the text drawn with the answer, not the HTML's own before it", async () => {
	report([
		{ since: 52, what: "window-created", key: "launcher" },
		{ since: 354, what: "did-commit-navigation", key: "launcher" },
		{ since: 675, what: "page-text", key: "launcher", text: unanswered },
		{ since: 1481, what: "dom-ready", key: "launcher" },
		{ since: 1559, what: "page-text", key: "launcher", text: "THIS PC Databases Servers ELSEWHERE Remote connections Backups Bundled server fennec-server 0.2.0 Databases" },
	]);
	assert.equal((await waitLauncher()).since, 1559);
});

/** What of spawnSync's answer the listing reads. */
type Ran = { status: number | null; signal?: string | null; stdout: string | null; stderr: string | null; error?: Error };
const webviewWindows: (run: (script: string) => Ran) => string[] = lib.webviewWindows;
const webviewBrowserSwitches: (run: (script: string) => Ran) => string[][] = lib.webviewBrowserSwitches;

test("WebView2's windows and its browsers' switches are what PowerShell wrote, a line each", () => {
	assert.deepEqual(webviewWindows(() => ({ status: 0, stdout: "16 A popup\r\n20 Another\r\n", stderr: "" })), ["16 A popup", "20 Another"]);
	assert.deepEqual(webviewWindows(() => ({ status: 0, stdout: "", stderr: "" })), []);
	const browser = '"C:\\E\\msedgewebview2.exe" --embedded-browser-webview=1 --user-data-dir="C:\\a b" --no-pings\r\n';
	assert.deepEqual(webviewBrowserSwitches(() => ({ status: 0, stdout: browser, stderr: "" })), [["--embedded-browser-webview=1", '--user-data-dir="C:\\a b"', "--no-pings"]]);
});

test("a listing that failed says how PowerShell ended and what it wrote, where it wrote nothing too (job 158003643178)", () => {
	const failure = (ask: (run: () => Ran) => unknown, ran: Ran) => {
		try {
			ask(() => ran);
		} catch (e) {
			return (e as Error).message;
		}
		return "no failure";
	};
	const silent = { status: 1, signal: null, stdout: "", stderr: "" };
	assert.equal(failure(webviewWindows, silent), "WebView2's windows were not listed: PowerShell's exit code 1; stderr: nothing; stdout: nothing");
	assert.equal(failure(webviewBrowserSwitches, silent), "WebView2's processes were not listed: PowerShell's exit code 1; stderr: nothing; stdout: nothing");
	assert.equal(failure(webviewWindows, { ...silent, stdout: "16 A popup\r\n", stderr: "Get-CimInstance: Access denied\r\n" }), "WebView2's windows were not listed: PowerShell's exit code 1; stderr: Get-CimInstance: Access denied; stdout: 16 A popup");
	const late = { status: null, signal: "SIGTERM", stdout: "", stderr: "", error: new Error("spawnSync pwsh.exe ETIMEDOUT") };
	assert.equal(failure(webviewWindows, late), "WebView2's windows were not listed: PowerShell's exit code null, SIGTERM, spawnSync pwsh.exe ETIMEDOUT; stderr: nothing; stdout: nothing");
	const none = { status: null, signal: null, stdout: null, stderr: null, error: new Error("spawnSync pwsh.exe ENOENT") };
	assert.equal(failure(webviewWindows, none), "WebView2's windows were not listed: PowerShell's exit code null, spawnSync pwsh.exe ENOENT; stderr: nothing; stdout: nothing");
});

/** The listing's own script run by PowerShell after `standIns`: functions, which it calls before cmdlets of the same names. */
const over = (standIns: string) => (script: string): Ran => spawnSync(lib.POWERSHELL, ["-NoProfile", "-NonInteractive", "-Command", `${standIns}; ${script}`], { encoding: "utf8", timeout: 60000 });
/** WMI's answer: the app's WebView2 processes `ids` (PowerShell), and one of another program's. */
const wmi = (ids: string) => `function Get-CimInstance { foreach ($id in ${ids}) { [pscustomobject]@{ ProcessId = [uint32]$id; CommandLine = 'msedgewebview2.exe --user-data-dir=${lib.USER_DATA.replace(/'/g, "''")}\WebView2' } }; [pscustomobject]@{ ProcessId = [uint32]20; CommandLine = 'msedgewebview2.exe --user-data-dir=C:\another' } }`;
const powershell = { skip: lib.POWERSHELL ? false : "PowerShell's own part, on Windows alone" };

test("a WebView2 process that ended after WMI listed it is left out, and the listing stands", powershell, () => {
	// No process has the first id, as none has one's that ended; the second is this PowerShell's own, which is there.
	assert.deepEqual(webviewWindows(over(wmi("2147483644, $PID"))), []);
});

test("a window of the app's WebView2 is listed by its process and title, one with no window and another program's are not", powershell, () => {
	const processes = "function Get-Process { foreach ($p in @(12, 0, ''), @(16, 77, 'A popup'), @(20, 78, 'Another program')) { [pscustomobject]@{ Id = $p[0]; MainWindowHandle = [IntPtr]$p[1]; MainWindowTitle = $p[2] } } }";
	assert.deepEqual(webviewWindows(over(`${wmi("12, 16")}; ${processes}`)), ["16 A popup"]);
});

test("a process's threads are listed each with its state, this one's own among them", powershell, () => {
	const listed: string[] = lib.threads(process.pid);
	assert.ok(listed.length > 1, "Node runs more than one");
	for (const l of listed) assert.match(l, /^\d+ [A-Za-z]+ [A-Za-z]* ?[\d.,]+ s$/);
});

test("a WMI that answers with an error fails the listing and is named, never a listing of no window", powershell, () => {
	assert.throws(() => webviewWindows(over("function Get-CimInstance { Write-Error 'WMI did not answer' }")), /exit code 1; stderr: [^]*WMI did not answer/);
});
