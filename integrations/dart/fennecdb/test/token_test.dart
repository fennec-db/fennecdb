// A token as a connection's and a replica's requests carry it: without the
// white space around it, as a file read whole ends in a line break, and
// refused where it is given, never shown, where no request carries it.
// `HttpClient` threw such a token, all of it, a good one among them. Against
// a scripted server ([Stub]) and a real one ([Server]).
import 'package:fennecdb/fennecdb.dart';
import 'package:test/test.dart';

import 'retry_test.dart' show Stub;
import 'sync_test.dart' show Server, eventually, open, scratch;

const control = 'the token holds a line break or another control character, which no request can send';
const letter = 'the token holds a letter outside ASCII, which HttpClient cannot send';

/// Refused as a misuse in [words], and nothing of the token in the error.
Matcher refused(String words) => throwsA(isA<FennecException>()
    .having((e) => e.code, 'code', FennecCode.misuse)
    .having((e) => e.message, 'message', words)
    .having((e) => '$e', 'text', isNot(matches('s3c|r3t'))));

void main() {
  test('the white space around a token is none of it', () async {
    final s = await Stub.start([]);
    addTearDown(s.close);
    const plain = 'Bearer s3cr3t';
    for (final (token, want) in [
      ('s3cr3t', plain),
      ('s3cr3t\n', plain),
      ('s3cr3t\r\n', plain),
      (' \t\f s3cr3t \n\n', plain),
      // White space inside is the token's own.
      ('two\twords here', 'Bearer two\twords here'),
      // None, as an empty one is none.
      ('\n', null),
      (' \r\n', null),
      ('', null),
      (null, null),
    ]) {
      s.seen.clear();
      final db = Fennec.connect(s.url, token: token);
      await db.query('get t');
      await db.withIdempotencyKey('k').batch([(text: 'put t {n: 1}', params: [])]);
      db.token = 'another';
      db.token = token;
      await db.from('t').rows();
      expect([for (final r in s.seen) r.head['authorization']], [want, want, want], reason: '$token');
      db.close();
    }
  });

  test('a token no request carries is refused where it is given, and never shown', () async {
    final s = await Stub.start([]);
    addTearDown(s.close);
    final held = Fennec.connect(s.url, token: 'held');
    for (final (token, words) in [
      ('s3cr3t\nof two lines', control),
      ('s3c\rr3t', control),
      ('s3c\x00r3t', control),
      ('s3c\x1br3t', control),
      ('s3cr3t\x7f', control),
      ('s3cr3t-é', letter),
      ('s3cr3t-ş', letter),
      ('s3cr3t\u00a0', letter),
    ]) {
      expect(() => Fennec.connect(s.url, token: token), refused(words));
      expect(() => held.token = token, refused(words));
    }
    // Refused, the one held goes on.
    await held.query('get t');
    expect([for (final r in s.seen) r.head['authorization']], ['Bearer held']);
    held.close();
  });

  test('a replica reads each token it is handed so', () async {
    final s = await Server.start('token-space', token: 's3cr3t');
    addTearDown(s.kill);
    final bad = await scratch('token-bad');
    await expectLater(Fennec.openSynced(url: s.url, token: 's3c\nr3t', shapes: [open], path: bad), refused(control));
    final given =
        await Fennec.openSynced(url: s.url, token: 's3cr3t\r\n', shapes: [open], path: await scratch('token-space'));
    await given.replica!.ready();
    expect((await given.replica!.remote.query('get tasks')).length, 3);
    // The app's own: refused by a throw, the one held going on.
    expect(() => given.replica!.setToken('s3c\nr3t'), refused(control));
    await given.from('tasks').insert({'title': 'under the one held', 'status': 'open'});
    await given.replica!.pushed();
    expect((await s.run('get tasks where title = "under the one held"')).rows.length, 1);
    await given.close();

    // The provider's: one no request carries is an ask that failed, told as
    // one, and so is white space alone; asked again, the one read whole from
    // a file goes on.
    final hands = ['s3c\nr3t', ' \n', '\ts3cr3t\n'];
    final db = await Fennec.openSynced(
        url: s.url,
        shapes: [open],
        path: await scratch('token-provided'),
        tokenProvider: (_) async => hands.removeAt(0));
    for (final (left, why) in [(2, control), (1, 'it handed over no token')]) {
      await eventually('the ask that failed',
          () async => hands.length == left && (await db.replica!.refresh()).token?.stage == TokenStage.failed);
      final error = '${db.replica!.status.error}';
      expect(error, contains('the token provider failed: $why'));
      expect(error, isNot(matches('s3c|r3t')));
      db.replica!.resume();
    }
    await db.replica!.ready();
    expect((await db.replica!.refresh()).error, isNull);
    await db.close();
  });
}
