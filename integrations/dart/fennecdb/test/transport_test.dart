// The replica's transport against a stub on loopback, port 0, in front of a
// real fennec-server (the binary `make dart-test` builds; FENNEC_SERVER names
// another): a request or a stream with no head, a write whose body stalls
// after its head, a write sent over an uplink slower than its bound, or one
// that stops, an answer that never ends, a stream cancelled while it
// connects, and a replica used after its database closed. The bounds are
// shortened (`openSyncedBounded`) to be met in milliseconds and kilobytes;
// every wait is for an event, bounded by [wait].
import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math';
import 'dart:typed_data';

import 'package:fennecdb/fennecdb.dart';
import 'package:fennecdb/src/fennec.dart' show openSyncedBounded;
import 'package:test/test.dart';

/// The bound a test meets, and the one it does not.
const bound = Duration(milliseconds: 400), long = Duration(seconds: 60);

/// The bound a write over [_Uplink] meets: a piece of 64 KiB takes it 125 ms.
const second = Duration(seconds: 1);

const mebibyte = 1 << 20;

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

/// A request as the stub took it, and, held or cut, when its client closed
/// it.
class Took {
  final String method, path;
  final String? key;
  final _watch = Stopwatch()..start();
  final closed = Completer<Duration>();

  /// Its body cut short by its client.
  var cut = false;
  Took(this.method, this.path, this.key);

  void _closed() {
    if (!closed.isCompleted) closed.complete(_watch.elapsed);
  }
}

/// What the stub does with a request: sends it on to the server, holds it
/// with no answer, answers 200 or 503 with a body that never ends, or
/// answers a head of that status and holds the body.
const forward = -1, silent = 0, flood = -2, floodRefused = -3;

/// The figure a test's answers are held to, as `answer`.
const figure = 64 * 1024;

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
    final t = Took(r.method, r.uri.path, r.headers.value('idempotency-key'));
    final List<int> body;
    try {
      body = await r.fold<List<int>>(<int>[], (all, piece) => all..addAll(piece));
    } on Exception {
      took.add(t..cut = true);
      _arrived.add(t);
      t._closed();
      return;
    }
    final nth = took.where((o) => o.method == t.method && o.path == t.path).length + 1;
    took.add(t);
    _arrived.add(t);
    final act = _act(t.method, t.path, nth);
    if (act == forward) return _forward(r, body);
    if (act == flood || act == floodRefused) return _flood(r, t, act == flood ? 200 : 503);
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

  /// An answer of [status] whose body never ends: written until its client
  /// lets the connection go, or past four mebibytes, far past [figure].
  Future<void> _flood(HttpRequest r, Took t, int status) async {
    final s = await r.response.detachSocket(writeHeaders: false);
    _held.add(s);
    s.listen((_) {}, onDone: t._closed, onError: (Object _) => t._closed(), cancelOnError: true);
    s.add(utf8.encode('HTTP/1.1 $status Flood\r\ncontent-type: application/json\r\nconnection: close\r\n\r\n'));
    final piece = Uint8List(16 * 1024)..fillRange(0, 16 * 1024, 0x78);
    for (var sent = 0; sent < 4 * mebibyte && !t.closed.isCompleted; sent += piece.length) {
      try {
        s.add(piece);
        await s.flush();
      } on Object {
        return;
      }
    }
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

/// Once the replica made its collection from the server's schemas.
Future<void> made(Fennec db) async {
  for (var i = 0;; i++) {
    try {
      await db.from('tasks').count();
      return;
    } on FennecException {
      if (i == 1000) fail('the replica never made its collection');
      await Future<void>.delayed(const Duration(milliseconds: 10));
    }
  }
}

bool posts(Took t) => t.method == 'POST';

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
      await made(db);
      await db.from('tasks').insert({'key': 'd', 'title': 'four', 'status': 'open', 'priority': 2});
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

  // A write of a mebibyte over an uplink of 512 KiB a second, two of its
  // bounds to go: each piece goes well within the bound and the head's comes
  // once the last went, so it lands on its first try. Bounded whole, it was
  // cut on every try and never landed while the uplink stayed slow.
  test('a write slower to send than its bound, still going, lands on its first try', () async {
    final stub = await Stub.start(up!.url, (_, path, __) => path.endsWith('/changes') ? silent : forward);
    final db = await HttpOverrides.runWithHttpOverrides(
        () async => openSyncedBounded(
            url: stub.url, shapes: [open], path: await scratch('uplink'), request: second, stream: long),
        _Uplink(512 * 1024));
    try {
      await made(db);
      await db.from('tasks').insert({'key': 'e', 'title': 'x' * mebibyte, 'status': 'open', 'priority': 3});
      await db.replica!.pushed().timeout(wait);
      expect((await stub.nth(posts, 1)).cut, isFalse);
      expect((await up!.run('get tasks where key = "e"')).rows, hasLength(1));
    } finally {
      await db.close();
      await stub.close();
    }
  });

  // The write's uplink stops after a quarter of its body: the piece it holds
  // is given up at the bound, the connection closed, and the write goes
  // again under its key.
  test('a write whose sending stops is given up at its bound and goes again', () async {
    final stub = await Stub.start(up!.url, (_, path, __) => path.endsWith('/changes') ? silent : forward);
    final db = await HttpOverrides.runWithHttpOverrides(
        () async => openSyncedBounded(
            url: stub.url, shapes: [open], path: await scratch('stopped'), request: second, stream: long),
        _Uplink(512 * 1024, stop: mebibyte ~/ 4));
    try {
      await made(db);
      await db.from('tasks').insert({'key': 'f', 'title': 'x' * mebibyte, 'status': 'open', 'priority': 3});
      final first = await stub.nth(posts, 1);
      expect(first.cut, isTrue);
      final again = await stub.nth(posts, 2);
      expect(again.key, first.key);
      await db.replica!.pushed().timeout(wait);
      expect((await up!.run('get tasks where key = "f"')).rows, hasLength(1));
    } finally {
      await db.close();
      await stub.close();
    }
  });

  // The schemas' answer and a stream's refusal each go on past the figure:
  // given up there, the connection closed, as no answer naming the figure,
  // and asked again -- read whole, a body that never ended grew until the
  // app ran out of memory.
  test('an answer or a refusal past the figure is given up, its connection closed, and asked again', () async {
    final stub = await Stub.start(up!.url, (_, path, nth) {
      if (path == '/collections') return nth == 1 ? flood : forward;
      return nth == 1 ? floodRefused : silent;
    });
    final db = await openSyncedBounded(
        url: stub.url, shapes: [open], path: await scratch('flood'), request: long, stream: long, answer: figure);
    final said = <String>[];
    final watching = db.replica!.statuses.listen((s) {
      if (s.error != null) said.add(s.error!.message);
    });
    try {
      bool schemas(Took t) => t.path == '/collections';
      await (await stub.nth(schemas, 1)).closed.future.timeout(wait);
      await stub.nth(schemas, 2);
      await (await stub.nth(changes, 1)).closed.future.timeout(wait);
      await stub.nth(changes, 2);
      expect(said.where((m) => m.contains('an answer past 128 MiB')), hasLength(greaterThanOrEqualTo(2)));
    } finally {
      await watching.cancel();
      await db.close();
      await stub.close();
    }
  });

  // A write answered past the figure is not answered: it goes again under
  // its key, which lands it once.
  test('a write answered past the figure goes again under its key', () async {
    final stub = await Stub.start(up!.url,
        (method, path, nth) => path.endsWith('/changes') ? silent : (method == 'POST' && nth == 1 ? flood : forward));
    final db = await openSyncedBounded(
        url: stub.url, shapes: [open], path: await scratch('flooded'), request: long, stream: long, answer: figure);
    try {
      await made(db);
      await db.from('tasks').insert({'key': 'g', 'title': 'seven', 'status': 'open', 'priority': 2});
      final first = await stub.nth(posts, 1);
      await first.closed.future.timeout(wait);
      final again = await stub.nth(posts, 2);
      expect(again.key, first.key);
      await db.replica!.pushed().timeout(wait);
      expect((await up!.run('get tasks where key = "g"')).rows, hasLength(1));
    } finally {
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

/// A slow uplink: each connection's request goes [rate] bytes a second, and
/// the first write's stops once [stop] bytes went, held until its client
/// lets the connection go.
class _Uplink extends HttpOverrides {
  final int rate;
  final int? stop;
  var _stopped = false;
  _Uplink(this.rate, {this.stop});

  @override
  HttpClient createHttpClient(SecurityContext? context) => super.createHttpClient(context)
    ..connectionFactory = (uri, proxyHost, proxyPort) async {
      final write = uri.path == '/query' || uri.path == '/batch';
      final halt = write && !_stopped ? stop : null;
      if (halt != null) _stopped = true;
      return ConnectionTask.fromSocket(Socket.connect(uri.host, uri.port).then((s) => _Paced(s, rate, halt)), () {});
    };
}

/// [_socket] with what is added to it paced at [_rate] bytes a second, and,
/// past [_halt] bytes, held until it is destroyed: the HTTP client waits on
/// [addStream] as it waits on a socket the network drains.
class _Paced extends Stream<Uint8List> implements Socket {
  final Socket _socket;
  final int _rate;
  final int? _halt;
  final _gone = Completer<void>();
  var _sent = 0;
  _Paced(this._socket, this._rate, this._halt);

  @override
  Future<void> addStream(Stream<List<int>> stream) async {
    const step = 16 * 1024;
    await for (final chunk in stream) {
      for (var at = 0; at < chunk.length; at += step) {
        if (_halt != null && _sent >= _halt) await _gone.future;
        if (_gone.isCompleted) return;
        final end = min(at + step, chunk.length);
        _socket.add(chunk.sublist(at, end));
        _sent += end - at;
        await Future<void>.delayed(Duration(microseconds: (end - at) * 1000000 ~/ _rate));
      }
    }
  }

  @override
  void destroy() {
    if (!_gone.isCompleted) _gone.complete();
    _socket.destroy();
  }

  @override
  StreamSubscription<Uint8List> listen(void Function(Uint8List)? onData,
          {Function? onError, void Function()? onDone, bool? cancelOnError}) =>
      _socket.listen(onData, onError: onError, onDone: onDone, cancelOnError: cancelOnError);
  @override
  Encoding get encoding => _socket.encoding;
  @override
  set encoding(Encoding value) => _socket.encoding = value;
  @override
  void write(Object? object) => _socket.write(object);
  @override
  void writeln([Object? object = '']) => _socket.writeln(object);
  @override
  void writeCharCode(int charCode) => _socket.writeCharCode(charCode);
  @override
  void writeAll(Iterable<Object?> objects, [String separator = '']) => _socket.writeAll(objects, separator);
  @override
  void add(List<int> data) => _socket.add(data);
  @override
  void addError(Object error, [StackTrace? stackTrace]) => _socket.addError(error, stackTrace);
  @override
  Future<void> flush() => _socket.flush();
  @override
  Future<void> close() => _socket.close();
  @override
  Future<void> get done => _socket.done;
  @override
  int get port => _socket.port;
  @override
  InternetAddress get address => _socket.address;
  @override
  InternetAddress get remoteAddress => _socket.remoteAddress;
  @override
  int get remotePort => _socket.remotePort;
  @override
  bool setOption(SocketOption option, bool enabled) => _socket.setOption(option, enabled);
  @override
  Uint8List getRawOption(RawSocketOption option) => _socket.getRawOption(option);
  @override
  void setRawOption(RawSocketOption option) => _socket.setRawOption(option);
}
