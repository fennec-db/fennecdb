// The replica's transport against a stub on loopback, port 0, in front of a
// real fennec-server (the binary `make dart-test` builds; FENNEC_SERVER names
// another): a request or a stream with no head, a write whose body stalls
// after its head, a stream cancelled while it connects, and a replica used
// after its database closed. The bounds are shortened (`openSyncedBounded`)
// to be met in milliseconds; every wait is for an event, bounded by [wait].
import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:fennecdb/fennecdb.dart';
import 'package:fennecdb/src/fennec.dart' show openSyncedBounded;
import 'package:test/test.dart';

/// The bound a test meets, and the one it does not.
const bound = Duration(milliseconds: 400), long = Duration(seconds: 60);

/// How long a test waits for what must happen.
const wait = Duration(seconds: 10);

/// A fennec-server over a file of its own holding `tasks`.
class Upstream {
  final Process _process;
  final int port;
  Upstream._(this._process, this.port);

  String get url => 'http://127.0.0.1:$port';

  static Future<Upstream> start() async {
    final dir = await Directory.systemTemp.createTemp('fennecdb-dart-transport');
    final binary =
        Platform.environment['FENNEC_SERVER'] ?? '${Directory.current.path}/../../../target/debug/fennec-server';
    final p = await Process.start(binary, ['--http', '127.0.0.1:0', '--file', '${dir.path}/server.fennec']);
    p.stdout.drain<void>();
    final found = Completer<int>();
    final seen = StringBuffer();
    p.stderr.transform(utf8.decoder).transform(const LineSplitter()).listen((line) {
      seen.writeln(line);
      final m = RegExp(r'listening on: http://127\.0\.0\.1:(\d+) ').firstMatch(line);
      if (m != null && !found.isCompleted) found.complete(int.parse(m.group(1)!));
    }, onDone: () {
      if (!found.isCompleted) found.completeError(StateError('fennec-server did not start: $seen'));
    });
    final u = Upstream._(p, await found.future.timeout(const Duration(seconds: 20)));
    await u.run('create collection tasks (key text @unique, title text, status text @hash, priority int)');
    await u.run('put tasks [{key: "a", title: "one", status: "open", priority: 1}]');
    return u;
  }

  Future<Answer> run(String text) async {
    final r = Fennec.connect(url);
    try {
      return await r.run(text);
    } finally {
      r.close();
    }
  }

  Future<void> kill() async {
    _process.kill(ProcessSignal.sigkill);
    await _process.exitCode;
  }
}

/// A request as the stub took it, and, held, when its client closed it.
class Took {
  final String method, path;
  final String? key;
  final _watch = Stopwatch()..start();
  final closed = Completer<Duration>();
  Took(this.method, this.path, this.key);

  void _closed() {
    if (!closed.isCompleted) closed.complete(_watch.elapsed);
  }
}

/// What the stub does with a request: sends it on to the server, holds it
/// with no answer, or answers a head of that status and holds the body.
const forward = -1, silent = 0;

class Stub {
  final HttpServer _server;
  final String? _upstream;
  final int Function(String method, String path, int nth) _act;
  final _client = HttpClient()..autoUncompress = false;
  final _arrived = StreamController<Took>.broadcast();
  final _held = <Socket>[];

  /// Every request, in the order they came.
  final took = <Took>[];

  Stub._(this._server, this._upstream, this._act) {
    _server.listen(_take);
  }

  /// [act] is told each request's method, path and how many came for that
  /// method and path, this one too (from 1).
  static Future<Stub> start(String? upstream, int Function(String method, String path, int nth) act) async =>
      Stub._(await HttpServer.bind(InternetAddress.loopbackIPv4, 0), upstream, act);

  String get url => 'http://127.0.0.1:${_server.port}';

  /// The [n]th request (from 1) [which] holds for, once it came.
  Future<Took> nth(bool Function(Took) which, int n) async {
    while (took.where(which).length < n) {
      await _arrived.stream.first.timeout(wait);
    }
    return took.where(which).elementAt(n - 1);
  }

  Future<void> _take(HttpRequest r) async {
    final body = await r.fold<List<int>>(<int>[], (all, piece) => all..addAll(piece));
    final t = Took(r.method, r.uri.path, r.headers.value('idempotency-key'));
    final nth = took.where((o) => o.method == t.method && o.path == t.path).length + 1;
    took.add(t);
    _arrived.add(t);
    final act = _act(t.method, t.path, nth);
    if (act == forward) return _forward(r, body);
    if (act > 0) {
      r.response
        ..statusCode = act
        ..contentLength = 64
        ..headers.contentType = ContentType.json;
    }
    final s = await r.response.detachSocket(writeHeaders: act > 0);
    if (act > 0) s.add(utf8.encode('{"error":'));
    _held.add(s);
    s.listen((_) {}, onDone: t._closed, onError: (Object _) => t._closed(), cancelOnError: true);
  }

  Future<void> _forward(HttpRequest r, List<int> body) async {
    const hop = {'host', 'content-length', 'connection', 'transfer-encoding'};
    final req = await _client.openUrl(r.method, Uri.parse('$_upstream${r.uri}'));
    r.headers.forEach((k, v) {
      if (!hop.contains(k)) req.headers.set(k, v);
    });
    req.contentLength = body.length;
    req.add(body);
    final res = await req.close();
    final answer = await res.fold<List<int>>(<int>[], (all, piece) => all..addAll(piece));
    // Each request on a connection of its own: a stream's GET then dials
    // its own rather than taking the one the schemas' read left idle.
    r.response.persistentConnection = false;
    r.response.statusCode = res.statusCode;
    res.headers.forEach((k, v) {
      if (!hop.contains(k)) r.response.headers.set(k, v);
    });
    r.response.contentLength = answer.length;
    r.response.add(answer);
    await r.response.close();
  }

  Future<void> close() async {
    for (final s in _held) {
      s.destroy();
    }
    _client.close(force: true);
    await _server.close(force: true);
  }
}

Future<String> scratch(String name) async =>
    '${(await Directory.systemTemp.createTemp('fennecdb-dart-$name')).path}/app.fennec';

const open = Shape('tasks', where: {'status': 'open'}, key: 'key');

bool changes(Took t) => t.path.endsWith('/changes');

final misuse = throwsA(isA<FennecException>().having((e) => e.code, 'code', FennecCode.misuse));

void main() {
  Upstream? up;
  setUpAll(() async => up = await Upstream.start());
  tearDownAll(() async => up?.kill());

  // The replica's first request, its schemas, to a stub that takes it and
  // never answers: given up at its bound -- the connection closed, where a
  // timeout alone left the socket open -- said as no answer (status 0), and
  // asked again after the backoff.
  test('a request with no answer is given up at its bound, its connection closed', () async {
    final stub = await Stub.start(null, (_, __, ___) => silent);
    final db = await openSyncedBounded(
        url: stub.url, shapes: [open], path: await scratch('silent'), request: bound, stream: long);
    try {
      bool schemas(Took t) => t.path == '/collections';
      final first = await stub.nth(schemas, 1);
      await first.closed.future.timeout(wait);
      await stub.nth(schemas, 2);
      expect((await db.replica!.refresh()).error?.status, 0);
    } finally {
      await db.close();
      await stub.close();
    }
  });

  // A stream whose head never comes, then one refused (503) whose body
  // stalls: each given up at the stream's bound, its connection closed, and
  // the stream opened again.
  test('a stream with no head, or a refusal whose body stalls, is opened again', () async {
    final stub =
        await Stub.start(up!.url, (_, path, nth) => !path.endsWith('/changes') ? forward : (nth == 2 ? 503 : silent));
    final db = await openSyncedBounded(
        url: stub.url, shapes: [open], path: await scratch('stream'), request: long, stream: bound);
    try {
      await (await stub.nth(changes, 1)).closed.future.timeout(wait);
      await (await stub.nth(changes, 2)).closed.future.timeout(wait);
      await stub.nth(changes, 3);
    } finally {
      await db.close();
      await stub.close();
    }
  });

  // The write's head comes and its body stalls: the request is given up at
  // its bound, its connection closed, as no answer (status 0), and the write
  // goes again under the same key, which lands it once. Unbounded, the body
  // held the write, and every write behind it, for good.
  test('a write whose answer stalls after its head goes again under its key', () async {
    final stub = await Stub.start(up!.url,
        (method, path, nth) => path.endsWith('/changes') ? silent : (method == 'POST' && nth == 1 ? 200 : forward));
    final db = await openSyncedBounded(
        url: stub.url, shapes: [open], path: await scratch('stall'), request: bound, stream: long);
    final failures = <int>[];
    final watching = db.replica!.statuses.listen((s) {
      if (s.error != null) failures.add(s.error!.status);
    });
    try {
      // The collection made from the server's schemas, the stream held.
      for (var i = 0;; i++) {
        try {
          await db.from('tasks').count();
          break;
        } on FennecException {
          if (i == 1000) fail('the replica never made its collection');
          await Future<void>.delayed(const Duration(milliseconds: 10));
        }
      }
      await db.from('tasks').insert({'key': 'd', 'title': 'four', 'status': 'open', 'priority': 2});
      bool posts(Took t) => t.method == 'POST';
      final first = await stub.nth(posts, 1);
      await first.closed.future.timeout(wait);
      final again = await stub.nth(posts, 2);
      expect(first.key, isNotNull);
      expect(again.key, first.key);
      await db.replica!.pushed().timeout(wait);
      expect(failures, contains(0));
      expect((await up!.run('get tasks where key = "d"')).rows, hasLength(1));
    } finally {
      await watching.cancel();
      await db.close();
      await stub.close();
    }
  });

  // `setOnline(false)` while a stream connects: the core cancels a stream
  // the transport has not registered yet. Once connected it is aborted
  // unsent, its connection closed -- opened anyway, it stayed open beside
  // the one `setOnline(true)` opens, the keepalive holding the radio.
  test('a stream cancelled while it connects is never sent', () async {
    final stub = await Stub.start(up!.url, (_, path, __) => path.endsWith('/changes') ? silent : forward);
    final gate = await _Gate.start();
    final db = await HttpOverrides.runWithHttpOverrides(
        () async => openSyncedBounded(
            url: stub.url, shapes: [open], path: await scratch('cancel'), request: long, stream: long),
        gate);
    try {
      await gate.reached.future.timeout(wait);
      db.replica!.setOnline(false);
      expect((await db.replica!.refresh()).state, SyncState.offline);
      gate.open.complete();
      // Connected, then let go without a byte sent.
      expect(await gate.closed.future.timeout(wait), isEmpty);
      db.replica!.setOnline(true);
      await stub.nth(changes, 1);
    } finally {
      await db.close();
      await stub.close();
      await gate.close();
    }
  });

  // A wait under way at the close ends refused, and every call after it is
  // refused at once, as the database's are -- each waited for good before.
  test('a replica used after its close is refused, none left waiting', () async {
    final stub = await Stub.start(null, (_, __, ___) => silent);
    final db = await openSyncedBounded(
        url: stub.url, shapes: [open], path: await scratch('closed'), request: long, stream: long);
    final replica = db.replica!;
    final waiting = expectLater(replica.ready().timeout(wait), misuse);
    await db.close();
    await waiting;
    await expectLater(replica.refresh().timeout(wait), misuse);
    await expectLater(replica.ready().timeout(wait), misuse);
    await expectLater(replica.pushed().timeout(wait), misuse);
    await stub.close();
  });
}

/// The first connection a stream's URL asks for held until [open]
/// completes, then made to a listener of its own, which says what it carried
/// once its client let it go ([closed]).
class _Gate extends HttpOverrides {
  final ServerSocket _sink;
  final reached = Completer<void>();
  final open = Completer<void>();
  final closed = Completer<List<int>>();

  _Gate._(this._sink) {
    _sink.listen((s) {
      final carried = <int>[];
      void done() {
        if (!closed.isCompleted) closed.complete(carried);
        s.destroy();
      }

      s.listen(carried.addAll, onDone: done, onError: (Object _) => done(), cancelOnError: true);
    });
  }

  static Future<_Gate> start() async => _Gate._(await ServerSocket.bind(InternetAddress.loopbackIPv4, 0));

  Future<void> close() => _sink.close();

  @override
  HttpClient createHttpClient(SecurityContext? context) => super.createHttpClient(context)
    ..connectionFactory = (uri, proxyHost, proxyPort) async {
      if (!uri.path.endsWith('/changes') || reached.isCompleted) return Socket.startConnect(uri.host, uri.port);
      reached.complete();
      await open.future;
      return Socket.startConnect(InternetAddress.loopbackIPv4, _sink.port);
    };
}
