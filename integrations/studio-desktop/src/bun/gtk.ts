// GTK's start waited for before Electrobun's main-process API loads (Linux).
//
// Electrobun 2.0.4 runs this process's code in a Worker beside the main
// thread, which runs gtk_init and then GTK's main loop. The first evaluation
// of `electrobun/main` sets its global-shortcut callback, and that starts a
// thread which opens an X display of its own at once
// (linux/nativeWrapper.cpp's setGlobalShortcutCallback), whether or not the
// app asks for a shortcut; nothing there waits for gtk_init. When the two
// overlap they can deadlock for good. GTK's display open checks for an
// XSETTINGS manager under a server grab and, still holding it, sets an error
// trap (gdk/x11/xsettings-client.c's check_manager_window, then
// XSetErrorHandler), which takes libX11's process-wide lock; a second
// XOpenDisplay holds that same lock across its connection (xcb_disp.c's
// _XConnectXCB), and a grabbed server reads nothing from a new client until
// the grab ends. The main loop never starts, every Electrobun call that
// waits for it waits for good, and the app shows no window. Twice so on the
// Linux x64 runner (the checks' `firstload`, then `remote` and `keyring` in
// one run), each app log ending in "GlobalShortcut event loop failed to
// initialize" and no "GTK EVENT LOOP STARTED"; the deadlock is had on demand
// in an `ubuntu:24.04` container with the runner's GTK, libX11 and Xvfb, the
// second display opened while GTK's grab is held, and is gone with that
// display opened after gtk_init returned.
//
// So the app waits for that event before Electrobun's API loads: index.ts
// imports gtkfirst.ts first, which calls the native library's
// getPrimaryDisplay. That waits for gtk_init (waitForGTKInit) and then runs
// on the main loop, so it returns once both are up, and the shortcut thread's
// display is opened after them. The library is the one Electrobun's core
// started the main loop from, beside the executable (core/main.zig's
// resolveNativeWrapperPath). Rejected: a time before the import (a slow
// gtk_init outlasts any), and leaving it to Electrobun (its main branch
// still opens the display unordered). Pure: `node --test` holds it on every
// system (test/gtk.test.ts); gtkfirst.ts makes the call through bun:ffi.

/** The native library Electrobun's core loaded, which holds the GTK main loop: beside the executable. */
export function nativeWrapperPath(execPath: string): string {
	const slash = execPath.lastIndexOf("/");
	return `${slash < 0 ? "." : execPath.slice(0, slash)}/libNativeWrapper.so`;
}

/**
 * Returns once the main thread's gtk_init has returned and its main loop runs,
 * on Linux; elsewhere opens nothing (no X display is opened twice there).
 * `open` loads the library at a path and gives its getPrimaryDisplay; a library
 * that cannot be loaded is said through `warn`, never thrown, and Electrobun
 * then loads as it did before. Whether it waited.
 */
export function waitForGtk(
	platform: string,
	execPath: string,
	open: (path: string) => () => unknown,
	warn: (message: string) => void,
): boolean {
	if (platform !== "linux") return false;
	const path = nativeWrapperPath(execPath);
	let primaryDisplay: () => unknown;
	try {
		primaryDisplay = open(path);
	} catch (e) {
		warn(`GTK's start not waited for (${path}): ${(e as Error)?.message ?? String(e)}`);
		return false;
	}
	// The display's JSON, copied by the native side and never freed: a few
	// dozen bytes, once a run.
	primaryDisplay();
	return true;
}
