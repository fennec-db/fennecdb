# Changelog

## Unreleased

Changed before 1.0, which freezes the API:

- `Fennec.lives`, `Fennec.writing` and `Fennec.runQuiet`, which the package
  kept for itself, are no longer members of it: a live query is `live` or
  `liveText`, a statement `run`.

Fixed:

- A token is read without the white space around it, as a file read whole
  ends in a line break: `HttpClient` threw a `FormatException` that said all
  of it. One no request carries, with a control character inside it or a
  letter outside ASCII, throws a `FennecException` of `FennecCode.misuse`
  where it is given, which names the token and never shows it; a
  `tokenProvider`'s is an ask that failed.
- A write sent again under its idempotency key whose first answer was more
  than the 64 KB the server keeps says so: a `batch` in `BatchAnswer.note`,
  beside its empty results, and a statement by an exception whose `status`
  is 200, as it landed and its rows are not kept. Both were silent.
- A row an update or a delete changed on the device and the server did not
  write -- a policy that shows a row and does not let it be written filters
  it out, and refuses nothing -- is as it was once the server answers. It
  stayed changed, or gone, until the replica's next whole seed. Nobody is
  told of a refusal, as there is none; `require: 1` asks for one.
- The row of an insert the server answered and then lost to a power loss goes
  as the server sends its rows anew. It stayed until the server had made as
  many changes as it lost.

## 1.0.0-rc.1

The release notes: https://github.com/fennec-db/fennecdb/releases/tag/v1.0.0-rc.1

Fixed:

- A replica's requests and streams are bounded in time: 30 s for each
  64 KiB of a request's body to go, for its answer's head once the body
  went and for each piece of the answer, 90 s for a stream's head and
  pieces; a large write over a slow uplink is bounded by its progress, not
  its length. Past a bound the request is aborted and its connection
  closed; a write goes again under its key, a stream opens again from its
  cursor. A proxy that took a write and never answered held it, and every
  write behind it, until the app went offline and online again.
- `setOnline(false)` while a stream connects closes it as it connects,
  where it opened anyway and stayed open beside the next.
- A call after `close()` -- `changes`, `sync`, `flush`, `checkpoint`,
  `warm`, `replica.refresh()`, `ready()`, `pushed()`, a live query listened
  to -- throws a `FennecException` of `FennecCode.misuse`, as `run` does,
  where it waited for good; so does a `ready()` or `pushed()` waiting at
  the close.

Changed before 1.0, which freezes the API:

- `tokenProvider` is handed a `TokenRefusal` -- `errorCode`, `expired`,
  `hadToken`, `attempt` -- and a function of no argument is no longer taken:
  write `(_) => refresh()` where the provider reads none of it.
- A 401 never asks the app to sign out: the provider asks its issuer for a
  fresh token at every one, and signs out where the issuer refuses. Where
  the token handed over is refused too (`attempt` past 1), the sync asks
  again after 1 s doubling to 60 s; an expiry of the token the server took
  last, or of the first handed over since, starts the count at 1 again, and
  only a 2xx to the token held, or a stream that opens, resets it.
- `resume()` and `setOnline(true)` ask again for a token a provider that
  failed did not hand over -- never while it is still at work: a provider
  is called once at a time. A provider that fails, or hands over an empty
  token, is told in `replica.status` (`token` `TokenStage.failed`, the
  error "the token provider failed: …"), where it was swallowed; an empty
  token is no longer handed to the server as none.
- `SyncStatus.token`, a `TokenWait` -- its `TokenStage` and the
  `TokenRefusal` -- says what the sync waits on a token for while it does,
  `SyncFailure.errorCode` the code a 401 named, and
  `FennecException.errorCode` is a refusal's code.
- A replica is one account's: its file's path names the account, and it is
  never opened for another.

## 0.2.0

The release notes: https://github.com/fennec-db/fennecdb/releases/tag/v0.2.0

## 0.1.12

The release notes: https://github.com/fenecdb/fenecdb/releases/tag/v0.1.12

## 0.1.11

The release notes: https://github.com/fenecdb/fenecdb/releases/tag/v0.1.11

## 0.1.10

The release notes: https://github.com/fenecdb/fenecdb/releases/tag/v0.1.10

## 0.1.9

The release notes: https://github.com/fenecdb/fenecdb/releases/tag/v0.1.9

## 0.1.8

The release notes: https://github.com/fenecdb/fenecdb/releases/tag/v0.1.8

## 0.1.7

The first release: a database in a file through the native library, FenecQL
and the query builder, live queries as Streams.
