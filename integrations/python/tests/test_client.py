"""The client alone: a statement, a batch, and a refusal with its status."""

import array
import asyncio
import json
import re
import urllib.request
import uuid
from datetime import date, datetime, timedelta, timezone
from decimal import Decimal
from types import MappingProxyType

import pytest

from conftest import TOKEN, URL, fresh
from fennecdb import AsyncClient, Client, FennecError, collection, expr, param, raw


def test_a_statement_and_a_batch(client):
    name = fresh("client")
    client.query(f"create collection {name} (title text, n int)")
    try:
        assert client.query(f"put {name} {{title: $1, n: $2}}", ["a", 1]) == {"affected": 1}
        out = client.batch(
            [
                (f"put {name} {{title: $1, n: $2}}", ["b", 2]),
                (f"get {name} select title where n >= $1 order n", [1]),
            ]
        )
        assert out["ok"] == 2
        assert client.query(f"get {name} select title order n") == [
            {"title": "a"},
            {"title": "b"},
        ]
    finally:
        client.query(f"drop collection if exists {name}")


# What `list` takes apart, and what it never was: each refused in `query` and
# in a statement of a `batch`, the sync client's and the async one's.
NO_LIST = [
    ("red", "a str"),
    ("", "a str"),
    (b"red", "a bytes"),
    ({"owner": "red"}, "a dict"),
    (7, "an int"),
    (0, "an int"),
]


@pytest.mark.parametrize("params, what", NO_LIST, ids=[repr(p) for p, _ in NO_LIST])
def test_a_statement_s_parameters_are_a_list(client, params, what):
    """`del ... where owner != $1` given `"red"` ran with `r`, and deleted
    red's rows with the others'."""
    name = fresh("listed")
    client.query(f"create collection {name} (owner text)")
    try:
        client.query(f"put {name} [{{owner: 'red'}}, {{owner: 'blue'}}]")
        gone = f"del {name} where owner != $1"
        words = f"^params is a list of values, not {what}: one value is \\[value\\]$"
        with pytest.raises(TypeError, match=words):
            client.query(gone, params)
        with pytest.raises(TypeError, match=words):
            client.batch([(f"put {name} {{owner: $1}}", ["green"]), (gone, params)])
        for unordered in ({"red", "blue"}, frozenset({"red"})):
            with pytest.raises(TypeError, match="^params is a list of values, not a set, which has no order$"):
                client.query(gone, unordered)
        assert client.query(f"get {name} count") == [{"count": 2}]
        # What gives its items one by one is them, and None is no values.
        for values in (["red"], ("red",), (v for v in ["red"]), {"red": 1}.keys()):
            assert client.query(f"get {name} select owner where owner = $1", values) == [{"owner": "red"}]
        assert client.batch([(f"get {name} count", None)])["results"] == [{"rows": [{"count": 2}]}]
        # So is `{}`, as a wrapper gives it for no parameters.
        assert client.query(f"get {name} count", {}) == [{"count": 2}]
        assert client.batch([(f"get {name} count", {})])["results"] == [{"rows": [{"count": 2}]}]
    finally:
        client.query(f"drop collection if exists {name}")


def test_a_character_past_the_bmp_reads_back_as_itself(client):
    """json.dumps escapes every character past ASCII, one past the BMP as
    its UTF-16 pair (ensure_ascii, on by default): the server reads the
    pair as the one character it says, in a parameter and in a REST
    document alike, where it once stored each half as U+FFFD."""
    text = "kargo \U0001f69a \U0001f600 \U0001d11e \u00e7"
    assert "\\ud83d\\ude9a" in json.dumps(text)
    name = fresh("emoji")
    client.query(f"create collection {name} (title text, n int)")
    try:
        client.query(f"put {name} {{title: $1, n: 1}}", [text])
        headers = {"Content-Type": "application/json"}
        if TOKEN:
            headers["Authorization"] = f"Bearer {TOKEN}"
        body = json.dumps({"title": text, "n": 2}).encode()
        req = urllib.request.Request(f"{URL}/{name}", data=body, headers=headers, method="POST")
        with urllib.request.urlopen(req, timeout=30) as r:
            assert r.status in (200, 201)
        assert client.query(f"get {name} select title order n") == [
            {"title": text},
            {"title": text},
        ]
        assert len(client.query(f"get {name} where title = $1", [text])) == 2
    finally:
        client.query(f"drop collection if exists {name}")


def test_a_refusal_says_why_and_how(client):
    with pytest.raises(FennecError) as e:
        client.query("get no_such_collection_here")
    assert e.value.status == 404
    assert "no_such_collection_here" in str(e.value)
    with pytest.raises(FennecError) as e:
        client.query("get x wher")
    assert e.value.status == 400


def test_a_quota_names_itself_and_the_wait():
    """A tenant node's quota refusal, as the client raises it: the quota
    and, where coming back helps, how long to wait."""
    import fennecdb

    with pytest.raises(FennecError) as e:
        fennecdb._answer(507, b'{"error":"past its quota of 5 rows","quota":"rows"}')
    assert (e.value.status, e.value.quota, e.value.retry_after) == (507, "rows", None)
    with pytest.raises(FennecError) as e:
        fennecdb._answer(
            429, b'{"error":"past its quota of 2 writes a second","quota":"writes","retry_after":3}'
        )
    assert (e.value.status, e.value.quota, e.value.retry_after) == (429, "writes", 3)
    # To the millisecond where the body says it, over the whole second.
    with pytest.raises(FennecError) as e:
        fennecdb._answer(
            429,
            b'{"error":"past","quota":"writes","retry_after":1,"retry_after_ms":2}',
        )
    assert (e.value.quota, e.value.retry_after) == ("writes", 0.002)
    with pytest.raises(FennecError) as e:
        fennecdb._answer(507, b'{"error":"past","quota":"bytes","completed":0,"at":1}')
    assert (e.value.quota, e.value.at, e.value.completed) == ("bytes", 1, 0)
    # A tenant being moved or failed over says the wait as a quota does.
    with pytest.raises(FennecError) as e:
        fennecdb._answer(503, b'{"error":"the tenant is being moved; retry shortly","retry_after":1}')
    assert (e.value.status, e.value.quota, e.value.retry_after) == (503, None, 1)


def test_a_write_whose_outcome_is_unknown_says_so():
    """A write a tenant's node answered after its lease lapsed, told apart
    from the server's own error by its body's outcome, with where it left
    the node's database; a 500 that says none is one as before."""
    import fennecdb

    with pytest.raises(FennecError) as e:
        fennecdb._answer(
            500,
            b'{"error":"the write landed","outcome":"unknown","seq":7,'
            b'"history":"1-00000000000000ab","completed":2,"at":3}',
        )
    assert (e.value.status, e.value.outcome, e.value.seq, e.value.history) == (
        500,
        "unknown",
        7,
        "1-00000000000000ab",
    )
    assert (e.value.completed, e.value.at) == (2, 3)
    with pytest.raises(FennecError) as e:
        fennecdb._answer(500, b'{"error":"sync error: disk full"}')
    assert (e.value.outcome, e.value.seq) == (None, None)
    # A later server's word is handed on, as a code is; what is no word is none.
    for said, outcome, seq in (('"partly"', "partly", 9), ("7", None, None), ('""', None, None)):
        with pytest.raises(FennecError) as e:
            fennecdb._answer(500, b'{"error":"half of it","outcome":%s,"seq":9}' % said.encode())
        assert (e.value.status, e.value.outcome, e.value.seq) == (500, outcome, seq)


def test_a_require_that_refused_says_its_reason():
    """A `require n else '<reason>'` that refused, as the client raises it:
    the statement's own words beside the message, and a batch's stop's
    beside its `at`; None where the statement gave none."""
    import fennecdb

    with pytest.raises(FennecError) as e:
        fennecdb._answer(
            412,
            b'{"error":"no such account (`set accounts` wrote 0 rows, and requires 1)",'
            b'"reason":"no such account"}',
        )
    assert (e.value.status, e.value.reason, e.value.at) == (412, "no such account", None)
    with pytest.raises(FennecError) as e:
        fennecdb._answer(
            412,
            b'{"error":"unmet: no account to credit (`set accounts` wrote 0 rows, and requires 1)",'
            b'"completed":0,"at":1,"reason":"no account to credit"}',
        )
    assert (e.value.at, e.value.completed, e.value.reason) == (1, 0, "no account to credit")
    with pytest.raises(FennecError) as e:
        fennecdb._answer(412, b'{"error":"`set accounts` wrote 0 rows, and requires 1"}')
    assert e.value.reason is None


def test_a_write_that_does_not_write_its_count_is_refused_and_put_back(client):
    name = fresh("require")
    client.query(f"create collection {name} (name text, balance int)")
    try:
        client.collection(name).insert({"name": "a", "balance": 10})
        accounts = client.collection(name)
        with pytest.raises(FennecError) as e:
            accounts.where("name", "nobody").update({"balance": 0}, require=1)
        assert e.value.status == 412
        assert "requires 1" in str(e.value)
        assert accounts.where("name", "a").update({"balance": 5}, require=1) == 1
        # A batch whose second write is unmet keeps nothing of the first.
        met = accounts.where("name", "a").to_update({"balance": 0}, require=1)
        unmet = accounts.where("name", "nobody").to_delete(require=1)
        with pytest.raises(FennecError) as e:
            client.batch([met, unmet])
        assert e.value.status == 412
        # The second statement stopped it, and nothing of the batch stayed.
        assert (e.value.at, e.value.completed) == (1, 0)
        assert e.value.reason is None
        assert client.query(f"get {name} select balance") == [{"balance": 5}]
        # A reason tells which guard refused, wherever it stands in the batch.
        debit = (
            accounts.where("name", "a")
            .where("balance", ">=", 50)
            .to_update({"balance": 0}, require=1, reason="insufficient funds")
        )
        credit = accounts.where("name", "nobody").to_update(
            {"balance": 50}, require=1, reason="no account to credit"
        )
        with pytest.raises(FennecError) as e:
            client.batch([debit, credit])
        assert (e.value.status, e.value.at, e.value.reason) == (412, 0, "insufficient funds")
        with pytest.raises(FennecError) as e:
            client.batch([credit])
        assert (e.value.at, e.value.reason) == (0, "no account to credit")
        # Written into the text, its quote and backslash come back as given.
        with pytest.raises(FennecError) as e:
            accounts.where("name", "nobody").delete(require=1, reason="it's a \\ b")
        assert e.value.reason == "it's a \\ b"
        # A read's guard says its reason too.
        with pytest.raises(FennecError) as e:
            accounts.where("name", "nobody").require(1, reason="no such account").rows()
        assert (e.value.status, e.value.reason) == (412, "no such account")
        assert client.query(f"get {name} select balance") == [{"balance": 5}]
    finally:
        client.query(f"drop collection if exists {name}")


def test_a_range_facet_answers_its_bounds_and_a_disjunctive_one_counts_past_its_filter(client):
    name = fresh("ranges")
    client.query(f"create collection {name} (price float, kind text)")
    try:
        client.query(f"put {name} [{{price: 5, kind: \"a\"}}, {{price: 30, kind: \"b\"}}, {{price: 40, kind: \"b\"}}]")
        q = (client.collection(name).where("kind", "a")
             .facet("price", ranges=[0, 25, 50.5]).facet("kind", disjunctive=True).limit(0))
        facets = q.rows().facets
        assert facets["price"] == [([0, 25], 1), ([25, 50.5], 0)]
        assert facets["kind"] == [("b", 2), ("a", 1)]
    finally:
        client.query(f"drop collection if exists {name}")


def test_a_refusal_outside_a_batch_names_no_statement(client):
    with pytest.raises(FennecError) as e:
        client.query("get no_such_collection_here")
    assert (e.value.at, e.value.completed) == (None, None)


def test_an_idempotency_key_makes_a_write_once(client):
    name = fresh("idem")
    client.query(f"create collection {name} (t text)")
    try:
        put = f"put {name} {{t: $1}}"
        assert client.query(put, ["once"], idempotency_key=f"{name}-1") == {"affected": 1}
        assert not client.replayed
        seq = client.seq
        assert client.query(put, ["once"], idempotency_key=f"{name}-1") == {"affected": 1}
        assert client.replayed
        assert client.query(f"get {name} count") == [{"count": 1}]
        with pytest.raises(FennecError) as e:
            client.query(put, ["another"], idempotency_key=f"{name}-1")
        assert e.value.status == 422

        # A copy carries its key on every write, the builder's too, and
        # shares the client's seq.
        keyed = client.with_idempotency_key(f"{name}-2")
        stmts = [(put, ["b1"]), (put, ["b2"])]
        first = keyed.batch(stmts)
        assert first["ok"] == 2 and not keyed.replayed
        assert client.seq > seq
        again = keyed.batch(stmts)
        assert again["ok"] == 2 and keyed.replayed
        assert client.query(f"get {name} count") == [{"count": 3}]
        assert client.with_idempotency_key(f"{name}-3").collection(name).insert({"t": "c"}) == 1
        assert client.with_idempotency_key(f"{name}-3").collection(name).insert({"t": "c"}) == 1
        assert client.query(f"get {name} count") == [{"count": 4}]
        with pytest.raises(ValueError):
            client.with_idempotency_key("")
        # An empty key is one the server refuses, never a write sent as one
        # that may run twice; None is no key.
        for write in (
            lambda key: client.query(put, ["d"], idempotency_key=key),
            lambda key: client.batch([(put, ["d"])], idempotency_key=key),
        ):
            with pytest.raises(FennecError, match="an Idempotency-Key is 1 to 255 bytes") as e:
                write("")
            assert e.value.status == 400
            # Nor is `retried and key` where nothing was retried: the key
            # `False` was every such write's, the second of two alike not made.
            for none in (False, True):
                with pytest.raises(TypeError, match="^an idempotency key is a text, not a bool: None is no key$"):
                    write(none)
            assert client.query(f"get {name} count") == [{"count": 4}]
        assert client.query(put, ["d"], idempotency_key=None) == {"affected": 1}
    finally:
        client.query(f"drop collection if exists {name}")


def _awaited(db):
    """`db`'s calls, or an `AsyncClient`'s each run to its end on one loop."""
    if isinstance(db, Client):
        return db, lambda: None
    loop = asyncio.new_event_loop()

    class Awaited:
        def __getattr__(self, name):
            value = getattr(db, name)
            if not callable(value):
                return value
            return lambda *a, **k: loop.run_until_complete(value(*a, **k))

    return Awaited(), lambda: (loop.run_until_complete(db.close()), loop.close())


@pytest.mark.parametrize("make", [Client, AsyncClient])
def test_a_write_sent_again_whose_answer_was_not_kept_says_that_it_landed(client, make):
    """The server keeps 64 KB of an answer with its key, and past them a note
    in its place, which was a retry's answer as it stood: a dict of no rows
    for a `returning`, and for a batch no `results` to look into."""
    name = fresh("kept")
    client.query(f"create collection {name} (n int, body text)")
    db, close = _awaited(make(URL, TOKEN))
    note = r"the first answer was \d{6} bytes, more than is kept"
    try:
        docs = [{"n": i, "body": "x" * 500} for i in range(200)]
        stmts = [(f"put {name} {{n: -1}}", []), (f"put {name} $1 returning *", [docs])]
        first = db.batch(stmts, idempotency_key=f"{name}-load")
        assert (first["ok"], len(first["results"][1]["rows"]), "note" in first) == (2, 200, False)
        seq = db.seq
        # A bulk load that never reads its answer goes on, told all the same.
        again = db.batch(stmts, idempotency_key=f"{name}-load")
        assert (again["ok"], again["results"], db.replayed, db.seq) == (2, [], True, seq)
        assert re.fullmatch(note, again["note"])
        assert client.query(f"get {name} count") == [{"count": 201}]
        # Asked for rows, a statement has none to give: an error whose words
        # and status say that the write landed.
        text = f"set {name} {{n: 7}} where true returning *"
        assert len(db.query(text, idempotency_key=f"{name}-text")) == 201
        with pytest.raises(FennecError, match=f"^the write landed the first time, and its rows are not kept: {note}$") as e:
            db.query(text, idempotency_key=f"{name}-text")
        assert e.value.status == 200 and db.replayed
        assert client.query(f"get {name} where n = 7 count") == [{"count": 201}]
        # One whose answer was kept is answered as it was.
        for _ in range(2):
            assert db.query(f"set {name} {{n: 1}} where id = 1 returning n", idempotency_key=f"{name}-small") == [{"n": 1}]
    finally:
        close()
        client.query(f"drop collection if exists {name}")


@pytest.mark.parametrize("make", [Client, AsyncClient])
def test_a_statement_takes_the_values_the_builder_takes(client, make):
    """A datetime was `Object of type datetime is not JSON serializable` to
    `query` and `batch` where a `collection(...)`'s insert took it, and a date
    was refused by both: the same row by each way now."""
    name = fresh("values")
    client.query(f"create collection {name} (at timestamp @sorted, day timestamp, xs [float], v vector<3>, j json, t text)")
    client.query(f"create statement add_{name}($d json) public as begin insert {name} {{t: 'call', j: $d}} end")
    db, close = _awaited(make(URL, TOKEN))
    at = datetime(2026, 9, 19, 14, 34, 56, 789012, tzinfo=timezone(timedelta(hours=2)))
    naive = datetime(2026, 9, 19, 12, 34, 56, 789000)

    class Vec:
        def tolist(self):
            return [0.5, -0.25, 1.0]

    fields = "{at: $1, day: $2, xs: $3, v: $4, j: $5, t: $6}"
    deep = {"at": [at, {"day": date(2026, 9, 20)}], "map": MappingProxyType({"n": (1, 2)}), "floats": array.array("d", [0.5])}
    values = [at, date(2026, 9, 19), array.array("d", [0.1, 2]), Vec(), deep]
    try:
        db.query(f"put {name} {fields}", [*values, "query"])
        db.batch([(f"put {name} {fields}", (*values, "batch"))])
        db.query(*collection(name).to_insert(dict(zip(["at", "day", "xs", "v", "j", "t"], [*values, "insert"]))))
        got = db.query(f"get {name} select at, day, xs, v, j, t order t")
        want = {
            "at": "2026-09-19T12:34:56.789Z",
            "day": "2026-09-19T00:00:00Z",
            "xs": [0.1, 2],
            "v": [0.5, -0.25, 1],
            "j": {"at": ["2026-09-19T12:34:56.789Z", {"day": "2026-09-20"}], "map": {"n": [1, 2]}, "floats": [0.5]},
        }
        assert got == [{**want, "t": t} for t in ("batch", "insert", "query")]
        # And found by it: a naive datetime is UTC, a date its midnight.
        assert db.query(f"get {name} where at = $1 count", [naive]) == [{"count": 3}]
        assert db.query(f"get {name} where at >= $1 and at < $2 count", [date(2026, 9, 19), date(2026, 9, 20)]) == [{"count": 3}]
        assert db.batch([(f"get {name} where day = $1 count", [date(2026, 9, 19)])])["results"] == [{"rows": [{"count": 3}]}]
        db.call(f"add_{name}", {"d": deep})
        assert db.query(f"get {name} where t = 'call' select j") == [{"j": want["j"]}]
        # What stands for a part of the text is refused in the builder's
        # words, and what neither takes in `json`'s, which name its type,
        # and by its place.
        for given, what in ((param(5), r"a param\(\) inside a value"), (expr("now()"), r"an expr\(\) where a plain value goes")):
            for send in (lambda v: db.query(f"put {name} {{at: $1}}", [v]), lambda v: db.batch([(f"put {name} {{j: $1}}", [[v]])])):
                with pytest.raises(FennecError, match=what) as e:
                    send(given)
                assert e.value.status == 0
        hand = "is not JSON serializable: hand over what it has, `str(v)`, `float(v)` or `list(v)`"
        for params, what in (
            (["a", Decimal("1.5")], f"$2: Object of type Decimal {hand}"),
            ([{"n": [1, uuid.UUID(int=5)]}], f"$1: Object of type UUID {hand}"),
            ([1, 2, {3}], f"$3: Object of type set {hand}"),
            ([{(1, 2): 3}], "$1: keys must be str, int, float, bool or None, not tuple"),
        ):
            for send in (lambda: db.query(f"put {name} $1", params), lambda: db.batch([(f"put {name} $1", params)])):
                with pytest.raises(TypeError) as e:
                    send()
                assert str(e.value) == what
        assert client.query(f"get {name} count") == [{"count": 4}]
    finally:
        close()
        client.query(f"drop statement add_{name}")
        client.query(f"drop collection if exists {name}")


@pytest.mark.parametrize("make", [Client, AsyncClient])
def test_a_type_the_program_taught_json_goes_as_it_taught_it(client, make, monkeypatch):
    """`json.JSONEncoder.default` given another function is how a program
    teaches `json` its UUIDs and Decimals, which `query` and `batch` heard
    while they wrote with `json.dumps`. A datetime it taught too is found in
    a text by the text it wrote."""
    before = json.JSONEncoder.default

    def default(self, v):
        if isinstance(v, uuid.UUID):
            return str(v)
        if isinstance(v, datetime):
            return v.isoformat()
        return float(v) if isinstance(v, Decimal) else before(self, v)

    name = fresh("taught")
    client.query(f"create collection {name} (k text, f float, j json, at timestamp)")
    db, close = _awaited(make(URL, TOKEN))
    k, f = uuid.UUID(int=5), Decimal("1.5")
    at = datetime(2026, 12, 25, 7, tzinfo=timezone(timedelta(hours=3)))
    monkeypatch.setattr(json.JSONEncoder, "default", default)
    try:
        db.query(f"put {name} {{k: $1, f: $2, at: $3}}", [k, f, at])
        db.query(f"put {name} $1", [[{"k": k, "f": f, "j": {"ids": [k], "at": at, "day": date(2026, 12, 25)}}]])
        db.batch([(f"put {name} {{k: $1, f: $2}}", (k, f))])
        assert db.query(f"get {name} where k = $1 and f = $2 count", [k, f]) == [{"count": 3}]
        assert db.query(f"get {name} where at = $1 or j.at = $1 select j, at order id", [at]) == [
            {"j": None, "at": "2026-12-25T04:00:00Z"},
            {"j": {"ids": [str(k)], "at": "2026-12-25T07:00:00+03:00", "day": "2026-12-25"}, "at": None},
        ]
        with pytest.raises(TypeError, match=r"^\$1: Object of type set is not JSON serializable: hand over "):
            db.query(f"put {name} {{k: $1}}", [{k}])
    finally:
        close()
        client.query(f"drop collection if exists {name}")


def test_a_write_names_its_change_and_a_read_can_wait_for_it(client):
    name = fresh("seq")
    client.query(f"create collection {name} (t text)")
    try:
        client.query(f'put {name} {{t: "x"}}')
        assert client.seq and client.seq > 0
        # On the primary the write is there already: answered at once.
        assert client.query(f"get {name} count", after=client.seq) == [{"count": 1}]
        with pytest.raises(FennecError) as e:
            client.query(f"get {name} count", after="soon")
        assert e.value.status == 400
    finally:
        client.query(f"drop collection if exists {name}")


def test_a_schema_is_compared_and_applied_only_when_asked(schema_client):
    from fennecdb import SchemaError

    client = schema_client
    name = fresh("schema")
    v1 = f"create collection {name} (title text required, n int @hash)"
    client.query(v1)
    try:
        assert client.schema(v1)["refusals"] == []
        # A field the server lacks: the server's to add, refused.
        v2 = f"create collection {name} (title text required, n int @hash, at timestamp)"
        with pytest.raises(SchemaError) as e:
            client.schema(v2)
        assert [(r["kind"], r["field"]) for r in e.value.refusals] == [("field_missing", "at")]
        # `"false"`, as an environment gives it, applied it.
        for given in ("false", 1):
            with pytest.raises(FennecError, match=f"^migrate is true or false: {json.dumps(given)}$"):
                client.schema(v2, migrate=given)
        with pytest.raises(SchemaError):
            client.schema(v2, migrate=None)
        # Asked, it is added: the code owns the schema.
        out = client.schema(v2, migrate=True)
        assert out["statements"] == [f"alter collection {name} add field at timestamp"]
        # A rename is a migration, run once.
        v3 = f"create collection {name} (name text required, n int @hash, at timestamp)"
        with pytest.raises(SchemaError):
            client.schema(v3, migrate=True)
        moved = [f"alter collection {name} rename field title to name"]
        assert client.schema(v3, moved, migrate=True)["migrations"] == [1]
        assert client.schema(v3, moved, migrate=True)["migrations"] == []
        # Rows the code's schema cannot hold: the server's words, no plan's.
        client.query(f"put {name} [{{name: 'a'}}, {{name: 'a'}}]")
        v4 = v3.replace("name text required", "name text required @unique")
        with pytest.raises(FennecError, match=f"^`{name}.name` cannot be unique: ") as e:
            client.schema(v4, moved, migrate=True)
        assert e.value.status == 409 and not isinstance(e.value, SchemaError)
    finally:
        client.query(f"drop collection if exists {name}")


def _server(plan):
    """A server on loopback that takes one connection after another and
    does, for each request it reads, what `plan` says next: "answer" with
    keep-alive, "close" (answer, then close the connection) or "drop"
    (close it with no answer). Its port, the requests it read, and an event
    set each time it closed a connection."""
    import socket
    import threading

    srv = socket.socket()
    srv.bind(("127.0.0.1", 0))
    srv.listen()
    seen = []
    closed = threading.Event()
    plan = list(plan)

    def read_request(conn):
        data = b""
        while b"\r\n\r\n" not in data:
            chunk = conn.recv(65536)
            if not chunk:
                return None
            data += chunk
        head, _, rest = data.partition(b"\r\n\r\n")
        length = 0
        for line in head.split(b"\r\n"):
            if line.lower().startswith(b"content-length:"):
                length = int(line.split(b":")[1])
        while len(rest) < length:
            rest += conn.recv(65536)
        return head + rest

    def serve():
        while plan:
            conn, _ = srv.accept()
            while plan:
                req = read_request(conn)
                if req is None:
                    break
                seen.append(req)
                what = plan.pop(0)
                if what == "drop":
                    break
                body = b'{"affected":1}'
                conn.sendall(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n"
                    b"Content-Length: %d\r\nConnection: keep-alive\r\n\r\n%s" % (len(body), body)
                )
                if what == "close":
                    break
            conn.close()
            closed.set()
        srv.close()

    threading.Thread(target=serve, daemon=True).start()
    return srv.getsockname()[1], seen, closed


def test_a_connection_the_server_closed_is_opened_again_before_a_request():
    from fennecdb import Client

    port, seen, closed = _server(["close", "answer"])
    c = Client(f"http://127.0.0.1:{port}")
    assert c.query("put t {n: 1}") == {"affected": 1}
    assert closed.wait(10)
    assert c.query("put t {n: 2}") == {"affected": 1}
    assert len(seen) == 2


def test_a_request_sent_is_never_sent_again():
    from fennecdb import Client

    port, seen, _ = _server(["answer", "drop", "answer"])
    c = Client(f"http://127.0.0.1:{port}")
    assert c.query("put t {n: 1}") == {"affected": 1}
    with pytest.raises(Exception):
        c.query("put t {n: 2}")
    # The server read the second write once: it was not sent again over a
    # new connection after the first broke under it.
    assert len(seen) == 2
    assert c.query("put t {n: 3}") == {"affected": 1}
    assert len(seen) == 3


def _jobs(client):
    name = fresh("jobs")
    client.query(f"create collection {name} (kind text, run_at timestamp @sorted, owner text)")
    return name


def test_a_held_claim_takes_the_job_enqueued_meanwhile(client):
    """A job is ready by an instant the test holds, not by now(): a lease of
    now() + a minute runs out whenever a minute passes between two claims
    (an iOS simulator's run of the Swift twin once stalled 75 s between
    them), the later claim taking a job the first held. now() writes the
    leases still, every one of them past that instant."""
    import threading
    import time

    name = _jobs(client)
    # Past every job's run_at (milliseconds since the epoch).
    ready_by = 1000
    try:
        jobs = client.collection(name).where(raw("run_at <= ?", ready_by)).order("run_at").limit(1)

        def lease(owner):
            return {"owner": owner, "run_at": expr("now() + ?", 60000)}

        got = {}

        def worker():
            got["rows"] = Client(URL, TOKEN).collection(name).where(
                raw("run_at <= ?", ready_by)
            ).order("run_at").limit(1).update(lease("w1"), returning=["kind"], wait=10)

        t = threading.Thread(target=worker)
        t.start()
        time.sleep(0.3)
        client.collection(name).insert({"kind": "mail", "run_at": 1})
        t.join(10)
        assert got["rows"] == [{"kind": "mail"}]
        # Nothing to take: the wait ends on time, with no row.
        began = time.monotonic()
        assert jobs.update(lease("w2"), returning=True, wait=0.3) == []
        assert 0.3 <= time.monotonic() - began < 3
        # Longer than the client's own timeout: the socket waits it out too.
        # The timeout is what is left for the request around the wait: at
        # 0.2 s it was the system's to spend, and a held claim's 0.5 s timer,
        # stretched on a loaded or clamped machine, ran past the 0.7.
        slow = Client(URL, TOKEN, timeout=1)
        assert slow.query(
            f"del {name} where run_at <= now() and kind = $1 limit 1 returning kind",
            ["none"],
            wait=1.5,
        ) == []
    finally:
        client.query(f"drop collection if exists {name}")
