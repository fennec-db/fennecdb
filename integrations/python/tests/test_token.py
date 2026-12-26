"""A token as a client's requests carry it: without the white space around
it, as a file read whole ends in a line break, and refused where it is given
when no request carries it, never shown. `http.client` said such a token, all
of it, in its `ValueError`, so a good one was in the traceback and the log.
Against a scripted server on loopback, no fennec-server needed."""

import asyncio
import traceback

import pytest

from fennecdb import AsyncClient, Client, relay
from test_retry import OK, Server

CONTROL = "the token holds a line break or another control character, which no request can send"
LETTER = "the token holds a letter that is not Unicode, which no request can send"
UNSENDABLE = [
    ("s3cr3t\nof two lines", CONTROL),
    ("s3c\rr3t", CONTROL),
    ("s3c\x00r3t", CONTROL),
    ("s3c\x1br3t", CONTROL),
    ("s3cr3t\x7f", CONTROL),
    ("s3cr3t\udce9", LETTER),
]


def _bearers(server):
    """The `Authorization` of each request read, None for none."""
    out = []
    for _, head in server.seen:
        said = [line.split(": ", 1)[1] for line in head.split("\r\n") if line.lower().startswith("authorization:")]
        out.append(said[0] if said else None)
    server.seen.clear()
    return out


@pytest.mark.parametrize(
    "token, carried",
    [
        ("s3cr3t", "Bearer s3cr3t"),
        ("s3cr3t\n", "Bearer s3cr3t"),
        ("s3cr3t\r\n", "Bearer s3cr3t"),
        (" \t\x0c s3cr3t \n\n", "Bearer s3cr3t"),
        # White space inside is the token's own, and a letter outside ASCII
        # goes as the server reads it, in UTF-8.
        ("two\twords here", "Bearer two\twords here"),
        ("s3cr3t-é-ş", "Bearer s3cr3t-é-ş"),
        # None, as an empty one is none.
        ("\n", None),
        (" \r\n", None),
        ("", None),
        (None, None),
    ],
    ids=repr,
)
def test_the_white_space_around_a_token_is_none_of_it(token, carried):
    server = Server(*[OK] * 9)
    try:
        # Every way a request goes: a statement, a copy's, a batch, a GET
        # beside them, and with a token assigned.
        db = Client(server.url, token)
        db.query("put t {n: 1}")
        db.with_idempotency_key("k").query("put t {n: 1}")
        db.batch([("put t {n: 1}", [])])
        db.move_consumer("c", 1)
        db.token = "another"
        db.token = token
        db.query("put t {n: 1}")
        db.close()

        async def go():
            async with AsyncClient(server.url, token) as db:
                await db.query("put t {n: 1}")
                await db.with_idempotency_key("k").query("put t {n: 1}")
                await db.batch([("put t {n: 1}", [])])
                db.token = "another"
                db.token = token
                await db.query("put t {n: 1}")

        asyncio.run(go())
        assert _bearers(server) == [carried] * 9
    finally:
        server.close()


@pytest.mark.parametrize("token, words", UNSENDABLE, ids=[repr(t) for t, _ in UNSENDABLE])
def test_a_token_no_request_carries_is_refused_where_it_is_given_and_never_shown(token, words, capsys):
    server = Server()
    try:
        held = Client(server.url, "held"), AsyncClient(server.url, "held")
        gives = [lambda c=c: c(server.url, token) for c in (Client, AsyncClient)]
        gives += [lambda db=db: setattr(db, "token", token) for db in held]
        for give in gives:
            with pytest.raises(ValueError) as e:
                give()
            assert str(e.value) == words
            said = "".join(traceback.format_exception(type(e.value), e.value, e.value.__traceback__)) + repr(e.value.args)
            assert "s3c" not in said and "r3t" not in said
        assert [db.token for db in held] == ["held", "held"]
        # The relay's `--token` is refused as its other flags are.
        with pytest.raises(SystemExit) as stop:
            relay.main([server.url, "--consumer", "c", "--once", "--token", token])
        assert stop.value.code == 2
        said = capsys.readouterr().err
        assert words in said and "s3c" not in said and "r3t" not in said
        assert server.seen == []
    finally:
        server.close()


@pytest.mark.parametrize("token, what", [(b"s3cr3t\n", "a bytes"), (["s3cr3t"], "a list"), (7, "an int")])
def test_a_token_is_a_text(token, what):
    """Bytes were sent as Python writes them, `Bearer b's3cr3t'`: refused
    for good, the client saying nothing of it."""
    for client in (Client, AsyncClient):
        with pytest.raises(TypeError, match=f"^a token is a text, not {what}$"):
            client("http://127.0.0.1:1", token)
