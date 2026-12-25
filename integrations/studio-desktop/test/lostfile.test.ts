import assert from "node:assert/strict";
import { test } from "node:test";
import vm from "node:vm";
import { FILE_LOST, LOST_TRIES, loadAgainIfLost, lostFilePreload, type FileLost } from "../src/bun/lostfile.ts";

// A studio page that lost its script as it loaded is loaded again
// (src/bun/lostfile.ts). The running app's half is checks/lostfile.mjs, which
// takes the script from a page; here the rule, on every system: which lost
// file a page is loaded again for, until when, and how often.

const ORIGIN = "http://127.0.0.1:41475";
const URL_ = `${ORIGIN}/_studio/`;
const script = { localName: "script", src: `${URL_}app.js` };
const sheet = { localName: "link", rel: "stylesheet", href: `${URL_}app.css` };
const preloaded = { localName: "link", rel: "modulepreload", href: `${URL_}values.js` };

/** A document the preload runs in: what it said over the bridge, and the `error` events the test raises. */
function page({ origin = ORIGIN, framed = false, bridge = true } = {}) {
	const said: FileLost[] = [];
	let heard: ((e: unknown) => void) | undefined;
	const document = { readyState: "interactive" };
	const window: Record<string, unknown> = {
		addEventListener: (type: string, f: (e: unknown) => void, capture: boolean) => {
			assert.equal(type, "error");
			assert.equal(capture, true, "a resource's error does not bubble: it is heard on its way down");
			heard = f;
		},
	};
	// Copied into this realm: an object of the page's has another Object.prototype.
	if (bridge) window["__electrobunSendToHost"] = (m: FileLost) => void said.push({ ...m });
	window["top"] = framed ? {} : window;
	vm.runInNewContext(lostFilePreload(ORIGIN), { window, document, location: { origin }, performance: { now: () => 41.6 } });
	return { said, document, window, listens: () => heard !== undefined, lose: (target: unknown) => heard?.({ target }) };
}

test("a page that lost its script asks to be loaded again, once a document, and says each file that went with it", () => {
	const p = page();
	p.lose(preloaded);
	p.lose(script);
	p.lose(sheet);
	assert.deepEqual(p.said, [
		{ type: FILE_LOST, url: preloaded.href, again: false, ms: 42 },
		{ type: FILE_LOST, url: script.src, again: true, ms: 42 },
		{ type: FILE_LOST, url: sheet.href, again: false, ms: 42 },
	]);
});

test("a page that lost its stylesheet as it loaded asks too", () => {
	const p = page();
	p.lose(sheet);
	assert.deepEqual(p.said.map((m) => m.again), [true]);
});

test("a file lost once the page has loaded asks for nothing: a person may be at work in it", () => {
	const p = page();
	p.document.readyState = "complete";
	p.lose(sheet);
	p.lose(script);
	assert.deepEqual(p.said.map((m) => m.again), [false, false]);
});

test("an image, a script's own exception and a page with no bridge say nothing", () => {
	const p = page();
	p.lose({ localName: "img", src: `${URL_}x.png` });
	p.lose(p.window);
	p.lose(null);
	assert.deepEqual(p.said, []);
	const none = page({ bridge: false });
	none.lose(script);
	assert.deepEqual(none.said, []);
});

test("a page of another origin and a frame are not listened to", () => {
	assert.equal(page({ origin: "null" }).listens(), false);
	assert.equal(page({ framed: true }).listens(), false);
	assert.equal(page().listens(), true, "the control");
});

/** A view as the guard sees it: its handlers, and the pages it was told to load. */
function fakeView() {
	const handlers: ((e: unknown) => void)[] = [];
	const loads: string[] = [];
	const view: { on(e: "host-message", h: (e: unknown) => void): void; loadURL(url: string): void; isRemoved?: boolean } = {
		on: (_e, h) => void handlers.push(h),
		loadURL: (url) => void loads.push(url),
	};
	return { view, loads, say: (data: unknown) => handlers.forEach((h) => h({ data })) };
}

const lost = (more: Partial<FileLost> = {}): FileLost => ({ type: FILE_LOST, url: script.src, again: true, ms: 40, ...more });

test("the window's own page is loaded again, whichever way Electrobun wraps the message, and each load again is said", () => {
	const v = fakeView();
	const said: [number, string][] = [];
	loadAgainIfLost(v.view, URL_, (n, file) => said.push([n, file]), "win32");
	v.say({ detail: lost() });
	v.say(lost({ url: sheet.href }));
	assert.deepEqual(v.loads, [URL_, URL_]);
	assert.deepEqual(said, [
		[1, script.src],
		[2, sheet.href],
	]);
});

test("a page that loses its script every time is loaded again LOST_TRIES times, not for ever", () => {
	const v = fakeView();
	loadAgainIfLost(v.view, URL_, () => {}, "win32");
	for (let i = 0; i < LOST_TRIES + 3; i++) v.say({ detail: lost() });
	assert.equal(v.loads.length, LOST_TRIES);
});

test("on macOS and Linux nothing is loaded again: WebKit hands the next document the preload that failed", () => {
	for (const platform of ["darwin", "linux"] as const) {
		const v = fakeView();
		loadAgainIfLost(v.view, URL_, () => {}, platform);
		v.say({ detail: lost() });
		assert.deepEqual(v.loads, [], platform);
	}
});

test("a file the page can do without, another message and a window that closed load nothing", () => {
	const v = fakeView();
	loadAgainIfLost(v.view, URL_, () => {}, "win32");
	v.say({ detail: lost({ again: false }) });
	v.say({ detail: { ...lost(), again: "yes" } });
	v.say({ detail: { type: "link-out", url: "https://example.com/" } });
	v.say(undefined);
	v.view.isRemoved = true;
	v.say({ detail: lost() });
	assert.deepEqual(v.loads, []);
});
