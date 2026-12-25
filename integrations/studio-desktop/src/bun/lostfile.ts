// A studio page that lost its script or its stylesheet as it loaded, loaded
// again.
//
// The studio is one HTML page with no words of its own and one script, whose
// modules draw everything. If the script or any module it imports does not
// arrive, the browser asks for none of them again, the script never runs, and
// the window is blank for good, with nothing in the page to say so or to try
// again. The app, its other windows and the window's server go on as before.
// Five windows of the Windows checks were left like that between 13 and 24
// December, on both processors: a page committed within 2 s, its `load` 27 to
// 43 ms later, sooner than in any of the 73 others kept (47 ms at the least),
// as a page's comes when its script failed, and not a word after
// (docs/design/integrations.md#studio-desktop, "A page with no script").
//
// A lost file raises `error` on its element, which is the event this waits
// for, never a time: the preload hears it and says it over the event bridge,
// and the main process loads the page again, at most LOST_TRIES times a
// window. The count is the main process's, as a page a server serves could
// say so for ever. Windows alone: it was seen nowhere else, and WebKit keeps a
// preload that failed and hands it to the documents after it, so a page loaded
// again at once has lost its script again (macOS 26.7.3: four documents, the
// script asked for by the first alone; WebKit's main asks again since
// 1e726acd0e, October 2026). Pure: `node --test` holds it on every system
// (test/lostfile.test.ts), and `checks/lostfile.mjs` the app, with a page
// whose script is taken from it.

/** How many times a window's page is loaded again after it lost a file it needs. */
export const LOST_TRIES = 3;

/** What the preload sends over the event bridge for each file of the page's that did not come. */
export const FILE_LOST = "file-lost";

/** That message: the file, what named it (`script`, or its link's `rel`), whether the page is to be loaded again for it, and when it was lost, in ms after its navigation began. */
export type FileLost = { type: typeof FILE_LOST; url: string; by: string; again: boolean; ms: number };

/**
 * A studio window's preload: says each file a `<script>` or a `<link>` of the
 * page named that did not come. `again` is said once a document, for the first
 * script or stylesheet it lost, and only for one of the studio's own files that
 * its HTML names:
 *   - not another origin's. What stands between a server and the page may write
 *     one into the HTML (Cloudflare does, for its Web Analytics, on a server it
 *     proxies), and the studio's CSP refuses it with the same `error`: a page
 *     that had everything was loaded again three times at every open;
 *   - not a stylesheet the studio links itself (its views', when the first of
 *     them is opened): a person is at work by then, and the studio says what
 *     became of it. No event of the document's tells it from the page's own: the
 *     studio is in use before `load`, which waits for its font too, and Chrome
 *     raises the `error` of the page's stylesheet after DOMContentLoaded where
 *     that was the last file to go (8 of 8).
 * A `modulepreload` lost alone needs nothing: the script asks for that module
 * again, and says so if it is lost to it too. The others are said for the
 * checks, on every system, which print them: every file waiting lost at one
 * moment is the browser's doing (Chromium fails them all when an address of the
 * machine changes), one alone its connection's. A script's `error` comes for
 * any module it imports, and names the script: `by` tells `app.js` lost from
 * one module of it lost.
 *
 * A resource's `error` does not bubble: it is heard on its way down, at the
 * window.
 */
export function lostFilePreload(origin: string): string {
	return (
		`(function(){if(window.top!==window||location.origin!==${JSON.stringify(origin)})return;var asked=false,named=null;` +
		// "interactive": the HTML read whole, and nothing of the studio's run yet.
		`document.addEventListener("readystatechange",function(){named=named||[].slice.call(document.querySelectorAll("script,link"));});` +
		`window.addEventListener("error",function(e){var t=e.target,send=window.__electrobunSendToHost;` +
		`if(!t||!/^(script|link)$/.test(t.localName)||typeof send!=="function")return;` +
		`var url=String(t.src||t.href||""),by=t.localName==="script"?"script":t.rel;` +
		`var again=!asked&&(by==="script"||by==="stylesheet")&&url.indexOf(${JSON.stringify(`${origin}/_studio/`)})===0&&(!named||named.indexOf(t)>=0);asked=asked||again;` +
		`send({type:${JSON.stringify(FILE_LOST)},url:url,by:by,again:again,ms:Math.round(performance.now())});},true);})();`
	);
}

/** The part of an Electrobun view this uses. */
export type LostFileView = {
	on(event: "host-message", handler: (e: any) => void): void;
	executeJavascript(js: string): void;
	/** Set once the view is gone (its window closed): nothing is loaded again then, and none said. */
	isRemoved?: boolean;
};

/**
 * Windows: loads the page of `view` again each time it says it lost a file it
 * needs (`lostFilePreload`), at most LOST_TRIES times; `said` hears each load
 * again (its number, and the file). By `location.reload()`, as webview2.ts's
 * `guardPreload` does, and not by the studio's address: the view and the
 * collection open are in the page's own (`remember`, studio/app.js), so a page
 * that loses its script at a person's own F5 comes back to them.
 */
export function loadAgainIfLost(view: LostFileView, said: (tries: number, file: string) => void = () => {}, platform: NodeJS.Platform = process.platform): void {
	if (platform !== "win32") return;
	let tries = 0;
	view.on("host-message", (e) => {
		const d = (e?.data?.detail ?? e?.data) as FileLost | undefined;
		if (d?.type !== FILE_LOST || d.again !== true || tries >= LOST_TRIES || view.isRemoved) return;
		said(++tries, String(d.url));
		view.executeJavascript("location.reload()");
	});
}
