// What the runner's speed asks of Lighthouse's simulated throttling.
//
// Lighthouse's mobile profile slows the CPU by `cpuSlowdownMultiplier` 4,
// calibrated on a host of a typical speed, and its own `benchmarkIndex`
// (two loops it times in the page, reported in every result's
// `environment`) says how fast the host was: it warns when that is below
// 1 000 and leaves the multiplier to whoever runs it. The slowdown comes on
// top of the host's own, and TBT counts only what a task takes past 50 ms,
// so a slow runner reads many times the TBT of the same page:
// site-lighthouse.yml failed once in some 270 runs that way (a build step
// of 9 minutes for 1.6, TBT 220 to 3 130 ms where 149 green runs read 0 to
// 126, performance 0.63 to 0.97), and a job that fails and passes on a
// rerun is a bug (docs/design/conventions.md, "Reruns"). So the index is
// measured first and the multiplier scaled by it where it is under that of
// the slowest ordinary runner, whose pages pass at 4 (REFERENCE_INDEX):
//
//   multiplier = min(4, 4 * index / reference)
//
// never above 4: a faster runner is not held to a harder test than the
// budgets' own. The index stands for a page's work only roughly (at one
// index GitHub's CPUs differ in TBT by up to 1.5 times,
// examples/shop/lighthouserc.cjs), so a scaled run holds the timed budgets
// (performance, LCP, TBT) less firmly: a page that got slower can pass one
// it is near. The multiplier printed says which kind of run it was.
//
// Where the multiplier would be under 2, a runner more than twice as slow as
// the slowest ordinary one, the timed budgets are not judged, which run.mjs
// says in a warning, while the rest (accessibility, best practices, SEO,
// bytes, CLS) still are. The simulation would take any multiplier, but much of such a
// host stays in: the Speed Index in the performance score is mostly read
// off its own frames, which none scales, and it holds some tasks up far
// longer than others, all scaled alike. On an M1's efficiency cores, a
// third of its index, this job at the multiplier that asks for, 1.28,
// failed the playground as it is and passed it on the next run: one load
// read TBT 451 ms and performance 76, its own index 246 where the others'
// were 771 to 1 020. Bytes can read low there, never high: another load of
// the playground ended with 31 of its 37 requests.
import { spawn } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

// The benchmarkIndex of the slowest of GitHub's ordinary runners, rounded
// down: sixteen `ubuntu-latest` ones read 1 929 to 4 137 on 2026-12-25 (the
// median of three launches each, their own median 2 689), and this job's
// green runs all passed on such runners at 4. So every ordinary runner is
// judged at 4 as before and only a slower one is scaled; against their
// median the one at 1 929 would be judged at 2.87, held to less than it
// passes. The loops time V8 as much as the machine, so what they ran on
// belongs to the number: runner image 20261214.36.1 (ubuntu-26.04), Chrome
// 159.0.8154.58, which the image updates by itself. `LHCI_REFERENCE_INDEX`
// tries another; 0 never scales.
//
// It is part of the timed budgets. Raised, it lowers the multiplier of
// every runner under it, loosening all three without one being edited:
// from 2 000 to 3 000, a runner at 2 000 is judged at 2.67 instead of 4. So
// it stays where GitHub's runners get faster, a faster one being judged at
// 4 as it is, and is raised only together with tighter timed budgets, in
// the same pull request.
export const REFERENCE_INDEX = 1900;
export const DEFAULT_MULTIPLIER = 4;
// Under it no timing is judged.
export const MIN_MULTIPLIER = 2;

export function plan(index, reference = Number(process.env.LHCI_REFERENCE_INDEX || REFERENCE_INDEX)) {
  if (!(index > 0)) return { index, reference, multiplier: DEFAULT_MULTIPLIER, judgeTime: true, note: 'no index measured: not scaled' };
  if (!(reference > 0)) return { index, reference: 0, multiplier: DEFAULT_MULTIPLIER, judgeTime: true, note: 'no reference index set: not scaled' };
  const raw = (DEFAULT_MULTIPLIER * index) / reference;
  if (raw < MIN_MULTIPLIER) {
    return {
      index,
      reference,
      multiplier: 1, // the summary's figures as recorded: none is judged
      judgeTime: false,
      note: `too slow a runner to judge timings on (benchmarkIndex ${index} against ${reference}, ${(reference / index).toFixed(1)}x slower; ${DEFAULT_MULTIPLIER / MIN_MULTIPLIER}x is the most): performance, LCP and TBT are not judged, the rest is. Run the job again to have them judged`,
    };
  }
  const multiplier = Math.min(DEFAULT_MULTIPLIER, Math.round(raw * 100) / 100);
  return { index, reference, multiplier, judgeTime: true, note: `cpuSlowdownMultiplier ${multiplier} (${DEFAULT_MULTIPLIER} x ${index} / ${reference}, at most ${DEFAULT_MULTIPLIER})` };
}

// Lighthouse's own benchmark, taken in the page by a run of it (the median
// of three, one Chrome launch each); NaN when it gave none.
// Async: the caller serves the pages from its own event loop.
export async function measure(url, runs = 3) {
  // Started by its file, as lhci starts it, not through npx, which hands the
  // timeout's signal to a shell: Linux's dies of it alone, and Lighthouse
  // and its Chrome run on beside the audit. Given it, Lighthouse ends both.
  const lighthouse = fileURLToPath(new URL('node_modules/lighthouse/cli/index.js', import.meta.url));
  const dir = mkdtempSync(join(tmpdir(), 'lh-bench-'));
  const xs = [];
  try {
    for (let i = 0; i < runs; i++) {
      const out = join(dir, `${i}.json`);
      await new Promise((ok) =>
        spawn(process.execPath, [lighthouse, url, '--only-audits=viewport', '--output=json', `--output-path=${out}`, '--quiet', '--chrome-flags=--headless=new --no-sandbox'], { stdio: 'ignore', timeout: 120_000 }).on('exit', ok),
      );
      try {
        xs.push(JSON.parse(readFileSync(out, 'utf8')).environment.benchmarkIndex);
      } catch {}
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
  xs.sort((a, b) => a - b);
  return xs.length ? xs[Math.floor(xs.length / 2)] : NaN;
}
