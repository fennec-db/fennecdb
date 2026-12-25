"""AsyncClient against the same server: a statement, a batch, a refusal,
calls made at once over one client, and a connection the server closed."""

import asyncio

import pytest

from conftest import TOKEN, URL, fresh
from fennecdb import AsyncClient, FennecError
from test_client import NO_LIST


def run(coro):
    return asyncio.run(coro)


def test_a_statement_and_a_batch():
    async def go():
        async with AsyncClient(URL, TOKEN) as db:
            name = fresh("aclient")
            await db.query(f"create collection {name} (title text, n int)")
            try:
                assert await db.query(f"put {name} {{title: $1, n: $2}}", ["a", 1]) == {"affected": 1}
                out = await db.batch(
                    [
                        (f"put {name} {{title: $1, n: $2}}", ["b", 2]),
                        (f"get {name} select title where n >= $1 order n", [1]),
                    ]
                )
                assert out["ok"] == 2
                assert await db.query(f"get {name} select title order n") == [
                    {"title": "a"},
                    {"title": "b"},
                ]
            finally:
                await db.query(f"drop collection if exists {name}")

    run(go())


def test_a_refusal_says_why():
    async def go():
        async with AsyncClient(URL, TOKEN) as db:
            with pytest.raises(FennecError) as e:
                await db.query("get no_such_collection_here")
            assert e.value.status == 404
            with pytest.raises(FennecError) as e:
                await db.query("get x wher")
            assert e.value.status == 400
            # The connection goes on after a refusal.
            assert await db.query("collections") is not None

    run(go())


def test_an_idempotency_key_and_where_a_batch_stopped():
    async def go():
        async with AsyncClient(URL, TOKEN) as db:
            name = fresh("aidem")
            await db.query(f"create collection {name} (t text)")
            try:
                put = f"put {name} {{t: $1}}"
                keyed = db.with_idempotency_key(f"{name}-1")
                assert (await keyed.batch([(put, ["a"]), (put, ["b"])]))["ok"] == 2
                assert not db.replayed and db.seq
                assert (await keyed.batch([(put, ["a"]), (put, ["b"])]))["ok"] == 2
                assert db.replayed
                await db.query(put, ["c"], idempotency_key=f"{name}-2")
                await db.query(put, ["c"], idempotency_key=f"{name}-2")
                assert await db.query(f"get {name} count") == [{"count": 3}]
                # An empty key goes on, for the server to refuse.
                for sent in (db.query(put, ["d"], idempotency_key=""), db.batch([(put, ["d"])], idempotency_key="")):
                    with pytest.raises(FennecError, match="an Idempotency-Key is 1 to 255 bytes") as e:
                        await sent
                    assert e.value.status == 400
                # Nor is a bool one, `retried and key` where nothing was.
                for sent in (db.query(put, ["d"], idempotency_key=False), db.batch([(put, ["d"])], idempotency_key=False)):
                    with pytest.raises(TypeError, match="^an idempotency key is a text, not a bool: None is no key$"):
                        await sent
                assert await db.query(f"get {name} count") == [{"count": 3}]
                unmet = f"del {name} where t = $1 require 1 else 'no such t'"
                with pytest.raises(FennecError) as e:
                    await db.batch([(put, ["d"]), (unmet, ["none"])])
                assert (e.value.status, e.value.at, e.value.completed) == (412, 1, 0)
                assert e.value.reason == "no such t"
                assert await db.query(f"get {name} count") == [{"count": 3}]
            finally:
                await db.query(f"drop collection if exists {name}")

    run(go())


@pytest.mark.parametrize("params, what", NO_LIST, ids=[repr(p) for p, _ in NO_LIST])
def test_a_statement_s_parameters_are_a_list(params, what):
    async def go():
        async with AsyncClient(URL, TOKEN) as db:
            words = f"^params is a list of values, not {what}: one value is \\[value\\]$"
            with pytest.raises(TypeError, match=words):
                await db.query("get x where owner != $1", params)
            with pytest.raises(TypeError, match=words):
                await db.batch([("collections", []), ("del x where owner != $1", params)])
            # Nothing was sent: no connection was opened.
            assert db._s.conn is None

    run(go())


def test_calls_at_once_over_one_client_and_a_closed_connection():
    async def go():
        async with AsyncClient(URL, TOKEN) as db:
            name = fresh("aconc")
            await db.query(f"create collection {name} (n int)")
            try:
                await asyncio.gather(*(db.query(f"put {name} {{n: $1}}", [i]) for i in range(50)))
                assert await db.query(f"get {name} count") == [{"count": 50}]
                # The server's side of the kept connection gone: the next call
                # opens another.
                _, writer = db._s.conn
                writer.close()
                assert await db.query(f"get {name} count") == [{"count": 50}]
            finally:
                await db.query(f"drop collection if exists {name}")

    run(go())


def test_not_an_http_url():
    with pytest.raises(ValueError):
        AsyncClient("postgres://127.0.0.1:5433")


def test_a_held_claim_given_up_closes_its_connection():
    """A held claim cancelled -- `wait_for` past it -- leaves no answer on
    the connection for the next request to read: it is closed, and the next
    one opens another."""

    async def go():
        async with AsyncClient(URL, TOKEN) as db:
            name = fresh("ajobs")
            await db.query(f"create collection {name} (run_at timestamp @sorted, owner text)")
            try:
                claim = f"set {name} {{owner: $1}} where run_at <= now() limit 1 returning id"
                with pytest.raises(asyncio.TimeoutError):
                    await asyncio.wait_for(db.query(claim, ["w1"], wait=5), 0.2)
                assert await db.query(f"get {name} count") == [{"count": 0}]
                held = asyncio.ensure_future(
                    AsyncClient(URL, TOKEN).query(claim, ["w2"], wait=10)
                )
                await asyncio.sleep(0.3)
                await db.query(f"put {name} {{run_at: 1}}")
                assert len(await held) == 1
            finally:
                await db.query(f"drop collection if exists {name}")

    run(go())


@pytest.mark.parametrize("key", ["a\r\nb", "a\nb", "a\x00b", "k\r\n\r\n{\"query\":\"del users\"}"])
def test_an_idempotency_key_with_a_line_break_or_nul_is_refused(key):
    # The async client writes its head raw; a key must not end its line.
    async def go():
        async with AsyncClient(URL, TOKEN) as db:
            with pytest.raises(ValueError, match="Idempotency-Key"):
                db.with_idempotency_key(key)
            with pytest.raises(ValueError, match="Idempotency-Key") as e:
                await db.query("collections", idempotency_key=key)
            assert key not in str(e.value)
            with pytest.raises(ValueError, match="Idempotency-Key"):
                await db.batch([("collections", [])], idempotency_key=key)
            # Nothing was sent: no connection was opened.
            assert db._s.conn is None
            assert await db.with_idempotency_key("plain-key-1").query("collections") is not None

    run(go())
