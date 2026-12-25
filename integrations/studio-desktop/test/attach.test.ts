import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, test } from "node:test";
import { fileURLToPath } from "node:url";
import { WINDOWS } from "./platform.ts";

// scripts/attach.sh, which desktop.yml's attach-unsigned runs with
// contents: write on a published release, against a stand-in `gh` that keeps
// each release in a folder ($FAKE_RELEASES/<tag>/): no release is written to,
// and the script is the one the job runs. What it holds: the downloads are
// attached under the release's version and each one's line is appended to
// SHA256SUMS, every byte before kept; a re-run changes nothing; a file of an
// asset's name that is not this one, or a line with another sum, fails the
// run before anything is written; SHA256SUMS must read back as written.
// Windows skips it: the job runs on Linux, and Git's bash would run the
// stand-in `gh` only by its `#!`.

const script = fileURLToPath(new URL("../scripts/attach.sh", import.meta.url));
const work = mkdtempSync(join(tmpdir(), "fennec-attach-"));
after(() => rmSync(work, { recursive: true, force: true }));
const skip = WINDOWS && "the attach job runs on Linux; on Windows Git's bash would run the stand-in gh by its #! alone";

const sha = (bytes: string | Buffer) => createHash("sha256").update(bytes).digest("hex");

// gh release view|download|upload, against a folder per release; every call
// logged, an upload that would replace an asset refused unless --clobber, as
// gh refuses it. FAKE_GH_SKEW makes an uploaded SHA256SUMS differ from what
// was sent, as a release changed under the job would; FAKE_GH_LOST fails a
// --clobber once the asset there is deleted ("If the upload fails, the original
// assets will be lost", `gh release upload --help`).
const bin = join(work, "bin");
mkdirSync(bin);
writeFileSync(
	join(bin, "gh"),
	`#!/bin/sh
[ "$1" = release ] || exit 2
sub=$2
tag=$3
shift 3
dir=$FAKE_RELEASES/$tag
echo "$sub $tag $*" >>"$FAKE_RELEASES/gh.log"
[ -d "$dir" ] || { echo "release not found" >&2; exit 1; }
case $sub in
    view) ls -A "$dir" ;;
    download)
        pat= out=.
        while [ $# -gt 0 ]; do
            case $1 in -p) pat=$2; shift 2 ;; -D) out=$2; shift 2 ;; -R) shift 2 ;; *) shift ;; esac
        done
        [ -f "$dir/$pat" ] || { echo "no asset $pat" >&2; exit 1; }
        [ ! -e "$out/$pat" ] || { echo "$out/$pat exists" >&2; exit 1; }
        mkdir -p "$out" && cp "$dir/$pat" "$out/$pat"
        ;;
    upload)
        clobber= files=
        while [ $# -gt 0 ]; do
            case $1 in --clobber) clobber=1; shift ;; -R) shift 2 ;; *) files="$files $1"; shift ;; esac
        done
        for f in $files; do
            n=$(basename "$f")
            if [ -e "$dir/$n" ] && [ -z "$clobber" ]; then echo "asset $n already exists" >&2; exit 1; fi
            if [ -n "$clobber" ] && [ -n "\${FAKE_GH_LOST:-}" ]; then rm -f "$dir/$n"; echo "HTTP 502" >&2; exit 1; fi
            cp "$f" "$dir/$n"
            if [ -n "\${FAKE_GH_SKEW:-}" ] && [ "$n" = SHA256SUMS ]; then printf 'x' >>"$dir/$n"; fi
        done
        ;;
esac
`,
);
chmodSync(join(bin, "gh"), 0o755);

const DOWNLOADS = ["fennec-studio-linux-arm64.tar.xz", "fennec-studio-linux-x64.tar.xz", "fennec-studio-macos-arm64.dmg", "fennec-studio-windows-arm64.zip", "fennec-studio-windows-x64.zip"];
const OLD_SUMS = `${"1".repeat(64)}  fennec-v0.9.0-x86_64-unknown-linux-musl.tar.gz\n${"2".repeat(64)}  fennec-v0.9.0-x86_64-pc-windows-msvc.zip\n`;

let n = 0;
/** A release `tag` holding SHA256SUMS (`sums`) and `assets`, and the build jobs' downloads, each its own bytes. */
function setup(sums: string | null = OLD_SUMS, assets: Record<string, string> = {}, tag = "v0.9.0") {
	const at = join(work, `case-${++n}`);
	const releases = join(at, "releases");
	const rel = join(releases, tag);
	const dist = join(at, "dist");
	mkdirSync(rel, { recursive: true });
	mkdirSync(dist);
	if (sums !== null) writeFileSync(join(rel, "SHA256SUMS"), sums);
	for (const [name, body] of Object.entries(assets)) writeFileSync(join(rel, name), body);
	for (const d of DOWNLOADS) writeFileSync(join(dist, d), `the ${d} of case ${n}`);
	return { releases, rel, dist, files: DOWNLOADS.map((d) => join(dist, d)) };
}

function attach(releases: string, args: string[], env: Record<string, string> = {}) {
	return spawnSync("sh", [script, ...args], {
		encoding: "utf8",
		env: { ...process.env, ...env, PATH: `${bin}:${process.env["PATH"]}`, FAKE_RELEASES: releases, GITHUB_REPOSITORY: "fennec-db/fennecdb", GITHUB_STEP_SUMMARY: "" },
	});
}
const log = (releases: string) => (existsSync(join(releases, "gh.log")) ? readFileSync(join(releases, "gh.log"), "utf8") : "");
const versioned = (d: string, tag = "v0.9.0") => d.replace("fennec-studio-", `fennec-studio-${tag}-`);

test("each download is attached under the release's version, its line appended and every byte before kept", { skip }, () => {
	const { releases, rel, files } = setup();
	const r = attach(releases, ["v0.9.0", ...files]);
	assert.equal(r.status, 0, r.stdout + r.stderr);
	const sums = readFileSync(join(rel, "SHA256SUMS"), "utf8");
	assert.ok(sums.startsWith(OLD_SUMS), "the old lines, byte for byte, first");
	const added = sums.slice(OLD_SUMS.length).split("\n").filter(Boolean);
	assert.deepEqual(
		added,
		files.map((f, i) => `${sha(readFileSync(f))}  ${versioned(DOWNLOADS[i]!)}`),
		"one line a download, in the order given",
	);
	for (const d of DOWNLOADS) assert.equal(readFileSync(join(rel, versioned(d)), "utf8"), readFileSync(files[DOWNLOADS.indexOf(d)]!, "utf8"), `${versioned(d)} is the download`);
	assert.equal(log(releases).split("\n").filter((l) => /^upload .*SHA256SUMS --clobber/.test(l)).length, 1, "SHA256SUMS written once for all of them");
});

test("a candidate's are attached under its own version, whatever other names hold one of theirs", { skip }, () => {
	const tag = "v1.0.0-rc.2";
	const zip = versioned("fennec-studio-windows-x64.zip", tag);
	// An asset and two lines whose names hold the zip's, or are it but for a dot.
	const near = [`${zip}.old`, zip.replace("rc.2", "rc-2")];
	const old = near.map((name) => `${"4".repeat(64)}  ${name}\n`).join("");
	const { releases, rel, files } = setup(old, { [near[0]!]: "an asset named after the zip" }, tag);
	const r = attach(releases, [tag, ...files]);
	assert.equal(r.status, 0, r.stdout + r.stderr);
	assert.equal(readFileSync(join(rel, "SHA256SUMS"), "utf8"), old + files.map((f, i) => `${sha(readFileSync(f))}  ${versioned(DOWNLOADS[i]!, tag)}\n`).join(""));
	assert.deepEqual(readdirSync(rel).sort(), ["SHA256SUMS", near[0]!, ...DOWNLOADS.map((d) => versioned(d, tag))].sort());
});

test("a re-run attaches nothing and writes nothing", { skip }, () => {
	const { releases, rel, files } = setup();
	assert.equal(attach(releases, ["v0.9.0", ...files]).status, 0);
	const sums = readFileSync(join(rel, "SHA256SUMS"), "utf8");
	writeFileSync(join(releases, "gh.log"), "");
	const r = attach(releases, ["v0.9.0", ...files]);
	assert.equal(r.status, 0, r.stdout + r.stderr);
	assert.match(r.stdout, /lists every one already/);
	assert.doesNotMatch(log(releases), /^upload/m, "no upload");
	assert.equal(readFileSync(join(rel, "SHA256SUMS"), "utf8"), sums);
});

test("a run cut off after the uploads lists them the next time", { skip }, () => {
	const { releases, rel, files } = setup();
	assert.equal(attach(releases, ["v0.9.0", ...files]).status, 0);
	writeFileSync(join(rel, "SHA256SUMS"), OLD_SUMS);
	writeFileSync(join(releases, "gh.log"), "");
	const r = attach(releases, ["v0.9.0", ...files]);
	assert.equal(r.status, 0, r.stdout + r.stderr);
	assert.equal(readFileSync(join(rel, "SHA256SUMS"), "utf8").split("\n").filter(Boolean).length, 2 + DOWNLOADS.length);
	assert.doesNotMatch(log(releases), /^upload .*fennec-studio/m, "the downloads not uploaded again");
});

test("the half a first run could not attach is attached alone by the next, and all five again are refused", { skip }, () => {
	const tag = "v1.0.0-rc.2";
	const mac = (f: string) => f.endsWith(".dmg");
	for (const first of [(f: string) => !mac(f), mac]) {
		// The Mac's job got no runner, or a Windows or Linux job failed, and the other half was attached.
		const { releases, rel, files } = setup(OLD_SUMS, {}, tag);
		const kept = files.filter(first);
		assert.equal(attach(releases, [tag, ...kept]).status, 0);
		const sums = readFileSync(join(rel, "SHA256SUMS"), "utf8");
		// Every download built again, on main as fixed, is another file.
		const before = kept.map((f) => readFileSync(f, "utf8"));
		for (const f of files) writeFileSync(f, `${readFileSync(f, "utf8")}, built again`);
		const all = attach(releases, [tag, ...files]);
		assert.notEqual(all.status, 0);
		assert.match(all.stderr, /already, not this one: .*systems: macos or windows-linux/);
		assert.equal(readFileSync(join(rel, "SHA256SUMS"), "utf8"), sums);
		const lacking = files.filter((f) => !first(f));
		const r = attach(releases, [tag, ...lacking]);
		assert.equal(r.status, 0, r.stdout + r.stderr);
		assert.deepEqual(readdirSync(rel).sort(), ["SHA256SUMS", ...DOWNLOADS.map((d) => versioned(d, tag))].sort());
		const name = (f: string) => versioned(f.slice(f.lastIndexOf("/") + 1), tag);
		assert.equal(readFileSync(join(rel, "SHA256SUMS"), "utf8"), sums + lacking.map((f) => `${sha(readFileSync(f))}  ${name(f)}\n`).join(""));
		assert.deepEqual(kept.map((f) => readFileSync(join(rel, name(f)), "utf8")), before, "the half that was there, as it was");
	}
});

test("an asset of a download's name that is another file fails the run before anything is written", { skip }, () => {
	const taken = versioned("fennec-studio-windows-x64.zip");
	const { releases, rel, files } = setup(OLD_SUMS, { [taken]: "another build's zip" });
	const r = attach(releases, ["v0.9.0", ...files]);
	assert.notEqual(r.status, 0);
	assert.match(r.stderr, /has a fennec-studio-v0\.9\.0-windows-x64\.zip already, not this one/);
	assert.doesNotMatch(log(releases), /^upload/m, "nothing uploaded, the downloads before it in the list included");
	assert.equal(readFileSync(join(rel, "SHA256SUMS"), "utf8"), OLD_SUMS);
	assert.equal(readFileSync(join(rel, taken), "utf8"), "another build's zip", "the asset left as it was");
});

test("a line for a download with another sum fails the run before anything is written", { skip }, () => {
	const sums = `${OLD_SUMS}${"3".repeat(64)}  ${versioned("fennec-studio-linux-x64.tar.xz")}\n`;
	const { releases, rel, files } = setup(sums);
	const r = attach(releases, ["v0.9.0", ...files]);
	assert.notEqual(r.status, 0);
	assert.match(r.stderr, /SHA256SUMS lists fennec-studio-v0\.9\.0-linux-x64\.tar\.xz with 3{64}/);
	assert.doesNotMatch(log(releases), /^upload/m);
	assert.equal(readFileSync(join(rel, "SHA256SUMS"), "utf8"), sums);
});

test("a SHA256SUMS with no newline at its end gets one before the new lines", { skip }, () => {
	const { releases, rel, files } = setup(OLD_SUMS.trimEnd());
	assert.equal(attach(releases, ["v0.9.0", files[0]!]).status, 0);
	assert.equal(readFileSync(join(rel, "SHA256SUMS"), "utf8"), `${OLD_SUMS}${sha(readFileSync(files[0]!))}  ${versioned(DOWNLOADS[0]!)}\n`);
});

test("a SHA256SUMS that does not read back as written fails the run", { skip }, () => {
	const { releases, files } = setup();
	const r = attach(releases, ["v0.9.0", files[1]!], { FAKE_GH_SKEW: "1" });
	assert.notEqual(r.status, 0);
	assert.match(r.stderr, /does not read back as written/);
});

test("a SHA256SUMS whose upload fails once the old one is deleted is whole in the log, and put back from it", { skip }, () => {
	const { releases, rel, files } = setup();
	const cut = attach(releases, ["v0.9.0", ...files], { FAKE_GH_LOST: "1" });
	assert.notEqual(cut.status, 0);
	assert.match(cut.stderr, /SHA256SUMS of v0\.9\.0 was not uploaded, and the release may have none now.*put it back from the lines above/);
	assert.ok(!existsSync(join(rel, "SHA256SUMS")), "the stand-in lost it");
	const again = attach(releases, ["v0.9.0", ...files]);
	assert.notEqual(again.status, 0);
	assert.match(again.stderr, /v0\.9\.0 has no SHA256SUMS to list the app in: .*that run's log holds it whole/);
	// As RELEASING.md's step 5 takes it out of the failed step's log (tools/test_release_verify.py holds the
	// pattern there to this one), whose lines `gh run view` puts the job, the step and the time before.
	const lines = (cut.stdout + cut.stderr).split("\n").map((l) => `attach what nothing signs to the release\tAttach, each line appended to SHA256SUMS\t2026-12-26T00:00:00.0000000Z ${l}`);
	const held = spawnSync("grep", ["-oE", "[0-9a-f]{64} +[^ ]+$"], { input: `${lines.join("\n")}\n`, encoding: "utf8" }).stdout;
	assert.equal(held, OLD_SUMS + files.map((f, i) => `${sha(readFileSync(f))}  ${versioned(DOWNLOADS[i]!)}\n`).join(""));
	writeFileSync(join(rel, "SHA256SUMS"), held);
	const r = attach(releases, ["v0.9.0", ...files]);
	assert.equal(r.status, 0, r.stdout + r.stderr);
	assert.equal(readFileSync(join(rel, "SHA256SUMS"), "utf8"), held);
});

test("what is not a release, a download or a file is refused, and nothing is uploaded", { skip }, () => {
	const { releases, dist, files } = setup();
	const other = join(dist, "fennec-studio-macos-x64.dmg");
	writeFileSync(other, "an Intel Mac's app, which nothing builds");
	// What desktop.yml's signing job makes today: under this name no installer or page would find it.
	const signed = join(dist, "macos-arm64-fennecstudio.dmg");
	writeFileSync(signed, "Electrobun's own DMG, signed");
	for (const [args, said] of [
		[["v0.9", files[0]!], /v0\.9 is no release's tag: vX\.Y\.Z, or vX\.Y\.Z-rc\.N for a candidate/],
		[["0.9.0", files[0]!], /0\.9\.0 is no release's tag/],
		[["v0.9.0;x", files[0]!], /is no release's tag/],
		[["v0.9.0"], /nothing to attach/],
		[["v1.0.0-rc.1", ...files], /v1\.0\.0-rc\.1 was published before a candidate carried the app/],
	] as const) {
		const r = attach(releases, [...args]);
		assert.notEqual(r.status, 0, args.join(" "));
		assert.match(r.stderr, said);
	}
	assert.equal(log(releases), "", "gh was never asked");
	for (const [args, said] of [
		[["v0.9.0", other], /fennec-studio-macos-x64\.dmg is not one of the app's downloads/],
		[["v0.9.0", signed], /macos-arm64-fennecstudio\.dmg is not one of the app's downloads/],
		[["v0.9.0", files[0]!, files[0]!], /named twice/],
		[["v0.9.0", join(dist, "missing", "fennec-studio-linux-x64.tar.xz")], /no .*fennec-studio-linux-x64\.tar\.xz/],
	] as const) {
		const r = attach(releases, [...args]);
		assert.notEqual(r.status, 0, args.join(" "));
		assert.match(r.stderr, said);
	}
	assert.doesNotMatch(log(releases), /^upload/m, "nothing uploaded");
});

test("a release with no SHA256SUMS is refused", { skip }, () => {
	const { releases, rel, files } = setup(null);
	const r = attach(releases, ["v0.9.0", ...files]);
	assert.notEqual(r.status, 0);
	assert.match(r.stderr, /has no SHA256SUMS/);
	assert.deepEqual(readdirSync(rel), [], "nothing attached");
});
