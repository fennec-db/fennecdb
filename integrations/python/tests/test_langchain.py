"""The LangChain vector store against LangChain's own standard suite, and
what the suite does not ask: filters, relevance, `from_texts`."""

import re

import pytest
from langchain_core.documents import Document
from langchain_core.indexing import InMemoryRecordManager, index
from langchain_tests.integration_tests import VectorStoreIntegrationTests

from conftest import TOKEN, URL, fresh
from fennecdb import FennecError
from fennecdb.langchain import FennecVectorStore
from test_later import ANOTHER_404, NOT_THERE, Refusing


class TestFennecVectorStore(VectorStoreIntegrationTests):
    @pytest.fixture()
    def vectorstore(self):
        store = FennecVectorStore(self.get_embeddings(), fresh("lc"), url=URL, token=TOKEN)
        try:
            yield store
        finally:
            store.drop_collection()


@pytest.fixture()
def store():
    s = FennecVectorStore(
        VectorStoreIntegrationTests.get_embeddings(),
        fresh("lc"),
        url=URL,
        token=TOKEN,
        metadata_fields={"source": "text", "year": "int"},
    )
    try:
        yield s
    finally:
        s.drop_collection()


def test_a_filter_is_answered_by_the_index(store):
    store.add_documents(
        [
            Document(page_content="alpha", metadata={"source": "wiki", "year": 2024}),
            Document(page_content="beta", metadata={"source": "blog", "year": 2025}),
            Document(page_content="gamma", metadata={"source": "wiki", "year": 2025}),
        ],
        ids=["a", "b", "g"],
    )
    found = store.similarity_search("alpha", k=3, filter={"source": "wiki"})
    assert [d.id for d in found] == ["a", "g"]
    found = store.similarity_search("alpha", k=3, filter={"source": "wiki", "year": 2025})
    assert [d.id for d in found] == ["g"]
    found = store.similarity_search("beta", k=3, filter={"year": {"$in": [2025]}})
    assert [d.id for d in found] == ["b", "g"]
    with pytest.raises(ValueError):
        store.similarity_search("alpha", filter={"author": "x"})


def held(store) -> list[str]:
    return sorted(d.id for d in store.similarity_search("x", k=100))


def test_a_delete_takes_ids_alone(store):
    """`delete(filter=...)`, `where=` and `id=` emptied the collection, and a
    text of two letters deleted two documents."""
    store.add_texts(["alpha", "beta", "gamma"], [{"source": s} for s in "xyx"], ids=["a", "b", "ab"])
    for name, value in [("filter", {"source": "y"}), ("where", {"source": "y"}), ("id", "b"), ("delete_all", False)]:
        with pytest.raises(TypeError, match=f"^delete takes ids, not `{name}`: nothing was deleted$"):
            store.delete(**{name: value})
        with pytest.raises(TypeError, match=f"^delete takes ids, not `{name}`: nothing was deleted$"):
            store.delete(["a"], **{name: value})
    for read in (store.delete, store.get_by_ids):
        with pytest.raises(TypeError, match=r"^ids is a list of values, not a str: one value is \[value\]$"):
            read("ab")
    assert held(store) == ["a", "ab", "b"]
    assert store.delete([]) and store.delete(["ab"])
    assert held(store) == ["a", "b"]
    # LangChain's own word for every document.
    assert store.delete()
    assert held(store) == []


def test_a_search_takes_the_names_it_reads(store):
    """`filters`, for `filter`, answered every tenant's documents."""
    store.add_texts(["alpha", "beta"], [{"source": "wiki"}, {"source": "blog"}], ids=["a", "b"])
    vector = store.embeddings.embed_query("alpha")
    words = "^{} takes {}, not `{}`$"
    named = "k, filter and mode"
    for stray in ({"filters": {"source": "wiki"}}, {"where": {"source": "wiki"}}, {"score_threshold": 0.5}):
        name = next(iter(stray))
        for method, given, takes in [
            ("similarity_search", "alpha", named),
            ("similarity_search_with_score", "alpha", named),
            ("similarity_search_by_vector", vector, "k and filter"),
            ("similarity_search_with_score_by_vector", vector, "k and filter"),
        ]:
            with pytest.raises(TypeError, match=words.format(method, takes, name)):
                getattr(store, method)(given, k=2, **stray)
        with pytest.raises(TypeError, match=words.format("similarity_search", named, name)):
            store.as_retriever(search_kwargs=stray).invoke("alpha")
    # What LangChain itself hands on, by each kind of its retriever: a
    # threshold is its own, taken out before the store is asked.
    for kind, kwargs in [
        ("similarity", {"k": 2, "filter": {"source": "wiki"}, "mode": "similarity"}),
        ("similarity_score_threshold", {"score_threshold": 0.5, "filter": {"source": "wiki"}}),
    ]:
        retriever = store.as_retriever(search_type=kind, search_kwargs=kwargs)
        assert [d.id for d in retriever.invoke("alpha")] == ["a"]


def test_an_index_hands_its_batch_size_and_a_delete_its_ids(store):
    """LangChain's `index` over the store: the `batch_size` it hands
    `add_documents` is no name to refuse."""
    records = InMemoryRecordManager(namespace="fennecdb")
    records.create_schema()

    def run(*texts):
        docs = [Document(page_content=t, metadata={"source": "wiki"}) for t in texts]
        got = index(docs, records, store, cleanup="full", source_id_key="source", key_encoder="sha256")
        return got["num_added"], got["num_deleted"]

    assert run("alpha", "beta") == (2, 0)
    assert run("alpha", "gamma") == (1, 1)
    assert sorted(d.page_content for d in store.similarity_search("x", k=9)) == ["alpha", "gamma"]


def test_a_write_takes_the_names_it_reads(store):
    """`metadata=`, for `metadatas=`, stored the texts with none."""
    texts = ["alpha", "beta"]
    documents = [Document(page_content=t) for t in texts]
    for stray in ({"metadata": [{"source": "wiki"}] * 2}, {"id": ["a", "b"]}, {"collection": "other"}):
        name = next(iter(stray))
        words = f"^add_texts takes metadatas and ids, not `{name}`: nothing was written$"
        with pytest.raises(TypeError, match=words):
            store.add_texts(texts, **stray)
        with pytest.raises(TypeError, match=words):
            store.add_documents(documents, **stray)
    assert held(store) == []
    # The two LangChain hands on for itself, `index` and its time-weighted
    # retriever, which has put the time in the metadata.
    assert store.add_documents(documents, ids=["a", "b"], batch_size=100, current_time=None) == ["a", "b"]
    assert held(store) == ["a", "b"]


def test_a_filter_is_a_dict_or_none(store):
    """A filter that came as `""` or `[]` was none, every tenant's documents."""
    store.add_texts(["alpha", "beta"], [{"source": "wiki"}, {"source": "blog"}], ids=["a", "b"])
    vector = store.embeddings.embed_query("alpha")
    for given, kind in [("", "a str"), ([], "a list"), ((), "a tuple"), (0, "an int"), (False, "a bool"), ("wiki", "a str")]:
        words = f"^filter is a dict of metadata fields, not {kind}$"
        with pytest.raises(TypeError, match=words):
            store.similarity_search("alpha", k=2, filter=given)
        with pytest.raises(TypeError, match=words):
            store.similarity_search_by_vector(vector, k=2, filter=given)
    for none in (None, {}):
        assert [d.id for d in store.similarity_search("alpha", k=2, filter=none)] == ["a", "b"]


def test_a_list_beside_the_texts_is_one_each_or_none(store):
    """`zip` cut them to the shortest: three ids came back for one document
    stored, and an id too many had its document deleted."""
    store.add_texts(["kept"], ids=["z"])
    for texts, beside, words in [
        (["one", "two", "three"], {"metadatas": [{}]}, "3 texts and 1 metadatas: one each, or none"),
        (["one", "two", "three"], {"ids": ["x"]}, "3 texts and 1 ids: one each, or none"),
        (["one"], {"ids": ["x", "z"]}, "1 texts and 2 ids: one each, or none"),
        ([], {"ids": ["z"]}, "0 texts and 1 ids: one each, or none"),
    ]:
        with pytest.raises(ValueError, match=f"^{words}$"):
            store.add_texts(texts, **beside)
    for what, given in [("texts", ("one", None)), ("ids", (["o"], "o")), ("metadatas", (["one"], None))]:
        texts, ids = given
        metadatas = {"source": "wiki"} if what == "metadatas" else None
        with pytest.raises(TypeError, match=f"^{what} is a list of values, not a"):
            store.add_texts(texts, metadatas, ids=ids)
    assert held(store) == ["z"]
    # One each, none, and an id written twice, as they were.
    assert store.add_texts((t for t in ["one", "two"]), [{}, {}], ids=["x", "x"]) == ["x", "x"]
    assert len(store.add_texts(["three"], [], ids=[])) == 1
    assert store.add_texts([]) == []
    assert len(held(store)) == 4


def test_k_is_read_as_written(store):
    """`int` read 2.9 as 2 and "2" as 2."""
    store.add_texts(["alpha", "beta", "gamma"])
    for k in (2.9, "2", float("nan"), None):
        with pytest.raises(ValueError, match=re.escape(f"k takes a whole number from 0, not {k!r}")):
            store.similarity_search("alpha", k=k)
    with pytest.raises(FennecError, match="takes a whole number from 0, not -1"):
        store.similarity_search("alpha", k=-1)

    class Numpy64:
        """As numpy's integers are: a whole number `json` does not write."""

        def __index__(self):
            return 2

    assert len(store.similarity_search("alpha", k=Numpy64())) == 2


def test_an_in_filter_takes_a_list(store):
    """`{"$in": "wiki"}` asked for w, i, k and i."""
    store.add_texts(["alpha"], [{"source": "wiki"}], ids=["a"])
    with pytest.raises(TypeError, match=r"^source: \$in takes a list of values, not a str: one value is \[value\]$"):
        store.similarity_search("alpha", filter={"source": {"$in": "wiki"}})
    assert [d.id for d in store.similarity_search("alpha", filter={"source": {"$in": ("wiki",)}})] == ["a"]


def test_relevance_is_one_for_the_same_text(store):
    store.add_texts(["alpha", "beta"], ids=["a", "b"])
    ((best, score),) = store.similarity_search_with_relevance_scores("alpha", k=1)
    assert best.id == "a"
    assert score == pytest.approx(1.0, abs=1e-5)


def test_from_texts_and_delete_everything():
    embeddings = VectorStoreIntegrationTests.get_embeddings()
    s = FennecVectorStore.from_texts(
        ["one", "two"],
        embeddings,
        metadatas=[{"n": 1}, {"n": 2}],
        ids=["1", "2"],
        collection=fresh("lc"),
        url=URL,
        token=TOKEN,
    )
    try:
        assert sorted(d.metadata["n"] for d in s.get_by_ids(["1", "2"])) == [1, 2]
        s.delete()
        assert s.similarity_search("one", k=2) == []
    finally:
        s.drop_collection()


def test_names_that_would_reach_the_query_text_are_refused():
    embeddings = VectorStoreIntegrationTests.get_embeddings()
    for bad in ["docs; drop collection x", "1docs", ""]:
        with pytest.raises(ValueError):
            FennecVectorStore(embeddings, bad)
    with pytest.raises(ValueError):
        FennecVectorStore(embeddings, "ok", metadata_fields={"a b": "text"})
    with pytest.raises(ValueError):
        FennecVectorStore(embeddings, "ok", metadata_fields={"lc_id": "text"})


@pytest.fixture()
def worded():
    s = FennecVectorStore(
        VectorStoreIntegrationTests.get_embeddings(),
        fresh("lc"),
        url=URL,
        token=TOKEN,
        metadata_fields={"source": "text"},
        full_text=True,
        quant="int8",
    )
    try:
        yield s
    finally:
        s.drop_collection()


def test_text_and_hybrid_search(worded):
    worded.add_texts(
        [
            "compact rewrites the file without its dead records",
            "a checkpoint lands the graph in the file",
            "a replica follows its primary",
        ],
        metadatas=[{"source": "a"}, {"source": "b"}, {"source": "a"}],
        ids=["c", "k", "r"],
    )
    found = worded.similarity_search("dead records", k=3, mode="text")
    assert [d.id for d in found] == ["c"]
    # The words find "k" alone, so it leads whatever the vector ranks.
    found = worded.similarity_search("checkpoint graph", k=3, mode="hybrid")
    assert found[0].id == "k"
    found = worded.similarity_search("checkpoint graph", k=3, mode="hybrid", filter={"source": "a"})
    assert "k" not in [d.id for d in found]
    # Over int8 codes, a text's own vector is still its nearest.
    best = worded.similarity_search("a replica follows its primary", k=1)
    assert best[0].id == "r"
    retriever = worded.as_retriever(search_kwargs={"k": 1, "mode": "text"})
    assert [d.id for d in retriever.invoke("primary")] == ["r"]


def test_modes_and_codes_are_checked(store):
    store.add_texts(["alpha"], ids=["a"])
    with pytest.raises(ValueError):
        store.similarity_search("alpha", mode="text")
    with pytest.raises(ValueError):
        store.similarity_search("alpha", mode="bm25")
    embeddings = VectorStoreIntegrationTests.get_embeddings()
    with pytest.raises(ValueError):
        FennecVectorStore(embeddings, "ok", metric="l2", quant="bit")
    with pytest.raises(ValueError):
        FennecVectorStore(embeddings, "ok", quant="pq")


def test_a_name_read_with_its_line_break_is_the_collection_s_name():
    """A name read from a file ends in one: kept in the name, a store nothing
    was written to raised the 404 that names the collection without it."""
    embeddings = VectorStoreIntegrationTests.get_embeddings()
    for words in NOT_THERE:
        store = FennecVectorStore(embeddings, "docs\n", client=Refusing(words))
        assert store.collection == "docs"
        assert store.similarity_search("x", k=2) == [] and store.delete()


def test_a_store_nothing_was_written_to_is_empty_and_any_other_refusal_is_raised():
    """Another collection's 404, a rule's, read as an empty store."""
    embeddings = VectorStoreIntegrationTests.get_embeddings()
    for words in NOT_THERE:
        store = FennecVectorStore(embeddings, "docs", client=Refusing(words))
        assert store.similarity_search("x", k=2) == [] and store.get_by_ids(["a"]) == []
        assert store.delete()
    for words in ANOTHER_404:
        store = FennecVectorStore(embeddings, "docs", client=Refusing(words))
        for asked in (lambda: store.similarity_search("x", k=2), store.delete):
            with pytest.raises(FennecError, match=f"^{re.escape(words)}$"):
                asked()
