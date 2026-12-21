import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { nativeWrapperPath, waitForGtk } from "../src/bun/gtk.ts";

// GTK's start waited for before Electrobun's API loads (src/bun/gtk.ts). The
// deadlock it prevents needs an X server and the Linux runtime; here, on every
// system, the two things the fix is: the order the main process's modules are
// evaluated in, and what the wait calls.

const source = (file: string) => readFileSync(new URL(`../src/bun/${file}`, import.meta.url), "utf8");
/** A module's static imports, in the order they are evaluated. */
const importsOf = (file: string) =>
	[...source(file).matchAll(/^import\s+(?:type\s+)?(?:[^"';]*?\s+from\s+)?["']([^"']+)["'];?/gm)]
		.filter((m) => !/^import\s+type\s/.test(m[0]))
		.map((m) => m[1]);

test("the main process evaluates gtkfirst.ts before anything else, Electrobun's API among it", () => {
	assert.equal(importsOf("index.ts")[0], "./gtkfirst.ts");
	// What gtkfirst.ts evaluates first may not load Electrobun's API itself.
	assert.deepEqual(importsOf("gtkfirst.ts"), ["bun:ffi", "./gtk.ts"]);
	assert.deepEqual(importsOf("gtk.ts"), []);
});

test("on Linux the wait calls the native library's getPrimaryDisplay, beside the executable, once", () => {
	const opened: string[] = [];
	let calls = 0;
	const waited = waitForGtk(
		"linux",
		"/home/u/.local/share/dev.fennecdb.studio/stable/app/bin/bun",
		(path) => {
			opened.push(path);
			return () => void calls++;
		},
		(m) => assert.fail(m),
	);
	assert.equal(waited, true);
	assert.deepEqual(opened, ["/home/u/.local/share/dev.fennecdb.studio/stable/app/bin/libNativeWrapper.so"]);
	assert.equal(calls, 1);
});

test("elsewhere nothing is opened", () => {
	for (const platform of ["darwin", "win32"]) {
		const waited = waitForGtk(platform, "/Applications/x/bun", () => assert.fail(`opened on ${platform}`), (m) => assert.fail(m));
		assert.equal(waited, false);
	}
});

test("a library that cannot be loaded is said, and the start goes on", () => {
	const said: string[] = [];
	const waited = waitForGtk(
		"linux",
		"/opt/app/bin/bun",
		() => {
			throw new Error("dlopen failed");
		},
		(m) => void said.push(m),
	);
	assert.equal(waited, false);
	assert.equal(said.length, 1);
	assert.match(said[0], /\/opt\/app\/bin\/libNativeWrapper\.so/);
	assert.match(said[0], /dlopen failed/);
});

test("the library's path is the directory of the executable's", () => {
	assert.equal(nativeWrapperPath("/a/b/bun"), "/a/b/libNativeWrapper.so");
	assert.equal(nativeWrapperPath("bun"), "./libNativeWrapper.so");
});
