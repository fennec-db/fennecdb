import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, test } from "node:test";
import { fileURLToPath } from "node:url";

// scripts/bundle-version.mjs over an Info.plist as Hutch writes one, run as its
// postBuild and postWrap hooks are: by the environment Hutch gives them. Finder
// and the About panel read the one key, Launch Services numbers out of the
// other, and of a candidate's whole version there it read 0.

const skip = process.platform !== "darwin" && "an Info.plist is macOS's, and so is plutil";
const script = fileURLToPath(new URL("../scripts/bundle-version.mjs", import.meta.url));
const work = mkdtempSync(join(tmpdir(), "fennec-bundle-version-"));
after(() => rmSync(work, { recursive: true, force: true }));

/** A bundle at `app` as Hutch makes one: the config's version as CFBundleVersion, and no short one. */
function bundle(app: string, version: string) {
	mkdirSync(join(app, "Contents"), { recursive: true });
	writeFileSync(
		join(app, "Contents", "Info.plist"),
		`<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>CFBundleName</key><string>fennec studio</string><key>CFBundleVersion</key><string>${version}</string></dict></plist>
`,
	);
}
const said = (app: string) => JSON.parse(execFileSync("/usr/bin/plutil", ["-convert", "json", "-o", "-", join(app, "Contents", "Info.plist")], { encoding: "utf8" }));

for (const [version, numbers] of [
	["1.0.0-rc.2", "1.0.0"],
	["1.4.12", "1.4.12"],
] as const) {
	// Hutch names the app by its channel, but in the stable one: `npm run dev`'s
	// is `fennec studio-dev.app`, and the name it hands the hook says none.
	for (const [channel, bundled] of [
		["stable", "fennec studio.app"],
		["dev", "fennec studio-dev.app"],
	] as const) {
		test(`the ${channel} app and the wrapper around it say ${version} whole, and ${numbers} where numbers are read`, { skip }, () => {
			const dir = join(work, version, channel);
			const app = join(dir, bundled);
			const wrapper = join(dir, "wrapped", bundled);
			bundle(app, version);
			bundle(wrapper, version);
			const env = { ...process.env, ELECTROBUN_APP_VERSION: version, ELECTROBUN_BUILD_ENV: channel, ELECTROBUN_BUILD_DIR: dir, ELECTROBUN_APP_NAME: "fennec studio" };
			for (const [one, more] of [
				[app, {}],
				[wrapper, { ELECTROBUN_WRAPPER_BUNDLE_PATH: wrapper }],
			] as const) {
				const r = spawnSync(process.execPath, [script], { env: { ...env, ...more }, encoding: "utf8" });
				assert.equal(r.status, 0, r.stderr);
				assert.deepEqual(said(one), { CFBundleName: "fennec studio", CFBundleShortVersionString: version, CFBundleVersion: numbers });
			}
		});
	}
}
