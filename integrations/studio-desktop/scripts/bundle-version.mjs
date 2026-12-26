// macOS: the app's version where the system reads one, its Info.plist. A hook
// of Hutch's (electrobun.config.ts, `scripts`), run before it signs each of the
// two bundles a build makes: the app (postBuild), and the self-extractor it
// wraps it in (postWrap, which names that bundle). Hutch writes the config's
// version as CFBundleVersion and no CFBundleShortVersionString.
//
//   CFBundleShortVersionString  the version whole, `1.0.0-rc.2`: a string the
//                               About panel, Finder and Launch Services show as
//                               it is, so a candidate is told from its release
//   CFBundleVersion             its three numbers, `1.0.0`: Launch Services reads
//                               numbers out of it, and of `1.0.0-rc.2` makes 0
//
// App Store Connect asks three numbers of the first too: the app never goes
// there, and the XCFramework's bundles, which do inside others' apps, have them
// in both (integrations/swift/build-xcframework.sh).
import { execFileSync } from "node:child_process";

const { ELECTROBUN_APP_VERSION: version, ELECTROBUN_BUILD_DIR: dir, ELECTROBUN_APP_NAME: name, ELECTROBUN_BUILD_ENV: channel, ELECTROBUN_WRAPPER_BUNDLE_PATH: wrapper } = process.env;
// The app's name says its channel but in the stable one: `npm run dev` makes
// `fennec studio-dev.app`, while ELECTROBUN_APP_NAME stays the config's.
const app = `${dir}/${name}${channel === "stable" ? "" : `-${channel}`}.app`;
const plist = `${wrapper || app}/Contents/Info.plist`;
for (const [key, value] of [
	["CFBundleShortVersionString", version],
	["CFBundleVersion", version.split("-")[0]],
]) {
	execFileSync("/usr/bin/plutil", ["-replace", key, "-string", value, plist], { stdio: ["ignore", "inherit", "inherit"] });
}
