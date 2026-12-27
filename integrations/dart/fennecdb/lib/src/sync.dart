part of 'fennec.dart';

/// The rows of one collection a replica keeps: a filter the server applies,
/// in the JS sync layer's form -- `{'status': 'open', 'priority': {'gte': 3}}`
/// -- the fields it carries, and the business key an optimistic insert is
/// matched with the server's copy by (a `text @hash` field).
class Shape {
  final String collection;
  final Map<String, Object?>? where;
  final List<String>? select;
  final String? key;

  const Shape(this.collection, {this.where, this.select, this.key});

  Map<String, Object?> _json() => {
        'collection': collection,
        if (where != null) 'where': normalize(where),
        if (select != null) 'select': select,
        if (key != null) 'key': key,
      };
}

/// Where a replica stands with its server.
enum SyncState {
  /// Every shape's stream is open and seeded.
  online,

  /// The server cannot be reached, or the app said the network is gone.
  offline,

  /// Connecting, seeding, or sending the writes left from before.
  catchingUp,
}

/// An error, and its HTTP status (0: the network, or the replica).
class SyncFailure {
  final String message;
  final int status;

  /// The tenant's quota the server named, null for none: a stream refused
  /// by the quota of `streams` leaves the replica offline as the network
  /// does, and this tells the two apart.
  final String? quota;

  /// The code a 401 the sync waits on for a token named (the server's
  /// body's `code`, [TokenRefusal.errorCode]), null for none:
  /// `token_expired` where the token's `exp` passed.
  final String? errorCode;
  const SyncFailure(this.message, this.status, [this.quota, this.errorCode]);
  @override
  String toString() =>
      'SyncFailure($status${quota == null ? '' : ', $quota'}${errorCode == null ? '' : ', $errorCode'}): $message';
}

/// Why a replica asks its `tokenProvider` for a token: the server answered
/// 401, and nothing is sent until one is handed over.
///
/// Ask the issuer for a fresh token at every one, whatever the code --
/// forcing a refresh at [expired], where a cached token is the one refused
/// -- and the sync goes on where it stopped. A 401 alone is never a
/// sign-out: the server keeps no list of revoked tokens, so only the issuer
/// knows a session ended; sign out where it refuses to issue one. A replica
/// belongs to one account: its file's path names the account, and it is
/// never opened for another. Signing out keeps it, for that account's next
/// sign-in to send its `pending` writes.
class TokenRefusal {
  /// The code the server named beside its words (its body's `code`), null
  /// for none: `token_expired` where the token's `exp` passed. A later
  /// server may name others; a 401 naming none is no sign-out by itself.
  final String? errorCode;

  /// Whether the refused request carried a token: false for one sent before
  /// any was handed over.
  final bool hadToken;

  /// How many times in a row the provider is asked since the server last
  /// took the token held: 1, then 2 and on where the token handed over at
  /// the last ask was refused too -- asked after 1 s doubling to 60 s, since
  /// one minted again at once is refused for what minting does not change
  /// (a key the server has not fetched yet, an `nbf` its clock has not
  /// reached). An expiry starts it at 1 again. No reason to sign out.
  final int attempt;

  const TokenRefusal({this.errorCode, this.hadToken = true, this.attempt = 1});

  /// The code fennec-server tells a token past its `exp` by.
  static const tokenExpired = 'token_expired';

  /// The token's `exp` passed ([errorCode] is `token_expired`): refresh it,
  /// and the sync goes on.
  bool get expired => errorCode == tokenExpired;

  @override
  bool operator ==(Object other) =>
      other is TokenRefusal && other.errorCode == errorCode && other.hadToken == hadToken && other.attempt == attempt;

  @override
  int get hashCode => Object.hash(errorCode, hadToken, attempt);

  @override
  String toString() => 'TokenRefusal(errorCode: $errorCode, hadToken: $hadToken, attempt: $attempt)';
}

/// Where the ask for a token a replica waits on stands ([TokenWait.stage]).
enum TokenStage {
  /// The token handed over was refused too: the provider is asked after a
  /// wait, 1 s doubling to 60 s.
  delayed,

  /// The provider is asked -- with none, the app is -- and no token has
  /// come.
  asked,

  /// The provider threw or handed over none: `resume()` or
  /// `setOnline(true)` asks it again.
  failed,
}

/// A token a replica waits on, as its status says it ([SyncStatus.token]):
/// for an app that hands its tokens over with `setToken` -- which acts at
/// [TokenStage.asked] -- and for one that shows where its provider stands.
class TokenWait {
  final TokenStage stage;

  /// What the provider was handed -- or, [TokenStage.delayed], will be.
  final TokenRefusal refusal;

  const TokenWait(this.stage, this.refusal);

  @override
  bool operator ==(Object other) => other is TokenWait && other.stage == stage && other.refusal == refusal;

  @override
  int get hashCode => Object.hash(stage, refusal);

  @override
  String toString() => 'TokenWait($stage, $refusal)';
}

class ShapeState {
  final String collection;
  final int cursor;
  final bool seeded;
  final bool connected;
  const ShapeState(this.collection, this.cursor, this.seeded, this.connected);
}

class SyncStatus {
  final SyncState state;

  /// Writes the server has not answered.
  final int pending;

  /// The last error: a connection's until it is back, a refused write's
  /// until the next -- the token's while one is wanted, whatever else
  /// failed since (a stream that ended, as streams end offline). With none
  /// of these, why the server's schema was not read, or a collection not made
  /// of it, until one is; or what one is kept without.
  final SyncFailure? error;
  final List<ShapeState> shapes;

  /// The token the sync waits on, null while it waits on none: nothing is
  /// sent meanwhile.
  final TokenWait? token;

  const SyncStatus(this.state, this.pending, this.error, this.shapes, [this.token]);

  /// Whether every shape has had its seed.
  bool get seeded => shapes.isNotEmpty && shapes.every((s) => s.seeded);

  static const _starting = SyncStatus(SyncState.catchingUp, 0, null, []);

  static SyncStatus _of(Map<String, Object?> v) {
    final e = v['error'] as Map<String, Object?>?;
    final t = v['token'] as Map<String, Object?>?;
    final stage = switch (t?['stage']) {
      'delayed' => TokenStage.delayed,
      'asked' => TokenStage.asked,
      'failed' => TokenStage.failed,
      _ => null,
    };
    return SyncStatus(
      switch (v['state']) {
        'online' => SyncState.online,
        'offline' => SyncState.offline,
        _ => SyncState.catchingUp,
      },
      v['pending'] as int? ?? 0,
      e == null
          ? null
          : SyncFailure(
              e['message'] as String? ?? '', e['status'] as int? ?? 0, e['quota'] as String?, e['code'] as String?),
      [
        for (final s in (v['shapes'] as List? ?? const []).cast<Map<String, Object?>>())
          ShapeState(s['collection'] as String, s['cursor'] as int, s['seeded'] == true, s['connected'] == true),
      ],
      t == null || stage == null
          ? null
          : TokenWait(
              stage,
              TokenRefusal(
                  errorCode: t['code'] as String?,
                  hadToken: t['had_token'] as bool? ?? true,
                  attempt: t['attempt'] as int? ?? 1)),
    );
  }
}

/// A write the server refused: it was put back on the replica.
class Refusal {
  final int status;
  final String message;

  /// The statement's text, as it was run.
  final String query;

  /// The tenant's quota that refused it -- "bytes" or "rows", a 507 --
  /// null for any other refusal: room is made by deleting, and the writes
  /// behind it went on. A string later releases may add to.
  final String? quota;

  /// What the write's `require n else '<reason>'` said, where one refused
  /// it (a 412): the app says "the seat was taken" rather than "refused".
  /// Null where the statement gave none.
  final String? reason;
  const Refusal(this.status, this.message, this.query, [this.quota, this.reason]);
}

const _kPoll = 0, _kResponse = 1, _kOpened = 2, _kBytes = 3, _kClosed = 4, _kTimer = 5, _kSignal = 6;

/// A replica's sync with its server: its status, its token, and the network
/// as the app sees it. The engine is told of what happens one thing at a
/// time, in order (a chain of futures), so a stream's pieces arrive as they
/// came and an action is never performed before the one it cancels.
class Replica {
  final Fennec _db;
  final String _url;
  String? _token;
  final Future<String> Function(TokenRefusal refusal)? _provider;
  final HttpClient _client = HttpClient()..connectionTimeout = const Duration(seconds: 10);

  /// How long a request waits for each piece of its body to go, its
  /// answer's head once the body went and each piece of the answer (30 s,
  /// Kotlin's), and a stream for its head and each piece (90 s: the server's
  /// keepalive comes every 20 s). Past either the request is aborted, its
  /// connection closed: a write goes again under its key, a stream opens
  /// again from its cursor.
  final Duration _requestBound, _streamBound;

  /// The most of one answer taken, a request's or a refused stream's:
  /// [_answerMost], the tests' shorter.
  final int _most;
  final _requests = <int, HttpClientRequest>{};
  final _streams = <int, StreamSubscription<List<int>>>{};

  /// Streams connecting, which a cancel takes out of here: connected, one
  /// cancelled meanwhile is aborted unsent.
  final _opening = <int>{};
  final _statuses = StreamController<SyncStatus>.broadcast();
  final _refusals = StreamController<Refusal>.broadcast();
  var _status = SyncStatus._starting;
  Future<void> _chain = Future.value();
  var _stopped = false;

  /// The provider is at work, in the chain's order: one call is out at a
  /// time.
  var _providing = false;

  Replica._(this._db, String url, this._token, this._provider, this._requestBound, this._streamBound,
      [this._most = _answerMost])
      : _url = url.endsWith('/') ? url.substring(0, url.length - 1) : url;

  /// The status the sync last gave, which never waits.
  SyncStatus get status => _status;

  /// The status at every change.
  Stream<SyncStatus> get statuses => _statuses.stream;

  /// The writes the server refused, each put back on the replica.
  Stream<Refusal> get refusals => _refusals.stream;

  /// The status once everything told the sync before this call is in it --
  /// a write just made among its pending ones. Refused once the database
  /// was closed, as its calls are.
  Future<SyncStatus> refresh() async {
    if (_db._closed) throw FennecException(FennecCode.misuse, 'the database was closed');
    return _serial(() async {
      await _reload();
      return _status;
    });
  }

  /// Completes once every shape has had its seed: at once for a replica
  /// opened again, which resumes where it stopped.
  Future<void> ready() => _until((s) => s.seeded);

  /// Completes once the server has answered every write made so far.
  Future<void> pushed() => _until((s) => s.pending == 0);

  Future<void> _until(bool Function(SyncStatus) done) async {
    // The statuses end at the close: a wait under way ends refused, as a
    // call made after it is, not with an empty stream's StateError. Its
    // error is ignored where nothing awaits it -- the status was already
    // there, or the close came first -- and still reaches an await.
    final wait = statuses.firstWhere(done,
        orElse: () => throw FennecException(FennecCode.misuse, 'the database was closed'))
      ..ignore();
    if (done(await refresh())) return;
    await wait;
  }

  /// A fresh token of the replica's account, for the requests and streams
  /// from here on: what a `401` stopped goes on, whatever the status's
  /// `token` says -- a provider that never returned among them, called no
  /// second time meanwhile. Another account's is not taken: nothing is sent
  /// under it and the status's error says so, its `token`
  /// [TokenStage.failed] where one was wanted. Another account closes this
  /// replica and opens its own file. One no request carries throws
  /// ([Fennec.connect]), the token held kept.
  void setToken(String token) {
    _token = carried(token);
    _signalJson({'token': _token ?? ''});
  }

  /// The network as the platform sees it (connectivity_plus, say): offline
  /// closes the streams and sends nothing; online comes back at once, the
  /// backoff forgotten, and asks the provider again for a token it did not
  /// hand over -- it threw, its issuer out of reach -- but not while it is
  /// still at work, nor before the wait the server's refusal of the last one
  /// began.
  void setOnline(bool online) => _signalJson({'online': online});

  /// What an app calls as it is resumed (`AppLifecycleState.resumed`): the
  /// streams a pause cut are opened again at once, from their cursors, and a
  /// provider that failed is asked for a token again.
  void resume() => setOnline(true);

  /// The server itself, for what the replica does not hold.
  FennecRemote get remote => FennecRemote(_url, token: _token);

  // ---------------------------------------------------------- the engine

  Future<T> _serial<T>(Future<T> Function() f) {
    final next = _chain.then((_) => f());
    _chain = next.then((_) {}, onError: (_) {});
    return next;
  }

  void _poll() {
    if (!_stopped) _serial(() => _feed(_kPoll, 0));
  }

  Future<void> _stop() async {
    if (_stopped) return;
    await _serial(() => _feed(_kSignal, 0, bytes: utf8.encode('{"stop":true}')));
    _stopped = true;
    for (final s in _streams.values) {
      await s.cancel();
    }
    for (final r in _requests.values) {
      r.abort();
    }
    _streams.clear();
    _requests.clear();
    _client.close(force: true);
    // Not waited for: done once every listener has had its end, which an app
    // closing from its own `await for`, or one that paused, never has.
    _statuses.close();
    _refusals.close();
  }

  void _signalJson(Map<String, Object?> fields) {
    if (!_stopped) _serial(() => _feed(_kSignal, 0, bytes: utf8.encode(jsonEncode(fields))));
  }

  Future<void> _feed(int kind, int id, {int status = 0, int seq = 0, List<int>? bytes}) async {
    if (_stopped) return;
    final (code, text) = await _db._worker.call('syncFeed', [
      _db._handle,
      kind,
      id,
      status,
      seq,
      bytes == null ? null : (bytes is Uint8List ? bytes : Uint8List.fromList(bytes)),
    ]);
    if (code == 0) await _perform(text);
  }

  Future<void> _perform(String json) async {
    final actions = (jsonDecode(json) as List).cast<Map<String, Object?>>();
    for (final a in actions) {
      final id = a['id'] as int? ?? 0;
      switch (a['do']) {
        case 'request':
          _request(id, a);
        case 'stream':
          _stream(id, a);
        case 'cancel':
          _opening.remove(id);
          _streams.remove(id)?.cancel();
          _requests.remove(id)?.abort();
        case 'wait':
          Timer(Duration(milliseconds: a['ms'] as int), () {
            if (!_stopped) _serial(() => _feed(_kTimer, id));
          });
        case 'token':
          // Why the core asks: the code the 401 named, whether the refused
          // request carried a token, and the asks in a row. One call out at
          // a time: asked again while at work -- the app's own `setToken`
          // went on and was refused meanwhile -- a provider would mint twice
          // for one refusal, and the second token, coming late, end the wait
          // the first one's refusal began. Its answer answers this ask too.
          final p = _provider;
          if (p != null && !_providing) {
            _providing = true;
            final refusal = TokenRefusal(
                errorCode: a['code'] as String?,
                hadToken: a['had_token'] as bool? ?? true,
                attempt: a['attempt'] as int? ?? 1);
            // A provider that fails, even before it returns a future, hands
            // over nothing, and so does one whose token no request carries:
            // the core is told why, and `resume()` or `setOnline(true)` asks
            // it again.
            Future.sync(() => p(refusal)).then(carried).then((t) => _provided(t, 'it handed over no token'),
                onError: (Object e) => _provided(null, e is FennecException ? e.message : '$e'));
          }
        case 'changed':
          _db._lives.touch();
        case 'refused':
          if (!_refusals.isClosed) {
            _refusals.add(Refusal(a['status'] as int, a['message'] as String, a['query'] as String,
                a['quota'] as String?, a['reason'] as String?));
          }
        case 'status':
          await _reload();
      }
    }
  }

  /// The provider's answer: its token handed over, or the engine told none
  /// came and why (`{"token_failed":..}`), which the status's error says --
  /// `resume()` asks again. In the chain with the call's end, so an ask the
  /// engine makes before the answer reaches it is this call's.
  void _provided(String? token, String why) {
    if (token != null) _token = token;
    final bytes = utf8.encode(jsonEncode(token != null ? {'token': token} : {'token_failed': why}));
    if (_stopped) return;
    _serial(() {
      _providing = false;
      return _feed(_kSignal, 0, bytes: bytes);
    });
  }

  Future<void> _reload() async {
    final (code, text) = await _db._worker.call('syncStatus', [_db._handle]);
    if (code != 0) return;
    _status = SyncStatus._of(jsonDecode(text) as Map<String, Object?>);
    if (!_statuses.isClosed) _statuses.add(_status);
  }

  /// The body [a] carries, as it goes.
  static Uint8List? _bodyOf(Map<String, Object?> a) {
    final body = a['body'] as String?;
    return body == null ? null : utf8.encode(body);
  }

  /// The request [a] asks for, its headers set and [body]'s length, a body
  /// of one [_piece] or less added; [_send] sends a longer one. Returned as
  /// a record, the request and its body cost a request a microsecond.
  Future<HttpClientRequest> _open(Map<String, Object?> a, Uint8List? body) async {
    final req = await _client.openUrl(a['method'] as String? ?? 'GET', Uri.parse(a['url'] as String));
    (a['headers'] as Map<String, Object?>? ?? const {}).forEach((k, v) => req.headers.set(k, v as String));
    if (body != null) {
      // Sent with its length, which every hop takes: the global entry
      // refuses a body past a mebibyte without one.
      req.contentLength = body.length;
      if (body.length <= _piece) req.add(body);
    }
    return req;
  }

  /// The piece a body past it goes in: 64 KiB a bound, 30 s, is 17 kbit/s,
  /// under EDGE's uplink.
  static const _piece = 64 * 1024;

  /// [req] sent, [body] past a [_piece] with it, and its answer's head: such
  /// a body goes a piece at a time, each taken by the socket within [bound]
  /// of the one before, and the last goes with the close, the head within
  /// [bound] of it -- an upload is bounded by its progress, not its length,
  /// as Kotlin's `readTimeout` starts once its body is written. Bounded
  /// whole, a write slower to send than the bound was cut on every try and
  /// never landed. Past a bound the request is aborted, its connection
  /// closed: a timeout alone left the socket open until the server answered
  /// or the replica stopped.
  static Future<HttpClientResponse> _send(HttpClientRequest req, Uint8List? body, Duration bound) =>
      body != null && body.length > _piece ? _pieces(req, body, bound) : _within(req.close(), req, bound, 'no answer');

  static Future<HttpClientResponse> _pieces(HttpClientRequest req, Uint8List body, Duration bound) async {
    var at = 0;
    for (; body.length - at > _piece; at += _piece) {
      req.add(Uint8List.sublistView(body, at, at + _piece));
      // Beside the answer's future, which an abort -- the replica stopped --
      // ends at once: the flush it cut would wait out the bound.
      await _within(Future.any([req.flush(), req.done]), req, bound, 'no piece of the request sent');
    }
    req.add(Uint8List.sublistView(body, at));
    return _within(req.close(), req, bound, 'no answer');
  }

  /// [step] within [bound], or [req] aborted, saying [what] was not done.
  static Future<T> _within<T>(Future<T> step, HttpClientRequest req, Duration bound, String what) =>
      step.timeout(bound, onTimeout: () {
        final e = TimeoutException('$what within $bound', bound);
        req.abort(e);
        throw e;
      });

  /// [res]'s body, each piece within [bound] of the one before -- a gap, not
  /// the whole, as `FennecRemote` and Kotlin's `readTimeout` bound it -- and
  /// [most] bytes at most ([_answerMost]). Past either the read is
  /// cancelled, which closes the connection.
  static Future<List<int>> _body(HttpClientResponse res, Duration bound, int most) => res
          .timeout(bound,
              onTimeout: (sink) => sink.addError(TimeoutException('no piece of the answer within $bound', bound)))
          .fold<BytesBuilder>(BytesBuilder(copy: false), (all, piece) {
        if (all.length + piece.length > most) throw const HttpException(_answerPast);
        return all..add(piece);
      }).then((all) => all.takeBytes());

  /// A request, its answer handed on in turn: one with no head, or a body
  /// stalled, past [_requestBound] is status 0, which the core sends again
  /// under the write's key. Unbounded, a proxy that took a write and never
  /// answered held every write behind it, the core sending one at a time.
  void _request(int id, Map<String, Object?> a) {
    () async {
      var status = 0, seq = 0;
      List<int> body;
      try {
        final sent = _bodyOf(a);
        final req = await _open(a, sent);
        if (_stopped) {
          req.abort();
          return;
        }
        _requests[id] = req;
        final res = await _send(req, sent, _requestBound);
        status = res.statusCode;
        seq = int.tryParse(res.headers.value('fennec-seq') ?? '') ?? 0;
        body = await _body(res, _requestBound, _most);
      } catch (e) {
        status = 0;
        body = utf8.encode('$e');
      }
      _requests.remove(id);
      if (!_stopped) _serial(() => _feed(_kResponse, id, status: status, seq: seq, bytes: body));
    }();
  }

  /// A stream, each piece handed on in turn as it comes; its head, a
  /// refusal's body and each piece after bounded by [_streamBound].
  void _stream(int id, Map<String, Object?> a) {
    () async {
      // Marked before it connects: the core cancels a stream it dropped --
      // `setOnline(false)`, which an app calls as it leaves the screen --
      // and a cancel coming while this one connects finds it here.
      _opening.add(id);
      final Uint8List? sent;
      final HttpClientRequest req;
      try {
        sent = _bodyOf(a);
        req = await _open(a, sent);
      } catch (e) {
        if (_opening.remove(id) && !_stopped) _serial(() => _feed(_kClosed, id, bytes: utf8.encode('$e')));
        return;
      }
      // Cancelled while it connected, or the replica stopped: given up
      // unsent. Opened anyway, it was a stream the core no longer knew,
      // kept open by the keepalive beside the one opened in its place.
      if (!_opening.remove(id) || _stopped) {
        req.abort();
        return;
      }
      try {
        _requests[id] = req;
        final res = await _send(req, sent, _streamBound);
        _requests.remove(id);
        if (res.statusCode != 200) {
          final body = await _body(res, _streamBound, _most);
          _serial(() => _feed(_kOpened, id, status: res.statusCode, bytes: body));
          return;
        }
        _serial(() => _feed(_kOpened, id, status: 200));
        // The server's keepalive comes every 20 s: a silence past it is a
        // connection gone.
        _streams[id] = res.timeout(_streamBound).listen(
          (piece) => _serial(() => _feed(_kBytes, id, bytes: piece)),
          onError: (Object e) {
            _streams.remove(id)?.cancel();
            _serial(() => _feed(_kClosed, id, bytes: utf8.encode('$e')));
          },
          onDone: () {
            _streams.remove(id);
            _serial(() => _feed(_kClosed, id));
          },
          cancelOnError: true,
        );
      } catch (e) {
        _requests.remove(id);
        if (!_stopped) _serial(() => _feed(_kClosed, id, bytes: utf8.encode('$e')));
      }
    }();
  }
}

/// The most a replica takes of one answer -- a request's body, a refused
/// stream's -- 128 MiB, the native core's `ANSWER_MOST`, which holds a
/// stream's events to it: past it an answer is none, status 0, and a stream
/// refused so is opened again. The server's largest is under it; unbounded,
/// a broken or hostile server or a proxy's page grew one until the app ran
/// out of memory.
const _answerMost = 128 << 20;
const _answerPast = 'an answer past 128 MiB';

/// Opens [path] as a replica of [shapes], kept in step with the server at
/// [url] -- see [Fennec.openSynced].
Future<Fennec> _openSynced({
  required String url,
  String? token,
  required List<Shape> shapes,
  required String path,
  int flags = 0,
  Future<String> Function(TokenRefusal refusal)? tokenProvider,
  Duration request = const Duration(seconds: 30),
  Duration stream = const Duration(seconds: 90),
  int answer = _answerMost,
}) async {
  token = carried(token);
  final db = await Fennec.open(path, flags: flags);
  try {
    final r = Random.secure();
    final seed = List.generate(32, (_) => r.nextInt(16).toRadixString(16)).join();
    final config = jsonEncode({
      'url': url,
      if (token != null) 'token': token,
      'seed': seed,
      'shapes': [for (final s in shapes) s._json()],
    });
    final first = Fennec._answer(await db._worker.call('syncStart', [db._handle, config]));
    final replica = Replica._(db, url, token, tokenProvider, request, stream, answer);
    db._replica = replica;
    replica._serial(() => replica._perform(first));
    return db;
  } catch (_) {
    await db.close();
    rethrow;
  }
}

/// [Fennec.openSynced] with the transport's bounds given: [request] a
/// request's, [stream] a stream's, [answer] the bytes of an answer (its
/// refusal still naming 128 MiB). Not exported: the tests shorten them to
/// meet them in milliseconds and kilobytes.
Future<Fennec> openSyncedBounded({
  required String url,
  required List<Shape> shapes,
  required String path,
  required Duration request,
  required Duration stream,
  int answer = _answerMost,
}) =>
    _openSynced(url: url, shapes: shapes, path: path, request: request, stream: stream, answer: answer);
