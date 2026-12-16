// The tests' waits end with their test. node:test lets a test out of time
// go while its body still waits, and the load, failover and seasons tests
// stop what they started -- bots, a gate, bellhouse processes -- in their
// `finally` alone: a wait deaf to the test's signal kept those running,
// the file's process with them, and no file after it ran.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { describe, test } from 'node:test';

describe('waits', { timeout: 60_000 }, () => {
  test('a test out of time ends its wait, runs its finally, and its file exits', async (t) => {
    const file = fileURLToPath(new URL('./fixtures/let-go.ts', import.meta.url));
    // A group of its own: the runner and the file's process are ended
    // together if it never exits. Out of this runner's context, which
    // would take its report in the runner's own encoding.
    const env = { ...process.env };
    delete env.NODE_TEST_CONTEXT;
    const p = spawn(process.execPath, ['--import', 'tsx', '--test', '--test-reporter=tap', file], {
      cwd: fileURLToPath(new URL('..', import.meta.url)),
      env,
      stdio: ['ignore', 'pipe', 'inherit'],
      detached: true,
    });
    let out = '';
    p.stdout!.on('data', (d: Buffer) => (out += d.toString()));
    const code = await new Promise<number | null>((resolve, reject) => {
      const never = () => {
        process.kill(-p.pid!, 'SIGKILL');
        reject(new Error(`the file never exited:\n${out}`));
      };
      t.signal.addEventListener('abort', never, { once: true });
      p.on('close', (c) => {
        t.signal.removeEventListener('abort', never);
        resolve(c);
      });
    });
    assert.match(out, /let go what it held/);
    assert.match(out, /# cancelled 1|# fail 1/);
    assert.equal(code, 1);
  });
});
