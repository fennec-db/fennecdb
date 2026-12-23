// What a scripted check that waited for a studio window in vain says of that
// window's load (scripts/checks/lib.mjs, `loadSteps`): its own steps, from its
// own reports, when the reports it prints last are another window's. And the
// app's own pages' (`pageSteps`), and the wait for the main window's first
// answer (`waitLauncher`). And how the checks list WebView2's windows on
// Windows (`webviewWindows`), over stand-ins for PowerShell and, on Windows,
// for what PowerShell asks.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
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

test("a WMI that answers with an error fails the listing and is named, never a listing of no window", powershell, () => {
	assert.throws(() => webviewWindows(over("function Get-CimInstance { Write-Error 'WMI did not answer' }")), /exit code 1; stderr: [^]*WMI did not answer/);
});
