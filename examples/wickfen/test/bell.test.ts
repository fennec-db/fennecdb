// The clock: bellhouses holding `call bell`, woken by the server's clock.
// Rounds of 150 ms; every wait here is for an event -- a bellhouse's
// answer, its `done` -- never for a time.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { after, before, describe, test } from 'node:test';
import { Bellhouse, type BellEvent } from '../src/bell.ts';
import { harness, ROUTER, type Harness } from './harness.ts';

let h: Harness;
before(async () => {
  h = await harness({ nodes: 2 });
});
after(async () => {
  await h?.stop();
});

/** Events as they come, and a wait for the first that passes `pred`. */
class Log {
  readonly events: BellEvent[] = [];
  #waiters: (() => void)[] = [];
  push = (e: BellEvent) => {
    this.events.push(e);
    for (const w of this.#waiters.splice(0)) w();
  };
  until(pred: (events: BellEvent[]) => boolean): Promise<void> {
    return new Promise((resolve) => {
      const look = () => (pred(this.events) ? resolve() : this.#waiters.push(look));
      look();
    });
  }
}

async function rungRounds(match: string): Promise<number[]> {
  return (await h.op(match).rows('get rounds select n order n')).map((r: { n: number }) => r.n);
}

describe('the bell', { timeout: 180_000 }, () => {
  test('two bellhouses on 6 matches of 20 rounds: each bell rung once, never before its moment, each ring told to the one whose call wrote it', async () => {
    const last = 20;
    const made = await Promise.all(Array.from({ length: 6 }, () => h.match({ len: 150, last, gatherMs: 400, listed: true })));
    const names = made.map((m) => m.name);
    const log = new Log();
    const bells = ['a', 'b'].map((name) => new Bellhouse({ router: h.router, tokens: h.cluster.tokens, name, wait: 2000, onEvent: log.push }));
    for (const b of bells) b.start();
    // Each bellhouse is done with each match: over, read unheld.
    await log.until((es) => names.every((m) => ['a', 'b'].every((x) => es.some((e) => e.match === m && e.holder === x && e.kind === 'done'))));
    await Promise.all(bells.map((b) => b.stop()));

    for (const m of names) {
      assert.deepEqual(await rungRounds(m), Array.from({ length: last }, (_, i) => i + 1), `${m}: rounds 1..${last}, each once`);
      const rang = log.events.filter((e) => e.match === m && e.kind === 'rang');
      // 21 bells: gather to round 1, 19 rounds on, the last to over -- each
      // told to exactly one bellhouse, the one whose call wrote it. The
      // loser of the last bell, run once more as its wait ends, finds the
      // match over and writes nothing: a ring told by the match moving on
      // would be a 22nd.
      assert.equal(rang.length, last + 1, `${m}: ${rang.map((e) => `${e.holder}:${e.phase}${e.round}`).join(' ')}`);
      assert.deepEqual(rang[0].phase, 'play');
      assert.deepEqual(rang.at(-1)!.phase, 'over');
      for (const e of rang) assert.ok(e.at >= e.passed!, `${m}: round ${e.round} answered ${e.passed! - e.at} ms before its bell`);
      for (const x of ['a', 'b']) {
        const mine = rang.filter((e) => e.holder === x).map((e) => (e.phase === 'over' ? last + 1 : e.round!));
        assert.deepEqual(mine, [...mine].sort((p, q) => p - q), `${m}: ${x}'s rounds only rise`);
        assert.ok(mine.length > 0, `${m}: ${x} rang none`);
        assert.equal(log.events.find((e) => e.match === m && e.holder === x && e.kind === 'done')!.phase, 'over');
      }
    }
    // The loser of each last bell was answered at its wait's end having rung nothing, and read the match instead.
    assert.ok(log.events.filter((e) => e.kind === 'waited').length >= names.length);
    assert.equal(log.events.filter((e) => e.kind === 'error').length, 0);
  });

  test('a bellhouse killed at round 8 leaves rounds 9..20 to the other', async () => {
    const last = 20;
    const m = await h.match({ len: 150, last, gatherMs: 300, listed: true });
    const script = fileURLToPath(new URL('../scripts/bell.ts', import.meta.url));
    const log = new Log();
    const procs = ['a', 'b'].map((name) => {
      const p = spawn(process.execPath, ['--import', 'tsx', script], {
        cwd: fileURLToPath(new URL('..', import.meta.url)),
        env: {
          ...process.env,
          WICKFEN_ROUTER: h.router,
          WICKFEN_ROUTER_TOKEN: ROUTER,
          WICKFEN_KEYS: join(h.cluster.opts.dir, 'keys'),
          WICKFEN_BELL_NAME: name,
          WICKFEN_BELL_WAIT: '2000',
        },
        stdio: ['ignore', 'pipe', 'inherit'],
      });
      let buf = '';
      p.stdout!.on('data', (d: Buffer) => {
        buf += d.toString();
        for (let i; (i = buf.indexOf('\n')) >= 0; buf = buf.slice(i + 1)) log.push(JSON.parse(buf.slice(0, i)) as BellEvent);
      });
      // 'close', not 'exit': by then every line the process wrote has been read.
      return { name, p, exited: new Promise((r) => p.on('close', r)) };
    });
    try {
      await log.until((es) => es.some((e) => e.match === m.name && e.kind === 'rang' && e.round === 8));
      const victim = procs[0];
      victim.p.kill('SIGKILL');
      await victim.exited;
      const killedAt = log.events.length;
      await log.until((es) => es.some((e) => e.match === m.name && e.holder === 'b' && e.kind === 'done'));
      assert.deepEqual(await rungRounds(m.name), Array.from({ length: last }, (_, i) => i + 1));
      const after = log.events.slice(killedAt).filter((e) => e.kind === 'rang');
      assert.ok(after.every((e) => e.holder === 'b'));
      assert.equal(after.at(-1)!.phase, 'over');
    } finally {
      for (const { p, exited } of procs) {
        p.kill('SIGTERM');
        await exited;
      }
    }
  });
});
