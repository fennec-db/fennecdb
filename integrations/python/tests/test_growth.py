"""What a 1.x release may not change of a type a caller's code was written
for (docs/design/integrations.md, "How an SDK's types grow"): no other test
sees it, since a test reads the types it runs over."""

import fennecdb


def test_a_result_tuple_keeps_its_items():
    """One more field, last and with a default, breaks `for value, count in
    rows.facets["brand"]`, `dict()` of it, `==` and `[-1]`. What a release
    adds is an attribute beside the items; a tuple new in a release is added
    here as it ships. `Retry` is a caller's to make, never one handed over."""
    results = {
        name: t._fields
        for name, t in vars(fennecdb).items()
        if isinstance(t, type) and issubclass(t, tuple) and t is not fennecdb.Retry
    }
    assert results == {
        "Changes": ("writes", "next", "seq"),
        "FacetCount": ("value", "count"),
        "HeldSlot": ("slot", "status", "since"),
        "LastRun": ("slot", "outcome", "status", "reason", "skipped"),
        "NamedStatement": (
            "name",
            "version",
            "signature",
            "writes",
            "comment",
            "broken",
            "after",
            "schedule",
            "next",
            "last",
            "held",
            "hook",
            "armed",
        ),
    }
