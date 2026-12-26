"""The query builder: held to integrations/builder-golden.json -- the text and
parameters the JavaScript builder makes of every chain there -- and run
against the server, where each answer is the answer to the same statement
written by hand."""

import array
import asyncio
import inspect
import json
import os
import re
from datetime import date, datetime
from pathlib import Path

import pytest

from conftest import TOKEN, URL, fresh
from fennecdb import (
    AsyncClient,
    AsyncQuery,
    Call,
    FacetCount,
    FennecError,
    Param,
    Query,
    and_,
    bucket,
    call,
    collection,
    count_distinct,
    distance,
    expr,
    first,
    inc,
    last,
    not_,
    or_,
    param,
    raw,
)

# run-tests.sh mounts the file beside the package in its container.
GOLDEN = Path(os.environ.get("FENNEC_GOLDEN") or Path(__file__).parents[2] / "builder-golden.json")
CASES = json.loads(GOLDEN.read_text(encoding="utf-8"))


def arg(x, held=None):
    """A step's argument as this builder takes it; `held` is the case's
    params by name, so each `$param` of a name is the one `param()`, and an
    inner query's share the case's."""
    held = {} if held is None else held

    def a(v):
        return arg(v, held)

    if isinstance(x, list):
        return [a(v) for v in x]
    if not isinstance(x, dict):
        return x
    if "$or" in x:
        return or_(*[a(c) for c in x["$or"]])
    if "$and" in x:
        return and_(*[a(c) for c in x["$and"]])
    if "$not" in x:
        return not_(a(x["$not"]))
    if "$raw" in x:
        return raw(x["$raw"][0], *[a(p) for p in x["$raw"][1:]])
    if "$inc" in x:
        return inc(x["$inc"])
    if "$expr" in x:
        return expr(x["$expr"][0], *[a(p) for p in x["$expr"][1:]])
    if "$bucket" in x:
        return bucket(*x["$bucket"])
    if "$distance" in x:
        return distance(x["$distance"][0], a(x["$distance"][1]))
    if "$countDistinct" in x:
        return count_distinct(x["$countDistinct"])
    if "$first" in x:
        return first(*x["$first"])
    if "$last" in x:
        return last(*x["$last"])
    if "$as" in x:
        return a(x["$as"][0]).as_(x["$as"][1])
    if "$date" in x:
        return datetime.fromisoformat(x["$date"].replace("Z", "+00:00"))
    if "$f32" in x:
        return array.array("f", x["$f32"])
    if "$param" in x:
        name, v = x["$param"]
        if name not in held:
            held[name] = param(a(v))
        return held[name]
    if "$query" in x:
        return chain(x["$query"], held)
    return {k: a(v) for k, v in x.items()}


def chain(steps, held):
    """An inner query's steps, `from` first, as the query they make: built
    by the step dispatcher a case's chain goes through, bound to no client."""
    first, *rest = steps
    assert first["op"] == "from", f"an inner query starts with from, not {first['op']}"
    q = collection(*[arg(v, held) for v in first.get("args", [])])
    for step in rest:
        q = step_of(q, step["op"], step.get("args", []), held)
    return q


SNAKE = {"parentKey": "parent_key", "ifAbsent": "if_absent"}


def kwargs(opts, held=None):
    return {SNAKE.get(k, k): arg(v, held) for k, v in (opts or {}).items()}


class Recorder:
    """A client that answers as the server would and keeps what it was sent."""

    def __init__(self):
        self.sent = []

    def query(self, text, params=None):
        self.sent.append((text, params))
        if text.split(" ", 1)[0] in ("put", "insert", "set", "del"):
            return {"affected": 0}
        return [{"count": 0}] if text.endswith(" count") else []


ENDPOINTS = {"rows", "first", "count", "explain", "insert", "insertNew", "update", "upsert", "delete"}

# Each writing step's builder method and the endpoint beside it, and how
# many documents and patches it takes before its options.
WRITES = {
    "toInsert": ("to_insert", 1),
    "insert": ("insert", 1),
    "toInsertNew": ("to_insert_new", 1),
    "insertNew": ("insert_new", 1),
    "toUpdate": ("to_update", 1),
    "update": ("update", 1),
    "toUpsert": ("to_upsert", 2),
    "upsert": ("upsert", 2),
    "toDelete": ("to_delete", 0),
    "delete": ("delete", 0),
}


def run(steps):
    rec = Recorder()
    first, *rest = steps
    if first["op"] == "call":
        return run_call(first, rest)
    assert first["op"] == "from"
    held = {}
    try:
        q = Query(*[arg(a, held) for a in first.get("args", [])], rec)
        for i, step in enumerate(rest):
            op, args = step["op"], step.get("args", [])
            last = i == len(rest) - 1
            if op == "toFennecQL":
                text, params = q.to_fennecql()
            elif op in WRITES:
                name, n = WRITES[op]
                given = [arg(a, held) for a in args[:n]]
                out = getattr(q, name)(*given, **kwargs(args[n] if len(args) > n else None, held))
                text, params = out if op.startswith("to") else rec.sent[-1]
            elif op in ENDPOINTS:
                getattr(q, op)()
                text, params = rec.sent[-1]
            else:
                q = step_of(q, op, args, held)
                continue
            assert last, f"{op} ends a chain"
            assert len(rec.sent) <= 1
            return {"text": text, "params": json.loads(json.dumps(params))}
        raise AssertionError("a chain ends with a statement")
    except FennecError as e:
        assert e.status == 0, e
        return {"error": str(e)}


def run_call(first, rest):
    """A call's chain: `call` (the name, its arguments or null, `{claims}`)
    then `toCall`."""
    assert [step["op"] for step in rest] == ["toCall"]
    name, *more = [arg(a) for a in first["args"]]
    try:
        text, params = call(name, *more[:1], **kwargs(first["args"][2] if len(first["args"]) > 2 else None)).to_call()
    except FennecError as e:
        assert e.status == 0, e
        return {"error": str(e)}
    return {"text": text, "params": json.loads(json.dumps(params))}


def step_of(q, op, args, held):
    def a(v):
        return arg(v, held)

    def opts(i):
        return kwargs(args[i] if len(args) > i else None, held)

    if op in ("select", "group"):
        return getattr(q, op)(*[a(v) for v in args])
    if op == "where":
        return q.where(*[a(v) for v in args])
    if op == "orWhere":
        return q.or_where(*[a(v) for v in args])
    if op in ("near", "rerank"):
        return getattr(q, op)(args[0], a(args[1]), **opts(2))
    if op == "fuse":
        return q.fuse(**opts(0))
    if op == "lookup":
        return q.lookup(args[0], **opts(1))
    if op == "order":
        return q.order(*[a(v) for v in args[:2]], **opts(2))
    if op == "highlight":
        return q.highlight(args[0], **opts(1))
    if op == "snippet":
        return q.snippet(args[0], args[1], **opts(2))
    if op == "facet":
        return q.facet(args[0], **opts(1))
    if op == "match":
        return q.match(args[0], a(args[1]), **opts(2))
    if op in ("limit", "offset"):
        return getattr(q, op)(*args)
    if op == "require":
        return q.require(args[0], **opts(1))
    raise AssertionError(f"no builder step {op}")


def test_the_golden_file_holds_enough_cases():
    assert len(CASES) >= 60
    assert sum("error" in k for k in CASES) >= 20


@pytest.mark.parametrize("case", CASES, ids=[k["name"] for k in CASES])
def test_a_golden_case(case):
    want = {"error": case["error"]} if "error" in case else {"text": case["text"], "params": case["params"]}
    assert run(case["steps"]) == want


def test_the_golden_file_holds_the_calls():
    calls = [k for k in CASES if k["steps"][0]["op"] == "call"]
    assert len(calls) >= 20
    assert sum("error" in k for k in calls) >= 7


def test_a_query_is_immutable_and_can_be_branched():
    base = collection("articles").where("year", ">=", 2024)
    a = base.where("tags", "has", "rust")
    b = base.limit(3)
    assert base.to_fennecql() == ("get articles where year >= $1", [2024])
    assert a.to_fennecql()[0] == "get articles where year >= $1 and tags has $2"
    assert b.to_fennecql() == ("get articles where year >= $1 limit $2", [2024, 3])


def test_a_call_is_immutable_and_its_values_are_normalised_as_a_query_s():
    c = call("since", {"at": datetime(2026, 9, 19, 12, 34, 56, 789000), "embed": array.array("f", [0.5, -0.25, 1])})
    assert isinstance(c, Call) and c.name == "since"
    assert c.to_call() == (
        "call since $1",
        [{"at": "2026-09-19T12:34:56.789Z", "embed": [0.5, -0.25, 1.0]}],
    )
    # Asked again it says the same, and nothing of it can be set.
    assert c.to_call() == c.to_call()
    for change in (lambda: setattr(c, "_name", "other"), lambda: setattr(c, "extra", 1), lambda: delattr(c, "_args")):
        with pytest.raises(AttributeError):
            change()
    # Any Mapping is an object of values by name.
    from types import MappingProxyType

    assert call("t", MappingProxyType({"a": (1, 2)})).to_call() == ("call t $1", [{"a": [1, 2]}])
    with pytest.raises(FennecError, match="cannot be used as a fennecdb value"):
        call("t", {"a": object()}).to_call()


def test_a_call_s_name_is_checked_and_its_arguments_are_an_object():
    for name in ["stamp\n", "a b", "a-b", "", "1x", "ü", None, 5, b"stamp"]:
        with pytest.raises(FennecError, match="invalid statement name") as e:
            Call(name)
        assert e.value.status == 0
    for args in ([1, 2], (1, 2), "text", 5, True):
        with pytest.raises(FennecError, match="a call's arguments are an object of values by name"):
            call("t", args)
    for claims in (["sub"], "alice", 0, False):
        with pytest.raises(FennecError, match="a call's claims are an object of values by name"):
            call("t", None, claims=claims)
    # An empty object is one argument, None none; claims are keyword-only.
    assert call("t", {}).to_call() == ("call t $1", [{}])
    assert call("t", None, claims={}).to_call() == ("call t as $1", [{}])
    with pytest.raises(TypeError):
        call("t", None, {"sub": "x"})


def test_a_reason_that_utf8_cannot_send_is_refused_as_the_builder_s():
    # A lone surrogate is a str to Python and no text to UTF-8: refused as
    # a reason of no bytes, a FennecError, never the UnicodeEncodeError.
    for reason in ["\ud800", "a\udfffb"]:
        with pytest.raises(FennecError, match="a text of 1 to 200 bytes"):
            collection("t").where("id", 1).to_delete(require=1, reason=reason)
        with pytest.raises(FennecError, match="a text of 1 to 200 bytes"):
            collection("t").require(1, reason=reason)


def test_an_unbound_query_has_text_but_cannot_run():
    q = collection("t")
    assert q.to_fennecql() == ("get t", [])
    with pytest.raises(FennecError, match="not bound"):
        q.rows()


def test_a_tuple_a_numpy_like_list_and_a_naive_datetime_are_values():
    class Vec:
        def tolist(self):
            return [0.5, 0.25]

    q = collection("t").where("v", "=", Vec()).where("t", "in", ("a", "b"))
    q = q.where("at", ">=", datetime(2026, 1, 2, 3, 4, 5, 678000))
    assert q.to_fennecql()[1] == [[0.5, 0.25], "a", "b", "2026-01-02T03:04:05.678Z"]
    with pytest.raises(FennecError, match="cannot be used as a fennecdb value"):
        collection("t").where("v", "=", object()).to_fennecql()


class NumpyTimes:
    """What NumPy's `datetime64[ns]`, one or an array of them, does: it lists
    integers, its times only once it is of milliseconds."""

    class dtype:
        kind = "M"

    def __init__(self, unit="ns"):
        self.unit = unit

    def astype(self, dtype):
        assert dtype == "datetime64[ms]"
        return NumpyTimes("ms")

    def tolist(self):
        return [1767323045678000000, None] if self.unit == "ns" else [datetime(2026, 1, 2, 3, 4, 5, 678000), None]


def test_a_date_is_its_day_and_numpys_times_are_times():
    q = collection("t").where("at", ">=", date(2026, 1, 2)).where("times", "=", NumpyTimes())
    assert q.to_fennecql()[1] == ["2026-01-02", ["2026-01-02T03:04:05.678Z", None]]
    assert collection("t").to_insert({"at": date(2026, 1, 2), "j": {"days": [date(2026, 1, 3)]}}) == (
        "put t {at: $1, j: $2}",
        ["2026-01-02", {"days": ["2026-01-03"]}],
    )


def test_a_param_is_one_parameter_by_its_identity():
    amount = param(300)
    assert isinstance(amount, Param) and amount.value == 300
    q = collection("accounts").where({"name": "ada", "balance": {"gte": amount}})
    assert q.to_update({"balance": expr("balance - ?", amount)}, require=1) == (
        "set accounts {balance: balance - $1} where name = $2 and balance >= $1 require 1",
        [300, "ada"],
    )
    # Two params of one value are two parameters, as two values are.
    assert collection("t").where("a", param(1)).where("b", param(1)).to_fennecql() == (
        "get t where a = $1 and b = $2",
        [1, 1],
    )
    # Every text numbers afresh: asked twice, a query says the same.
    twice = collection("t").where("a", amount).where("b", "in", [amount, 7])
    assert twice.to_fennecql() == twice.to_fennecql() == ("get t where a = $1 and b in [$1, $2]", [300, 7])
    # A param is a value, never an operator map, and a point's or metres'
    # check looks through it to its value.
    assert collection("t").where({"a": param({"gte": 1})}).to_fennecql() == ("get t where a = $1", [{"gte": 1}])
    at, far = param([13.4, 52.5]), param(500)
    assert collection("t").where({"loc": {"distance": {"from": at, "lte": far}}}).order(
        distance("loc", at)
    ).to_fennecql() == ("get t where distance(loc, $1) <= $2 order distance(loc, $1) asc", [[13.4, 52.5], 500])
    with pytest.raises(FennecError, match="distance compares metres"):
        collection("t").where({"loc": {"distance": {"from": at, "lte": param("far")}}})
    with pytest.raises(FennecError, match="distance takes"):
        collection("t").where({"loc": {"distance": {"from": param("here"), "lte": 5}}})
    # A param is a value of its own: not one of another param, not an
    # element inside a value, and never changed once made.
    with pytest.raises(FennecError, match=r"param\(\) takes a value, not another param\(\)"):
        param(amount)
    with pytest.raises(FennecError, match="cannot be used as a fennecdb value"):
        collection("t").where("a", [amount]).to_fennecql()
    with pytest.raises(AttributeError):
        amount.value = 1


class NumpyTrue:
    """As numpy's `np.True_` is, what a comparison there answers: true to
    Python, and not its `True`."""

    def __bool__(self):
        return True

    def __repr__(self):
        return "np.True_"


def test_a_flag_is_true_or_false():
    """An insert's `if_absent` given `np.True_`, or 1, was dropped, and
    `required="false"`, as an environment gives it, was true."""
    t = collection("t")
    flags = {
        "if_absent": lambda v: t.to_insert({"id": 1}, if_absent=v),
        "required": lambda v: t.lookup("u", on="t_id", required=v).to_fennecql(),
        "exact": lambda v: t.near("v", [1], exact=v).to_fennecql(),
        "prefix": lambda v: t.match("body", "x", prefix=v).to_fennecql(),
    }
    for what, made in flags.items():
        for given, said in [(1, "1"), (0, "0"), ("true", '"true"'), ("false", '"false"'), ("", '""'), (NumpyTrue(), "np.True_")]:
            with pytest.raises(FennecError, match=re.escape(f"{what} is true or false: {said}") + "$") as e:
                made(given)
            assert e.value.status == 0
        assert what.replace("_", " ") in made(True)[0]
        # None is one not given, as False is.
        assert made(None) == made(False)
        assert what.replace("_", " ") not in made(False)[0]


def test_select_of_an_empty_list_is_refused_and_of_none_is_every_field():
    """The list of the fields a user may see, empty, showed them all."""
    seen: list = []
    for made in (
        lambda: collection("t").where("id", 1).select(seen),
        lambda: collection("t").select(seen, ()),
        lambda: collection("t").lookup("n", on="t_id", select=seen),
    ):
        with pytest.raises(FennecError, match=r"^select names the fields it answers, one at least: '\*' is every one$"):
            made()
    for cols in ((), ("*",), (["*"],)):
        assert collection("t").select("title").select(*cols).to_fennecql() == ("get t", [])
    assert collection("t").lookup("n", on="t_id", select=None).to_fennecql() == ("get t lookup n on t_id", [])


def test_what_is_the_statements_text_is_no_value():
    """Inside a value there is no text for it to be."""
    where = "where a plain value goes"
    for given, what in [(expr("now()"), "an expr()"), (inc(1), "an inc()"), (raw("a = 1"), "a condition")]:
        words = re.escape(f"this object cannot be used as a fennecdb value ({what} {where})")
        for made in (
            lambda: collection("t").to_insert({"meta": [given]}),
            lambda: collection("t").where("id", 1).to_update({"meta": {"at": given}}),
            lambda: collection("t").where("at", ">=", given).to_fennecql(),
            lambda: call("t", {"at": given}).to_call(),
        ):
            with pytest.raises(FennecError, match=words):
                made()
    # A field's own value in a write is where each goes.
    assert collection("t").where("id", 1).to_update({"at": expr("now()"), "n": inc(1)}) == (
        "set t {at: now(), n: coalesce(n, 0) + $1} where id = $2",
        [1, 1],
    )


def test_insert_new_sends_insert_and_takes_no_if_absent():
    rec = Recorder()
    q = Query("docs", rec)
    assert q.insert_new({"id": 1, "title": "a"}) == 0
    assert q.insert_new([]) == 0
    assert q.insert_new([], returning=True) == []
    assert rec.sent == [("insert docs {id: $1, title: $2}", [1, "a"])]
    # `if absent` passes over a held id, which is insert's: this one refuses it.
    with pytest.raises(TypeError):
        q.to_insert_new({"id": 1}, if_absent=True)

    class Awaited:
        def __init__(self):
            self.sent = []

        async def query(self, text, params=None):
            self.sent.append((text, params))
            return {"affected": 1}

    client = Awaited()
    assert asyncio.run(AsyncQuery("docs", client).insert_new({"id": 1}, require=1)) == 1
    assert client.sent == [("insert docs {id: $1} require 1", [1])]


def test_an_inner_query_comes_from_a_client_or_from_none():
    rec = Recorder()
    want = ("get orders where customer in (get customers select id where country = $1)", ["TR"])
    for inner in (
        Query("customers", rec).select("id").where("country", "TR"),
        AsyncQuery("customers", object()).select("id").where("country", "TR"),
        collection("customers").select("id").where("country", "TR"),
    ):
        assert collection("orders").where("customer", "in", inner).to_fennecql() == want
        assert collection("orders").where({"customer": {"in": inner}}).to_fennecql() == want
    # Its text goes inside the query around it, never on its own.
    assert rec.sent == []


# ---------------------------------------------------------- against the server


@pytest.fixture()
def shelf(client):
    name = fresh("shelf")
    notes = fresh("notes")
    client.query(
        f"create collection {name} (title text, year int @sorted, lang text @hash, "
        "tags [text], body text @text, embed vector<3> @hnsw(cosine))"
    )
    client.query(f"create collection {notes} (doc_id int @hash, stars int)")
    docs = client.collection(name)
    assert (
        docs.insert(
            [
                {"title": "Night at the oasis", "year": 2024, "lang": "en", "tags": ["desert"],
                 "body": "a night under the stars at the oasis", "embed": [0.1, 0.2, 0.3]},
                {"title": "Dunes", "year": 2021, "lang": "en", "tags": ["desert", "sand"],
                 "body": "dunes move with the wind", "embed": [0.9, 0.1, 0.0]},
                {"title": "Kum", "year": 2023, "lang": "tr", "tags": ["sand"],
                 "body": "kum ve rüzgar", "embed": [0.2, 0.8, 0.1]},
            ]
        )
        == 3
    )
    client.collection(notes).insert([{"doc_id": 1, "stars": 5}, {"doc_id": 1, "stars": 3}, {"doc_id": 3, "stars": 4}])
    try:
        yield name, notes
    finally:
        client.query(f"drop collection if exists {name}")
        client.query(f"drop collection if exists {notes}")


def test_builder_answers_are_the_texts_answers(client, shelf):
    name, notes = shelf
    docs = client.collection(name)
    v = [0.1, 0.2, 0.3]
    pairs = [
        (docs.select("title").where("year", ">=", 2022).order("year", "desc"),
         f"get {name} select title where year >= $1 order year desc", [2022]),
        (docs.select("title").where({"lang": "en", "tags": {"has": "sand"}}),
         f"get {name} select title where lang = $1 and tags has $2", ["en", "sand"]),
        (docs.select("title").where(or_({"lang": "tr"}, {"year": {"lt": 2022}})).order("title"),
         f"get {name} select title where lang = $1 or year < $2 order title asc", ["tr", 2022]),
        (docs.select("title").near("embed", v).limit(2),
         f"get {name} select title near embed $1 limit $2", [v, 2]),
        (docs.select("title").match("body", "oasis stars"),
         f"get {name} select title match body $1", ["oasis stars"]),
        (docs.select("title").where("id", "in", [1, 3]).lookup(notes, on="doc_id", select=["stars"], order=[("stars", "desc")]),
         f"get {name} select title where id in [$1, $2] lookup {notes} on doc_id select stars order stars desc", [1, 3]),
        (docs.select("lang", "count(*)").group("lang").order("lang"),
         f"get {name} select lang, count(*) group lang order lang asc", []),
    ]
    for q, text, params in pairs:
        assert q.to_fennecql() == (text, params)
        assert q.rows() == client.query(text, params)
        assert q.rows()  # an answer worth comparing
    assert docs.where("lang", "en").count() == client.query(f"get {name} where lang = $1 count", ["en"])[0]["count"] == 2
    assert docs.order("year").first()["title"] == "Dunes"
    assert docs.where("lang", "xx").first() is None
    assert any("near" in line or "hnsw" in line.lower() for line in docs.near("embed", v).limit(1).explain())


def test_a_comment_at_the_end_of_a_raw_or_an_expr_ends_there(client, shelf):
    """It took the `require` after it, and both English rows were written
    where one was to be."""
    name, _ = shelf
    docs = client.collection(name)
    english = docs.where(raw("lang = ? -- the English ones", "en"))
    with pytest.raises(FennecError) as e:
        english.update({"year": expr("year + 1 -- a year on"), "title": "x"}, require=1)
    assert e.value.status == 412
    assert english.count() == 2 and docs.where("title", "x").count() == 0
    assert english.where("year", "<", 2022).select("title").rows() == [{"title": "Dunes"}]


def test_a_raw_narrows_like_is_a_pattern_and_first_counts_every_row(client, shelf):
    name, _ = shelf
    docs = client.collection(name)
    # Bare, the `or` of the raw took the English rows with the Turkish one.
    tr = docs.where("lang", "tr").where(raw("year = ? or year = ?", 2023, 2021))
    assert [r["title"] for r in tr.select("title").rows()] == ["Kum"]
    # `D%` is what begins with a D, `contains` the text anywhere.
    assert [r["title"] for r in docs.select("title").where("title", "like", "D%").rows()] == ["Dunes"]
    assert docs.where("title", "like", "d%").count() == 0
    assert docs.where("title", "contains", "D%").count() == 0
    assert docs.where("title", "contains", "u").count() == 2
    # A limit picks the rows an ungrouped aggregate folds, so the one `first`
    # added counted one row of three; one the caller wrote stays theirs.
    folded = docs.select("count(*)", "sum(year)")
    assert folded.first() == {"count": 3, "sum(year)": 6068}
    assert folded.order("year", "desc").limit(2).first() == {"count": 2, "sum(year)": 4047}
    assert docs.select("lang", "count(*)").group("lang").order("lang").first() == {"lang": "en", "count": 2}
    assert tr.delete() == 1
    assert docs.count() == 2


def test_builder_writes_are_the_texts_writes(client, shelf):
    name, _ = shelf
    docs = client.collection(name)
    assert docs.where("lang", "tr").update({"year": 2025}) == 1
    assert client.query(f"get {name} select year where lang = $1", ["tr"]) == [{"year": 2025}]
    with pytest.raises(FennecError) as e:
        docs.delete()
    assert e.value.status == 0
    assert docs.where("year", "<", 2022).delete() == 1
    assert docs.count() == 2
    assert docs.delete(all=True) == 2
    assert docs.count() == 0


def test_an_insert_if_absent_writes_over_no_row(client):
    """The lock its owner holds, asked for by another with an `if_absent`
    that is true and not `True`, was theirs."""
    name = fresh("locks")
    client.query(f"create collection {name} (k text @unique, owner text)")
    locks = client.collection(name)
    try:
        assert locks.insert({"id": 1, "k": "job", "owner": "w1"}, if_absent=True) == 1
        assert locks.insert({"id": 1, "k": "job", "owner": "w2"}, if_absent=True) == 0
        for given in (1, "true", NumpyTrue()):
            with pytest.raises(FennecError, match="^if_absent is true or false: "):
                locks.insert({"id": 1, "k": "job", "owner": "w2"}, if_absent=given)
            with pytest.raises(FennecError, match="^if_absent is true or false: "):
                asyncio.run(AsyncQuery(name, client).insert({"id": 1, "k": "job", "owner": "w2"}, if_absent=given))
        assert locks.rows() == [{"id": 1, "k": "job", "owner": "w1"}]
    finally:
        client.query(f"drop collection if exists {name}")


def test_the_async_builder_awaits_the_same_answers(client, shelf):
    name, notes = shelf

    async def go():
        async with AsyncClient(URL, TOKEN) as db:
            docs = db.collection(name)
            q = docs.select("title").where("year", ">=", 2022).order("year", "desc")
            assert await q.rows() == client.query(*q.to_fennecql())
            assert await docs.where("lang", "en").count() == 2
            assert (await docs.order("year").first())["title"] == "Dunes"
            assert await docs.select("count(*)").first() == {"count": 3}
            assert await db.collection(notes).where("doc_id", 3).update({"stars": 1}) == 1
            assert await db.collection(notes).insert({"doc_id": 2, "stars": 2}) == 1
            assert await db.collection(notes).where("stars", "<=", 2).delete() == 2
            # Every write answers its rows, as `Query`'s.
            held = {"id": 9, "doc_id": 1, "stars": 3}
            assert await db.collection(notes).insert(held, returning=["id"]) == [{"id": 9}]
            assert await db.collection(notes).upsert(held, {"stars": 5}, returning=True) == [{**held, "stars": 5}]
            assert await db.collection(notes).insert([], returning=True) == []
            assert await db.collection(notes).where("id", 9).delete(returning=["stars"]) == [{"stars": 5}]

    asyncio.run(go())


def test_the_async_query_takes_what_the_query_takes():
    """An endpoint of one is the other's, awaited: `insert` and `upsert`
    lacked `returning` there, a TypeError."""
    for name in [n for n in vars(Query) if not n.startswith("_")]:
        assert inspect.signature(getattr(AsyncQuery, name)) == inspect.signature(getattr(Query, name)), name


def test_marks_and_facets_come_back_where_the_server_puts_them(client):
    name = fresh("marks")
    client.query(f"create collection {name} (body text @text, kind text, meta json)")
    try:
        client.collection(name).insert(
            [
                {"body": "rust and go", "kind": "lang", "meta": {"lang": "en"}},
                {"body": "rust compiler", "kind": "tool", "meta": {"lang": "en"}},
                {"body": "python", "kind": "lang", "meta": {"lang": "tr"}},
            ]
        )
        docs = client.collection(name)
        rows = docs.select("kind").highlight("body").match("body", "rust").rows()
        # Offsets into the text, UTF-16 code units: `rust` is the first four.
        assert sorted((r["kind"], r["highlight(body)"]) for r in rows) == [
            ("lang", [[0, 4]]),
            ("tool", [[0, 4]]),
        ]
        assert rows.facets == {}
        tagged = docs.select("kind").highlight("body", pre="<b>", post="</b>").match("body", "rust")
        assert sorted(r["highlight(body)"] for r in tagged.rows()) == [
            "<b>rust</b> and go",
            "<b>rust</b> compiler",
        ]
        snip = docs.snippet("body", 5).match("body", "compiler").first()["snippet(body)"]
        assert snip == {"marks": [[5, 13]], "text": "rust compiler"}

        # Counted over every row matched, the page holding one of them.
        page = docs.select("kind").facet("kind").facet("meta.lang", top=1).order("kind").limit(1).rows()
        assert page == [{"kind": "lang"}]
        assert page.facets == {
            "kind": [FacetCount("lang", 2), FacetCount("tool", 1)],
            "meta.lang": [FacetCount("en", 2)],
        }
        assert docs.facet("kind").count() == 3
        # The client hands the same: `Rows` for a query with facets, the
        # bare list for one without, and a batch's result as it came.
        got = client.query(f"get {name} select kind order kind limit 1 facet kind")
        assert got == [{"kind": "lang"}] and got.facets["kind"][0] == ("lang", 2)
        assert type(client.query(f"get {name} select kind")) is list
        out = client.batch([(f"get {name} select kind limit 1 facet kind", [])])
        assert out["results"][0]["facets"]["kind"] == [
            {"value": "lang", "count": 2},
            {"value": "tool", "count": 1},
        ]

        async def go():
            async with AsyncClient(URL, TOKEN) as db:
                got = await db.collection(name).where("kind", "lang").facet("meta.lang").rows()
                assert len(got) == 2
                assert sorted(got.facets["meta.lang"]) == [("en", 1), ("tr", 1)]
                raw = await db.query(f"get {name} limit 1 facet kind top 1")
                assert raw.facets == {"kind": [FacetCount("lang", 2)]}

        asyncio.run(go())
    finally:
        client.query(f"drop collection if exists {name}")
