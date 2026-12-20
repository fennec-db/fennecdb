// The processes of a program, read from a listing of the machine (lib.mjs's
// `procs`): what dist-archive.mjs finds the download by once started, ends,
// and waits to see gone. Pure over the listing it is handed, so `node --test`
// holds it to the orders Windows makes (test/checks-tree.test.ts).
//
// On Windows a process's parent pid is the pid its creator had when it was
// made, never changed after the creator ends, and an ended process's pid is
// handed to a later one. Any process whose creator has ended is then listed as
// the child of whichever process was given that pid next: one of the app's, at
// times, and a walk down by parent pids took it, and what it started, for the
// app's. The download check counted 12 processes for the app in both runs whose
// wait for its end ran out (job 151031693055 on 13 December, 155928337369 on
// 19 December), 9 in each of the 52 launches of 26 passing jobs of the week
// before the second: three more than in any launch that passed, and a minute
// after the app's tree was ended, a process under one of the twelve's pids, or
// of the walk, still listed. A parent is believed there only where it started
// no later than its child, and a process is known by its pid and its start,
// since a pid of the app's, ended, may be another process's a moment on.
// Elsewhere an orphan is given a living parent (init, or a subreaper), and the
// listing carries no start (`started` undefined): a parent pid is taken as it
// is.

/** Started no later than the child, where both starts are known; taken as so where either is not. */
const first = (parentStarted, childStarted) => parentStarted === undefined || childStarted === undefined || parentStarted <= childStarted;

/** What a process is known by: its pid, and its start where the listing has one. */
export const identity = (p) => (p.started === undefined ? `${p.pid}` : `${p.pid}@${p.started}`);

/**
 * The program's processes in `all`: those whose command names `app` (compared
 * through `same`, case-blind on Windows), the `roots` still running, and every
 * process one of them started, down. `roots` maps a pid to its start
 * (undefined where it is not known); a root that has ended still claims the
 * processes it started, so the launcher's are found after it is gone, its pid
 * free or given to a later process.
 */
export function family(all, { roots = new Map(), app = '', same = (s) => s } = {}) {
  const live = new Map(all.map((p) => [p.pid, p]));
  const isRoot = (p) => roots.has(p.pid) && identity(p) === identity({ pid: p.pid, started: roots.get(p.pid) ?? p.started });
  const keep = new Map(all.filter((p) => (app && same(p.command).includes(same(app))) || isRoot(p)).map((p) => [p.pid, p]));
  const ours = (p) => {
    const parent = live.get(p.ppid);
    // A process running under the parent's pid is that parent only if it is no younger than the child;
    // one younger was given the pid after the parent ended, and a root that ended claims the child still.
    if (parent && first(parent.started, p.started)) return keep.has(parent.pid);
    return roots.has(p.ppid) && first(roots.get(p.ppid), p.started);
  };
  for (let grew = true; grew; ) {
    grew = false;
    for (const p of all) {
      if (!keep.has(p.pid) && ours(p)) {
        keep.set(p.pid, p);
        grew = true;
      }
    }
  }
  return [...keep.values()];
}

/**
 * What of a program is still running in `all`: each process of `seen` (the
 * same pid and the same start), and every process of its `family` now.
 */
export function leftOf(all, seen, opts) {
  const ids = new Set(seen.map(identity));
  return [...new Map([...all.filter((p) => ids.has(identity(p))), ...family(all, opts)].map((p) => [p.pid, p])).values()];
}

/** A process's program: its file's name (on Windows a path may hold spaces, and comes out of its quotes in the listing). */
export const program = (command) => /([^\\/]+?\.exe)\b/i.exec(command)?.[1] ?? command.split(/\s+/)[0].split(/[\\/]/).pop();

/** The programs of `list`, each with how many run: `bun.exe, msedgewebview2.exe x6`. */
export const programsOf = (list) => {
  const n = new Map();
  for (const p of list) n.set(program(p.command), (n.get(program(p.command)) ?? 0) + 1);
  return [...n].map(([name, k]) => (k > 1 ? `${name} x${k}` : name)).join(', ');
};

/** Each process of `list` on a line: its pid, its parent's, its start where known, and its command. */
export const described = (list) =>
  list.map((p) => `${p.pid} (parent ${p.ppid}${p.started === undefined ? '' : `, started ${new Date(p.started).toISOString()}`}) ${p.command.slice(0, 300)}`).join('\n') || '(none)';
