// The store against a database in the page (a Fennec over web/fennec.wasm)
// and against fennec-server's HTTP endpoint (a FennecHttp): `npm test` here, after
// `npm ci`. What LangChain.js's own integrations are held to -- documents
// in and found again, their ids, scores, deletions, filters, a retriever --
// and BM25 and hybrid search. Needs web/fennec.wasm (make wasm); the HTTP
// half the fennec-server binary (cargo build -p fennec-server), and skips without it.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { access, mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { Document } from '@langchain/core/documents';
import { SyntheticEmbeddings } from '@langchain/core/utils/testing';
import { Fennec, FennecHttp } from '../../web/fennec.js';
import { FennecVectorStore } from './index.js';

const root = new URL('../../', import.meta.url);
const wasm = await readFile(new URL('web/fennec.wasm', root)).catch(() => null);
const binary = new URL('target/debug/fennec-server', root).pathname;
const hasBinary = await access(binary).then(() => true, () => false);
const embeddings = new SyntheticEmbeddings({ vectorSize: 16 });

/**
 * Where a fennec-server started on port 0 listens, off its `listening on:
 * http://<address>` line, read to the space after it so a line that came
 * in two pieces is not read short. A port found free and handed over was
 * free only until someone else took it, and a server of someone else's
 * could answer in its place.
 */
const listening = (child) =>
  new Promise((res, rej) => {
    let log = '';
    child.stderr.on('data', (d) => {
      log += d;
      const at = /listening on: (http:\/\/\S+)\s/.exec(log);
      if (at) res(at[1]);
    });
    child.on('exit', () => rej(new Error(`fennec-server ended before it listened: ${log}`)));
  });

/** fennec-server over a file of its own, on a port the system picks; `stop()` ends it. */
async function server() {
  const dir = await mkdtemp(join(tmpdir(), 'fennecdb-langchain-'));
  const child = spawn(binary, ['--http', '127.0.0.1:0', '--file', join(dir, 'db.fennec')], {
    stdio: ['ignore', 'ignore', 'pipe'],
  });
  const url = await listening(child);
  return {
    client: new FennecHttp(url),
    async stop() {
      // Waited out before the folder goes: the server writes into it as it
      // stops (see integrations/mcp/test.js).
      const exited = new Promise((res) =>
        child.exitCode !== null || child.signalCode !== null ? res() : child.once('exit', res),
      );
      child.kill();
      await exited;
      await rm(dir, { recursive: true, force: true });
    },
  };
}

const docs = [
  new Document({ pageContent: 'fennecdb compacts a file beside the database', metadata: { source: 'handbook', page: 1 } }),
  new Document({ pageContent: 'a replica applies what the primary sends', metadata: { source: 'handbook', page: 2 } }),
  new Document({ pageContent: 'the browser keeps a database in IndexedDB', metadata: { source: 'blog', page: 3 } }),
  new Document({ pageContent: 'HNSW links each vector to its nearest', metadata: { source: 'paper', page: 4 } }),
];

/** Each test, once over a database in the page and once over HTTP. */
function both(name, fn) {
  test(`${name} (in the page)`, { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
    const db = await Fennec.open(wasm);
    try {
      await fn(db);
    } finally {
      db.close();
    }
  });
  test(`${name} (over HTTP)`, { skip: wasm && hasBinary ? false : 'no fennec-server binary (cargo build -p fennec-server)' }, async () => {
    const s = await server();
    try {
      await fn(s.client);
    } finally {
      await s.stop();
    }
  });
}

both('documents go in and are found again, their ids and scores kept', async (client) => {
  const store = new FennecVectorStore(embeddings, { client, collection: 'docs' });
  assert.deepEqual(await store.similaritySearch('anything', 2), [], 'a store nothing was written to is empty');
  const ids = await store.addDocuments(docs, { ids: ['a', 'b', 'c', 'd'] });
  assert.deepEqual(ids, ['a', 'b', 'c', 'd']);
  const [[best, score]] = await store.similaritySearchWithScore(docs[1].pageContent, 1);
  assert.equal(best.id, 'b');
  assert.equal(best.pageContent, docs[1].pageContent);
  assert.deepEqual(best.metadata, { source: 'handbook', page: 2 });
  assert.ok(Math.abs(score - 1) < 1e-5, `the same text scores 1 under cosine: ${score}`);
  assert.equal((await store.similaritySearch('replica', 3)).length, 3);

  // Written again under the same id: replaced, not added.
  await store.addDocuments([new Document({ pageContent: 'a replica follows its primary', metadata: { page: 9 } })], { ids: ['b'] });
  const again = await store.getByIds(['b', 'nope', 'a']);
  assert.deepEqual(again.map((d) => [d.id, d.metadata.page]), [['b', 9], ['a', 1]]);
  assert.equal((await store.similaritySearch('x', 10)).length, 4);

  // Ids made up for documents that came without.
  const made = await store.addDocuments([new Document({ pageContent: 'no id here' })]);
  assert.match(made[0], /^[0-9a-f-]{36}$/);

  await store.delete({ ids: ['a', made[0]] });
  assert.deepEqual((await store.similaritySearch('x', 10)).map((d) => d.id).sort(), ['b', 'c', 'd']);
  await store.delete({ deleteAll: true });
  assert.deepEqual(await store.similaritySearch('x', 10), []);
});

// The words of a refusal are the server's to change (the HTTP reference): held
// to them whole, a store nothing was written to threw at a hint after the name.
test('a store nothing was written to is empty however its missing collection is said, and any other refusal is thrown', async () => {
  const search = (message, status) => {
    const run = async () => {
      throw Object.assign(new Error(message), status === undefined ? {} : { status });
    };
    return new FennecVectorStore(embeddings, { client: { run }, collection: 'docs' }).similaritySearch('x', 2);
  };
  for (const said of [
    ['collection `docs`', 404],
    ['collection `docs`; did you mean `doc`?', 404],
    ['there is no collection `docs`', 404],
    ['not found: collection `docs`'],
    ['not found: collection `docs`; did you mean `doc`?'],
    ['collection `docs`'],
  ]) assert.deepEqual(await search(...said), [], said[0]);
  for (const said of [
    ['collection `rules`', 404],
    ['field `lc_id` in collection `docs`', 404],
    ['tenant `docs`', 404],
    ['collection `docs`', 403],
    ['not found: field `lc_id` in collection `docs`'],
    ['corrupt: collection `docs`'],
  ]) await assert.rejects(search(...said), { message: said[0] });
});

both('a filter over the metadata fields is answered by their index', async (client) => {
  const store = await FennecVectorStore.fromDocuments(docs, embeddings, {
    client,
    collection: 'filtered',
    metadataFields: { source: 'text', page: 'int' },
  });
  const sources = async (filter) =>
    (await store.similaritySearch('database', 10, filter)).map((d) => d.metadata.source).sort();
  assert.deepEqual(await sources({ source: 'handbook' }), ['handbook', 'handbook']);
  assert.deepEqual(await sources({ source: { $in: ['blog', 'paper'] } }), ['blog', 'paper']);
  assert.deepEqual(await sources({ source: ['blog'], page: { $eq: 3 } }), ['blog']);
  await assert.rejects(store.similaritySearch('x', 1, { author: 'me' }), /not in metadataFields/);
  await assert.rejects(store.similaritySearch('x', 1, { page: { $gt: 1 } }), /only \$eq and \$in/);
});

// Read as no filter at all, each answered every source's documents.
both('a filter that is no object of fields is refused, and a list is a list', async (client) => {
  const store = await FennecVectorStore.fromDocuments(docs, embeddings, { client, collection: 'kept', metadataFields: { source: 'text' }, fullText: true });
  const words = (what) => ({ message: `filter is an object of metadataFields, { tenant: 'a' }, not a ${what}` });
  for (const [filter, what] of [
    [(d) => d.metadata.source === 'blog', 'function'],
    [[], 'list'],
    [[{ source: 'blog' }], 'list'],
    [new Map([['source', 'blog']]), 'Map'],
    [Promise.resolve({ source: 'blog' }), 'Promise'],
    [false, 'boolean'],
    ['source', 'string'],
  ]) {
    await assert.rejects(store.similaritySearch('database', 10, filter), words(what));
    await assert.rejects(store.asRetriever({ k: 10, filter }).invoke('database'), words(what));
    await assert.rejects(store.search('database', 10, { mode: 'text', filter }), words(what));
  }
  for (const mode of ['similarity', 'text', 'hybrid']) {
    await assert.rejects(store.search('database', 10, { mode, filters: { source: 'blog' } }), { message: 'search takes `mode` and `filter`, not `filters`' });
  }
  // The filter, or the mode, where the options go.
  for (const [options, what] of [[(d) => d.metadata.source === 'blog', 'a function'], [new Map([['filter', { source: 'blog' }]]), 'a Map'], [Promise.resolve({}), 'a Promise'], ['hybrid', 'a string'], [true, 'a boolean'], [[], 'a list']]) {
    await assert.rejects(store.search('database', 10, options), { message: `search takes \`mode\` and \`filter\`, not ${what}` });
  }
  await assert.rejects(store.similaritySearch('database', 10, { [Symbol('source')]: 'blog' }), { message: 'Symbol(source) is not in metadataFields: only those can be filtered on' });
  await assert.rejects(store.similaritySearch('database', 10, { source: { $in: 'wiki' } }), { message: 'source: $in takes a list of values, not "wiki"' });
  await assert.rejects(store.similaritySearch('database', 10, { source: { $in: 5 } }), { message: 'source: $in takes a list of values, not 5' });
  // None given, and a set of values.
  for (const filter of [undefined, null, {}]) assert.equal((await store.similaritySearch('database', 10, filter)).length, 4);
  for (const options of [undefined, null, {}, { mode: undefined }]) assert.equal((await store.search('database', 10, options)).length, 4);
  assert.equal((await store.similaritySearch('database', 10, { source: { $in: new Set(['blog', 'paper']) } })).length, 2);
});

// A filter to delete by deleted nothing and said nothing, and `'false'`, or
// an id beside `deleteAll`, every document.
both('delete takes ids or deleteAll, and nothing else', async (client) => {
  const store = await FennecVectorStore.fromDocuments(docs, embeddings, { client, collection: 'deleted' });
  await store.addDocuments([new Document({ pageContent: 'the fifth' })], { ids: ['e'] });
  const words = 'delete takes { ids } or { deleteAll: true }, not';
  for (const [args, message] of [
    [{ filter: { source: 'blog' } }, `${words} \`filter\``],
    [{ id: 'e' }, `${words} \`id\``],
    [['e'], `${words} a list`],
    [new Set(['e']), `${words} a Set`],
    ['e', `${words} a string`],
    [5, `${words} a number`],
    [() => ['e'], `${words} a function`],
    [Promise.resolve({ ids: ['e'] }), `${words} a Promise`],
    [{ ids: ['e'], deleteAll: true }, 'delete takes ids or deleteAll, not both'],
    [{ ids: 'e' }, 'delete takes ids as a list'],
    [{ deleteAll: 'false' }, 'deleteAll is true or false: "false"'],
    [{ deleteAll: 1 }, 'deleteAll is true or false: 1'],
  ]) await assert.rejects(store.delete(args), { message });
  for (const none of [undefined, null, {}, { ids: [] }, { deleteAll: false }]) await store.delete(none);
  const count = async () => (await store.similaritySearch('x', 10)).length;
  assert.equal(await count(), 5);
  await store.delete({ ids: ['e'], deleteAll: false });
  assert.equal(await count(), 4);
});

// Cut to the shorter list, documents were lost and their ids answered.
both('documents, vectors, ids and metadatas of other lengths are refused, nothing written', async (client) => {
  const store = await FennecVectorStore.fromDocuments(docs.slice(0, 1), embeddings, { client, collection: 'lengths' });
  const vectors = await embeddings.embedDocuments(['a', 'b', 'c']);
  await assert.rejects(store.addVectors(vectors, docs.slice(0, 2)), { message: '2 documents and 3 vectors: one each, or none' });
  await assert.rejects(store.addDocuments(docs.slice(0, 1), { ids: ['p', 'q'] }), { message: '1 documents and 2 ids: one each, or none' });
  await assert.rejects(store.addDocuments(docs, { ids: ['p'] }), { message: '4 documents and 1 ids: one each, or none' });
  const from = (metadatas) => FennecVectorStore.fromTexts(['one', 'two', 'three'], metadatas, embeddings, { client, collection: 'texts_of' });
  await assert.rejects(from([{}]), { message: '3 texts and 1 metadatas: one each, or none' });
  assert.equal((await store.similaritySearch('x', 10)).length, 1);
  // None, one for all, and an id given twice, which stays the caller's.
  for (const metadatas of [undefined, [], { a: 1 }, [{}, {}, {}]]) await from(metadatas);
  assert.equal((await (await from([])).similaritySearch('x', 100)).length, 15);
  assert.deepEqual(await store.addDocuments(docs.slice(0, 2), { ids: ['x', 'x'] }), ['x', 'x']);
});

// Sent as two runs, the delete had landed when the put was refused.
both('a replace that is refused leaves the document it was to replace', async (client) => {
  const at = (page, text) => new Document({ pageContent: text, metadata: { page } });
  const store = await FennecVectorStore.fromDocuments([], embeddings, { client, collection: 'replaced', metadataFields: { page: 'int' } });
  await store.addDocuments([at(1, 'as it was'), at(2, 'beside it')], { ids: ['a', 'b'] });
  await assert.rejects(store.addDocuments([at(3, 'taken'), at('three', 'refused')], { ids: ['b', 'a'] }), /expected int, found text/);
  const texts = async () => (await store.similaritySearch('x', 10)).map((d) => d.pageContent).sort();
  assert.deepEqual(await texts(), ['as it was', 'beside it']);
  await store.addDocuments([at(3, 'as it is')], { ids: ['a'] });
  assert.deepEqual(await texts(), ['as it is', 'beside it']);
  // A client of `run` alone is one still.
  const bare = new FennecVectorStore(embeddings, { client: { run: (sql, params) => client.run(sql, params) }, collection: 'replaced', metadataFields: { page: 'int' } });
  await bare.addDocuments([at(4, 'by run alone')], { ids: ['b'] });
  assert.deepEqual(await texts(), ['as it is', 'by run alone']);
});

// `k | 0` cut 2.9 to 2 and 2^32 + 1 to 1, and made a NaN no row at all.
both('k is handed on as it is given, and refused where it is no count', async (client) => {
  const store = await FennecVectorStore.fromDocuments(docs, embeddings, { client, collection: 'counted', fullText: true });
  for (const k of [2.9, -1, '2', null]) {
    await assert.rejects(store.similaritySearch('x', k), /`limit` takes a whole number from 0/, String(k));
    await assert.rejects(store.search('replica', k, { mode: 'text' }), /`limit` takes a whole number from 0/, String(k));
  }
  for (const k of [NaN, Infinity]) await assert.rejects(store.similaritySearch('x', k), /a number JSON cannot carry/);
  assert.equal((await store.similaritySearch('x', 3)).length, 3);
});

both('fromTexts, and a retriever over the store', async (client) => {
  const store = await FennecVectorStore.fromTexts(
    docs.map((d) => d.pageContent),
    docs.map((d) => d.metadata),
    embeddings,
    { client, collection: 'texts' },
  );
  const found = await store.asRetriever({ k: 2 }).invoke(docs[3].pageContent);
  assert.equal(found.length, 2);
  assert.equal(found[0].pageContent, docs[3].pageContent);
});

both('with fullText, by the words and by both', async (client) => {
  const store = await FennecVectorStore.fromDocuments(docs, embeddings, { client, collection: 'words', fullText: true });
  const [[first]] = await store.search('replica primary', 1, { mode: 'text' });
  assert.equal(first.pageContent, docs[1].pageContent);
  const hybrid = await store.search('browser IndexedDB', 2, { mode: 'hybrid' });
  assert.equal(hybrid[0][0].pageContent, docs[2].pageContent);
  const plain = new FennecVectorStore(embeddings, { client, collection: 'words' });
  await assert.rejects(plain.search('x', 1, { mode: 'text' }), /fullText/);
});

test('names and options that are not a store refuse to make one', () => {
  const client = { run() {} };
  assert.throws(() => new FennecVectorStore(embeddings, { collection: 'x' }), /client/);
  assert.throws(() => new FennecVectorStore(embeddings, { client, collection: 'no-dash' }), /collection name/);
  const takes = 'FennecVectorStore takes `client`, `collection`, `metric`, `metadataFields`, `quant` and `fullText`, not';
  assert.throws(() => new FennecVectorStore(embeddings, { client, collectionName: 'mine' }), { message: `${takes} \`collectionName\`` });
  assert.throws(() => new FennecVectorStore(embeddings, { client, metadata_fields: { tenant: 'text' } }), { message: `${takes} \`metadata_fields\`` });
  assert.throws(() => new FennecVectorStore(embeddings, new Map([['client', client]])), { message: `${takes} a Map` });
  assert.equal(new FennecVectorStore(embeddings, { client, collection: undefined, collectionName: undefined }).collection, 'langchain');
  assert.throws(() => new FennecVectorStore(embeddings, { client, metric: 'hamming' }), /metric/);
  assert.throws(() => new FennecVectorStore(embeddings, { client, quant: 'bit', metric: 'l2' }), /cosine/);
  assert.throws(() => new FennecVectorStore(embeddings, { client, metadataFields: { content: 'text' } }), /metadata field/);
  assert.throws(() => new FennecVectorStore(embeddings, { client, metadataFields: { page: 'vector' } }), /a field is one of/);
});
