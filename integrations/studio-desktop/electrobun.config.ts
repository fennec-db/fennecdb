import type { ElectrobunConfig } from "electrobun";

// The app ships with a release and says that release's version, whole, a
// candidate's too (`1.0.0-rc.2`): its bundled server's, which
// scripts/electrobun.mjs asks it for. There is none before
// scripts/get-server.sh has put a server in bin/, and no build then either.
const version = process.env["FENNEC_DESKTOP_VERSION"] || "0.0.0";

// A variable set empty is unset (a CI secret that does not exist reaches a
// step as an empty string).
const set = (name: string) => (process.env[name] ?? "").trim() !== "";

// The test variant is the same app built with the hooks the scripted checks
// drive (src/bun/testhooks.ts), under an identifier of its own, so a run
// reads and writes none of a real install's recent files, saved servers or
// Keychain items. The release build holds none of that code: `__TESTABLE__`
// is a build-time constant, false there, and the bundler drops the branch.
// scripts/checks/release.mjs holds the shipped bundle to it.
const test = process.env["FENNEC_DESKTOP_TEST_BUILD"] === "1";

// Signing and notarization happen only where their secrets exist, so a
// build on a laptop or in a fork's pull request is an unsigned one and
// still works. Notarization takes an App Store Connect API key or an Apple
// ID with an app-specific password; the certificate itself is imported into
// a keychain by the caller (.github/workflows/desktop.yml does).
const sign = !test && set("ELECTROBUN_DEVELOPER_ID");
const notarize =
	sign &&
	((set("ELECTROBUN_APPLEAPIKEY") && set("ELECTROBUN_APPLEAPIISSUER") && set("ELECTROBUN_APPLEAPIKEYPATH")) ||
		(set("ELECTROBUN_APPLEID") && set("ELECTROBUN_APPLEIDPASS") && set("ELECTROBUN_TEAMID")));

const identifier = test ? "dev.fennecdb.studio.test" : "dev.fennecdb.studio";
const name = test ? "fennec studio test" : "fennec studio";

// The release's Windows zip names its programs with `.exe` (scripts/get-server.sh
// puts them in bin/ so). Hutch builds only for the system it runs on, so that
// system decides.
const exe = process.platform === "win32" ? ".exe" : "";

export default {
	app: {
		name,
		identifier,
		version,
		description: "fennec studio as a desktop app: make, open, serve and back up database files, or connect to a server.",
		// A double-click on a .fennec file in Finder arrives as an `open-url`
		// event with a file: URL. Electrobun 2.0.4 registers it on macOS alone:
		// on Windows and Linux the app registers itself (src/bun/associate.ts).
		fileAssociations: [{ name: "fennecdb database", ext: ["fennec"], role: "Editor" }],
	},
	runtime: {
		// The default quits the process as the last window closes, right after the
		// close handlers return: too soon for a server to finish its SIGTERM
		// (sync + checkpoint) while we still hold its lock. On macOS the app
		// stays up with no window, as a document app does; on Windows and Linux
		// its last window closed is a quit of its own; either way it stops the
		// servers itself before it goes (src/bun/index.ts).
		exitOnLastWindowClosed: false,
	},
	build: {
		mainProcess: "bun",
		buildFolder: test ? "build-test" : "build",
		artifactFolder: test ? "artifacts-test" : "artifacts",
		bun: {
			entrypoint: "src/bun/index.ts",
			define: {
				__TESTABLE__: JSON.stringify(test),
				// The Keychain service the saved servers' tokens go under.
				__KEYCHAIN_SERVICE__: JSON.stringify(identifier),
				// The name a .fennec file's registration gives the app (Windows, Linux).
				__APP_NAME__: JSON.stringify(name),
			},
		},
		views: {
			// Pages of the app's own, bundled. The launcher and the new-database
			// window are trusted and get the RPC bridge to the main process; the
			// notice window is sandboxed and can only say it was clicked. A studio
			// window (a page a server serves) gets no bridge at all.
			launcher: { entrypoint: "src/launcher/index.ts" },
			newdb: { entrypoint: "src/newdb/index.ts" },
			notice: { entrypoint: "src/notice/index.ts" },
		},
		copy: {
			"src/launcher/index.html": "views/launcher/index.html",
			"src/newdb/index.html": "views/newdb/index.html",
			"src/notice/index.html": "views/notice/index.html",
			"src/ui/app.css": "views/ui/app.css",
			// The server the app starts for a file, and the shell that takes,
			// verifies and restores its backups: put here by scripts/get-server.sh.
			[`bin/fennec-server${exe}`]: `bin/fennec-server${exe}`,
			[`bin/fennec${exe}`]: `bin/fennec${exe}`,
		},
		mac: {
			bundleCEF: false,
			// Hutch signs the nested Mach-O files (the bundled fennec-server among
			// them), the app and the DMG, submits it, staples and validates. The
			// server needs no entitlement of its own.
			codesign: sign,
			notarize,
			createDmg: !test,
			icons: "icon.iconset",
		},
		// The app's icon there, made from icon/icon.svg as the macOS iconset is
		// (scripts/make-icon.sh): the launcher's, the shortcuts' and the windows'.
		// Hutch puts it in the app too (Resources/app.ico; Resources/appIcon.png),
		// which a .fennec file's registration shows (src/bun/associate.ts).
		linux: {
			bundleCEF: false,
			icon: "icon/icon.png",
		},
		win: {
			bundleCEF: false,
			icon: "icon/icon.ico",
		},
	},
	// macOS: the version as its About panel and Finder read it, written into the
	// app and the wrapper around it before each is signed.
	scripts: process.platform === "darwin" ? { postBuild: "scripts/bundle-version.mjs", postWrap: "scripts/bundle-version.mjs" } : {},
	// No update feed yet: Electrobun makes bsdiff patches only against a
	// release it can download, and nothing is published (README, "Updates").
	release: { generatePatch: false },
} satisfies ElectrobunConfig;
