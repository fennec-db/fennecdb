import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:fennecdb/fennecdb.dart';
import 'package:test/test.dart';

/// The query builder held to integrations/builder-golden.json: the text and
/// parameters the JavaScript builder makes of every chain there, refusals by
/// their message, the endpoints' statements read off a recording executor.
List<Map<String, Object?>> golden() {
  final path = Platform.environment['FENNEC_GOLDEN'] ??
      [
        for (var d = Directory.current; d.parent.path != d.path; d = d.parent)
          '${d.path}/integrations/builder-golden.json'
      ].firstWhere((p) => File(p).existsSync());
  return (jsonDecode(File(path).readAsStringSync()) as List).cast<Map<String, Object?>>();
}

/// The `$param`s of the case being run, by name: each use of a name is the
/// one [Param].
final held = <String, Param>{};

/// An inner query of `in`: the steps of a chain from `from`, unended.
Query query(List steps) {
  final first = steps.first as Map;
  var q = Query.from((first['args'] as List)[0] as String);
  for (final s in steps.skip(1).cast<Map>()) {
    q = step(q, s['op'] as String, (s['args'] as List?) ?? const []);
  }
  return q;
}

/// An argument as a Dart caller hands it over: `$date` a DateTime, `$f32` a
/// Float32List, `$param` a [Param] (the same one wherever its name comes
/// again), `$query` a [Query], an object a map.
Object? value(Object? v) {
  if (v is Map) {
    if (v.containsKey(r'$param')) {
      final p = v[r'$param'] as List;
      return held.putIfAbsent(p[0] as String, () => Param(value(p[1])));
    }
    if (v.containsKey(r'$query')) return query(v[r'$query'] as List);
    if (v.containsKey(r'$date')) return DateTime.parse(v[r'$date'] as String);
    if (v.containsKey(r'$f32')) {
      return Float32List.fromList((v[r'$f32'] as List).map((x) => (x as num).toDouble()).toList());
    }
    if (v.containsKey(r'$inc')) return Computed.inc(v[r'$inc']);
    if (v.containsKey(r'$expr')) {
      final e = v[r'$expr'] as List;
      return Computed.expr(e[0] as String, [for (final x in e.skip(1)) value(x)]);
    }
    if (v.containsKey(r'$bucket')) {
      final b = v[r'$bucket'] as List;
      return Computed.bucket(b[0] as String, b[1] as String, b.length > 2 ? b[2] as String : null);
    }
    if (v.containsKey(r'$countDistinct')) return Computed.countDistinct(v[r'$countDistinct'] as String);
    if (v.containsKey(r'$distance')) {
      final d = v[r'$distance'] as List;
      return Computed.distance(d[0] as String, value(d[1]));
    }
    for (final (key, pick) in [(r'$first', Computed.first), (r'$last', Computed.last)]) {
      if (v.containsKey(key)) {
        final f = v[key] as List;
        return pick(f[0] as String, f.length > 1 ? f[1] as String : null);
      }
    }
    if (v.containsKey(r'$as')) {
      final a = v[r'$as'] as List;
      return (value(a[0]) as Computed).as(a[1] as String);
    }
    return {for (final e in v.entries) e.key as String: value(e.value)};
  }
  if (v is List) return [for (final x in v) value(x)];
  return v;
}

Object cond(Object? v) {
  final m = v as Map;
  if (m.containsKey(r'$or')) return Cond.or([for (final c in m[r'$or'] as List) cond(c)]);
  if (m.containsKey(r'$and')) return Cond.and([for (final c in m[r'$and'] as List) cond(c)]);
  if (m.containsKey(r'$not')) return Cond.not(cond(m[r'$not']));
  if (m.containsKey(r'$raw')) {
    final r = m[r'$raw'] as List;
    return Cond.raw(r[0] as String, [for (final x in r.skip(1)) value(x)]);
  }
  return value(m)!;
}

Object? opt(List a, int at, String name) => a.length > at && a[at] is Map ? (a[at] as Map)[name] : null;

List<SortKey> keys(Object? v) {
  if (v == null) return const [];
  if (v is String) return [SortKey(v)];
  return [
    for (final k in v as List)
      k is String
          ? SortKey(k)
          : SortKey((k as List)[0] as String, k.length > 1 ? k[1] as String : 'asc',
              k.length > 2 ? (k[2] as Map)['collate'] as String? : null)
  ];
}

Query step(Query q, String op, List a) => switch ((op, a.length)) {
      ('select', _) => q.select([for (final c in a) value(c)!]),
      ('where', 3) => q.where(a[0] as String, a[1], value(a[2])),
      ('where', 2) => q.where(a[0] as String, value(a[1])),
      ('where', _) => q.where(cond(a[0])),
      ('orWhere', 3) => q.orWhere(a[0] as String, a[1], value(a[2])),
      ('orWhere', 2) => q.orWhere(a[0] as String, value(a[1])),
      ('orWhere', _) => q.orWhere(cond(a[0])),
      ('near', _) =>
        q.near(a[0] as String, value(a[1]), ef: opt(a, 2, 'ef') as int?, exact: opt(a, 2, 'exact') as bool? ?? false),
      ('rerank', _) => q.rerank(a[0] as String, value(a[1]), candidates: opt(a, 2, 'candidates') as int?),
      ('match', _) => q.match(a[0] as String, value(a[1])!, fuzzy: opt(a, 2, 'fuzzy'), prefix: opt(a, 2, 'prefix')),
      ('fuse', _) => q.fuse(k: opt(a, 0, 'k') as int?, candidates: opt(a, 0, 'candidates') as int?),
      ('highlight', _) => q.highlight(a[0] as String, pre: opt(a, 1, 'pre'), post: opt(a, 1, 'post')),
      ('snippet', _) => q.snippet(a[0] as String, a[1] as int,
          ellipsis: opt(a, 2, 'ellipsis'), pre: opt(a, 2, 'pre'), post: opt(a, 2, 'post')),
      ('facet', _) => q.facet(a[0] as String,
          top: opt(a, 1, 'top') as int?,
          ranges: opt(a, 1, 'ranges') as List<Object?>?,
          disjunctive: opt(a, 1, 'disjunctive')),
      // One key as itself, several (or none) as the list they are.
      ('group', 1) => q.group(value(a[0])!),
      ('group', _) => q.group([for (final k in a) value(k)!]),
      // A key is a field's name, or an expression.
      ('order', _) => q.order(value(a[0])!, a.length > 1 ? a[1] as String : 'asc', opt(a, 2, 'collate') as String?),
      ('limit', _) => q.limit(a[0] as int),
      ('offset', _) => q.offset(a[0] as int),
      ('require', _) => q.require(a[0] as int, reason: opt(a, 1, 'reason') as String?),
      ('lookup', _) => q.lookup(a[0] as String,
          // A name, or a list of them: a key over several fields too.
          on: switch (opt(a, 1, 'on')) { final List l => l.cast<String>(), final v => v },
          parentKey: switch (opt(a, 1, 'parentKey')) { final List l => l.cast<String>(), final v => v },
          // A column, or a list of them: an aggregate, an expression too.
          select: switch (opt(a, 1, 'select')) {
            null => null,
            String s => [s],
            final l => [for (final c in l as List) value(c)!],
          },
          group: switch (opt(a, 1, 'group')) {
            null => null,
            String s => s,
            final l => [for (final k in l as List) value(k)!],
          },
          where: opt(a, 1, 'where') == null ? null : cond(opt(a, 1, 'where')),
          required: opt(a, 1, 'required') as bool? ?? false,
          order: keys(opt(a, 1, 'order')),
          limit: opt(a, 1, 'limit') as int?,
          offset: opt(a, 1, 'offset') as int?),
      _ => throw StateError('no builder step $op'),
    };

/// The statement a chain of a call makes, or the builder's refusal: the
/// chain is `call` and `toCall`, which no query is bound to.
(String?, List<Object?>?, String?) runCall(List steps) {
  try {
    final a = (steps[0] as Map)['args'] as List;
    final claims = opt(a, 2, 'claims');
    final call = Call(a[0] as String, args: a.length > 1 ? value(a[1]) : null, claims: value(claims));
    for (final s in steps.skip(1).cast<Map>()) {
      if (s['op'] == 'toCall') {
        final made = call.toCall();
        return (made.text, made.params, null);
      }
      throw StateError('no builder step ${s['op']} on a call');
    }
    return (null, null, 'a chain ends with a statement');
  } on FennecException catch (e) {
    return (null, null, e.message);
  }
}

/// The statement a chain makes, or the builder's refusal.
Future<(String?, List<Object?>?, String?)> run(List steps) async {
  held.clear();
  if ((steps[0] as Map)['op'] == 'call') return runCall(steps);
  ({String text, List<Object?> params})? sent;
  try {
    var q = Query.from(((steps[0] as Map)['args'] as List)[0] as String).bind((text, params) async {
      sent = (text: text, params: params);
      // The binding's answers are made by its own reader; these stand in.
      if (RegExp(r'^(put|insert|set|del) ').hasMatch(text)) return Answer.of({'kind': 'affected', 'count': 0});
      return Answer.of({
        'kind': 'rows',
        'result': {
          'columns': [],
          'rows': text.endsWith(' count')
              ? [
                  {'count': 0}
                ]
              : []
        }
      });
    });
    for (final s in steps.skip(1).cast<Map>()) {
      final op = s['op'] as String;
      final a = (s['args'] as List?) ?? const [];
      bool all(int at) => opt(a, at, 'all') as bool? ?? false;
      bool absent() => opt(a, 1, 'ifAbsent') as bool? ?? false;
      int? require(int at) => opt(a, at, 'require') as int?;
      String? reason(int at) => opt(a, at, 'reason') as String?;
      // JavaScript's `returning: true` is every field, `*` here.
      List<String>? returning(int at) => switch (opt(a, at, 'returning')) {
            null || false => null,
            true => const ['*'],
            final List r => r.cast<String>(),
            final r => throw StateError('returning: $r'),
          };
      final made = switch (op) {
        'toFennecQL' => q.toFennecQL(),
        'toInsert' =>
          q.toInsert(value(a[0])!, ifAbsent: absent(), require: require(1), reason: reason(1), returning: returning(1)),
        'toInsertNew' => q.toInsertNew(value(a[0])!, require: require(1), reason: reason(1), returning: returning(1)),
        'toUpdate' =>
          q.toUpdate(value(a[0])!, all: all(1), require: require(1), reason: reason(1), returning: returning(1)),
        'toUpsert' =>
          q.toUpsert(value(a[0])!, value(a[1])!, require: require(2), reason: reason(2), returning: returning(2)),
        'toDelete' => q.toDelete(all: all(0), require: require(0), reason: reason(0), returning: returning(0)),
        _ => null,
      };
      if (made != null) return (made.text, made.params, null);
      final Future<Object?>? ran = switch (op) {
        'rows' => q.rows(),
        'first' => q.first(),
        'count' => q.count(),
        'explain' => q.explain(),
        'insert' => returning(1) == null
            ? q.insert(value(a[0])!, ifAbsent: absent(), require: require(1), reason: reason(1))
            : q.insertReturning(value(a[0])!,
                returning: returning(1)!, ifAbsent: absent(), require: require(1), reason: reason(1)),
        'insertNew' => returning(1) == null
            ? q.insertNew(value(a[0])!, require: require(1), reason: reason(1))
            : q.insertNewReturning(value(a[0])!, returning: returning(1)!, require: require(1), reason: reason(1)),
        'update' => returning(1) == null
            ? q.update(value(a[0])!, all: all(1), require: require(1), reason: reason(1))
            : q.updateReturning(value(a[0])!,
                returning: returning(1)!, all: all(1), require: require(1), reason: reason(1)),
        'upsert' => returning(2) == null
            ? q.upsert(value(a[0])!, value(a[1])!, require: require(2), reason: reason(2))
            : q.upsertReturning(value(a[0])!, value(a[1])!,
                returning: returning(2)!, require: require(2), reason: reason(2)),
        'delete' => returning(0) == null
            ? q.delete(all: all(0), require: require(0), reason: reason(0))
            : q.deleteReturning(returning: returning(0)!, all: all(0), require: require(0), reason: reason(0)),
        _ => null,
      };
      if (ran != null) {
        await ran;
        return (sent?.text, sent?.params, null);
      }
      q = step(q, op, a);
    }
    return (null, null, 'a chain ends with a statement');
  } on FennecException catch (e) {
    return (null, null, e.message);
  }
}

/// JSON compared by value: a number the file writes as 1 and the builder
/// holds as 1.0 is one number.
bool same(Object? a, Object? b) {
  if (a is num && b is num) return a.toDouble() == b.toDouble();
  if (a is List && b is List) {
    return a.length == b.length && [for (var i = 0; i < a.length; i++) i].every((i) => same(a[i], b[i]));
  }
  if (a is Map && b is Map) return a.length == b.length && a.keys.every((k) => b.containsKey(k) && same(a[k], b[k]));
  return a == b;
}

void main() {
  final cases = golden();

  test('the file holds enough cases', () => expect(cases.length, greaterThanOrEqualTo(150)));

  for (final c in cases) {
    test('golden: ${c['name']}', () async {
      final (text, params, error) = await run(c['steps'] as List);
      if (c['error'] != null) {
        expect(error, c['error'], reason: 'made $text');
        return;
      }
      expect(error, isNull);
      expect(text, c['text']);
      final got = jsonDecode(jsonEncode(params, toEncodable: (x) => x is Float32List ? x.toList() : x));
      expect(same(got, c['params']), isTrue, reason: 'params $got, want ${c['params']}');
    });
  }

  // A job queue's claim through the engine: order and limit pick the rows,
  // updateReturning answers them as written, deleteReturning as they were.
  //
  // A job is ready by an instant the test holds, not by now(): a lease of
  // now() + a minute runs out whenever a minute passes between two claims,
  // and an iOS simulator's run of the Swift twin once stalled 75 s between
  // them, the second claim taking a job the first held. now() writes the
  // leases still, every one of them past that instant.
  test('a claim answers the rows it took', () async {
    final db = await Fennec.memory();
    await db.execute('create collection jobs (n int, run_at timestamp @sorted, owner text, attempts int)');
    final jobs = db.from('jobs');
    await jobs.insert([
      for (var n = 1; n <= 3; n++) {'n': n, 'run_at': n, 'attempts': 0}
    ]);
    // Past every job's run_at (milliseconds since the epoch).
    const ready = 1000;
    Future<Rows> claim(String owner) =>
        jobs.where(Cond.raw('run_at <= ?', [ready])).order('run_at').limit(2).updateReturning({
          'owner': owner,
          'run_at': Computed.expr('now() + ?', [60000]),
          'attempts': Computed.inc(1),
        }, returning: [
          'id',
          'n',
          'attempts'
        ]);
    final first = await claim('w1');
    expect([for (final r in first) r['n']], [1, 2]);
    expect(first.first['attempts'], 1);
    expect([for (final r in await claim('w2')) r['n']], [3]);
    expect(await claim('w3'), isEmpty);
    final popped = await jobs.order('n', 'desc').limit(1).deleteReturning();
    expect(popped.single['owner'], 'w2');
    await expectLater(jobs.where('n', 1).where('owner', 'w2').delete(require: 1), throwsA(isA<FennecException>()));
    expect(await jobs.where('n', 1).where('owner', 'w1').delete(require: 1), 1);
  });

  test('the builder answers as the text', () async {
    final db = await Fennec.memory();
    await db.execute('create collection shelf (title text, year int @sorted, lang text @hash, tags [text], '
        'body text @text, embed vector<3> @hnsw(cosine)); create collection notes (doc_id int @hash, stars int)');
    final shelf = db.from('shelf');
    expect(
        await shelf.insert([
          {
            'title': 'Night at the oasis',
            'year': 2024,
            'lang': 'en',
            'tags': ['desert'],
            'body': 'a night under the stars at the oasis',
            'embed': Float32List.fromList([0.1, 0.2, 0.3])
          },
          {
            'title': 'Dunes',
            'year': 2021,
            'lang': 'en',
            'tags': ['desert', 'sand'],
            'body': 'dunes move with the wind',
            'embed': Float32List.fromList([0.9, 0.1, 0])
          },
          {
            'title': 'Kum',
            'year': 2023,
            'lang': 'tr',
            'tags': ['sand'],
            'body': 'kum ve rüzgar',
            'embed': Float32List.fromList([0.2, 0.8, 0.1])
          },
        ]),
        3);
    await db.from('notes').insert([
      {'doc_id': 1, 'stars': 5},
      {'doc_id': 1, 'stars': 3},
      {'doc_id': 3, 'stars': 4},
    ]);
    final v = Float32List.fromList([0.1, 0.2, 0.3]);
    final pairs = [
      (
        shelf.select(['title']).where('year', '>=', 2022).order('year', 'desc'),
        'get shelf select title where year >= \$1 order year desc',
        [2022]
      ),
      (
        shelf.select(['title']).where({
          'lang': 'en',
          'tags': {'has': 'sand'}
        }),
        'get shelf select title where lang = \$1 and tags has \$2',
        ['en', 'sand']
      ),
      (
        shelf
            .select(['title'])
            .where(Cond.or([Cond.cmp('lang', '=', 'tr'), Cond.cmp('year', '<', 2022)]))
            .order('title'),
        'get shelf select title where lang = \$1 or year < \$2 order title asc',
        ['tr', 2022]
      ),
      (shelf.select(['title']).near('embed', v).limit(2), 'get shelf select title near embed \$1 limit \$2', [v, 2]),
      (shelf.select(['title']).match('body', 'oasis stars'), 'get shelf select title match body \$1', ['oasis stars']),
      (
        shelf.select(['title']).where('id', 'in', [1, 3]).lookup('notes',
            on: 'doc_id', select: ['stars'], order: [const SortKey('stars', 'desc')]),
        'get shelf select title where id in [\$1, \$2] lookup notes on doc_id select stars order stars desc',
        [1, 3]
      ),
      (
        shelf.select(['lang', 'count(*)']).group('lang').order('lang'),
        'get shelf select lang, count(*) group lang order lang asc',
        []
      ),
    ];
    for (final (q, text, params) in pairs) {
      expect(q.toFennecQL().text, text);
      final got = await q.rows();
      expect(got, isNotEmpty, reason: text);
      expect(got, await db.query(text, params), reason: text);
    }
    expect(await shelf.where('lang', 'en').count(), 2);
    expect((await shelf.order('year').first())?['title'], 'Dunes');
    expect(await shelf.near('embed', v).limit(1).explain(), isNotEmpty);
    // Bare, the `or` of the raw took the English rows with the Turkish one.
    expect(await shelf.where('lang', 'tr').where(Cond.raw('year = ? or year = ?', [2023, 2021])).count(), 1);
    // `D%` is what begins with a D; `contains` finds the text anywhere.
    for (final (op, text, n) in [
      ('like', 'D%', 1),
      ('like', 'd%', 0),
      ('contains', 'D%', 0),
      ('contains', 'D', 1),
      ('~', 'u', 2)
    ]) {
      expect(await shelf.where('title', op, text).count(), n, reason: '$op $text');
    }
    // A limit picks the rows an ungrouped aggregate folds, so the one `first`
    // added counted one row of three; one the caller wrote stays theirs.
    final folded = shelf.select(['count(*)', 'sum(year)']);
    expect(await folded.first(), {'count': 3, 'sum(year)': 6068});
    expect(await folded.order('year', 'desc').limit(2).first(), {'count': 2, 'sum(year)': 4047});
    expect(await shelf.select(['lang', 'count(*)']).group('lang').order('lang').first(), {'lang': 'en', 'count': 2});
    expect(await shelf.where('lang', 'tr').update({'year': 2025}), 1);
    expect(() => shelf.delete(), throwsA(isA<FennecException>()));
    expect(await shelf.where('year', '<', 2022).delete(), 1);
    expect(await shelf.delete(all: true), 2);
    await db.close();
  });

  // The list of the fields a user may see, empty, showed them all.
  test('select of an empty list is refused', () {
    final docs = Query.from('docs').select(['title']);
    for (final made in [() => docs.select([]), () => docs.lookup('notes', on: 'doc_id', select: [])]) {
      expect(
          made,
          throwsA(isA<FennecException>().having(
              (e) => e.message, 'message', "select names the fields it answers, one at least: '*' is every one")));
    }
    expect(docs.select(['*']).toFennecQL().text, 'get docs');
  });

  // Inside a value there is no text for it to be, nor as a filter's: each is
  // refused by the word a caller wrote, by the builder and by a run's
  // parameters, and nothing is written.
  test("what is the statement's text is no value", () async {
    final db = await Fennec.memory();
    await db.execute('create collection docs (n int, at timestamp, meta json)');
    final docs = db.from('docs');
    expect(await docs.insert({'id': 1, 'n': 1}), 1);
    final kept = await db.query('get docs');
    for (final (v, what) in <(Object, String)>[
      (Computed.expr('now()'), 'an expr() where a plain value goes'),
      (Computed.countDistinct('n').as('c'), 'an expr() where a plain value goes'),
      (Computed.inc(1), 'an inc() where a plain value goes'),
      (Cond.raw('n = 1'), 'a condition where a plain value goes'),
      (Param(1), 'a param() inside a value'),
      (Query.from('docs'), "a query is one only as an `in`'s list"),
    ]) {
      final refused = throwsA(isA<FennecException>()
          .having((e) => e.message, 'message', 'this object cannot be used as a fennecdb value ($what)'));
      for (final (i, make) in <Future<Object?> Function()>[
        () async => docs.toInsert({
              'meta': [v]
            }),
        () async => docs.where('id', 1).toUpdate({
              'meta': {'at': v}
            }),
        () async => docs.where('at', '=', [v]).toDelete(),
        () async => Call('stamp', args: {
              'at': [v]
            }),
        () => db.run('put docs {id: 1, meta: \$1}', [v]),
        () => db.run('put docs \$1', [
              [
                {'id': 1, 'meta': v}
              ]
            ]),
      ].indexed) {
        await expectLater(make, refused, reason: '$what $i');
      }
    }
    expect(await db.query('get docs'), kept);
    expect(await docs.where('id', 1).update({'n': Computed.inc(1), 'at': Computed.expr('now()')}), 1);
    await db.close();
  });

  test('a query is a value to branch from', () {
    final b = Query.from('articles').where('year', '>=', 2024);
    expect(b.toFennecQL().text, 'get articles where year >= \$1');
    expect(b.where('tags', 'has', 'rust').toFennecQL().text, 'get articles where year >= \$1 and tags has \$2');
    expect(b.limit(3).toFennecQL().text, 'get articles where year >= \$1 limit \$2');
    expect(b.reads, ['articles']);
    expect(b.lookup('notes', on: 'article_id').reads, ['articles', 'notes']);
    expect(b.where(Cond.raw('id in (get x select id)')).reads, isNull);
  });
}
