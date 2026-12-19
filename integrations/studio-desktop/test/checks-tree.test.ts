// What the download check (scripts/checks/dist-archive.mjs) takes for the
// app's processes and waits to see end, held to the listings Windows gives
// (scripts/checks/tree.mjs): a parent pid there is the one the creator had,
// never changed after it ends, and an ended process's pid is given to a later
// one. The orders below are the ones a runner can make; none can be made on
// purpose on macOS or Linux, which give an orphan a living parent.
import assert from "node:assert/strict";
import { test } from "node:test";
// @ts-expect-error: plain JavaScript, with no declarations
import * as tree from "../scripts/checks/tree.mjs";

type Proc = { pid: number; ppid: number; started?: number; command: string };
type Opts = { roots?: Map<number, number | undefined>; app?: string; same?: (s: string) => string };
const family: (all: Proc[], opts?: Opts) => Proc[] = tree.family;
const leftOf: (all: Proc[], seen: Proc[], opts?: Opts) => Proc[] = tree.leftOf;
const programsOf: (list: Proc[]) => string = tree.programsOf;
const described: (list: Proc[]) => string = tree.described;

const APP = "D:\\a\\_temp\\fennec-desktop-checks\\dist\\unpacked\\fennec-studio";
const same = (s: string) => s.toLowerCase();
const WV = "C:\\Program Files (x86)\\Microsoft\\EdgeWebView\\Application\\143.0.3650.96\\msedgewebview2.exe";
const T = Date.UTC(2026, 11, 19, 21, 19, 16);

/**
 * The app up on Windows, nine processes as in every passing launch (what the
 * nine are is made up here: the check did not name them before this): the
 * launcher, Bun (the main process, started with no console window, so a
 * conhost of its own) and WebView2's browser with five helpers; Bun given pid
 * 1288, once the pid of a process that ended long before.
 */
const launcher: Proc = { pid: 1144, ppid: 9000, started: T, command: `${APP}\\bin\\launcher.exe` };
const bun: Proc = { pid: 1288, ppid: 1144, started: T + 3, command: `${APP}\\bin\\bun.exe ${APP}\\bin\\..\\Resources\\main.js` };
const app: Proc[] = [
	launcher,
	bun,
	{ pid: 1300, ppid: 1288, started: T + 4, command: "\\??\\C:\\Windows\\system32\\conhost.exe 0xffffffff -ForceV1" },
	{ pid: 1400, ppid: 1288, started: T + 300, command: `${WV} --embedded-browser-webview=1 --webview-exe-name=bun.exe` },
	...["crashpad-handler", "gpu-process", "utility", "utility", "renderer"].map((type, i) => ({ pid: 1404 + 4 * i, ppid: 1400, started: T + 320 + i, command: `${WV} --type=${type}` })),
];
/** Three of the runner's processes (names made up), started an hour before the job by one that has since ended, whose pid was 1288: listed as Bun's. */
const runner: Proc[] = [
	{ pid: 2712, ppid: 1288, started: T - 3_600_000, command: "C:\\runner\\agent.exe" },
	{ pid: 2716, ppid: 2712, started: T - 3_599_000, command: "C:\\runner\\agent-helper.exe --watch" },
	{ pid: 2720, ppid: 2712, started: T - 3_598_000, command: "C:\\Windows\\System32\\conhost.exe 0x4" },
];
const node: Proc = { pid: 9000, ppid: 8000, started: T - 60_000, command: "C:\\hostedtoolcache\\windows\\node\\22.24.0\\x64\\node.exe scripts/checks/dist.mjs" };
const roots = new Map([[launcher.pid, launcher.started]]);
const pids = (list: Proc[]) => list.map((p) => p.pid).sort((a, b) => a - b);

test("a process whose parent's pid is now one of the app's, but that started before it, is not the app's, nor what it started", () => {
	const seen = family([node, ...runner, ...app], { roots, app: APP, same });
	assert.deepEqual(pids(seen), pids(app), "the app's nine, not the runner's three under Bun's pid");
	assert.equal(programsOf(seen), "launcher.exe, bun.exe, conhost.exe, msedgewebview2.exe x6");
});

test("the app's tree ended, the runner's processes running on are not waited for, and the app's pids given to new processes are not its", () => {
	const seen = family([node, ...runner, ...app], { roots, app: APP, same });
	// taskkill /T /F of the launcher ended its nine; Bun's pid and a helper's were given out again.
	const after: Proc[] = [
		node,
		...runner,
		{ pid: 1288, ppid: 600, started: T + 61_000, command: "C:\\Windows\\system32\\wbem\\wmiprvse.exe -secured -Embedding" },
		{ pid: 1408, ppid: 9000, started: T + 61_500, command: "C:\\Program Files\\PowerShell\\7\\pwsh.exe -NoProfile -NonInteractive -Command Get-CimInstance Win32_Process" },
	];
	assert.deepEqual(leftOf(after, seen, { roots, app: APP, same }), []);
});

test("what of the app runs on after its tree is ended is still left: one seen up, one its launcher started, one under the app's folder", () => {
	const seen = family([node, ...runner, ...app], { roots, app: APP, same });
	const helper = app.find((p) => p.pid === 1412)!;
	const orphan: Proc = { pid: 1500, ppid: launcher.pid, started: T + 900, command: "C:\\Windows\\system32\\conhost.exe" };
	const server: Proc = { pid: 1504, ppid: 77, started: T + 950, command: `${APP}\\Resources\\app\\bin\\fennec-server.exe --version` };
	assert.deepEqual(pids(leftOf([node, ...runner, helper, orphan, server], seen, { roots, app: APP, same })), [1412, 1500, 1504]);
	// A process now under the launcher's pid that started after the launcher is the launcher's, until the launcher's own end;
	// one that started before it is not.
	const older: Proc = { pid: 1508, ppid: launcher.pid, started: T - 5, command: "C:\\Windows\\explorer.exe" };
	assert.deepEqual(leftOf([node, older], seen, { roots, app: APP, same }), []);
});

test("the launcher's pid given to a new process, what the launcher started is still the app's", () => {
	const seen = family([node, ...runner, ...app], { roots, app: APP, same });
	// Started by the launcher after the start-up listing, naming no folder of the app's; the launcher ended, its pid then given out again.
	const orphan: Proc = { pid: 1500, ppid: launcher.pid, started: T + 900, command: "C:\\Windows\\system32\\conhost.exe" };
	const taker: Proc = { pid: launcher.pid, ppid: 600, started: T + 61_000, command: "C:\\Windows\\system32\\wbem\\wmiprvse.exe -secured -Embedding" };
	assert.deepEqual(pids(leftOf([node, taker, orphan], seen, { roots, app: APP, same })), [1500]);
	// What the new process starts is its own, not the launcher's.
	const its: Proc = { pid: 1504, ppid: launcher.pid, started: T + 61_100, command: "C:\\Windows\\system32\\conhost.exe 0x4" };
	assert.deepEqual(leftOf([node, taker, its], seen, { roots, app: APP, same }), []);
});

test("a listing without starts (Linux, macOS) takes a parent pid as it is: an orphan there is given a living parent", () => {
	const strip = (list: Proc[]) => list.map((p) => ({ pid: p.pid, ppid: p.ppid, command: p.command }));
	const all = strip([node, ...app, { pid: 3000, ppid: 1400, started: 0, command: "/usr/lib/webkitgtk-6.0/WebKitWebProcess 15 34" }]);
	assert.deepEqual(pids(family(all, { roots: new Map([[launcher.pid, undefined]]), app: APP, same })), [...pids(app), 3000]);
});

test("what a timeout says names each process left: its pid, its parent's, its start and its command", () => {
	assert.equal(described([bun]), `1288 (parent 1144, started 2026-12-19T21:19:16.003Z) ${bun.command}`);
	assert.equal(described([]), "(none)");
});
