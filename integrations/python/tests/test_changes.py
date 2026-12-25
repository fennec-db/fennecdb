"""The change stream: every write on the server's disk, read as a consumer
the server keeps the cursor of (`fennec-server --cdc`)."""

import os
import subprocess
import sys

import pytest

from conftest import TOKEN, URL, fresh
from fennecdb import FennecError


def mine(writes, name):
    return [w for w in writes if w["collection"] == name]


def test_follow_has_every_write_and_commits_what_the_loop_finished(client):
    name, consumer = fresh("cdc"), fresh("consumer")
    client.consumer(consumer)
    client.query(f"create collection {name} (t text)")
    client.query(f'put {name} [{{t: "a"}}, {{t: "b"}}]')
    client.query(f'set {name} {{t: "c"}} where t = "a"')
    client.query(f'del {name} where t = "b"')
    try:
        seen = []
        for batch in client.follow(consumer, wait=5):
            seen += mine(batch, name)
            if len(seen) >= 5:
                break
        assert [(w["op"], (w.get("doc") or {}).get("t")) for w in seen] == [
            ("create", None),
            ("put", "a"),
            ("put", "b"),
            ("put", "c"),
            ("del", None),
        ]
        seqs = [w["seq"] for w in seen]
        assert seqs == sorted(seqs)
        # The last batch was not committed -- the loop left before asking
        # for the next -- so it is read again.
        again = client.changes(consumer=consumer, wait=1)
        assert mine(again.writes, name)
    finally:
        client.forget_consumer(consumer)
        client.query(f"drop collection if exists {name}")


def test_a_cursor_moves_only_when_committed(client):
    name, consumer = fresh("cdc"), fresh("consumer")
    client.consumer(consumer)
    client.query(f"create collection {name} (t text)")
    try:
        first = client.changes(consumer=consumer, wait=5)
        assert first.writes
        # Where the writes end: at or past the page's last.
        assert first.seq >= first.next
        assert client.changes(consumer=consumer, wait=1).writes[0] == first.writes[0]
        assert client.move_consumer(consumer, first.next)["since"] == first.next
        listed = {c["name"]: c for c in client.consumers()}
        assert listed[consumer]["since"] == first.next
        # From a cursor it names itself, the stream goes on from there.
        assert client.changes(since=first.next - 1, limit=1).writes[0]["seq"] == first.next
    finally:
        client.forget_consumer(consumer)
        client.query(f"drop collection if exists {name}")


def test_a_consumer_made_again_goes_on_from_where_it_stood(client):
    """A program that makes its consumer each time it starts, as `follow`
    and the relay do, goes on from where it committed: made again, a
    consumer stays where it stands, whatever start is asked, and the writes
    made while the program was stopped come next."""
    name, consumer = fresh("cdc"), fresh("consumer")
    client.consumer(consumer)
    client.query(f"create collection {name} (t text)")
    try:
        first = client.changes(consumer=consumer, wait=5)
        assert client.move_consumer(consumer, first.next)["since"] == first.next
        client.query(f'put {name} {{t: "while stopped"}}')
        for start in (None, 0):
            assert client.consumer(consumer, start)["since"] == first.next
        # On disk once an fsync covers it: read from where the consumer
        # stands until it is there.
        for _ in range(20):
            got = mine(client.changes(consumer=consumer, wait=5).writes, name)
            if got:
                break
        assert [(w["op"], w["doc"]["t"]) for w in got] == [("put", "while stopped")]
        # A commit sent the old way, as a make ahead of where it stands, is
        # refused rather than taken for a make and left where it was.
        with pytest.raises(FennecError) as stale:
            client.consumer(consumer, got[0]["seq"])
        assert stale.value.status == 409
        assert client.consumer(consumer)["since"] == first.next
        # A consumer that is not there is not moved into being.
        client.forget_consumer(consumer)
        with pytest.raises(FennecError) as refused:
            client.move_consumer(consumer, first.next)
        assert refused.value.status == 404
    finally:
        client.forget_consumer(consumer)
        client.query(f"drop collection if exists {name}")


def test_the_relay_hands_writes_on_and_moves_the_cursor_after(client):
    name, consumer = fresh("cdc"), fresh("relay")
    client.query(f"create collection {name} (t text)")
    env = dict(os.environ, FENNEC_TOKEN=TOKEN or "")
    relay = [sys.executable, "-m", "fennecdb.relay", URL, "--consumer", consumer, "--once"]
    try:
        # Made at the last write on disk: what comes after is relayed.
        subprocess.run(relay, env=env, check=True, capture_output=True, timeout=60)
        client.query(f'put {name} {{t: "relayed"}}')
        out = ""
        for _ in range(20):
            out += subprocess.run(relay, env=env, check=True, capture_output=True, text=True, timeout=60).stdout
            if "relayed" in out:
                break
        assert '"relayed"' in out
        # Handed on, then committed: not relayed twice.
        again = subprocess.run(relay, env=env, check=True, capture_output=True, text=True, timeout=60).stdout
        assert "relayed" not in again
        # A flag is written whole: `--con` was read as `--consumer`.
        for short in (["--con", consumer], ["--consumer", consumer, "--on"]):
            got = subprocess.run([*relay[:4], *short], env=env, capture_output=True, text=True, timeout=60)
            assert got.returncode == 2 and got.stdout == "", got
            assert "--consumer" in got.stderr or "unrecognized arguments: --on" in got.stderr
    finally:
        client.forget_consumer(consumer)
        client.query(f"drop collection if exists {name}")


def test_the_relay_refuses_an_address_that_is_none_and_a_second_place(client):
    """`--to ""`, a variable left unset, was a traceback once a batch was
    read; `--to file:...` was opened, and the cursor moved past the batch;
    of two `--consumer` the second was made on the server, the first left."""
    relay = [sys.executable, "-m", "fennecdb.relay"]
    env = dict(os.environ, FENNEC_TOKEN=TOKEN or "")
    one, two = fresh("relay"), fresh("relay")
    hook = "http://127.0.0.1:9/hook"
    only = "a second time: a relay is one consumer's, and hands its writes to one place"
    for line, words in [
        ([URL, "--consumer", one, "--to", ""], "argument --to: not an http(s) URL: ''"),
        ([URL, "--consumer", one, "--to", "file:///dev/null"], "argument --to: not an http(s) URL: 'file:///dev/null'"),
        (["", "--consumer", one], "argument url: not an http(s) URL: ''"),
        ([URL, "--consumer", ""], "argument --consumer: a consumer has a name, not an empty one"),
        ([URL, "--consumer", one, "--consumer", two], f"--consumer {only}"),
        ([URL, "--consumer", one, "--to", hook, "--to", hook], f"--to {only}"),
    ]:
        got = subprocess.run([*relay, *line, "--once"], env=env, capture_output=True, text=True, timeout=60)
        assert got.returncode == 2 and got.stdout == "", got
        assert got.stderr.rstrip().endswith(f"error: {words}"), got.stderr
    # Refused before the server was asked for anything.
    assert not {one, two} & {c["name"] for c in client.consumers()}
