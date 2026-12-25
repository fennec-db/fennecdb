import assert from "node:assert/strict";
import { test } from "node:test";
import { LOAD_TRIES, addressesNow, loadAgainIfDropped, loadAgainIfMoved } from "../src/bun/firstload.ts";

// A first load the engine dropped is loaded again (src/bun/firstload.ts). The
// running app's half is the Linux checks, where it happened; here the rule, on
// every system: what tells a dropped load from one that loaded, and how often.

/** A view as the guard sees it: its handlers by event, and the pages it was told to load. */
function fakeView() {
	const handlers: Record<string, (() => void)[]> = {};
	const loads: string[] = [];
	return {
		view: { on: (e: "did-commit-navigation" | "did-navigate", h: () => void) => void (handlers[e] ??= []).push(h), loadURL: (url: string) => void loads.push(url) },
		fire: (e: string) => (handlers[e] ?? []).forEach((h) => h()),
		handlers,
		loads,
	};
}

const URL_ = "http://127.0.0.1:41475/_studio/";

test("a load that ended with nothing committed is loaded again, the page the window was made for", () => {
	const v = fakeView();
	const said: number[] = [];
	loadAgainIfDropped(v.view, URL_, (n) => said.push(n), "linux");
	v.fire("did-navigate");
	assert.deepEqual(v.loads, [URL_]);
	assert.deepEqual(said, [1]);
	v.fire("did-commit-navigation");
	v.fire("did-navigate");
	assert.deepEqual(v.loads, [URL_], "the load again committed: nothing more");
});

test("a load that committed is left alone, and so is every load after it", () => {
	const v = fakeView();
	loadAgainIfDropped(v.view, URL_, () => {}, "linux");
	v.fire("did-commit-navigation");
	v.fire("did-navigate");
	v.fire("did-navigate");
	assert.deepEqual(v.loads, []);
});

test("a page whose loads are all dropped is loaded again LOAD_TRIES times, not for ever", () => {
	const v = fakeView();
	loadAgainIfDropped(v.view, URL_, () => {}, "linux");
	for (let i = 0; i < LOAD_TRIES + 3; i++) v.fire("did-navigate");
	assert.equal(v.loads.length, LOAD_TRIES);
});

test("a view whose window closed under its first load is not loaded again", () => {
	const v = fakeView();
	loadAgainIfDropped(v.view, URL_, () => {}, "linux");
	(v.view as { isRemoved?: boolean }).isRemoved = true;
	v.fire("did-navigate");
	assert.deepEqual(v.loads, []);
});

test("on macOS and Windows a did-navigate is a load that succeeded: nothing is watched", () => {
	for (const platform of ["darwin", "win32"] as const) {
		const v = fakeView();
		loadAgainIfDropped(v.view, URL_, () => {}, platform);
		assert.deepEqual(v.handlers, {}, platform);
	}
});

/** The machine as the Windows guard sees it: its addresses, looked at when the test says. */
function fakeMachine() {
	let look: (() => void) | undefined;
	const m = {
		at: "Wi-Fi 10.0.0.2",
		looked: 0,
		addresses: () => (m.looked++, m.at),
		every: (f: () => void) => ((look = f), () => void (look = undefined)),
		/** A second passes: false once nobody looks any more. */
		tick: () => (look?.(), look !== undefined),
	};
	return m;
}

test("Windows: a first page an address changed under is loaded again, and looked for no longer once it came", () => {
	const v = fakeView();
	const m = fakeMachine();
	const said: number[] = [];
	loadAgainIfMoved(v.view, URL_, (n) => said.push(n), "win32", m.addresses, m.every);
	m.tick();
	m.tick();
	assert.deepEqual(v.loads, [], "the same addresses: a slow first page is waited for");
	m.at = "Wi-Fi 10.0.0.2\nVPN 10.8.0.6";
	m.tick();
	assert.deepEqual(v.loads, [URL_]);
	assert.deepEqual(said, [1]);
	assert.equal(m.tick(), true, "still looked at: the load again may be hit too");
	v.fire("did-commit-navigation");
	m.at = "Wi-Fi 10.0.0.2";
	assert.equal(m.tick(), false, "the page is there: nobody looks");
	assert.deepEqual(v.loads, [URL_]);
});

test("Windows: a machine whose addresses never rest loads a page again LOAD_TRIES times, not for ever", () => {
	const v = fakeView();
	const m = fakeMachine();
	loadAgainIfMoved(v.view, URL_, () => {}, "win32", m.addresses, m.every);
	for (let i = 0; i < LOAD_TRIES + 3; i++) {
		m.at = `Wi-Fi 10.0.0.${i + 3}`;
		m.tick();
	}
	assert.equal(v.loads.length, LOAD_TRIES);
	assert.equal(m.tick(), false);
});

test("Windows: a window closed before its first page is not loaded again, nor looked for", () => {
	const v = fakeView();
	const m = fakeMachine();
	loadAgainIfMoved(v.view, URL_, () => {}, "win32", m.addresses, m.every);
	(v.view as { isRemoved?: boolean }).isRemoved = true;
	m.at = "";
	assert.equal(m.tick(), false);
	assert.deepEqual(v.loads, []);
});

test("on macOS and Linux nobody looks at the machine's addresses", () => {
	for (const platform of ["darwin", "linux"] as const) {
		const v = fakeView();
		const m = fakeMachine();
		loadAgainIfMoved(v.view, URL_, () => {}, platform, m.addresses, m.every);
		assert.equal(m.tick(), false, platform);
		assert.equal(m.looked, 0, platform);
	}
});

test("the machine's addresses are one text, the same while nothing changed", () => {
	assert.match(addressesNow(), /127\.0\.0\.1/);
	assert.equal(addressesNow(), addressesNow());
});
