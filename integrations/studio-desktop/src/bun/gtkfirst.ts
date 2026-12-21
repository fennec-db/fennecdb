// Imported first by index.ts, before anything that loads `electrobun/main`:
// on Linux the Worker waits here until the main thread's gtk_init has returned
// (gtk.ts says why). It imports nothing of Electrobun's, and `node --test`
// never imports it (bun:ffi is Bun's).

import { dlopen, FFIType } from "bun:ffi";
import { waitForGtk } from "./gtk.ts";

waitForGtk(
	process.platform,
	process.execPath,
	(path) => {
		const lib = dlopen(path, { getPrimaryDisplay: { args: [], returns: FFIType.ptr } });
		return () => lib.symbols.getPrimaryDisplay();
	},
	(message) => console.error(message),
);
