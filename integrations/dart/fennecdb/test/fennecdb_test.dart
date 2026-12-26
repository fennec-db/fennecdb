import 'dart:convert';
import 'dart:io';
import 'dart:math';
import 'dart:typed_data';

import 'package:fennecdb/fennecdb.dart';
import 'package:fennecdb/src/fennec.dart' show askedPlaces, namedStatement;
import 'package:fennecdb/src/native.dart' show Worker;
import 'package:fennecdb/src/values.dart' show iso, normalize, number, writeJson;
import 'package:test/test.dart';

/// A file of its own in a directory of its own, as an app's documents
/// directory holds one.
String scratch() => '${Directory.systemTemp.createTempSync('fennecdb-dart').path}/app.fennec';

Future<FennecCode?> codeOf(Future<Object?> f) async {
  try {
    await f;
    return null;
  } on FennecException catch (e) {
    return e.code;
  }
}

void main() {
  test('a statement and its rows', () async {
    final db = await Fennec.memory();
    final created = await db.run('create collection notes (title text, stars int, embed vector<3> @hnsw(cosine))');
    expect(created.message, 'collection `notes` created');
    final n = await db.execute('put notes [{title: \$1, stars: 5, embed: \$2}, {title: \$3, stars: 3, embed: \$4}]', [
      'oasis',
      Float32List.fromList([1, 0, 0]),
      'dunes',
      [0, 1, 0],
    ]);
    expect(n, 2);
    final rows = await db.query('get notes select title, stars order stars desc');
    expect(rows.map((r) => r['title']), ['oasis', 'dunes']);
    expect(rows[0]['stars'], 5);
    expect(rows[0].keys, ['title', 'stars']);
    await db.close();
  });

  test('near scores are exact: the vector goes over as its bytes', () async {
    final db = await Fennec.memory();
    await db.execute('create collection v (n int, e vector<2> @hnsw(l2))');
    await db.execute('put v [{n: 1, e: [1, 0]}, {n: 2, e: [0, 1]}, {n: 3, e: [0.5, 0.25]}]');
    final rows = await db.query('get v select n near e \$1 limit 3', [
      Float32List.fromList([1, 0])
    ]);
    expect(rows.map((r) => r['n']), [1, 3, 2]);
    double f32(double x) => (Float32List(1)..[0] = x)[0];
    final third = f32(sqrt(f32(f32(0.25) + f32(0.0625))));
    expect(rows.map((r) => f32((r['_score'] as num).toDouble())), [0, third, f32(sqrt(2))]);
    // A list of numbers is a vector too, as a page's are.
    expect(
        (await db.query('get v select n near e \$1 limit 1', [
          [0.0, 1.0]
        ]))
            .first['n'],
        2);
    expect((await db.query('get v select e where n = 3')).first['e'], [0.5, 0.25]);
    await db.close();
  });

  test('the builder writes and reads', () async {
    final db = await Fennec.memory();
    await db.execute('create collection notes (title text, stars int, at timestamp)');
    final notes = db.from('notes');
    final at = DateTime.fromMillisecondsSinceEpoch(1789821296789, isUtc: true);
    expect(
        await notes.insert([
          {'title': 'a', 'stars': 4, 'at': at},
          {'title': 'b', 'stars': 2},
        ]),
        2);
    expect(notes.toInsert({'title': 'a', 'stars': 4}).text, 'put notes {title: \$1, stars: \$2}');
    expect(notes.toInsert({'at': at.toLocal()}).params, ['2026-09-19T12:34:56.789Z']);
    expect((await notes.order('stars', 'desc').rows()).map((r) => r['title']), ['a', 'b']);
    expect((await notes.where('title', 'a').first())?['stars'], 4);
    expect(await notes.where('title', 'zz').first(), isNull);
    expect(await notes.count(), 2);
    expect(await notes.where('stars', '>', 3).update({'stars': 5}), 1);
    expect(await notes.where('stars', 5).delete(), 1);
    await db.close();
  });

  test('marks answer in the row, facets beside the rows', () async {
    final db = await Fennec.memory();
    await db.execute('create collection docs (body text @text, kind text)');
    await db.execute('put docs [{body: "rust is fast", kind: "a"}, {body: "rust and go", kind: "a"}, '
        '{body: "python", kind: "b"}]');
    final docs = db.from('docs');
    final hits = await docs.highlight('body').match('body', 'rust').rows();
    expect([
      for (final r in hits) r['highlight(body)']
    ], [
      [
        [0, 4]
      ],
      [
        [0, 4]
      ]
    ]);
    final tagged = await docs.select(['kind']).highlight('body', pre: '[', post: ']').match('body', 'fast').rows();
    expect(tagged.single['highlight(body)'], 'rust is [fast]');
    final snip = await docs.snippet('body', 2).match('body', 'fast').first();
    expect((snip!['snippet(body)'] as Map)['marks'], isNotEmpty);
    expect(hits.facets, isNull);
    final a = await docs.facet('kind').limit(1).answer();
    expect(a.rows, hasLength(1));
    expect(a.facets, {
      'kind': [const FacetCount('a', 2), const FacetCount('b', 1)]
    });
    expect((await docs.where('kind', 'b').facet('kind').rows()).facets, {
      'kind': [const FacetCount('b', 1)]
    });
    // A range's value is its bounds, a list; a disjunctive facet counts
    // past the filter's own condition on its field.
    await db.execute('create collection p (price float, kind text)');
    await db.execute('put p [{price: 5, kind: "a"}, {price: 30, kind: "b"}, {price: 40, kind: "b"}]');
    final f = (await db
            .from('p')
            .where('kind', 'a')
            .facet('price', ranges: [0, 25, 50.5])
            .facet('kind', disjunctive: true)
            .limit(0)
            .answer())
        .facets!;
    expect([
      for (final c in f['price']!) c.value
    ], [
      [0, 25],
      [25, 50.5]
    ]);
    expect([for (final c in f['price']!) c.count], [1, 0]);
    expect([for (final c in f['kind']!) (c.value, c.count)], [('b', 2), ('a', 1)]);
    await db.close();
  });

  test('a json field takes its list as written', () async {
    final db = await Fennec.memory();
    await db.execute('create collection t (meta json)');
    await db.execute('put t {meta: \$1}', [
      [0.1, 0.2]
    ]);
    expect((await db.query('get t select meta')).first['meta'], [0.1, 0.2]);
    await db.close();
  });

  test('a list each of whose numbers an f32 holds is never asked for', () async {
    // It goes over apart, marked exact, and the library takes it as it
    // came, 2^24 an int all the same; one an f32 does not hold is asked for.
    final db = await Fennec.memory();
    await db.execute('create collection l (xs [int], fs [float], e vector<2>)');
    const put = 'put l {xs: \$1, fs: \$2, e: \$3}';
    await db.execute(put, [
      [1, -2, 16777216],
      [0.5, 0.25],
      [0.1, 0.2]
    ]);
    expect(askedPlaces(db, put), isNull);
    await db.execute(put, [
      [3],
      [0.1],
      Float32List.fromList([1, 2])
    ]);
    expect(askedPlaces(db, put), {1});
    final rows = await db.query('get l select xs, fs order id');
    expect([
      for (final r in rows) r['xs']
    ], [
      [1, -2, 16777216],
      [3]
    ]);
    expect([
      for (final r in rows) r['fs']
    ], [
      [0.5, 0.25],
      [0.1]
    ]);
    await db.close();
  });

  test('a list of numbers keeps its numbers and is asked for once', () async {
    // The library asks for a list sent as `f32`s again as JSON, and the
    // binding sends the text's lists so at once from its second call on.
    final db = await Fennec.memory();
    await db.execute('create collection l (xs [int], fs [float], e vector<2>)');
    const put = 'put l {xs: \$1, fs: \$2, e: \$3}';
    expect(askedPlaces(db, put), isNull);
    await db.execute(put, [
      [16777217, 2],
      [0.1],
      Float32List.fromList([0.5, 0.25])
    ]);
    expect(askedPlaces(db, put), {0, 1});
    await db.execute(put, [
      [1, 2],
      [19.99],
      Float32List.fromList([0.5, 0.25])
    ]);
    expect(askedPlaces(db, put), {0, 1});
    final rows = await db.query('get l select xs, fs order id');
    expect([
      for (final r in rows) r['xs']
    ], [
      [16777217, 2],
      [1, 2]
    ]);
    expect([
      for (final r in rows) r['fs']
    ], [
      [0.1],
      [19.99]
    ]);
    await db.close();
  });

  test('errors carry their kind', () async {
    final db = await Fennec.memory();
    await db.execute('create collection t (a int @unique)');
    await db.execute('put t {a: 1}');
    for (final (text, code) in [
      ('get nowhere', FennecCode.notFound),
      ('broken query', FennecCode.query),
      ('create collection t (a int)', FennecCode.exists),
      ('put t {a: 1}', FennecCode.duplicate),
      ('put t {a: "x"}', FennecCode.type),
    ]) {
      expect(await codeOf(db.run(text)), code, reason: text);
    }
    expect(
        () => db.from('t; drop collection t'),
        throwsA(isA<FennecException>()
            .having((e) => e.code, 'code', FennecCode.builder)
            .having((e) => e.message, 'message', 'invalid collection name: "t; drop collection t"')));
    await db.close();
    expect(await codeOf(db.run('get t')), FennecCode.misuse);
    await db.close();
  });

  // Each refused as a closed handle is, where each went to the killed
  // worker before and waited for good; a live query listened after ends
  // with why.
  test('every call after close is refused, none left waiting', () async {
    final db = await Fennec.open(scratch());
    await db.execute('create collection t (a int @hash)');
    await db.close();
    for (final (what, call) in <(String, Future<Object?> Function())>[
      ('changes', () => db.changes(0)),
      ('sync', db.sync),
      ('flush', db.flush),
      ('checkpoint', db.checkpoint),
      ('warm', db.warm),
      ('live', () => db.liveText('get t').first),
    ]) {
      expect(await codeOf(call().timeout(const Duration(seconds: 10))), FennecCode.misuse, reason: what);
    }
  });

  test('a live query still listened to ends at the close, in its own loop too', () async {
    final db = await Fennec.open(scratch());
    await db.execute('create collection t (a int @hash)');
    var seen = 0;
    final listening = db.liveText('get t').forEach((_) => seen++);
    Future<void> loop() async {
      await for (final _ in db.liveText('get t')) {
        await db.close();
      }
    }

    await loop().timeout(const Duration(seconds: 10));
    await listening.timeout(const Duration(seconds: 10));
    expect(seen, 1);
  });

  // A call sent after the close's, whose answer the killed isolate never
  // sends: the worker's stop answers it, and every call made after.
  test("a call waiting at the worker's stop is answered as a closed handle's", () async {
    final worker = await Worker.start(Fennec.library);
    final waiting = worker.call('version', []);
    worker.stop();
    expect(await waiting.timeout(const Duration(seconds: 10)), Worker.closed);
    expect(await worker.call('version', []), Worker.closed);
  });

  test("a tenant's quota refusal names the quota and the wait", () {
    final rows = FennecRemote.refused(507, {'error': 'past its quota of 5 rows', 'quota': 'rows'}, null);
    expect((rows.code, rows.status, rows.quota, rows.retryAfter), (FennecCode.quota, 507, 'rows', null));
    // Its header over its body.
    final rate = FennecRemote.refused(429, {'error': 'past', 'quota': 'writes', 'retry_after': 1}, '3');
    expect((rate.quota, rate.retryAfter), ('writes', const Duration(seconds: 3)));
    // To the millisecond where the body says it, over the whole second.
    final soon =
        FennecRemote.refused(429, {'error': 'past', 'quota': 'writes', 'retry_after': 1, 'retry_after_ms': 2}, '1');
    expect((soon.quota, soon.retryAfter), ('writes', const Duration(milliseconds: 2)));
    final memory = FennecRemote.refused(507, {'error': 'data ceiling'}, null);
    expect((memory.code, memory.quota), (FennecCode.io, null));
    // A tenant being moved says the wait in its body as a quota does.
    final moved =
        FennecRemote.refused(503, {'error': 'the tenant is being moved; retry shortly', 'retry_after': 1}, null);
    expect((moved.status, moved.quota, moved.retryAfter), (503, null, const Duration(seconds: 1)));
  });

  test('a require not met is refused, and writes nothing', () async {
    final db = await Fennec.memory();
    await db.execute('create collection accounts (balance int)');
    await db.execute('put accounts {id: 1, balance: 5}');
    final accounts = db.from('accounts');
    expect(await codeOf(accounts.where('id', 2).update({'balance': 0}, require: 1)), FennecCode.unmet);
    expect((await accounts.rows()).map((r) => r['balance']), [5]);
    expect(await accounts.where('id', 1).update({'balance': 3}, require: 1), 1);
    await db.close();
  });

  // The statement's own words, the library's and a server's alike; null
  // where it gave none.
  test('an unmet require says its reason', () async {
    Future<(FennecCode, String?)?> refusal(Future<Object?> f) async {
      try {
        await f;
        return null;
      } on FennecException catch (e) {
        return (e.code, e.reason);
      }
    }

    final db = await Fennec.memory();
    await db.execute('create collection accounts (name text, balance int)');
    await db.execute('put accounts {id: 1, name: "a", balance: 5}');
    final accounts = db.from('accounts');
    expect(
        await refusal(accounts
            .where('name', 'a')
            .where('balance', '>=', 9)
            .update({'balance': Computed.inc(-9)}, require: 1, reason: 'insufficient funds')),
        (FennecCode.unmet, 'insufficient funds'));
    expect(await refusal(accounts.where('id', 2).limit(1).require(1, reason: "it's not there").rows()),
        (FennecCode.unmet, "it's not there"));
    expect(await refusal(accounts.where('id', 2).delete(require: 1)), (FennecCode.unmet, null));
    await db.close();
    final remote = FennecRemote.refused(412,
        {'error': 'no such account (`set accounts` wrote 0 rows, and requires 1)', 'reason': 'no such account'}, null);
    expect((remote.code, remote.reason), (FennecCode.unmet, 'no such account'));
    final batch = FennecRemote.refused(412, {'error': 'unmet: x', 'completed': 0, 'at': 1, 'reason': 'x'}, null);
    expect((batch.at, batch.reason), (1, 'x'));
    expect(FennecRemote.refused(412, {'error': 'unmet'}, null).reason, isNull);
  });

  // A statement bound to a write, whose guard refuses it: named beside its
  // reason, the library's and a server's alike; null where no binding
  // refused.
  test('a binding that refuses a write is named', () async {
    final db = await Fennec.memory();
    await db.execute('create collection orders (status text)');
    await db.execute('create collection ledger (o int @hash)');
    await db.execute("create statement voided after set orders where new.status = 'void' as begin "
        "get ledger select o where o = new.id limit 1 require 1 else 'no ledger line'; "
        'insert ledger {o: new.id} end');
    await db.execute("put orders {status: 'open'}");
    await expectLater(
        db.execute("set orders {status: 'void'} where id = 1"),
        throwsA(isA<FennecException>()
            .having((e) => (e.code, e.reason, e.binding), 'refusal', (FennecCode.unmet, 'no ledger line', 'voided'))));
    await expectLater(db.execute("set orders {status: 'x'} where id = 1 require 2"),
        throwsA(isA<FennecException>().having((e) => e.binding, 'binding', isNull)));
    await db.close();
    final remote = FennecRemote.refused(
        412, {'error': 'bound statement `voided` ...', 'reason': 'no ledger line', 'binding': 'voided', 'at': 1}, null);
    expect((remote.at, remote.reason, remote.binding), (1, 'no ledger line', 'voided'));
    expect(FennecRemote.refused(412, {'error': 'unmet'}, null).binding, isNull);
  });

  // The statements the library holds, listed: a called one with its
  // signature and no clock; and a run and a held slot as a server lists them,
  // read into their types, the times UTC DateTimes.
  test('the statements are listed, a run and a held slot read as times', () async {
    final db = await Fennec.memory();
    await db.execute('create collection ticks (n int)');
    await db.execute('create statement ticked() as get ticks count');
    final ticked = (await db.statements()).single;
    expect((ticked.name, ticked.signature, ticked.writes, ticked.version.length), ('ticked', '()', false, 2));
    expect([
      ticked.schedule,
      ticked.next,
      ticked.last,
      ticked.held,
      ticked.after,
      ticked.broken,
      ticked.hook,
      ticked.armed
    ], everyElement(isNull));
    await db.close();
    final rows = (jsonDecode(r'''
      [{"name":"lapse","version":[-3244637736030576075,4],"signature":"()","writes":true,"comment":null,"broken":null,"after":null,
        "schedule":"every 15m","next":"2026-05-04T12:15:00Z",
        "last":{"outcome":"refused","reason":"no hold","skipped":2,"slot":"2026-05-04T12:00:00Z","status":412},
        "held":{"since":"2026-05-04T12:16:00.250Z","slot":"2026-05-04T12:15:00Z","status":507}},
       {"name":"billed","version":[0,5],"signature":"()","writes":true,"comment":null,"broken":null,
        "after":["bills","insert or set"],"schedule":null,"next":null,"last":null,"held":null},
       {"name":"paid","version":[0,6],"signature":"($order text from event.data.object.metadata.order)","writes":true,
        "comment":null,"broken":null,"after":null,"schedule":null,"next":null,"last":null,"held":null,"hook":"stripe","armed":true}]
      ''') as List).cast<Map<String, Object?>>();
    final lapse = namedStatement(rows[0]);
    final billed = namedStatement(rows[1]);
    // A webhook consumer's hook and whether the server holds its secret; null
    // where a row says nothing of a hook.
    final paid = namedStatement(rows[2]);
    expect((paid.hook, paid.armed, lapse.hook, lapse.armed), ('stripe', true, null, null));
    final noon = DateTime.utc(2026, 5, 4, 12);
    expect(lapse.version, [-3244637736030576075, 4]);
    expect(lapse.next, noon.add(const Duration(minutes: 15)));
    expect(lapse.last, LastRun(noon, 'refused', 412, 'no hold', 2));
    expect(lapse.held,
        HeldSlot(noon.add(const Duration(minutes: 15)), 507, noon.add(const Duration(minutes: 16, milliseconds: 250))));
    expect(billed.after, ['bills', 'insert or set']);
    expect((billed.next, billed.last, billed.held), (null, null, null));
  });

  // The builder's call beside the golden file's cases (golden_test.dart):
  // what a typed language adds, a value to keep and to change after.
  test('a call is a value taken as it is made', () {
    final args = {
      'at': DateTime.utc(2026, 9, 19, 12, 34, 56, 789),
      'embed': Float32List.fromList([0.5, -0.25, 1]),
      'meta': {'lang': 'tr'},
    };
    final claims = {'sub': 'alice'};
    final c = Call('since', args: args, claims: claims);
    // Changed after, the call still makes what it was made with.
    args['at'] = 'late';
    (args['meta'] as Map)['lang'] = 'en';
    claims['sub'] = 'bob';
    final made = c.toCall();
    expect(made.text, 'call since \$1 as \$2');
    expect(made.params[0], {
      'at': '2026-09-19T12:34:56.789Z',
      'embed': Float32List.fromList([0.5, -0.25, 1]),
      'meta': {'lang': 'tr'},
    });
    expect(made.params[1], {'sub': 'alice'});
    // Each text is its own parameters: the one handed out is not the call's.
    (made.params[1] as Map)['sub'] = 'mallory';
    expect(c.toCall().params[1], {'sub': 'alice'});
    expect(c.name, 'since');
    // The pair is a statement of a batch.
    expect(made, isA<Statement>());
    // Not a map, or a map with no way to be a value: refused as a chain is.
    for (final (name, bad) in [
      ('arguments', [1, 2]),
      ('arguments', 'from 1'),
      ('arguments', 5),
      ('arguments', DateTime.utc(2026)),
    ]) {
      expect(
          () => Call('transfer', args: bad),
          throwsA(isA<FennecException>()
              .having((e) => e.code, 'code', FennecCode.builder)
              .having((e) => e.message, 'message', "a call's $name are an object of values by name")),
          reason: '$bad');
    }
    expect(() => Call('mine', claims: 'alice'),
        throwsA(isA<FennecException>().having((e) => e.code, 'code', FennecCode.builder)));
    expect(() => Call('mine', args: {'x': Object()}), throwsA(isA<FennecException>()));
    // The name is the one thing written into the text.
    expect(() => Call('stamp; del docs'), throwsA(isA<FennecException>()));
    expect(Call('stamp').toCall().text, 'call stamp');
    expect(Call('stamp').toCall().params, isEmpty);
  });

  // A statement of the file's own, called from the app: `callStatement` is
  // `call <name> $1` through the same door a text takes.
  test('a call runs a statement in the file, with the claims an app names', () async {
    final db = await Fennec.memory();
    await db.execute('create collection accounts (owner text @hash, balance int)');
    await db.execute('create collection notes (body text, by text @hash)');
    await db.execute('put accounts [{id: 1, owner: "a", balance: 100}, {id: 2, owner: "b", balance: 0}]');
    await db.run('create statement transfer(\$from int, \$to int, \$amount int) public as begin '
        "set accounts {balance: balance - \$amount} where id = \$from and balance >= \$amount require 1 else 'insufficient funds'; "
        "set accounts {balance: balance + \$amount} where id = \$to require 1 else 'no such account'; "
        'get accounts select id, balance where id = \$from end');
    await db.run("create statement stamp() public as insert notes {body: 'z', by: 'x'} returning id");
    await db.run('create statement mine() claims (sub text) as get notes select body where by = \$jwt.sub');

    // The answer is the last statement's, arguments of several types by name.
    final moved = await db.callStatement('transfer', args: {'from': 1, 'to': 2, 'amount': 30});
    expect(moved.rows.single, {'id': 1, 'balance': 70});
    expect(await db.from('accounts').where('id', 2).first(), containsPair('balance', 30));
    // A statement of none, and a write that answers rows.
    expect((await db.callStatement('stamp')).rows.single['id'], isNotNull);
    expect(await db.from('notes').count(), 1);

    // A require refused says its words, and the call lands nothing.
    await expectLater(
        db.callStatement('transfer', args: {'from': 1, 'to': 2, 'amount': 500}),
        throwsA(isA<FennecException>()
            .having((e) => e.code, 'code', FennecCode.unmet)
            .having((e) => e.reason, 'reason', 'insufficient funds')));
    await expectLater(db.callStatement('transfer', args: {'from': 1, 'to': 9, 'amount': 5}),
        throwsA(isA<FennecException>().having((e) => e.reason, 'reason', 'no such account')));
    expect(await db.from('accounts').where('id', 1).first(), containsPair('balance', 70));

    // An argument missing, of another type, or one the statement lacks; a
    // statement that is not there.
    for (final bad in [
      {'from': 1, 'to': 2},
      {'from': 1, 'to': 2, 'amount': 'ten'},
      {'from': 1, 'to': 2, 'amount': 1, 'by': 3},
    ]) {
      expect(await codeOf(db.callStatement('transfer', args: bad)), FennecCode.query, reason: '$bad');
    }
    expect(await codeOf(db.callStatement('nothing')), FennecCode.notFound);

    // `claims` are the `as`: what `$jwt.sub` reads, the embedder's own.
    await db.from('notes').insert({'body': 'mine', 'by': 'alice'});
    expect((await db.callStatement('mine', claims: {'sub': 'alice'})).rows.map((r) => r['body']), ['mine']);
    expect((await db.callStatement('mine', claims: {'sub': 'bob'})).rows, isEmpty);
    // A claim missing, null or of another type is one the call lacks.
    for (final c in [
      null,
      <String, Object?>{},
      {'sub': null},
      {'sub': 5}
    ]) {
      expect(await codeOf(db.callStatement('mine', claims: c)), FennecCode.denied, reason: '$c');
    }
    // A refusal of the builder is thrown before anything is sent.
    await expectLater(db.callStatement('mine; drop statement mine'), throwsA(isA<FennecException>()));
    await db.close();
    expect(await codeOf(db.callStatement('stamp')), FennecCode.misuse);
  });

  test('a file is there again, and open once', () async {
    final path = scratch();
    var db = await Fennec.open(path);
    await db.execute('create collection t (title text, e vector<2> @hnsw(cosine))');
    for (var i = 0; i < 20; i++) {
      await db.execute('put t {title: \$1, e: \$2}', [
        'n$i',
        Float32List.fromList([i / 10, 1])
      ]);
    }
    expect(await codeOf(Fennec.open(path)), FennecCode.locked);
    await db.checkpoint();
    await db.close();
    db = await Fennec.open(path, flags: Fennec.noSync);
    expect(await db.from('t').count(), 20);
    await db.execute('put t {title: "after"}');
    await db.flush();
    await db.sync();
    await db.close();
    db = await Fennec.open(path, flags: Fennec.inMemory);
    expect(await db.from('t').count(), 21);
    final near = await db.from('t').select(['title']).near('e', Float32List.fromList([0, 1])).limit(1).rows();
    expect(near.first['title'], 'n0');
    await db.close();
  });

  test('warm builds what an open left, once', () async {
    final path = scratch();
    var db = await Fennec.open(path);
    await db.execute('create collection docs (body text @text)');
    await db.execute('put docs [{body: "rust is fast"}, {body: "go is simple"}]');
    await db.close();
    db = await Fennec.open(path);
    expect(await db.warm(['docs']), 1);
    final hits = await db.from('docs').select(['body']).match('body', 'rust').rows();
    expect([for (final r in hits) r['body']], ['rust is fast']);
    expect(await db.warm(), 0);
    await db.close();
  });

  test('many calls at once share one database', () async {
    final db = await Fennec.open(scratch());
    await db.execute('create collection t (w int, e vector<2> @hnsw(l2))');
    await Future.wait([
      for (var w = 0; w < 8; w++)
        () async {
          for (var i = 0; i < 20; i++) {
            if (w.isEven) {
              await db.execute('put t {w: \$1, e: \$2}', [
                w,
                [w, i]
              ]);
            } else {
              await db.query('get t near e \$1 limit 3', [
                [0, 1]
              ]);
            }
          }
        }()
    ]);
    expect(await db.from('t').count(), 80);
    await db.close();
  });

  // JSON has no word for a NaN or an infinity, and each went as `null`: over
  // the value it was stored on, and in a filter as the rows whose field is
  // null. Refused by its field before anything is run.
  test('a NaN or an infinity is refused where a null was sent', () async {
    final db = await Fennec.memory();
    await db.execute('create collection docs (x float, xs [float], v vector<2>, meta json)');
    await db.execute('put docs [{id: 1, x: 3, xs: [1], v: [1, 2], meta: {a: 1}}, {id: 2}]');
    final kept = await db.query('get docs');
    final docs = db.from('docs');
    for (final n in [double.nan, double.infinity, double.negativeInfinity]) {
      Matcher refused(String what) => throwsA(isA<FennecException>()
          .having((e) => e.code, 'code', FennecCode.builder)
          .having((e) => e.message, 'message', "$what is $n, a number JSON cannot carry -- did you mean 'null'?"));
      for (final (what, make) in <(String, Object? Function())>[
        ('x', () => docs.where('id', 1).toUpdate({'x': n})),
        ('x', () => docs.toInsert({'x': n})),
        (
          'x',
          () => docs.toUpsert({
                'id': 1
              }, {
                'x': Computed.expr('x + ?', [n])
              })
        ),
        (
          'xs',
          () => docs.toInsert({
                'xs': [1, n]
              })
        ),
        (
          'v',
          () => docs.toInsert({
                'v': Float32List.fromList([1, n])
              })
        ),
        (
          'v',
          () => docs.toInsert({
                'v': Float64List.fromList([1, n])
              })
        ),
        (
          'meta',
          () => docs.toInsert({
                'meta': {
                  'a': {'b': n}
                }
              })
        ),
        ('x', () => docs.where('x', n).toDelete()),
        ('x', () => docs.where('x', '!=', n).toDelete()),
        (
          'x',
          () => docs.where({
                'x': {
                  'in': [n, 3]
                }
              }).toDelete()
        ),
        ('x', () => docs.where({'x': Param(n)}).toDelete()),
        ('raw', () => docs.where(Cond.raw('x > ?', [n])).toFennecQL()),
        ('v', () => docs.near('v', Float32List.fromList([n, 0])).toFennecQL()),
        ('argument', () => Call('stamp', args: {'x': n}).toCall()),
      ]) {
        expect(make, refused(what), reason: what);
      }
      // A text's parameters, by the name of the member holding it.
      for (final (what, text, param) in <(String, String, Object?)>[
        ('value', r'set docs {x: $1} where id = 1', n),
        ('value', r'del docs where x != $1', n),
        ('value', r'set docs {xs: $1} where id = 1', [1, n]),
        ('value', r'set docs {v: $1} where id = 1', Float32List.fromList([1, n])),
        (
          'x',
          r'put docs $1',
          [
            {'id': 1, 'x': n}
          ]
        ),
        ('a', r'set docs {meta: $1} where id = 1', {'a': n}),
      ]) {
        await expectLater(db.run(text, [param]), refused(what), reason: text);
      }
      // A replica of the rows whose field is null.
      await expectLater(
          Fennec.openSynced(
              url: 'http://127.0.0.1:9',
              shapes: [
                Shape('docs', where: {'x': n})
              ],
              path: scratch()),
          refused('x'));
    }
    expect(await db.query('get docs'), kept);
    // The nearest that stays taken.
    expect(
        await docs.where('id', 1).update({
          'x': 1e300,
          'xs': [-0.0],
          'meta': null
        }),
        1);
    expect(await docs.where('x', null).count(), 1);
    await db.close();
  });

  test('a NaN is found wherever it stands in a list of numbers', () {
    for (var at = 0; at < 9; at++) {
      final from = Float32List(10)..fillRange(0, 10, 3.4e38);
      // Four at a time where the list lies so, one at a time past them and in
      // a view that begins between them.
      List<List<double>> lists() => [
            Float32List.sublistView(from, 1),
            from.sublist(1),
            from.sublist(1).asUnmodifiableView(),
            Float64List.fromList(from.sublist(1)),
            [...from.sublist(1)],
          ];
      for (final l in lists()) {
        expect(normalize(l, 'v'), l);
      }
      from[at + 1] = double.nan;
      for (final l in lists()) {
        expect(() => normalize(l, 'v'),
            throwsA(isA<FennecException>().having((e) => e.message, 'message', startsWith('v is NaN'))),
            reason: '${l.runtimeType} at $at');
      }
    }
    // A list of the caller's is copied, so one changed after is not the statement's.
    final mine = [0.5, 1.5];
    expect(normalize(mine), isNot(same(mine)));
  });

  test('values write as JSON the engine reads', () {
    expect(writeJson({'s': 'a"b\n\u0001ç😀', 'n': -1, 'f': 0.5, 'w': 2024.0, 'ok': true, 'none': null}),
        '{"s":"a\\"b\\n\\u0001ç😀","n":-1,"f":0.5,"w":2024,"ok":true,"none":null}');
    expect(number(double.nan), 'null');
    expect(() => Computed.inc(double.nan),
        throwsA(isA<FennecException>().having((e) => e.message, 'message', 'inc() takes a number: NaN')));
    // A list of bytes is a bytes field's; what is no list was written into
    // until the stack ran out.
    expect(writeJson(normalize(Uint8List.fromList([104, 105]))), '[104,105]');
    expect(() => writeJson(normalize(ByteData(2))),
        throwsA(isA<FennecException>().having((e) => e.code, 'code', FennecCode.builder)));
    expect(iso(DateTime.fromMillisecondsSinceEpoch(-1, isUtc: true)), '1969-12-31T23:59:59.999Z');
  });

  // The workspace's, as `make version` writes it: three numbers, and a
  // release candidate's `-rc.N` after them (1.0.0-rc.1), which is four
  // parts between its periods.
  // Public members of the class, 1.x would keep them for an app that called
  // one. The live queries reach them through an extension the library leaves
  // out, which a dynamic call sees no more than an app does.
  test('what the package keeps to itself is no member of a Fennec', () async {
    final db = await Fennec.memory();
    final dynamic seen = db;
    expect(() => seen.lives, throwsNoSuchMethodError);
    expect(() => seen.writing, throwsNoSuchMethodError);
    expect(() => seen.runQuiet('collections', const <Object?>[], quiet: true), throwsNoSuchMethodError);
    await db.close();
  });

  test('the version is the library\'s', () async {
    final form = RegExp(r'^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-rc\.[1-9][0-9]*)?$');
    expect(await Fennec.version(), matches(form));
  });
}
