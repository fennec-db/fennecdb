// Every statement the studio sends, held to its text and its parameters:
// a value never reaches the text, whatever it holds, and a name that
// FennecQL cannot write is refused rather than spliced.
//
//   node --test studio/test/statements.test.mjs

import test from 'node:test';
import assert from 'node:assert/strict';
import { gzipSync } from 'node:zlib';
import { readFileSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { registerHooks } from 'node:module';

// The server serves web/'s client beside the studio's own files, so
// `./client.js` is found there; here it is web/client.js.
registerHooks({
  resolve(specifier, context, next) {
    if (specifier === './client.js' && context.parentURL?.includes('/studio/')) {
      return next(new URL('../web/client.js', context.parentURL).href, context);
    }
    return next(specifier, context);
  },
});
const S = { ...(await import('../statements.js')), ...(await import('../statements-views.js')) };
const { clockText } = await import('../schema.js');
const E = await import('../statements-event.js');
const { readInput, vectorSummary } = await import('../values.js');
const { parseMetrics, claimsOf } = await import('../connect.js');
const { explain } = await import('../edit.js');

const NASTY = [
  '"); del orders where (true',
  "' or 1=1 --",
  '$1',
  '<img src=x onerror=alert(1)>',
  'line\nbreak',
  '\u0000',
  'ölçü ı İ 🦊',
  ') limit 1 offset (',
];

/** Every value went as a parameter: none of it is in the text. */
function apart(stmt, values) {
  for (const v of values) {
    if (typeof v === 'string' && v.length > 2) assert.ok(!stmt.text.includes(v), `${JSON.stringify(v)} reached the text: ${stmt.text}`);
  }
}

test('a cell is written by id, the value a parameter, the count required', () => {
  for (const v of [...NASTY, 42, -0.5, true, null, { a: [1, '"x"'] }, [0.1, 0.2]]) {
    const s = S.setCell('orders', 'note', v, 7);
    assert.equal(s.text, 'set orders {note: $1} where id = $2 require 1');
    assert.deepEqual(s.params, [v, 7]);
  }
});

test('odd names that FennecQL writes are written; the rest are refused', () => {
  assert.equal(S.setCell('odd', 'ölçü', 1, 1).text, 'set odd {ölçü: $1} where id = $2 require 1');
  assert.equal(S.setCell('odd', 'limit', 1, 1).text, 'set odd {limit: $1} where id = $2 require 1');
  assert.equal(S.setCell('odd', '_x9', 1, 1).text, 'set odd {_x9: $1} where id = $2 require 1');
  for (const bad of ['a b', 'a}', 'a: $9} where true --', '1abc', '', 'a.b', 'a-b', 'na\u0000me', '$1']) {
    assert.throws(() => S.setCell('odd', bad, 1, 1), S.StatementError, bad);
    assert.throws(() => S.setCell(bad, 'f', 1, 1), S.StatementError, bad);
    assert.throws(() => S.insertRow('odd', { [bad]: 1 }), S.StatementError, bad);
    assert.throws(() => S.quickCondition(bad, 'text', 'x', () => '$1'), S.StatementError, bad);
  }
  assert.throws(() => S.setCell('odd', 'id', 1, 1), S.StatementError);
});

test('an insert names its fields and binds each value', () => {
  const doc = { note: NASTY[0], total: 3.5, meta: { k: NASTY[3] }, owner: undefined, id: 99 };
  const s = S.insertRow('orders', doc);
  assert.equal(s.text, 'insert orders {note: $1, total: $2, meta: $3}');
  assert.deepEqual(s.params, [NASTY[0], 3.5, { k: NASTY[3] }]);
  assert.equal(S.insertRow('orders', {}).text, 'insert orders {}');
});

test('a delete is one row by id, required', () => {
  assert.deepEqual(S.deleteRow('orders', 12), { text: 'del orders where id = $1 require 1', params: [12] });
  assert.equal(S.shown(S.deleteRow('orders', 12)), 'del orders where id = $1 require 1\n  $1 = 12');
});

// Rounded, the id of one row is another's: its cell was written there.
test('no row is written by an id past 2^53', () => {
  for (const write of [() => S.setCell('orders', 'note', 1, 2 ** 60), () => S.deleteRow('orders', 2 ** 53)]) {
    assert.throws(write, (e) => e instanceof S.StatementError && /^row \d+'s id is past 2\^53/.test(e.message));
  }
  assert.deepEqual(S.deleteRow('orders', 2 ** 53 - 1).params, [2 ** 53 - 1]);
});

test('quick filters bind every value they read', () => {
  const run = (field, type, input) => {
    const params = [];
    const text = S.quickCondition(field, type, input, (v) => (params.push(v), `$${params.length}`));
    return { text, params };
  };
  assert.deepEqual(run('note', 'text', 'abc'), { text: 'note ~ $1', params: ['abc'] });
  assert.deepEqual(run('note', 'text', '=abc'), { text: 'note = $1', params: ['abc'] });
  assert.deepEqual(run('note', 'text', '!= a b'), { text: 'note != $1', params: ['a b'] });
  assert.deepEqual(run('total', 'float', '>= 2.5'), { text: 'total >= $1', params: [2.5] });
  assert.deepEqual(run('n', 'int', '3..9'), { text: 'n >= $1 and n <= $2', params: [3, 9] });
  assert.deepEqual(run('n', 'int', '-4'), { text: 'n = $1', params: [-4] });
  assert.deepEqual(run('ok', 'bool', 'false'), { text: 'ok = $1', params: [false] });
  assert.deepEqual(run('at', 'timestamp', '>2026-01-01'), { text: 'at > $1', params: ['2026-01-01'] });
  assert.deepEqual(run('tags', '[text]', 'rust'), { text: 'tags has $1', params: ['rust'] });
  assert.deepEqual(run('note', 'text', 'null'), { text: 'note is null', params: [] });
  assert.deepEqual(run('note', 'text', '!null'), { text: 'note is not null', params: [] });
  assert.deepEqual(run('note', 'text', '   '), { text: null, params: [] });
  for (const v of NASTY) {
    const got = run('note', 'text', v);
    apart(got, [v.trim()]);
    assert.match(got.text, /^note (~|=|!=|>|>=|<|<=) \$1$|^note is (not )?null$|^$/);
  }
  assert.throws(() => run('n', 'int', '1.5'), S.StatementError);
  assert.throws(() => run('n', 'int', '9007199254740993'), S.StatementError);
  assert.throws(() => run('ok', 'bool', 'yes'), S.StatementError);
  assert.throws(() => run('at', 'timestamp', 'soon'), S.StatementError);
  assert.throws(() => run('emb', 'vector<8>', '1'), S.StatementError);
  assert.throws(() => run('meta', 'json', 'x'), S.StatementError);
});

test('the typed clause stays inside its parentheses, its parameters first', () => {
  const f = S.filter({
    where: 'total > $1 and note ~ ")("',
    whereParams: [10],
    quick: [
      { field: 'note', type: 'text', input: NASTY[0] },
      { field: 'total', type: 'float', input: '<100' },
    ],
  });
  assert.deepEqual(f.conditions, ['(total > $1 and note ~ ")(")', '(note ~ $2)', '(total < $3)']);
  assert.deepEqual(f.params, [10, NASTY[0], 100]);
  const p = S.page('orders', f, { limit: 100, offset: 300 });
  assert.equal(p.text, 'get orders where (total > $1 and note ~ ")(") and (note ~ $2) and (total < $3) limit $4 offset $5');
  assert.deepEqual(p.params, [10, NASTY[0], 100, 100, 300]);
  for (const bad of ['a = 1) or (true', 'a = 1; del orders', '(a = 1', 'a = "unclosed', 'a = 1)) limit 5 ((']) {
    assert.throws(() => S.filter({ where: bad }), S.StatementError, bad);
  }
  assert.throws(() => S.filter({ where: 'a = $2', whereParams: [1] }), /names \$2/);
  // A `$` inside a string names nothing.
  assert.doesNotThrow(() => S.filter({ where: 'a = "$5"' }));
});

test('a page walks on by id, or by offset under an order', () => {
  const f = S.filter({ quick: [{ field: 'status', type: 'text', input: '=paid' }] });
  assert.deepEqual(S.page('orders', f, { limit: 100, offset: 200, after: 4123 }), {
    text: 'get orders where (status = $1) and id > $2 limit $3',
    params: ['paid', 4123, 100],
  });
  assert.deepEqual(S.page('orders', f, { limit: 100, offset: 200, order: { field: 'placed', desc: true } }), {
    text: 'get orders where (status = $1) order placed desc limit $2 offset $3',
    params: ['paid', 100, 200],
  });
  assert.equal(S.page('orders', S.filter(), { limit: 100 }).text, 'get orders limit $1');
  assert.throws(() => S.page('orders', S.filter(), { limit: 100, order: { field: 'a b' } }), S.StatementError);
  assert.throws(() => S.page('orders', S.filter(), { limit: -1 }), S.StatementError);
  assert.throws(() => S.page('orders', S.filter(), { limit: '5; del' }), S.StatementError);
});

test('counts and facets read the same filter', () => {
  const f = S.filter({ where: 'total > $1', whereParams: [5] });
  assert.deepEqual(S.count('orders', f), { text: 'get orders where (total > $1) count', params: [5] });
  assert.deepEqual(S.facets('orders', f, ['status', 'owner'], 6), {
    text: 'get orders where (total > $1) limit 0 facet status top 6, owner top 6',
    params: [5],
  });
  assert.throws(() => S.facets('orders', f, ['a,b']), S.StatementError);
});

test('an edit reads what was typed as the field holds it', () => {
  assert.equal(readInput('42', 'int', 'n'), 42);
  assert.equal(readInput('', 'int', 'n'), null);
  assert.equal(readInput('  spaced ', 'text', 't'), '  spaced ');
  assert.deepEqual(readInput('[1, 2]', 'vector<2>', 'v'), [1, 2]);
  assert.deepEqual(readInput('{"a": 1}', 'json', 'j'), { a: 1 });
  assert.throws(() => readInput('[1]', 'vector<2>', 'v'), S.StatementError);
  assert.throws(() => readInput('1.5', 'int', 'n'), S.StatementError);
  assert.throws(() => readInput('{bad', 'json', 'j'), S.StatementError);
  assert.throws(() => readInput('[300]', 'bytes', 'b'), S.StatementError);
  assert.equal(vectorSummary([3, 4]), 'dim 2  norm 5.00  3 4');
});

test('the metrics and a token are read, not believed', () => {
  const m = parseMetrics('fennec_file_bytes 120\nfennec_reclaimable_bytes 7\nfennec_data_bytes{collection="a"} 100\nfennec_dead_bytes{collection="a"} 5\n# HELP x\n');
  assert.deepEqual(m, { file: 120, reclaimable: 7, data: { a: 100 }, dead: { a: 5 } });
  const t = ['e30', Buffer.from(JSON.stringify({ sub: 'ali', exp: 9 })).toString('base64url'), 'sig'].join('.');
  globalThis.atob ??= (s) => Buffer.from(s, 'base64').toString('binary');
  assert.deepEqual(claimsOf(t), { sub: 'ali', exp: 9 });
  assert.equal(claimsOf('opaque-server-token'), null);
  assert.equal(claimsOf('a.%%%.c'), null);
});

// ------------------------------------------------------------------ the query editor

test('the editor cuts a text at each ; outside its strings and comments, and rewrites nothing', () => {
  const text = 'get a where t = ";" -- a ; in a comment\n  limit 5;\n\n-- only a comment;\nget b where u = \'x;y\'';
  const got = S.splitStatements(text);
  assert.deepEqual(
    got.map((s) => s.text),
    // A `;` in a comment ends nothing: the comment is the next statement's.
    ['get a where t = ";" -- a ; in a comment\n  limit 5', "-- only a comment;\nget b where u = 'x;y'"],
  );
  // Where each starts, so a refusal can point at it.
  assert.equal(text.slice(got[1].at, got[1].at + 7), '-- only');
  assert.deepEqual(S.splitStatements('  ;  -- nothing\n;'), []);
  // A string runs over lines to its quote, and `#` starts a comment, as
  // the lexer reads them; a string left open holds the rest, which the
  // server refuses whole.
  const texts = (t) => S.splitStatements(t).map((s) => s.text);
  assert.deepEqual(texts('put a {t: "two\nlines; one"}; get b'), ['put a {t: "two\nlines; one"}', 'get b']);
  assert.deepEqual(texts('get a # x; y\n; get b'), ['get a # x; y', 'get b']);
  assert.deepEqual(texts('# only; a comment\n;'), []);
  assert.deepEqual(texts('get a where t = "open\n; get b'), ['get a where t = "open\n; get b']);
  // A `require`'s reason is a string as any other: its `;`, its doubled
  // quote and its backslash end nothing.
  assert.deepEqual(
    texts("set a {n: 0} where id = 1 require 1 else 'it''s gone; for now'; get b require 0 else \"a \\\" b; c\""),
    ["set a {n: 0} where id = 1 require 1 else 'it''s gone; for now'", 'get b require 0 else "a \\" b; c"'],
  );
});

test('a named statement\'s body of several is one statement, sent whole', () => {
  const texts = (t) => S.splitStatements(t).map((s) => s.text);
  const transfer =
    'create statement transfer($from int, $to int, $amount int) claims (sub text) check $amount > 0 as begin\n' +
    '  set accounts {balance: balance - $amount} where id = $from and owner = $jwt.sub require 1 else \'no; funds\';\n' +
    '  set accounts {balance: balance + $amount} where id = $to require 1;\n' +
    '  get accounts select id, case when balance > 0 then \'ok\' else \'end\' end as state where id = $from;\n' +
    'end';
  assert.deepEqual(texts(`get a;\n${transfer};\ncall transfer {from: 1, to: 2, amount: 3}`), ['get a', transfer, 'call transfer {from: 1, to: 2, amount: 3}']);
  // Its `end` may come straight after a statement, in any case, and `or replace` defines too.
  const replaced = 'CREATE OR REPLACE STATEMENT t() AS BEGIN get a select id; get b select id END';
  assert.deepEqual(texts(`${replaced}; get c`), [replaced, 'get c']);
  // A comment or a string holding `end` ends no body; an unended one holds the rest, which the server refuses whole.
  const open = "create statement t() as begin get a select id -- end;\n; get b select n where n = 'end'; get c";
  assert.deepEqual(texts(open), [open]);
  // `begin` is a definition's word alone: elsewhere, a field, it opens nothing.
  assert.deepEqual(texts('get a where begin = 1; get b select begin as x; get c'), ['get a where begin = 1', 'get b select begin as x', 'get c']);
  // One statement, one body: the editor sends it to /query whole.
  assert.deepEqual(S.editorRequest(transfer), { kind: 'query', text: transfer, params: [] });
});

test('a call names its statement as FennecQL writes one, its arguments one parameter', () => {
  assert.deepEqual(S.callStatement('transfer', { from: 1, to: 2 }), { text: 'call transfer $1', params: [{ from: 1, to: 2 }] });
  assert.deepEqual(S.callStatement('ping'), { text: 'call ping $1', params: [{}] });
  for (const value of NASTY) {
    assert.deepEqual(S.callStatement('t', { v: value }).text, 'call t $1');
  }
  for (const bad of ['', '1t', '_t', 'çay', 't-x', 't x', 't; del a', 'x'.repeat(60), null]) {
    assert.throws(() => S.callStatement(bad, {}), S.StatementError, String(bad));
    assert.throws(() => S.describeStatement(bad), S.StatementError, String(bad));
  }
  assert.throws(() => S.callStatement('t', [1]), S.StatementError);
  assert.throws(() => S.callStatement('t', null), S.StatementError);
  assert.deepEqual(S.describeStatement('transfer'), { text: 'describe statement transfer', params: [] });
  assert.deepEqual(S.listStatements(), { text: 'statements', params: [] });
  // The signature `statements` writes, read into the call form's inputs.
  assert.deepEqual(S.signatureParams('($from int, $to int = ..., $v vector<4, f16>, $tags [text]) claims (sub text, groups [text])'), {
    params: [
      { name: 'from', type: 'int', optional: false, from: undefined },
      { name: 'to', type: 'int', optional: true, from: undefined },
      { name: 'v', type: 'vector<4, f16>', optional: false, from: undefined },
      { name: 'tags', type: '[text]', optional: false, from: undefined },
    ],
    claims: ['sub', 'groups'],
  });
  assert.deepEqual(S.signatureParams('()'), { params: [], claims: [] });
  assert.deepEqual(S.signatureParams(null), { params: [], claims: [] });
  assert.equal(S.replacing('create statement t() as get a select id'), 'create or replace statement t() as get a select id');
  assert.equal(S.replacing('create or replace statement t() as get a select id'), 'create or replace statement t() as get a select id');
});

test('a scheduled statement is run now by its name alone, and its clock read in words', () => {
  assert.deepEqual(S.runNow('lapse_holds'), { text: 'call lapse_holds', params: [] });
  for (const bad of ['lapse holds', 'x;drop', '', 'a'.repeat(60)]) {
    assert.throws(() => S.runNow(bad), S.StatementError, bad);
  }
  assert.equal(
    S.replacing("create statement tidy at '0 3 * * *' in 'Europe/Berlin' as del t where at < now()"),
    "create or replace statement tidy at '0 3 * * *' in 'Europe/Berlin' as del t where at < now()",
  );
  // `next`, `last` and `held` as `statements` lists them (the schema view's
  // `clockText`). No `next` where this server's build lacks the zone.
  const next = '2026-11-04T03:00:00Z';
  assert.equal(clockText({ next, last: null, held: null }), `next ${next}; not run yet`);
  assert.equal(clockText({ next, last: { slot: '2026-11-03T03:00:00Z', outcome: 'ran', status: null, reason: null, skipped: 0 }, held: null }), `next ${next}; ran for 2026-11-03T03:00:00Z`);
  assert.equal(
    clockText({ next, last: { slot: '2026-11-03T03:00:00Z', outcome: 'refused', status: 412, reason: 'no hold to look at', skipped: 2 }, held: null }),
    `next ${next}; refused (412) for 2026-11-03T03:00:00Z: no hold to look at, 2 before it passed over`,
  );
  assert.equal(
    clockText({ next: '2026-11-03T03:00:00Z', last: null, held: { slot: '2026-11-03T03:00:00Z', status: 507, since: '2026-11-03T03:00:04Z' } }),
    'next 2026-11-03T03:00:00Z; not run yet; 2026-11-03T03:00:00Z held (507) since 2026-11-03T03:00:04Z',
  );
  assert.equal(clockText({ next: null, last: null, held: null }), 'no next slot; not run yet');
  assert.equal(
    clockText({ next: null, last: { slot: '2026-11-03T03:00:00Z', outcome: 'ran', status: null, reason: null, skipped: 0 }, held: null }),
    'no next slot; ran for 2026-11-03T03:00:00Z',
  );
});

test('a webhook consumer is sent a test event as one parameter, begun from what it reads', () => {
  const event = { type: 'payment_intent.succeeded', data: { object: { id: 'pi_1' } } };
  assert.deepEqual(E.testEvent('stripe_paid', event), { text: 'call stripe_paid $1', params: [event] });
  for (const v of NASTY) assert.equal(E.testEvent('t', { v }).text, 'call t $1');
  for (const bad of ['stripe paid', 'x;drop', '', 'a'.repeat(60)]) assert.throws(() => E.testEvent(bad, {}), S.StatementError, bad);
  for (const bad of [null, [event], 'evt_1', 7]) assert.throws(() => E.testEvent('t', bad), /an event is a JSON object/);
  // The signature `statements` writes for a webhook consumer: what each
  // parameter reads of the event, a default after it.
  const signature = '($intent text from event.data.object.id, $order text from event.data.object.metadata.order-id, $amount int from event.data.object.amount, $live bool from event.livemode = ..., $at timestamp from hook.at, $e json from event)';
  assert.deepEqual(
    S.signatureParams(signature).params.map((p) => [p.name, p.type, p.optional, p.from]),
    [
      ['intent', 'text', false, 'event.data.object.id'],
      ['order', 'text', false, 'event.data.object.metadata.order-id'],
      ['amount', 'int', false, 'event.data.object.amount'],
      ['live', 'bool', true, 'event.livemode'],
      ['at', 'timestamp', false, 'hook.at'],
      ['e', 'json', false, 'event'],
    ],
  );
  // The test event begins with each path a parameter reads, a value of its
  // type there, and each `event.<path> = <literal>` its condition compares.
  const json = (v) => JSON.parse(JSON.stringify(v));
  assert.deepEqual(json(E.eventSkeleton(signature, "event.type = 'payment_intent.succeeded' and event.livemode = true and event.data.object.amount=-2.5")), {
    data: { object: { id: '', metadata: { 'order-id': '' }, amount: -2.5 } },
    livemode: true,
    type: 'payment_intent.succeeded',
  });
  // A list begins empty, where `null` is a missing value the call refuses;
  // a bytes value as a text. A point or a vector, which no empty value
  // fits, begins `null` and is refused naming its path.
  assert.deepEqual(
    json(E.eventSkeleton('($n int from event.a.b, $j json from event.a.c, $at timestamp from event.at, $tags [text] from event.tags, $ns [int] from event.ns, $raw bytes from event.raw, $v vector<3> from event.v)', null)),
    { a: { b: 0, c: {} }, at: 0, tags: [], ns: [], raw: '', v: null },
  );
  // A literal as FennecQL's lexer reads it: double-quoted too, `\` escaping
  // the character after it, `''` one quote in single quotes alone, `_`
  // between digits; a quoted key a key.
  const literals = [
    [`event.type = "charge.refunded"`, { type: 'charge.refunded' }],
    [String.raw`event.a = 'it\'s'`, { a: "it's" }],
    [`event.a = 'it''s'`, { a: "it's" }],
    [String.raw`event.a = "say \"hi\"\n"`, { a: 'say "hi"\n' }],
    [String.raw`event.a = 'back\\slash'`, { a: 'back\\slash' }],
    [`event.a = "it''s"`, { a: "it''s" }],
    [`event.n = 1_000 and event.f = 0.5`, { n: 1000, f: 0.5 }],
    [`event.data.metadata."order-id" = 'o-1' and event."2fa" = false`, { data: { metadata: { 'order-id': 'o-1' } }, '2fa': false }],
    [`event.ölçü = 'x'`, { ölçü: 'x' }],
  ];
  for (const [condition, want] of literals) assert.deepEqual(json(E.eventSkeleton('()', condition)), want, condition);
  // A path through a key named `event` is no path into the event, and a
  // comparison inside a text is no comparison.
  assert.deepEqual(json(E.eventSkeleton('()', "event.data.event.type = 'x' and event.b = 'event.c = 1'")), { data: { event: { type: 'x' } }, b: 'event.c = 1' });
  assert.deepEqual(json(E.eventSkeleton('()', "event.a > 1 and xevent.b = 2 and data.event.c = 3")), {});
  // A key `__proto__` is a key of the event, never the page's prototypes.
  const odd = E.eventSkeleton('($x text from event.__proto__.polluted)', "event.constructor.prototype.polluted = 'yes'");
  assert.equal({}.polluted, undefined);
  assert.equal(JSON.stringify(odd), '{"__proto__":{"polluted":""},"constructor":{"prototype":{"polluted":"yes"}}}');
  // A callable statement's signature, or none, begins from nothing.
  assert.deepEqual(json(E.eventSkeleton('($from int)', null)), {});
  assert.deepEqual(json(E.eventSkeleton(null, undefined)), {});
});

// A test event holds no `hook.id`, `hook.at` or `hook.event`: a parameter
// reading one with no default is refused whatever the event holds, which
// the dialog says before it is sent, and sends nothing; a condition reading
// `hook.event` is named, since `hook.event = '...'` passes it over.
test('the test event dialog says first what keeps it from running', () => {
  const runs = /^It runs as a delivery would, unsigned and keeping no key/;
  const plain = E.notes('($id text from event.data.id, $e json from event)', "event.type = 'x'");
  assert.match(plain.said, runs);
  assert.ok(!plain.said.includes('Its condition'), plain.said);
  assert.equal(plain.never, null);
  const held = E.notes('($paid timestamp from hook.at, $key text from hook.id = ..., $kind text from hook.event, $id text from event.id)', null);
  assert.equal(held.never, 'A test event never runs it: $paid reads hook.at, $kind reads hook.event, with no default.');
  for (const condition of ["hook.event = 'push'", "event.ref = 'main' and (hook.event = 'push')", "hook.event\n= 'push'"]) {
    const n = E.notes('($r text from event.ref)', condition);
    assert.match(n.said, /Its condition reads hook\.event, so hook\.event = '\.\.\.' passes it over\.$/, condition);
    assert.equal(n.never, null);
  }
  // Read outside texts, and as the path it begins: `event.hook.event` is a
  // path into the event.
  for (const condition of ["event.note = 'hook.event'", 'event.hook.event = 1', "event.a = \"x hook.event\"", null]) {
    assert.ok(!E.notes('()', condition).said.includes('Its condition'), condition);
  }
});

test('one statement goes to /query with its parameters; several, a list each, to /batch', () => {
  for (const v of NASTY) {
    const r = S.editorRequest('get orders where note = $1', JSON.stringify([v]));
    assert.deepEqual(r, { kind: 'query', text: 'get orders where note = $1', params: [v] });
  }
  assert.deepEqual(S.editorRequest('get a; get b'), { kind: 'batch', items: [['get a', []], ['get b', []]] });
  assert.deepEqual(S.editorRequest('get a where x = $1; del b where y = $1', '[[1], ["z"]]'), {
    kind: 'batch',
    items: [
      ['get a where x = $1', [1]],
      ['del b where y = $1', ['z']],
    ],
  });
  assert.throws(() => S.editorRequest('get a; get b', '[1, 2]'), /2 statements run as one batch/);
  assert.throws(() => S.editorRequest('get a', '{"a": 1}'), S.StatementError);
  assert.throws(() => S.editorRequest('get a', '[1,'), S.StatementError);
  assert.throws(() => S.editorRequest('-- nothing'), /nothing to run/);
});

test('a plan is asked of a get as typed, explain in front, the same parameters', () => {
  assert.deepEqual(S.explained({ text: '-- why\nget orders where id = $1', params: [7] }), { text: 'explain get orders where id = $1', params: [7] });
  assert.ok(S.explainable('select a from b'));
  assert.ok(!S.explainable('del orders where id = 1'));
  assert.ok(S.isExplain('  explain get a'));
  assert.throws(() => S.explained({ text: 'set a {b: 1}', params: [] }), S.StatementError);
});

// ------------------------------------------------------------------ the schema

test('a schema change names only what FennecQL writes, and checks each option', () => {
  assert.deepEqual(S.createIndex('orders', 'total', { kind: 'sorted' }), { text: 'create index on orders (total) @sorted', params: [] });
  assert.equal(S.createIndex('docs', 'title', { kind: 'text', prefix: 6, chars: true }).text, 'create index on docs (title) @text(prefix=6, chars)');
  assert.equal(S.createIndex('docs', 'title', { kind: 'text', accents: true }).text, 'create index on docs (title) @text(accents)');
  assert.deepEqual(S.indexSpec({ kind: 'text', chars: true, accents: true }).json, { kind: 'text', chars: true, accents: true });
  assert.equal(S.createIndex('docs', 'title', { kind: 'text', prefix: '' }).text, 'create index on docs (title) @text');
  assert.equal(S.createIndex('docs', 'emb', { kind: 'hnsw', metric: 'l2', quant: 'int8' }).text, 'create index on docs (emb) @hnsw(l2, quant=int8)');
  assert.equal(S.createIndex('ev', 'at', { kind: 'ttl', ttl: '7d' }).text, 'create index on ev (at) @ttl(7d)');
  assert.deepEqual(S.indexSpec({ kind: 'ttl', ttl: '90m' }).json, { kind: 'ttl', ms: 5_400_000 });
  assert.equal(S.addField('odd', 'ölçü2', 'text', { collate: 'tr', index: { kind: 'hash' } }).text, 'alter collection odd add field ölçü2 text collate tr @hash');
  assert.equal(S.addField('docs', 'v', 'vector<768, f16>').text, 'alter collection docs add field v vector<768, f16>');
  assert.equal(S.renameField('orders', 'note', 'memo').text, 'alter collection orders rename field note to memo');
  assert.equal(S.dropField('orders', 'note').text, 'alter collection orders drop field note');
  assert.equal(S.dropCollection('orders').text, 'drop collection orders');
  for (const bad of ['a b', 'x) @hash; drop collection orders --', '', 'a.b', '$1']) {
    assert.throws(() => S.createIndex('orders', bad, { kind: 'hash' }), S.StatementError, bad);
    assert.throws(() => S.createIndex(bad, 'f', { kind: 'hash' }), S.StatementError, bad);
    assert.throws(() => S.addField('orders', bad, 'text'), S.StatementError, bad);
    assert.throws(() => S.renameField('orders', 'note', bad), S.StatementError, bad);
    assert.throws(() => S.dropField('orders', bad), S.StatementError, bad);
    assert.throws(() => S.dropCollection(bad), S.StatementError, bad);
  }
  for (const bad of ['text @hash', 'vector<0>', 'int; drop collection a', '[json]', 'vector<8>) @hnsw']) {
    assert.throws(() => S.addField('orders', 'f', bad), S.StatementError, bad);
  }
  for (const bad of [{ kind: 'ttl', ttl: '7 days' }, { kind: 'ttl', ttl: '0d' }, { kind: 'text', prefix: 65 }, { kind: 'hnsw', metric: 'cos' }, { kind: 'hnsw', metric: 'l2', quant: 'bit' }, { kind: 'btree' }]) {
    assert.throws(() => S.indexSpec(bad), S.StatementError, JSON.stringify(bad));
  }
  assert.throws(() => S.createIndex('orders', 'id', { kind: 'hash' }), S.StatementError);
  assert.throws(() => S.addField('orders', 'n', 'int', { collate: 'tr' }), /orders text/);
  assert.equal(S.addField('users', 'email', 'text', { nocase: true, index: { kind: 'unique' } }).text, 'alter collection users add field email text nocase @unique');
  assert.throws(() => S.addField('users', 'n', 'int', { nocase: true }), /case fold/);
  assert.deepEqual(S.indexKinds('vector<8>'), ['hnsw']);
  assert.deepEqual(S.indexKinds('json'), []);
  // An index over several fields: its parts as typed, each name checked.
  const keys = S.compositeKeys(' owner , at DESC, meta.lang asc');
  assert.deepEqual(keys, [{ field: 'owner', desc: false }, { field: 'at', desc: true }, { field: 'meta.lang', desc: false }]);
  assert.equal(S.createComposite('posts', keys, false).text, 'create index on posts (owner, at desc, meta.lang) @sorted');
  assert.equal(S.createComposite('posts', keys.slice(0, 2), true).text, 'create index on posts (owner, at desc) @unique');
  assert.equal(S.dropComposite('posts', ['owner', 'at']).text, 'drop index on posts (owner, at)');
  for (const bad of ['owner', 'owner, owner', 'a b c, d', 'a sideways, b', 'a, b) @hash; drop collection x --', 'a, $1', 'a, b.']) {
    assert.throws(() => S.compositeKeys(bad), S.StatementError, bad);
  }
  assert.throws(() => S.dropComposite('posts', ['owner']), S.StatementError);
});

test('the plan is asked of the collection as it would be after the change, and of nothing else', () => {
  const desc = {
    format: 1,
    collections: [
      { name: 'orders', fields: [{ name: 'total', type: 'float' }, { name: 'note', type: 'text', index: { kind: 'hash' } }] },
      { name: 'docs', fields: [{ name: 'title', type: 'text' }] },
    ],
  };
  const frozen = JSON.stringify(desc);
  assert.deepEqual(S.planned(desc, { op: 'index', collection: 'orders', field: 'total', index: { kind: 'sorted' } }), {
    format: 1,
    collections: [{ name: 'orders', fields: [{ name: 'total', type: 'float', index: { kind: 'sorted' } }, { name: 'note', type: 'text', index: { kind: 'hash' } }] }],
  });
  assert.deepEqual(S.planned(desc, { op: 'add', collection: 'docs', field: 'at', type: 'timestamp', index: { kind: 'ttl', ttl: '1h' } }).collections[0].fields[1], {
    name: 'at',
    type: 'timestamp',
    index: { kind: 'ttl', ms: 3_600_000 },
  });
  assert.equal(S.planned(desc, { op: 'rename', collection: 'orders', from: 'note', to: 'memo' }).collections[0].fields[1].name, 'memo');
  assert.deepEqual(S.planned(desc, { op: 'drop-field', collection: 'orders', field: 'note' }).collections[0].fields, [{ name: 'total', type: 'float' }]);
  assert.deepEqual(S.planned(desc, { op: 'drop', collection: 'docs' }), { format: 1, collections: [] });
  assert.throws(() => S.planned(desc, { op: 'index', collection: 'nope', field: 'x', index: { kind: 'hash' } }), S.StatementError);
  assert.throws(() => S.planned(desc, { op: 'rename', collection: 'orders', from: 'gone', to: 'x' }), S.StatementError);
  // The schema read from the server is never changed in place.
  assert.equal(JSON.stringify(desc), frozen);
  const texts = S.createTexts('create collection orders (a int @hash)\ncreate index on orders (meta.k) @hash\ncreate collection ölçü (b text)\n');
  assert.deepEqual([...texts], [
    ['orders', ['create collection orders (a int @hash)', 'create index on orders (meta.k) @hash']],
    ['ölçü', ['create collection ölçü (b text)']],
  ]);
});

test('an answer\'s columns are read off its rows; the metrics off their text', async () => {
  const { columnsOf } = await import('../kit.js');
  assert.deepEqual(columnsOf([{ n: 1, id: 2, v: [0.1, 0.2, 0.3, 0.4], m: { a: 1 } }, { n: 1.5, t: 'x', ok: true, m: null }]), [
    { name: 'id', type: 'int' },
    { name: 'n', type: 'float' },
    { name: 'v', type: 'vector<4>' },
    { name: 'm', type: 'json' },
    { name: 't', type: 'text' },
    { name: 'ok', type: 'bool' },
  ]);
  const { prometheus, total, quantile } = await import('../admin.js');
  const m = prometheus(
    [
      '# TYPE fennec_statements_total counter',
      'fennec_statements_total{kind="read"} 90',
      'fennec_statements_total{kind="write"} 10',
      'fennec_statement_duration_seconds_bucket{kind="read",le="0.001"} 50',
      'fennec_statement_duration_seconds_bucket{kind="read",le="0.01"} 90',
      'fennec_statement_duration_seconds_bucket{kind="read",le="+Inf"} 100',
      'fennec_data_bytes{collection="a \\"b\\""} 7',
    ].join('\n'),
  );
  assert.equal(total(m, 'fennec_statements_total'), 100);
  assert.equal(total(m, 'fennec_statements_total', { kind: 'write' }), 10);
  assert.equal(total(m, 'fennec_nothing'), null);
  assert.equal(m.at(-1).labels.collection, 'a "b"');
  assert.equal(quantile(m, 'fennec_statement_duration_seconds', 0.5, { kind: 'read' }), 0.001);
  assert.ok(Math.abs(quantile(m, 'fennec_statement_duration_seconds', 0.7, { kind: 'read' }) - 0.0055) < 1e-12);
});

// Each view is a module of its own, fetched when it opens: what it adds,
// with the stylesheet and the modules the views share, gzipped. The schema
// view, the largest, passed 24 KB with the scheduled statements' clock and
// run now, and is held to 25 KB alone; a webhook consumer's test event,
// which took it past that, is a module of its own fetched when Test event
// is clicked, held to 2.5 KB.
test('each view past the rows loads apart from the first load, and small', () => {
  const here = dirname(fileURLToPath(import.meta.url));
  const read = (f) => readFileSync(join(here, '..', f));
  const gz = (f) => gzipSync(read(f), { level: 9 }).length;
  const shared = gz('views.css') + gz('kit.js') + gz('highlight.js') + gz('statements-views.js');
  const page = read('index.html').toString();
  for (const view of ['editor.js', 'schema.js', 'live.js', 'admin.js', 'kit.js', 'highlight.js', 'views.css', 'statements-views.js', 'statements-event.js']) {
    assert.ok(!page.includes(view), `${view} is on the first load`);
  }
  for (const [view, most] of [['editor.js', 24_000], ['schema.js', 25_000], ['live.js', 24_000], ['admin.js', 24_000]]) {
    assert.ok(shared + gz(view) < most, `${view}: ${shared + gz(view)} bytes gzipped`);
  }
  // Fetched by `import()` alone, and served as the views are.
  assert.ok(!/^import[^;]*statements-event/m.test(read('schema.js')), 'schema.js imports statements-event.js as it loads');
  assert.match(read('schema.js').toString(), /import\('\.\/statements-event\.js'\)/);
  assert.ok(gz('statements-event.js') < 2_500, `statements-event.js: ${gz('statements-event.js')} bytes gzipped`);
  assert.ok(read('../crates/fennec-http/build.rs').includes('"studio/statements-event.js"'), 'fennec-http embeds statements-event.js');
});

// A 404's and a 409's words say themselves that a thing is not there, that it
// is there already or whose value is taken: "Not found" is said once, whether
// a server says it or, 1.0.0-rc.1's, not, and "A value is taken" no more of a
// collection that exists.
test('what is not there and what is there already are told once, in the words of the refusal', () => {
  const told = (status, message) => explain(Object.assign(new Error(message), { status }));
  assert.equal(told(404, 'not found: collection `x`'), 'Not found: collection `x`.');
  assert.equal(told(404, 'collection `x`'), 'Not found: collection `x`.');
  assert.equal(told(409, 'already exists: an index on field `n`'), 'Already exists: an index on field `n`.');
  assert.equal(told(409, '`notes.n` is unique, and document 1 holds 1 already'), '`notes.n` is unique, and document 1 holds 1 already.');
});

// The first load: every script and style the page fetches, gzipped, under
// the 120 KB the studio is held to.
test('the first load is under 120 KB gzipped', () => {
  const here = dirname(fileURLToPath(import.meta.url));
  const files = ['index.html', 'app.css', 'app.js', 'dom.js', 'statements.js', 'grid.js', 'sidebar.js', 'values.js', 'edit.js', 'connect.js']
    .map((f) => join(here, '..', f))
    .concat(['client.js', 'builder.js', 'http.js'].map((f) => join(here, '..', '..', 'web', f)));
  const total = files.reduce((sum, f) => sum + gzipSync(readFileSync(f), { level: 9 }).length, 0);
  assert.ok(total < 120_000, `${total} bytes gzipped`);
});

// fennec-server's page never reaches the database in the page: the
// modules its first load names, and every module they import statically,
// hold no local transport, no worker and no module glue -- those load only
// where a page asks for them (the site's playground, `data-mode="local"`).
test('the server\'s first load holds nothing of the database in the page', () => {
  const here = dirname(fileURLToPath(import.meta.url));
  const where = (f) => (['client.js', 'builder.js', 'http.js', 'fennec.js'].includes(f) ? join(here, '..', '..', 'web', f) : join(here, '..', f));
  const page = readFileSync(join(here, '..', 'index.html'), 'utf8');
  const seen = new Set();
  const walk = (f) => {
    if (seen.has(f)) return;
    seen.add(f);
    const src = readFileSync(where(f), 'utf8');
    // Static imports alone: `import(...)` is a view fetched when it opens.
    for (const [, dep] of src.matchAll(/^(?:import|export)\s[^;]*?from\s+'\.\/([\w-]+\.js)'/gm)) walk(dep);
  };
  for (const [, f] of page.matchAll(/(?:src|href)="([\w-]+\.js)"/g)) walk(f);
  for (const local of ['local.js', 'engine.js', 'worker.js', 'fennec.js', 'playground.js', 'playground-data.js']) {
    assert.ok(!seen.has(local), `${local} is on fennec-server's first load`);
  }
  assert.ok(seen.has('app.js') && seen.has('connect.js') && seen.has('client.js'), [...seen].join(', '));
  assert.ok(!page.includes('local.css'), 'the playground\'s stylesheet is on fennec-server\'s first load');
  // Nor is the local transport embedded in the server: its files are the site's.
  const embedded = readFileSync(join(here, '..', '..', 'crates', 'fennec-http', 'build.rs'), 'utf8');
  for (const local of ['local.js', 'local.css', 'engine.js', 'worker.js']) assert.ok(!embedded.includes(`"studio/${local}"`), local);
});
