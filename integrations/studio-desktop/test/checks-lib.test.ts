// What a scripted check that waited for a studio window in vain says of that
// window's load (scripts/checks/lib.mjs, `loadSteps`): its own steps, from its
// own reports, when the reports it prints last are another window's.
import assert from "node:assert/strict";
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
