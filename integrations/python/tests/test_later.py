"""What a later 1.x server may say more of, as this release reads it: a new
member arrives without notice (the HTTP reference), and a client in
someone's hands is not mended. Against a scripted server on loopback, no
server saying it yet."""

import asyncio

import pytest

from fennecdb import AsyncClient, Client, FacetCount, FennecError, Rows, SchemaError, _unmade
from test_retry import Server

ROWS = [{"n": 1}, {"n": 2}]
BRANDS = {"brand": [{"value": "acme", "count": 2}]}

# A page's token, a total beside the facets, a count beside the rows a write
# answers.
ANSWERS = [
    ({"rows": ROWS, "next": "opaque"}, {}),
    ({"rows": ROWS, "facets": BRANDS, "total": 2}, {"brand": [FacetCount("acme", 2)]}),
    ({"affected": 9, "rows": ROWS}, {}),
]


@pytest.mark.parametrize("body, facets", ANSWERS)
def test_an_answer_is_its_rows_whatever_stands_beside_them(body, facets):
    """Asked for `facets` too, one without them was a dict, where every
    other read answers a list."""

    def check(got):
        assert isinstance(got, Rows) and got == ROWS and got.facets == facets

    plan = [(200, body, {})] * 3 + [(200, {"ok": 1, "results": [body], "ms": 3}, {})]
    server = Server(*plan)
    try:
        db = Client(server.url)
        check(db.query("get t"))
        # A named statement's text is the server's: its answer changes under
        # a call that did not.
        check(db.call("page"))
        check(db.collection("t").rows())
        # A batch's results are left as they came.
        assert db.batch([("get t", [])])["results"] == [body]
        db.close()

        async def go():
            async with AsyncClient(server.url) as db:
                check(await db.query("get t"))
                check(await db.call("page"))
                check(await db.collection("t").rows())
                assert (await db.batch([("get t", [])]))["results"] == [body]

        server.plan += plan
        asyncio.run(go())
    finally:
        server.close()


@pytest.mark.parametrize("body", [{"affected": 3, "ms": 3}, {"message": "made"}, {"rows": 5}])
def test_an_object_holding_no_list_of_rows_is_left_as_it_came(body):
    server = Server((200, body, {}), (200, body, {}))
    try:
        db = Client(server.url)
        assert db.query("put t {n: 1}") == body and db.call("stamp") == body
        db.close()
    finally:
        server.close()


UNMADE = '`users.email` cannot be unique: documents 1 and 2 both hold "a@b.c"'
REFUSALS = [{"kind": "type_changed", "collection": "users", "field": "email", "message": "text there", "fix": "a migration"}]
PLAN = {"applied": False, "ran": False, "migrations": [], "statements": [], "refusals": REFUSALS}


def _applied(body):
    server = Server((409, body, {}))
    try:
        with pytest.raises(FennecError) as e:
            Client(server.url).schema("create collection users (email text @unique)", migrate=True)
        return e.value
    finally:
        server.close()


@pytest.mark.parametrize("body", [{"error": UNMADE}, {"error": UNMADE, "refusals": []}])
def test_a_refused_apply_naming_no_difference_is_a_refusal_as_any_other(body):
    """Read as a plan it was a `KeyError`."""
    e = _applied(body)
    assert (type(e), e.status, str(e)) == (FennecError, 409, UNMADE)


@pytest.mark.parametrize("beside", [{}, {"error": UNMADE, "code": "schema_refused"}])
def test_a_refused_apply_naming_its_differences_is_the_plan_whatever_stands_beside(beside):
    e = _applied({**PLAN, **beside})
    assert isinstance(e, SchemaError) and e.refusals == REFUSALS


@pytest.mark.parametrize("trailer", [b"", b"X-Rows: 2\r\n", b"X-Rows: 2\r\nX-Took: 3\r\n"])
def test_an_answer_in_chunks_is_read_past_its_trailer(trailer):
    """The async client read one line after the last chunk, so what was left
    of a trailer was the next request's status line: a request the server had
    run raised. The server frames its answers by their length; a proxy before
    it may not."""
    rows = b'[{"n": 1}, {"n": 2}]'
    head = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n"
    pieces = b"".join(b"%x\r\n%s\r\n" % (len(p), p) for p in (rows[:7], rows[7:]))
    plan = [head + pieces + b"0\r\n" + trailer + b"\r\n", (200, [{"n": 3}], {})]
    server = Server(*plan)
    try:
        db = Client(server.url)
        assert [db.query("get t"), db.query("get t")] == [ROWS, [{"n": 3}]]
        db.close()

        async def go():
            async with AsyncClient(server.url) as db:
                assert [await db.query("get t"), await db.query("get t")] == [ROWS, [{"n": 3}]]

        server.plan += plan
        asyncio.run(go())
        assert len(server.seen) == 4
    finally:
        server.close()


# How a server may say that a store's own collection, `docs`, is not there --
# the words of a refusal are its to change -- and the 404s that name it, or
# look as though they did, and are another refusal.
NOT_THERE = [
    "collection `docs`",
    "collection `docs`; did you mean `doc`?",
    "there is no collection `docs`",
    "no collection `docs`: create it first",
]
ANOTHER_404 = ["collection `rules`", "field `lc_id` in collection `docs`", "tenant `docs`", "statement `docs`"]


class Refusing:
    """A store's client whose server refuses every statement in `words`."""

    def __init__(self, words, status=404):
        self.words, self.status = words, status

    def query(self, statement, params=None):
        raise FennecError(self.words, self.status)


def test_a_store_s_own_collection_is_told_by_the_first_name_the_words_quote():
    for words in NOT_THERE:
        assert _unmade(FennecError(words, 404), "docs"), words
        assert not _unmade(FennecError(words, 403), "docs"), words
    for words in ANOTHER_404:
        assert not _unmade(FennecError(words, 404), "docs"), words
