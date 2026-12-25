// A studio window's first load that the engine dropped, loaded again.
//
// On Linux the first load of a studio window's page sometimes ends a few
// milliseconds after the window's rules allowed it, before anything of the
// page was committed: WebKitGTK cancels it ("Load request cancelled",
// WebKitNetworkError 302, as it started; caught once by a shim on the x64
// runner, a saved server's window opened again 150 ms after it closed), and
// Electrobun 2.0.4 hands the app nothing but the `did-navigate` its
// load-changed FINISHED sends after it (its load-failed event has no handler
// in the main process). WebKit draws no error page for a cancelled load, so
// the window stayed blank for good, and every check waiting for its studio
// timed out (seven times on the Linux runners in two days, each the same:
// did-navigate 5 to 22 ms after will-navigate, no did-commit-navigation
// between). A load that ended so is the event this waits for, never a time:
// the page is loaded again, at most LOAD_TRIES times a window, and only until
// a document of it has committed, after which a load is the page's own. Pure:
// `node --test` holds it on every system (test/firstload.test.ts);
// `checks/firstload.mjs` holds the app to it with a first load made to commit
// nothing.
//
// On Windows a first load can end the same way, and no event says so
// (Electrobun drops a NavigationCompleted that did not succeed): Chromium ends
// every request waiting for its connection when an address of the machine
// changes, loopback's too, and a window's request waits 1 to 2 s for its
// browser to start. With an address changing every second 70 windows of 78
// stayed blank for good (docs/design/integrations.md, "A window's first load
// on Windows"); a laptop waking or a VPN connecting changes one once. The
// change is the event, then: while a window's first page has not come, the
// machine's addresses are looked at once a second, and the page is loaded
// again once they are others (`loadAgainIfMoved`).

import { networkInterfaces } from "node:os";

/** How many times a window's first page is loaded again after a load that committed nothing. */
export const LOAD_TRIES = 3;

/** How often the machine's addresses are looked at while a window's first page has not come (Windows). */
export const LOOK_MS = 1000;

/** The part of an Electrobun view this uses. */
export type FirstLoadView = {
	on(event: "did-commit-navigation" | "did-navigate", handler: () => void): void;
	loadURL(url: string): void;
	/** Set once the view is gone (its window closed): Electrobun's loadURL does not ask, as its executeJavascript does. */
	isRemoved?: boolean;
};

/**
 * Loads `url` in `view` again each time a load of it ends with nothing
 * committed, until one commits, at most LOAD_TRIES times; `said` hears each
 * load again (its number). Linux alone, the one system the drop was seen on,
 * and where Electrobun's did-navigate comes for a failed load too. On Windows
 * a failed navigation raises no event (Electrobun drops a NavigationCompleted
 * that did not succeed): nothing there to hear it by.
 */
export function loadAgainIfDropped(view: FirstLoadView, url: string, said: (tries: number) => void = () => {}, platform: NodeJS.Platform = process.platform): void {
	if (platform !== "linux") return;
	let committed = false;
	let tries = 0;
	view.on("did-commit-navigation", () => {
		committed = true;
	});
	view.on("did-navigate", () => {
		// A window closed under its first load ends that load too: nothing to load again.
		if (committed || tries >= LOAD_TRIES || view.isRemoved) return;
		said(++tries);
		view.loadURL(url);
	});
}

/** The machine's addresses, as one text: another text once one came, went or moved. */
export function addressesNow(): string {
	return Object.entries(networkInterfaces())
		.flatMap(([name, all]) => (all ?? []).map((a) => `${name} ${a.address}`))
		.sort()
		.join("\n");
}

/**
 * Windows: loads `url` in `view` again each time the machine's addresses
 * change before the window's first page has come, at most LOAD_TRIES times;
 * `said` hears each load again (its number). Never on a time alone: a cold
 * WebView2 has taken 26 s to send a first request, and a load again waits in
 * the same browser. Looking ends with the first page, the window or the last
 * try. `addresses` and `every` (its answer stops it) are the tests'.
 */
export function loadAgainIfMoved(
	view: FirstLoadView,
	url: string,
	said: (tries: number) => void = () => {},
	platform: NodeJS.Platform = process.platform,
	addresses: () => string = addressesNow,
	every: (look: () => void) => () => void = (look) => {
		const timer = setInterval(look, LOOK_MS);
		return () => clearInterval(timer);
	},
): void {
	if (platform !== "win32") return;
	let was = addresses();
	let tries = 0;
	const stop = every(() => {
		if (view.isRemoved) return stop();
		const now = addresses();
		if (now === was) return;
		was = now;
		said(++tries);
		view.loadURL(url);
		if (tries >= LOAD_TRIES) stop();
	});
	// On Windows both come of a page that is there, never of a load that failed.
	view.on("did-commit-navigation", stop);
	view.on("did-navigate", stop);
}
