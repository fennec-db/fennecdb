// Run by test/waits.test.ts as a test file of its own: a wait for an event
// that never comes, in a test that holds a timer open, out of time in a
// second. Only its `finally` lets the timer go -- as the load test's alone
// stops its bots, its gate and its bellhouse processes.
import { test } from 'node:test';
import { Heard } from '../games.ts';

test('a wait for an event that never comes', { timeout: 1000 }, async (t) => {
  const held = setInterval(() => {}, 1000);
  try {
    await new Heard().until(() => false, t.signal);
  } finally {
    clearInterval(held);
    console.log('let go what it held');
  }
});
