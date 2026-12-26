"""What a later 1.x server may say more of, as this release reads it: a new
member arrives without notice (the HTTP reference), and a client in
someone's hands is not mended. Against a scripted server on loopback, no
server saying it yet."""

import asyncio

import pytest

from fennecdb import AsyncClient, Client, FacetCount, Rows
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
