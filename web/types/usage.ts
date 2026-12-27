// What a caller writes against web/fennec.d.ts, type-checked under --strict
// (`make types-check`): each line is one the types must take, and each
// `@ts-expect-error` one they must refuse -- a declaration gone loose takes
// everything, and that is a drift too.

import {
  Fennec,
  FennecHttp,
  FennecError,
  and,
  bucket,
  call,
  connect,
  countDistinct,
  distance,
  expr,
  first,
  from,
  inc,
  last,
  not,
  openFile,
  or,
  param,
  persist,
  raw,
  restore,
  sync,
  unpersist,
  type CallAnswer,
  type Param,
  type Json,
  type Point,
  type Row,
  type SendOptions,
  type Sparse,
  type Statements,
  type Timestamp,
  type TokenRefusal,
  type TokenWait,
  type TypedCall,
  type TypedFrom,
  type Vector,
} from '../fennec.js';
import * as client from '../client.js';

// As `fennec types` writes a collection: a field not `required` reads null.
type Article = {
  title: string;
  body: string | null;
  year: number | null;
  tags: string[] | null;
  published: Timestamp | null;
  embed: Vector | null;
  splade: Sparse | null;
  meta: Json | null;
};
type Review = { product_id: number; stars: number; text: string };
type Place = { name: string; loc: Point | null };
type Counted = { days: number[] | null; n: number | null };
type Schema = { articles: Article; reviews: Review; places: Place; counted: Counted };

const expect = <T>(value: T): T => value;

export async function local(bytes: Uint8Array, module: WebAssembly.Module) {
  const db = await Fennec.open<Schema>(bytes);
  // A Worker hands the module compiled.
  await Fennec.open<Schema>(module);
  await Fennec.open('./fennec.wasm', { collation: (name: string) => fetch(`/collate/${name}.bin`) });

  const titles = await db.from('articles').select('title', 'year').where('year', '>=', 2024).rows();
  expect<{ title: string; year: number | null }[]>(titles);
  // @ts-expect-error -- no such field
  db.from('articles').select('nope');
  // @ts-expect-error -- no such collection
  db.from('nothing');

  const near = await db.from('articles').select('title').near('embed', new Float32Array(3), { ef: 64 }).limit(5).rows();
  expect<{ title: string; _score: number }[]>(near);
  await db.from('articles').near('splade', '{1:0.5}/30522').rows();
  // @ts-expect-error -- `near` takes a vector field
  db.from('articles').near('title', [1, 2, 3]);

  // A point: a radius, a box, the nearest and its distance as a column.
  const places = await db
    .from('places')
    .select('name', distance('loc', [13.4, 52.5]).as('m'))
    .where({ loc: { distance: { from: [13.4, 52.5], lte: 2000 } } })
    .near('loc', [13.4, 52.5])
    .limit(10)
    .rows();
  expect<{ name: string; _score: number }[]>(places);
  await db.from('places').where({ loc: { within: [13.3, 52.4, 13.5, 52.6] } }).count();
  await db.from('places').insert({ name: 'alex', loc: [13.413215, 52.521918] });
  // @ts-expect-error -- a box is four numbers
  db.from('places').where({ loc: { within: [13.3, 52.4] } });
  // @ts-expect-error -- a text field has no distance
  db.from('places').where({ name: { distance: { from: [1, 2], lte: 3 } } });

  // One value in two places, an expression as an order key, an inner query.
  const at = param<Point>([13.4, 52.5]);
  await db
    .from('places')
    .where({ loc: { distance: { from: at, lte: 3000 } } })
    .order(distance('loc', at))
    .limit(1)
    .rows();
  const year = param(2024);
  await db.from('articles').where({ year: { gte: year } }).orWhere('year', year).order(expr('year * 2'), 'desc').rows();
  // @ts-expect-error -- a param of a number is no year of text
  db.from('places').where({ name: year });
  await db.from('reviews').where({ product_id: { in: from('articles').select('year') } }).count();
  // FennecQL's `insert`, refusing a held id; `ifAbsent` is `insert`'s.
  const madeNew = await db.from('places').insertNew({ id: 7, name: 'alex' }, { returning: ['id'] });
  expect<{ id: number }[]>(madeNew);
  // @ts-expect-error -- insertNew takes no ifAbsent
  db.from('places').insertNew({ name: 'alex' }, { ifAbsent: true });
  expect<[string, unknown[]]>(from('places').toInsertNew({ name: 'alex' }));
  expect<Param<number>>(year);

  await db.from('articles').match('body', 'rust wasm').rerank('embed', [0.1, 0.2]).rows();
  await db.from('articles').match('body', 'rust').near('embed', [0.1]).fuse({ candidates: 40 }).rows();
  // @ts-expect-error -- `match` takes a text field
  db.from('articles').match('year', 'x');
  await db.from('articles').match('body', 'datab', { fuzzy: true, prefix: true }).limit(10).rows();
  // A ranking's rows carry `_score`; beside `order` `match` is a filter and
  // they carry none, so it is optional whichever the chain is.
  const ranked = await db.from('articles').select('title').match('body', 'rust').limit(10).rows();
  expect<{ title: string; _score?: number }[]>(ranked);
  const newest = await db.from('articles').select('title').match('body', 'rust').order('year', 'desc').rows();
  // @ts-expect-error -- no `_score` under `order`
  expect<number>(newest[0]._score);
  expect<number>(await db.from('articles').match('body', 'rust').count());
  const reranked = await db.from('articles').select('title').match('body', 'rust').rerank('embed', [0.1, 0.2]).rows();
  expect<{ title: string; _score: number }[]>(reranked);
  await db.from('articles').match('body', 'databse', { fuzzy: 1 }).rows();
  // @ts-expect-error -- two edits at most
  db.from('articles').match('body', 'x', { fuzzy: 3 });

  // Marks answer under their labels, typed by their tags; facets beside
  // the rows, typed by the field's values -- a list's one by one.
  const found = await db
    .from('articles')
    .select('title')
    .highlight('title')
    .highlight('body', { pre: '<mark>', post: '</mark>' })
    .snippet('body', 20, { ellipsis: '…' })
    .match('body', 'rust')
    .facet('year', { top: 5 })
    .facet('tags')
    .facet('meta.lang')
    .limit(10)
    .rows();
  expect<[number, number][] | null>(found[0]['highlight(title)']);
  expect<string | null>(found[0]['highlight(body)']);
  expect<string | undefined>(found[0]['snippet(body)']?.text);
  expect<number | null | undefined>(found.facets.year[0]?.value);
  expect<string | null | undefined>(found.facets.tags[0]?.value);
  expect<number>(found.facets['meta.lang'][0].count);
  // @ts-expect-error -- not asked for
  void found.facets.title;
  // A range facet's values are its ranges; a disjunctive one is typed as any.
  const banded = await db
    .from('articles')
    .where('year', 2024)
    .facet('year', { ranges: [2000, 2010, 2020], disjunctive: true })
    .facet('tags', { top: 3, disjunctive: true })
    .limit(0)
    .rows();
  expect<[number, number] | null>(banded.facets.year[0].value);
  expect<string | null>(banded.facets.tags[0].value);
  // @ts-expect-error -- ranges are numbers
  db.from('articles').facet('year', { ranges: ['a', 'b'] });
  // @ts-expect-error -- disjunctive is a boolean
  db.from('articles').facet('year', { disjunctive: 'yes' });
  // A query whose type names no facet reads them untyped, and maybe absent.
  // @ts-expect-error -- maybe absent
  void (await db.from('articles').rows()).facets.year;
  // Built in steps, a `let` keeps the type it was declared with: the facets
  // asked after are still there, each field's counts untyped.
  let stepped = db.from('articles').select('title');
  if (Math.random() > 0.5) stepped = stepped.where('year', 2024);
  stepped = stepped.facet('year');
  const steps = await stepped.limit(5).rows();
  expect<number | undefined>(steps.facets?.year?.[0]?.count);
  expect<string>(steps[0].title);
  // Asked in the declaration, each field's type is kept through the steps.
  let kept = db.from('articles').select('title').facet('year');
  if (Math.random() > 0.5) kept = kept.where('year', 2024).order('title');
  expect<number | null | undefined>((await kept.rows()).facets.year[0]?.value);
  // @ts-expect-error -- marks are of a text field
  db.from('articles').highlight('year');
  // @ts-expect-error -- both tags, or neither
  db.from('articles').highlight('body', { pre: '<b>' });
  db.live(db.from('articles').facet('year'), (rows) => expect<number>(rows.facets.year.length));

  await db.from('articles').where('tags', 'has', 'rust').where('year', 'in', [2023, 2024]).count();
  // `in` takes a query whose one column is the list: `in (get ...)`.
  await db.from('articles').where({ year: { in: db.from('reviews').select('stars') } }).count();
  // The time a read of a collection whose rows expire is answered at.
  db.now = () => 1_800_000_000_000;
  // @ts-expect-error -- the time is a number
  db.now = () => 'soon';
  // A path into a json field, where a field goes.
  const tr = await db
    .from('articles')
    .select('title', 'meta.source.site')
    .where('meta.lang', '=', 'tr')
    .where('meta.source.rank', { gte: 2 })
    .order('meta.source.rank', 'desc')
    .rows();
  expect<{ title: string; 'meta.source.site': Json }[]>(tr);
  await db.from('articles').where('meta.lang', 'in', ['tr', 'en']).count();
  await db.from('articles').insert({ title: 'j', meta: { lang: 'tr', source: { rank: 3 } } });
  // @ts-expect-error -- `title` is text, which no path reads into
  db.from('articles').where('title.x', 1);
  await db.from('articles').where(or({ year: 2024 }, not({ title: 'x' }), and(raw('year > $1', 2020)))).first();
  await db.from('articles').order('title', 'asc', { collate: 'tr' }).offset(10).explain();

  const grouped = await db.from('articles').select('year', 'count(*)', 'avg(year)').group('year').rows();
  expect<number | null>(grouped[0].year);
  const bars = await db
    .from('articles')
    .select(bucket('published', '1h').as('hour'), first('title', 'published').as('open'), last('title'), 'count(distinct year)')
    .group('hour', bucket('published', '1d'))
    .rows();
  expect<Json>(bars[0].hour);
  expect<Json>(bars[0].open);
  expect<number | string | null>(bars[0]['count(distinct year)']);
  await db.from('articles').select('title', expr('year * ?', 2).as('twice'), countDistinct('year')).group(['title']).rows();
  // @ts-expect-error -- a bucket's interval is a number and a unit
  bucket('published', 'hourly');
  // @ts-expect-error -- `inc()` names no column
  inc(1).as('n');

  const withReviews = await db
    .from('articles')
    .lookup<'reviews', Review>('reviews', { on: 'product_id', where: { stars: 5 }, limit: 3 })
    .rows();
  expect<number>(withReviews[0].reviews[0].stars);
  // Untyped, the child's fields are not taken from its `where` alone.
  await db
    .from('articles')
    .lookup('reviews', { on: 'product_id', where: { stars: { gte: 4 } }, order: [['created', 'desc']], limit: 3 })
    .rows();
  // A key over several fields: a field of each side for each part.
  const lined = await db
    .from('articles')
    .lookup<'reviews', Review>('reviews', { on: ['product_id', 'stars'], parentKey: ['id', 'year'], limit: 3 })
    .rows();
  expect<number>(lined[0].reviews[0].stars);
  // @ts-expect-error -- the child's fields are its own
  db.from('articles').lookup<'reviews', Review>('reviews', { on: ['product_id', 'nope'], parentKey: ['id', 'year'] });
  // A level that folds each parent's children: ungrouped, its order and
  // limit pick them; grouped, a row a group, ordered by a column.
  await db
    .from('articles')
    .lookup<'reviews', Review>('reviews', {
      on: 'product_id',
      order: [['stars', 'desc']],
      limit: 50,
      select: ['count(*)', 'avg(stars)', expr('max(stars) - min(stars)').as('spread')],
    })
    .rows();
  await db
    .from('articles')
    .lookup<'reviews', Review>('reviews', {
      on: 'product_id',
      select: ['stars', 'count(*)'],
      group: 'stars',
      order: [['count(*)', 'desc']],
      limit: 3,
    })
    .rows();
  // @ts-expect-error -- an aggregate of the child's own fields
  db.from('articles').lookup<'reviews', Review>('reviews', { on: 'product_id', select: ['sum(nope)'] });

  await db.from('articles').insert([{ title: 'a', published: new Date(), embed: new Float32Array(3) }]);
  await db.from('articles').where('id', 1).update({ year: 2025 });
  await db.from('articles').where('year', '<', 2000).delete();
  // @ts-expect-error -- a year is a number
  db.from('articles').insert({ year: 'soon' });
  // A value worked out over the row; a lock taken, or not, in one statement.
  expect<number>(await db.from('articles').where('id', 1).update({ year: inc(1), published: expr('now()') }));
  expect<number>(await db.from('articles').insert({ title: 'lock' }, { ifAbsent: true }));
  // @ts-expect-error -- inc takes a number
  inc('1');
  // @ts-expect-error -- ifAbsent is a boolean
  db.from('articles').toInsert({ title: 'x' }, { ifAbsent: 1 });
  // A write that must write one row, or its batch goes back.
  expect<number>(await db.from('articles').where('id', 1).update({ year: inc(-1) }, { require: 1 }));
  // An int past 2^53 is a bigint, wherever a number goes; an answer's are numbers.
  const big = 2n ** 53n + 1n;
  await db.from('articles').insert({ title: 'x', year: big, meta: { views: [big] } });
  await db.from('articles').where('id', 1).update({ meta: param({ views: big }) });
  await db.from('articles').where('year', big).orWhere('year', 'in', [big, 2024]).update({ year: inc(big) });
  expect<number | null>((await db.from('articles').where({ year: { gte: big, not: 3n } }).rows())[0].year);
  db.from('articles').where('year', '>', param(big)).toDelete({ require: 1 });
  db.from('counted').where('days', 'has', big).where({ days: { has: 3 } }).toUpdate({ days: [big, 1], n: null });
  // @ts-expect-error -- a text field takes no bigint
  db.from('articles').where('title', big);
  // @ts-expect-error -- nor a list of texts
  db.from('articles').where('tags', 'has', big);
  // @ts-expect-error -- a count is a number
  db.from('articles').limit(10n);
  expect<number>(await db.from('articles').where('id', 1).delete({ require: 1 }));
  db.from('articles').toInsert({ title: 'x' }, { ifAbsent: true, require: 1 });
  db.from('articles').toUpdate({ year: 1 }, { all: true, require: 3 });
  expect<number>(await db.from('articles').upsert({ title: 'x', year: 1 }, { year: expr('year + new.year') }));
  expect<number>(await db.from('articles').upsert([{ title: 'x' }], { year: inc(1) }, { require: 1 }));
  db.from('articles').toUpsert({ title: 'x' }, { year: 1 });
  // @ts-expect-error -- an upsert takes its patch
  db.from('articles').toUpsert({ title: 'x' });
  // @ts-expect-error -- require is a count
  db.from('articles').where('id', 1).toDelete({ require: '1' });
  expect<number>((await db.from('articles').where('year', 2024).limit(1).require(1).rows()).length);
  // @ts-expect-error -- a read's require is a count too
  db.from('articles').require('1');
  // A require that says why, and the error that tells it.
  db.from('articles').where('id', 1).toDelete({ require: 1, reason: 'no such article' });
  db.from('articles').where('id', 1).limit(1).require(1, { reason: 'no such article' });
  // @ts-expect-error -- a read's reason goes in its options
  db.from('articles').require(1, 'no such article');
  try {
    await db.from('articles').where('id', 1).update({ year: inc(-1) }, { require: 1, reason: 'no such article' });
  } catch (e) {
    if (e instanceof FennecError && e.status === 412) expect<string | undefined>(e.reason);
  }
  // A claim: the oldest rows picked and answered as written; a pop.
  const claimed = await db
    .from('articles')
    .where(raw('year <= ?', 2024))
    .order('year')
    .limit(10)
    .update({ title: 'taken', year: inc(1) }, { returning: true });
  expect<number>(claimed[0].id);
  expect<string>(claimed[0].title);
  const some = await db.from('articles').where('id', 1).update({ title: 'x' }, { returning: ['id', 'year'] });
  expect<number | null>(some[0].year);
  // @ts-expect-error -- only the fields named come back
  some[0].title;
  const popped = await db.from('articles').order('id').limit(2).delete({ returning: true });
  expect<string>(popped[0].title);
  expect<number>(await db.from('articles').order('id').limit(2).delete());
  db.from('articles').order('year', 'desc').limit(1).toDelete({ returning: ['id'], require: 1 });
  // @ts-expect-error -- returning is true or the fields
  db.from('articles').where('id', 1).toDelete({ returning: 'id' });
  // An insert's rows, ids and all; an upsert's rows made and set.
  const made = await db.from('articles').insert({ title: 'new' }, { returning: ['id'] });
  expect<number>(made[0].id);
  // @ts-expect-error -- only the fields named come back
  made[0].title;
  const all = await db.from('articles').insert([{ title: 'a' }, { title: 'b' }], { returning: true });
  expect<string>(all[1].title);
  expect<number>(await db.from('articles').insert({ title: 'counted' }));
  const upserted = await db.from('articles').upsert({ title: 'k' }, { year: inc(1) }, { returning: ['year'] });
  expect<number | null>(upserted[0].year);
  db.from('articles').toInsert({ title: 'x' }, { ifAbsent: true, returning: ['id'], require: 1 });
  // @ts-expect-error -- returning is true or the fields
  db.from('articles').toInsert({ title: 'x' }, { returning: 'id' });
  // A claim held at a server until a row comes, and given up by a signal.
  const giveUp = new AbortController();
  const held = await db
    .from('articles')
    .where(raw('year <= ?', 2024))
    .order('year')
    .limit(1)
    .update({ title: 'taken' }, { returning: true, wait: 30000, signal: giveUp.signal });
  expect<string>(held[0].title);
  // @ts-expect-error -- wait is milliseconds
  db.from('articles').order('id').limit(1).delete({ wait: '30s' });

  const [sql, params] = db.from('articles').where('year', 2024).toFennecQL();
  expect<string>(sql);
  expect<unknown[]>(params);

  db.run('create collection t (n int)');
  expect<any[]>(db.rows('get t'));
  await db.query('get t order n collate und');
  await db.collation('greek', 'cyrillic');
  const image: Uint8Array = db.snapshot();
  db.journal();
  const { replace, bytes: drained } = db.drain();
  expect<boolean>(replace);
  expect<number>(db.load(image) + drained.length);
  expect<number>(db.changes(0).seq + db.changeSeq);

  // Live queries over the database in the page: a builder query's rows typed.
  const stop = db.live(db.from('articles').select('title').where('year', 2024), (rows) => expect<string>(rows[0].title));
  stop();
  db.live('get articles count', (rows) => rows.length, { collections: ['articles'], onError: (e) => e });
  db.live(['get reviews where stars > $1', [3]], () => {});
  db.onError = (e: unknown) => console.error(e);
  expect<string[] | null>(db.from('articles').reads);
  // @ts-expect-error -- the callback is handed the rows
  db.live(db.from('articles'), (rows: number) => rows);
  // @ts-expect-error -- a query, a text, or [text, params]
  db.live(42, () => {});

  await persist(db, 'app');
  // A file of the origin private file system, in a directory of the page's.
  const file = await openFile(db, 'app.fennec', { dir: await navigator.storage.getDirectory() });
  expect<Uint8Array>(file.bytes());
  // @ts-expect-error -- a directory is a handle, not its name
  openFile(db, 'app.fennec', { dir: 'data' });
  expect<boolean>(await restore(db, 'app'));
  expect<void>(await unpersist('app'));
  // Asked of the lock manager the replicas were given: the browser's, or
  // one written to the words on `locks`, which calls `fn(null)` where the
  // lock is held.
  expect<void>(await unpersist('app', { locks: navigator.locks }));
  const locked = new Set<string>();
  await unpersist('app', { locks: { request: async (name, _opts, fn) => (locked.has(name) ? fn(null) : fn({ name })) } });
  // @ts-expect-error -- a key's store is dropped by its key, never a database
  void unpersist(db);
  db.close();
}

export async function remote() {
  const http = connect<Schema>('http://127.0.0.1:8080', { token: 't' });
  expect<FennecHttp<Schema>>(http);
  const rows: Row<Article>[] = await http.from('articles').rows();
  expect<string>(rows[0].title);
  await Fennec.connect<Schema>('http://127.0.0.1:8080').from('reviews').where('stars', 5).rows();

  const typed: TypedFrom<Schema> = from as TypedFrom<Schema>;
  typed('articles').where('year', '>=', 2024).toFennecQL();

  const replica = await sync<Schema>({ url: 'http://127.0.0.1:8080', shapes: [{ collection: 'articles' }] });
  await replica.from('articles').where('year', 2024).rows();
  // Handed why it is asked: a fresh token from the issuer at every 401,
  // forced at an expiry; a provider asking nothing, as before, still takes.
  const refresh = async (force: boolean) => (force ? 'forced' : 'fresh');
  await sync<Schema>({
    url: 'http://127.0.0.1:8080',
    token: 'first',
    shapes: [{ collection: 'articles' }],
    persist: 'articles:user-1',
    tokenProvider: async ({ expired, hadToken, attempt, errorCode }) => {
      expect<boolean>(expired);
      expect<boolean>(hadToken);
      expect<number>(attempt);
      expect<string | null>(errorCode);
      return refresh(expired);
    },
  });
  await sync<Schema>({ url: 'http://127.0.0.1:8080', shapes: [{ collection: 'articles' }], tokenProvider: () => 'fresh' });
  const asked = (r: TokenRefusal) => (r.errorCode === 'token_expired' ? 'refreshed' : 'fresh');
  await sync<Schema>({ url: 'http://127.0.0.1:8080', shapes: [{ collection: 'articles' }], tokenProvider: asked });
  // @ts-expect-error -- a provider is handed a TokenRefusal, never a boolean
  void sync<Schema>({ url: 'http://127.0.0.1:8080', shapes: [{ collection: 'articles' }], tokenProvider: (expired: boolean) => String(expired) });
  // @ts-expect-error -- nor a token's text
  void sync<Schema>({ url: 'http://127.0.0.1:8080', shapes: [{ collection: 'articles' }], tokenProvider: (t: string) => t });
  void sync<Schema>({
    url: 'http://127.0.0.1:8080',
    shapes: [{ collection: 'articles' }],
    tokenProvider: (r) => {
      // @ts-expect-error -- read-only: what the server said is not the provider's to change
      r.attempt = 1;
      return 'fresh';
    },
  });
  const code: string | null = replica.status()[0].errorCode;
  expect<string | null>(code);
  // Why this tab stores nothing under `persist`, null where it does.
  const unkept: string | null = replica.status()[0].unkept;
  expect<string | null>(unkept);
  // The token the sync waits on: where its ask stands, and the refusal the
  // provider was handed -- for an app that hands its tokens over with
  // `setToken`, which it does at `asked`.
  const waiting: TokenWait | null = replica.status()[0].token;
  if (waiting?.stage === 'asked') replica.setToken(asked(waiting.refusal));
  if (waiting && waiting.refusal.attempt > 1) expect<boolean>(waiting.refusal.hadToken);
  const stage: 'delayed' | 'asked' | 'failed' | undefined = waiting?.stage;
  expect<'delayed' | 'asked' | 'failed' | undefined>(stage);
  // @ts-expect-error -- a stage the status never says
  if (waiting?.stage === 'waiting') expect<never>(waiting);
  // @ts-expect-error -- read-only, as the provider's is
  if (waiting) waiting.stage = 'asked';
  // @ts-expect-error -- read-only, as the provider's is
  if (waiting) waiting.refusal.attempt = 1;
  // @ts-expect-error -- the refusal is the token's, no member of the status's own
  void replica.status()[0].tokenRefusal;
  // @ts-expect-error -- the status's code is `errorCode`, as every SDK names the server's
  void replica.status()[0].code;

  try {
    await http.rows('get nothing');
  } catch (e) {
    if (e instanceof FennecError) expect<string>(e.message);
    if (e instanceof FennecError && e.status === 401 && e.errorCode === 'token_expired') expect<string>(e.errorCode);
    // What a server names by a word may gain one in a later 1.x: a word
    // these types do not list is compared, and carried, as any text is.
    if (e instanceof FennecError && e.quota === 'collections') expect<string>(e.quota);
    if (e instanceof FennecError && e.outcome === 'not_run') expect<string>(e.outcome);
    // A label for each this release lists, and one for the rest.
    const label: Record<string, string> = { bytes: 'full', rows: 'full' };
    if (e instanceof FennecError && e.quota) expect<string>(label[e.quota] ?? e.quota);
  }

  // Live queries over the server: a builder query knows what it reads, a
  // text names it.
  const stop = http.live(http.from('articles').where('year', 2024), (rows) => expect<string>(rows[0].title));
  stop();
  http.live('get articles', () => {}, { collections: ['articles'] });
  // @ts-expect-error -- a text alone does not say what it reads
  http.live('get articles', () => {});
  // Polled, it need not: the server says whether what it read was written.
  http.live('get articles', () => {}, { poll: 5000 });
  http.live(http.from('articles').where('year', 2024), (rows) => expect<string>(rows[0].title), { poll: 5000 });

  // `/batch` and keys: a query, a text, or [text, params] each.
  const articles = http.from('articles');
  const done = await http.batch(
    [articles.where('year', 2024).toUpdate({ year: 2025 }, { require: 1 }), articles.select('title'), 'get articles count'],
    { idempotencyKey: 'k' },
  );
  expect<boolean>(done.replayed);
  expect<number | null>(done.seq);
  expect<string | null>(done.history);
  const first = done.results[0];
  if ('affected' in first) expect<number>(first.affected);
  // A `collections` or `describe` line's answer, told by its member.
  else if ('collections' in first) expect<string>(first.collections[0].name);
  // @ts-expect-error -- a line's answer is told by its member before it is read
  void first.message;
  // Every collection as a server lists it: a field with no index is `null`.
  const listing = await http.schemas();
  const field = listing.rows[0].fields[0];
  expect<string | null | undefined>(field.index);
  expect<boolean | undefined>(field.required);
  expect<string | undefined>(field.collate);
  expect<string[] | undefined>(listing.rows[0].indexes);
  // @ts-expect-error -- a listing is `rows`, as every answer of a list
  void listing.collections;
  // A raw answer names its columns in the page and not over HTTP.
  const answer = await articles.run();
  expect<string>(answer.rows[0].title);
  expect<number | undefined>(answer.columns?.length);
  // @ts-expect-error -- a server names none
  void answer.columns.length;
  try {
    await http.batch(['get articles']);
  } catch (e) {
    if (e instanceof FennecError) expect<number | undefined>(e.at);
  }
  // @ts-expect-error -- a statement is a query, a text or [text, params]
  void http.batch([42]);
  // The same batch over a database in the page, and its schema described.
  const local = await Fennec.open<Schema>('./fennec.wasm');
  const inPage = await local.batch([local.from('articles').toInsert({ title: 'a' }), ['get articles where year > $1', [2020]]]);
  expect<number | null>(inPage.seq);
  expect<string | null>(inPage.history);
  expect<string>(local.describe('fennecql').fennecql);
  expect<string>(local.describe().collections[0].name);
  // An index of every kind the module describes.
  const index = local.describe().collections[0].fields[0].index;
  if (index?.kind === 'geo') expect<'geo'>(index.kind);
  // @ts-expect-error -- a statement is a query, a text or [text, params]
  void local.batch([42]);
  await http.run('put articles {title: $1}', ['a'], { idempotencyKey: 'k2' });
  expect<FennecHttp<Schema>>(http.withIdempotencyKey('k3'));
  // How a statement is sent, and nothing a builder's write says for itself:
  // two interfaces of one name were one, and `run` took them all.
  const sending: SendOptions = { idempotencyKey: 'k4', wait: 100, signal: new AbortController().signal };
  expect<client.SendOptions>(sending);
  await http.run('del articles where id = 1 require 1', [], sending);
  // @ts-expect-error -- a require is written in the statement
  void http.run('del articles where id = 1', [], { require: 1 });
  // @ts-expect-error -- and so is what it answers
  void http.batch(['del articles where id = 1'], { returning: true });
  // A builder's write takes a key and a signal of its own; a held one is an
  // update or a delete.
  await articles.insert({ title: 'a' }, { idempotencyKey: 'k5', signal: sending.signal });
  await articles.insertNew({ title: 'a' }, { idempotencyKey: 'k6', signal: sending.signal });
  await articles.upsert({ title: 'a' }, { year: 1 }, { idempotencyKey: 'k7', signal: sending.signal });
  await articles.where('id', 1).update({ year: 1 }, sending);
  await articles.where('id', 1).delete(sending);
  // @ts-expect-error -- a put waits for nothing
  void articles.insert({ title: 'a' }, { wait: 100 });
  // An executor written for the wait and the signal alone is one still.
  from('articles').bind((sql: string, params: unknown[], held?: { wait?: number; signal?: AbortSignal }) => [sql, params, held]);
  expect<number | null>(http.seq);

  // `@fennecdb/web/client`: the same classes and builder, no engine.
  const bare = client.connect<Schema>('http://127.0.0.1:8080');
  expect<FennecHttp<Schema>>(bare);
  // Reads near a read replica: the builder's on their own, a text said to read.
  const near = client.connect<Schema>('http://127.0.0.1:8080/t/acme', { reads: 'nearest' });
  await near.run('get articles', [], { read: true });
  await near.batch(['get articles'], { read: true });
  // After a position another client's write answered, home or near.
  if (done.seq !== null) await bare.run('get articles', [], { read: true, after: { seq: done.seq, history: done.history } });
  await near.call('mine', {}, { read: true, after: { seq: 41, history: null } });
  // One whose statement ends in a read with facets answers them beside its rows.
  const mine = await near.call('mine');
  if ('rows' in mine) expect<number | undefined>(mine.facets?.lang?.[0]?.count);
  // @ts-expect-error -- a position's seq is a number
  void near.run('get articles', [], { after: { seq: '41', history: null } });
  // @ts-expect-error -- home or nearest
  client.connect<Schema>('http://127.0.0.1:8080', { reads: 'far' });
  // @ts-expect-error -- read is a boolean
  void near.run('get articles', [], { read: 'yes' });
  // A timeout, and the retries: off, or their bounds.
  client.connect<Schema>('http://127.0.0.1:8080', { timeout: 5000, retry: { attempts: 5, maxWait: 20000 } });
  // @ts-expect-error -- the client makes no key: a caller passes `idempotencyKey`
  client.connect<Schema>('http://127.0.0.1:8080', { retry: { idempotencyKeys: true } });
  client.connect<Schema>('http://127.0.0.1:8080', { timeout: Infinity, retry: false });
  // @ts-expect-error -- retry is false or its bounds
  client.connect<Schema>('http://127.0.0.1:8080', { retry: 3 });
  expect<string>(client.from('articles').where('year', 2024).toFennecQL()[0]);
  // @ts-expect-error -- the client holds no engine
  void client.Fennec;
  // @ts-expect-error -- nor the sync layer
  void client.sync;

  // A named statement's call: an object of arguments by name, the options
  // of `run` and `claims`; the builder's `call` makes the text.
  await bare.call('transfer', { from: 1, to: 2, amount: 300 }, { idempotencyKey: 'k', wait: 100, read: true, claims: { sub: 'a' } });
  await bare.call('stamp');
  expect<[string, unknown[]]>(call('transfer', { from: 1 }, { claims: { sub: 'a' } }).toCall());
  await bare.batch([call('stamp'), 'get articles', ['call mine $1', [{}]]]);
  // @ts-expect-error -- arguments are an object by name, not a list
  void bare.call('transfer', [1, 2, 300]);
  // @ts-expect-error -- read is a boolean
  void bare.call('history', {}, { read: 'yes' });
  // A page's database refuses a call; its options are the claims.
  await local.call('stamp', null, { claims: { sub: 'a' } }).catch(() => {});
  // @ts-expect-error -- a server's wait
  void local.call('stamp', null, { wait: 1 });
  // The statements a server holds, a scheduled one's clock among the
  // columns: each `null` where it says nothing.
  const listed = await bare.statements();
  expect<string | null>(listed[0].schedule);
  expect<string | undefined>(listed[0].last?.outcome);
  if (listed[0].last?.outcome === 'timed_out') expect<number | null>(listed[0].last.status);
  expect<number | undefined>(listed[0].held?.status);
  expect<[string, string] | null>(listed[0].after);
  // @ts-expect-error -- a slot is the server's ISO text, not a Date
  expect<Date | null>(listed[0].next);
  // A webhook consumer's hook, and whether the server holds its secret.
  expect<string | null>(listed[0].hook);
  expect<boolean | null>(listed[0].armed);
  // @ts-expect-error -- `armed` is null for a statement taking no hook
  expect<boolean>(listed[0].armed);
  // @ts-expect-error -- the page's database holds no statement it runs
  void local.statements;
  // What `fennec types` writes for the statements of a schema, and the call
  // typed by it.
  type Mine = {
    transfer: { args: { from: number; to: number; amount: number }; row: { id: number; balance: number } };
    stamp: { args: {}; row: unknown };
    since: { args: { at?: Timestamp }; row: { id: number } };
  };
  const calls: TypedCall<Mine> = bare.call.bind(bare);
  const moved = await calls('transfer', { from: 1, to: 2, amount: 300 });
  if ('rows' in moved) expect<number>(moved.rows[0].balance);
  await calls('stamp');
  await calls('since');
  await calls('since', { at: '2026-11-01T00:00:00Z' as Timestamp }, { read: true });
  // @ts-expect-error -- no such statement
  void calls('ghost');
  // @ts-expect-error -- an argument missing
  void calls('transfer', { from: 1, to: 2 });
  // @ts-expect-error -- an argument of another type
  void calls('transfer', { from: '1', to: 2, amount: 300 });
  expect<Statements>({} as Mine);
  expect<CallAnswer<{ id: number }>>({ rows: [{ id: 1 }] });

  // A shape's subscription, and the stream reader under it.
  const unsub = bare.subscribe(
    'articles',
    { year: 'gte.2024', select: ['title', 'year'] },
    (ev) => {
      if (ev.type === 'seed') expect<string>(ev.rows[0].title);
      else {
        expect<number[]>(ev.dels);
        expect<boolean>(ev.schema);
        expect<string>(ev.puts[0].title);
      }
    },
    { onError: (e) => void e, onState: (s) => expect<'open' | 'retry'>(s) },
  );
  expect<() => void>(unsub);
  bare.subscribe('articles', null, () => {});
  // @ts-expect-error -- no such collection
  bare.subscribe('nothing', null, () => {});
  // @ts-expect-error -- a shape's values are texts
  bare.subscribe('articles', { year: 2024 }, () => {});
  bare.subscribe('articles', {}, (ev) => {
    // @ts-expect-error -- a seed has no puts
    if (ev.type === 'seed') void ev.puts;
  });
  // @ts-expect-error -- the state is one of two
  bare.subscribe('articles', {}, () => {}, { onState: (s: 'closed') => void s });
  const ev: client.ShapeEvent = { type: 'change', seq: 1, puts: [], dels: [7], schema: false };
  void ev;
  for await (const e of client.sseEvents(new Response('event: seed\ndata: {}\n\n'))) {
    expect<client.SseEvent>(e);
    expect<string>(e.data);
  }
}
