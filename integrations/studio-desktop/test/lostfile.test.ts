import assert from "node:assert/strict";
import { test } from "node:test";
import vm from "node:vm";
import { FILE_LOST, LOST_TRIES, loadAgainIfLost, lostFilePreload, type FileLost } from "../src/bun/lostfile.ts";

// A studio page that lost its script as it loaded is loaded again
// (src/bun/lostfile.ts). The running app's half is checks/lostfile.mjs, which
// takes the script from a page; here the rule, on every system: which lost
// file a page is loaded again for, and how often.

const ORIGIN = "http://127.0.0.1:41475";
const URL_ = `${ORIGIN}/_studio/`;
const script = { localName: "script", src: `${URL_}app.js` };
const sheet = { localName: "link", rel: "stylesheet", href: `${URL_}app.css` };
const preloaded = { localName: "link", rel: "modulepreload", href: `${URL_}values.js` };
/** The stylesheet the studio links itself, when the first of its views is opened (studio/app.js). */
const views = { localName: "link", rel: "stylesheet", href: `${URL_}views.css` };

/** A document the preload runs in: what it said over the bridge, its HTML read whole (`read`), and the `error` events the test raises. */
function page({ origin = ORIGIN, framed = false, bridge = true } = {}) {
	const said: FileLost[] = [];
	let heard: ((e: unknown) => void) | undefined;
	let read = () => {};
	const elements: object[] = [sheet, preloaded, script];
	const document = {
		addEventListener: (type: string, f: () => void) => {
			assert.equal(type, "readystatechange");
			read = f;
		},
		querySelectorAll: () => [...elements],
	};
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
	return { said, window, elements, read: () => read(), listens: () => heard !== undefined, lose: (target: unknown) => heard?.({ target }) };
}

test("a page that lost its script asks to be loaded again, once a document, and says each file that went with it and what named it", () => {
	const p = page();
	p.lose(preloaded);
	p.lose(script);
	p.lose(sheet);
	assert.deepEqual(p.said, [
		{ type: FILE_LOST, url: preloaded.href, by: "modulepreload", again: false, ms: 42 },
		{ type: FILE_LOST, url: script.src, by: "script", again: true, ms: 42 },
		{ type: FILE_LOST, url: sheet.href, by: "stylesheet", again: false, ms: 42 },
	]);
});

test("a page that lost its stylesheet as it loaded asks too, its HTML read whole before or not", () => {
	const early = page();
	early.lose(sheet);
	assert.deepEqual(early.said.map((m) => m.again), [true]);
	// The last file to go: Chrome says it lost after DOMContentLoaded, the studio's script begun.
	const last = page();
	last.read();
	last.lose(sheet);
	assert.deepEqual(last.said.map((m) => m.again), [true]);
});

test("a stylesheet the studio links itself asks for nothing: a person is at work in the page by then, loaded or not", () => {
	const p = page();
	p.read();
	p.elements.push(views);
	p.lose(views);
	// The document's `load`, later: what its HTML named was settled when it was read.
	p.read();
	p.lose(views);
	assert.deepEqual(p.said.map((m) => m.again), [false, false]);
	p.lose(script);
	assert.equal(p.said.at(-1)!.again, true, "the control: the page's own, after them");
});

test("a file that is none of the studio's own asks for nothing: a proxy wrote it into the page, whose CSP refuses it", () => {
	const p = page();
	const beacon = { localName: "script", src: "https://static.cloudflareinsights.com/beacon.min.js" };
	p.lose(beacon);
	p.lose({ localName: "link", rel: "stylesheet", href: "https://example.com/x.css" });
	p.lose({ localName: "script", src: `${ORIGIN}/cdn-cgi/x.js` });
	p.lose({ localName: "script", src: `${ORIGIN}5/_studio/app.js` });
	p.lose({ localName: "script", src: "" });
	assert.deepEqual(p.said.map((m) => m.again), [false, false, false, false, false]);
	assert.equal(p.said[0]!.url, beacon.src, "said all the same, for the checks");
	assert.equal(p.said[4]!.url, "", "a script of its own text has no address");
	p.lose(script);
	assert.equal(p.said.at(-1)!.again, true, "and the page's own script, lost beside them, asks");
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

/** A view as the guard sees it: its handlers, and the scripts it was told to run. */
function fakeView() {
	const handlers: ((e: unknown) => void)[] = [];
	const ran: string[] = [];
	const view: { on(e: "host-message", h: (e: unknown) => void): void; executeJavascript(js: string): void; isRemoved?: boolean } = {
		on: (_e, h) => void handlers.push(h),
		executeJavascript: (js) => void ran.push(js),
	};
	return { view, ran, say: (data: unknown) => handlers.forEach((h) => h({ data })) };
}

const lost = (more: Partial<FileLost> = {}): FileLost => ({ type: FILE_LOST, url: script.src, by: "script", again: true, ms: 40, ...more });
const RELOAD = "location.reload()";

test("the window's own page is loaded again, whichever way Electrobun wraps the message, and each load again is said", () => {
	const v = fakeView();
	const said: [number, string][] = [];
	loadAgainIfLost(v.view, (n, file) => said.push([n, file]), "win32");
	v.say({ detail: lost() });
	v.say(lost({ url: sheet.href }));
	assert.deepEqual(v.ran, [RELOAD, RELOAD]);
	assert.deepEqual(said, [
		[1, script.src],
		[2, sheet.href],
	]);
});

test("a page that loses its script every time is loaded again LOST_TRIES times, not for ever", () => {
	const v = fakeView();
	loadAgainIfLost(v.view, () => {}, "win32");
	for (let i = 0; i < LOST_TRIES + 3; i++) v.say({ detail: lost() });
	assert.equal(v.ran.length, LOST_TRIES);
});

test("on macOS and Linux nothing is loaded again: WebKit hands the next document the preload that failed", () => {
	for (const platform of ["darwin", "linux"] as const) {
		const v = fakeView();
		loadAgainIfLost(v.view, () => {}, platform);
		v.say({ detail: lost() });
		assert.deepEqual(v.ran, [], platform);
	}
});

test("a file the page can do without, another message and a window that closed load nothing", () => {
	const v = fakeView();
	loadAgainIfLost(v.view, () => {}, "win32");
	v.say({ detail: lost({ again: false }) });
	v.say({ detail: { ...lost(), again: "yes" } });
	v.say({ detail: { type: "link-out", url: "https://example.com/" } });
	v.say(undefined);
	v.view.isRemoved = true;
	v.say({ detail: lost() });
	assert.deepEqual(v.ran, []);
});
