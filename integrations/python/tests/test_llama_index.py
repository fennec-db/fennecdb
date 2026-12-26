"""The LlamaIndex vector store, through the tests LlamaIndex's own vector
store integrations run (Chroma's and Postgres's among them): the class, a
write and a nearest match, a document's nodes deleted by its id, nodes read
and deleted by id and by filter, filters of every operator it takes, and an
index built and queried on top of it."""

import pickle

import pytest
from llama_index.core import Document, MockEmbedding, StorageContext, VectorStoreIndex
from llama_index.core.schema import NodeRelationship, RelatedNodeInfo, TextNode
from llama_index.core.vector_stores.types import (
    BasePydanticVectorStore,
    FilterCondition,
    FilterOperator,
    MetadataFilter,
    MetadataFilters,
    VectorStoreQuery,
)

from conftest import TOKEN, URL, fresh
from fennecdb import FennecError
from fennecdb.llama_index import FennecVectorStore
from test_later import ANOTHER_404, NOT_THERE, Refusing


@pytest.fixture()
def store():
    s = FennecVectorStore(
        fresh("li"),
        url=URL,
        token=TOKEN,
        metadata_fields={"author": "text", "theme": "text", "year": "int"},
    )
    try:
        yield s
    finally:
        s.drop_collection()


@pytest.fixture()
def nodes() -> list[TextNode]:
    def node(text, id_, doc, meta, vector):
        return TextNode(
            text=text,
            id_=id_,
            relationships={NodeRelationship.SOURCE: RelatedNodeInfo(node_id=doc)},
            metadata=meta,
            embedding=vector,
        )

    return [
        node("lorem ipsum", "c330d77f", "test-0", {"author": "Stephen King", "theme": "Friendship", "year": 1982}, [1.0, 0.0, 0.0]),
        node("dolor sit amet", "c3d1e1dd", "test-1", {"author": "Stephen King", "theme": "Mafia", "year": 1974}, [0.0, 1.0, 0.0]),
        node("consectetur adipiscing", "c3ew11cd", "test-2", {"author": "Hermann Hesse", "theme": "Mafia", "year": 1927}, [0.0, 0.0, 1.0]),
        node("sed do eiusmod", "0b31ae71", "test-3", {"author": "Orhan Pamuk", "theme": "Friendship", "year": 1998}, [1.0, 1.0, 0.0]),
    ]


def ids(result):
    return [n.node_id for n in result.nodes]


def test_class():
    names = [b.__name__ for b in FennecVectorStore.__mro__]
    assert BasePydanticVectorStore.__name__ in names


def test_add_and_query(store, nodes):
    assert store.add(nodes) == [n.node_id for n in nodes]
    r = store.query(VectorStoreQuery(query_embedding=[1.0, 0.0, 0.0], similarity_top_k=1))
    assert ids(r) == ["c330d77f"]
    assert r.nodes[0].get_content() == "lorem ipsum"
    assert r.nodes[0].metadata["author"] == "Stephen King"
    assert r.nodes[0].ref_doc_id == "test-0"
    assert r.similarities[0] == pytest.approx(1.0, abs=1e-5)


def test_an_empty_store_answers_nothing(store):
    r = store.query(VectorStoreQuery(query_embedding=[1.0, 0.0, 0.0], similarity_top_k=3))
    assert r.nodes == [] and r.ids == []
    assert store.get_nodes(node_ids=["x"]) == []
    store.delete("test-0")
    store.clear()


def test_adding_a_node_again_replaces_it(store, nodes):
    store.add(nodes)
    changed = nodes[0].model_copy()
    changed.text = "lorem ipsum, again"
    store.add([changed])
    got = store.get_nodes(node_ids=["c330d77f"])
    assert [n.get_content() for n in got] == ["lorem ipsum, again"]
    assert len(store.get_nodes(node_ids=[n.node_id for n in nodes])) == 4


def test_delete_by_document(store, nodes):
    store.add(nodes)
    store.delete("test-0")
    r = store.query(VectorStoreQuery(query_embedding=[1.0, 0.0, 0.0], similarity_top_k=4))
    assert "c330d77f" not in ids(r)
    assert len(r.nodes) == 3


def test_get_and_delete_nodes(store, nodes):
    store.add(nodes)
    got = store.get_nodes(node_ids=["c3d1e1dd", "c3ew11cd"])
    assert sorted(n.node_id for n in got) == ["c3d1e1dd", "c3ew11cd"]
    by_author = MetadataFilters(filters=[MetadataFilter(key="author", value="Stephen King")])
    assert sorted(n.node_id for n in store.get_nodes(filters=by_author)) == ["c330d77f", "c3d1e1dd"]
    store.delete_nodes(node_ids=["c330d77f"])
    store.delete_nodes(filters=MetadataFilters(filters=[MetadataFilter(key="theme", value="Mafia")]))
    # Neither ids nor filters: nothing, not everything.
    store.delete_nodes()
    assert [n.node_id for n in store.get_nodes(node_ids=[n.node_id for n in nodes])] == ["0b31ae71"]
    store.clear()
    assert store.get_nodes(node_ids=["0b31ae71"]) == []


def test_filters_of_no_condition_and_a_stray_name_delete_nothing(store, nodes):
    """An empty list of filters, as a form left blank makes, was `clear()`."""
    store.add(nodes)
    empty = MetadataFilters(filters=[])
    with pytest.raises(ValueError, match="the filters hold no condition, which is every node: clear\\(\\) deletes them all"):
        store.delete_nodes(filters=empty)
    with pytest.raises(TypeError, match="^delete_nodes takes node_ids and filters, not `where`: nothing was deleted$"):
        store.delete_nodes(["c330d77f"], where={"theme": "Mafia"})
    with pytest.raises(TypeError, match=r"^node_ids is a list of values, not a str: one value is \[value\]$"):
        store.delete_nodes("c330d77f")
    assert len(store.get_nodes(filters=empty)) == 4
    # Beside ids it narrows nothing, and no ids are none.
    store.delete_nodes(["c330d77f"], filters=empty)
    store.delete_nodes([])
    assert len(store.get_nodes()) == 3


def test_a_query_and_a_delete_take_the_names_they_read(store, nodes):
    """`query(q, filters=...)` answered every tenant's nodes, and
    `delete(doc, node_ids=[...])` deleted every node of the document."""
    store.add(nodes)
    q = VectorStoreQuery(query_embedding=[1.0, 0.0, 0.0], similarity_top_k=4)
    mafia = MetadataFilters(filters=[MetadataFilter(key="theme", value="Mafia")])
    for stray in ({"filters": mafia}, {"where": {"theme": "Mafia"}}, {"similarity_top_k": 1}):
        with pytest.raises(TypeError, match=f"^query takes a VectorStoreQuery, not `{next(iter(stray))}`$"):
            store.query(q, **stray)
    words = "^delete takes ref_doc_id, not `node_ids`: nothing was deleted$"
    with pytest.raises(TypeError, match=words):
        store.delete("test-0", node_ids=["c3d1e1dd"])
    index = VectorStoreIndex.from_vector_store(store, embed_model=MockEmbedding(embed_dim=3))
    with pytest.raises(TypeError, match=words):
        index.delete_ref_doc("test-0", node_ids=["c3d1e1dd"])
    assert len(store.get_nodes()) == 4
    index.delete_ref_doc("test-0", delete_from_docstore=False)
    assert len(store.get_nodes()) == 3


def test_a_store_takes_the_names_it_reads():
    """`collection_name=` was dropped: two stores given one each shared the
    collection of the default."""
    takes = "collection, url, token, metric, metadata_fields, client, quant and full_text"
    for name in ("collection_name", "metrics", "metadata_field", "api_key"):
        with pytest.raises(TypeError, match=f"^FennecVectorStore takes {takes}, not `{name}`$"):
            FennecVectorStore(url=URL, token=TOKEN, **{name: "docs"})
    # What LlamaIndex makes one from: its own dump, a copy of it, and a
    # class of one's own over it, whose fields are names too.
    made = FennecVectorStore("docs", url=URL, token=TOKEN, metadata_fields={"year": "int"}, quant="int8", stores_text=False)
    for again in (
        FennecVectorStore.from_dict(made.to_dict()),
        FennecVectorStore.from_json(made.to_json()),
        FennecVectorStore.model_validate(made.model_dump()),
        FennecVectorStore(**made.model_dump()),
        pickle.loads(pickle.dumps(made)),
        made.model_copy(),
    ):
        assert again.model_dump() == made.model_dump()

    class Mine(FennecVectorStore):
        team: str = "none"

    assert Mine("docs", url=URL, token=TOKEN, team="red").team == "red"
    with pytest.raises(TypeError, match="not `teem`$"):
        Mine("docs", url=URL, token=TOKEN, teem="red")


def test_a_list_operator_takes_a_list(store, nodes):
    """`nin` given `"Mafia"` compared with its letters, and deleted the very
    nodes it was to keep."""
    store.add(nodes)
    for operator in (FilterOperator.IN, FilterOperator.NIN):
        mafia = MetadataFilters(filters=[MetadataFilter(key="theme", value="Mafia", operator=operator)])
        words = f"^theme: {operator.value} takes a list of values, not a str: one value is \\[value\\]$"
        with pytest.raises(TypeError, match=words):
            store.delete_nodes(filters=mafia)
        with pytest.raises(TypeError, match=words):
            store.query(VectorStoreQuery(query_embedding=[1.0, 0.0, 0.0], similarity_top_k=4, filters=mafia))
    assert len(store.get_nodes()) == 4
    store.delete_nodes(filters=MetadataFilters(filters=[MetadataFilter(key="theme", value=["Mafia"], operator=FilterOperator.NIN)]))
    assert sorted(n.node_id for n in store.get_nodes()) == ["c3d1e1dd", "c3ew11cd"]


def test_how_many_is_read_as_written(worded, nodes):
    worded.add(nodes)
    with pytest.raises(ValueError, match="^similarity_top_k takes a whole number from 0, not 2.9$"):
        worded.query(VectorStoreQuery(query_embedding=[1.0, 0.0, 0.0], similarity_top_k=2.9))
    q = VectorStoreQuery(query_str="eiusmod", query_embedding=[1.0, 0.1, 0.0], similarity_top_k=2, mode="hybrid")
    q.hybrid_top_k = 2.9
    with pytest.raises(ValueError, match="^hybrid_top_k, or sparse_top_k, takes a whole number from 0, not 2.9$"):
        worded.query(q)


def test_filters(store, nodes):
    store.add(nodes)

    def run(*filters, condition=FilterCondition.AND, doc_ids=None):
        q = VectorStoreQuery(
            query_embedding=[1.0, 0.0, 0.0],
            similarity_top_k=4,
            doc_ids=doc_ids,
            filters=MetadataFilters(filters=list(filters), condition=condition),
        )
        return sorted(ids(store.query(q)))

    king = MetadataFilter(key="author", value="Stephen King")
    assert run(king) == ["c330d77f", "c3d1e1dd"]
    assert run(MetadataFilter(key="author", value="Stephen King", operator=FilterOperator.NE)) == ["0b31ae71", "c3ew11cd"]
    assert run(MetadataFilter(key="year", value=1974, operator=FilterOperator.GT)) == ["0b31ae71", "c330d77f"]
    assert run(MetadataFilter(key="year", value=1974, operator=FilterOperator.GTE)) == ["0b31ae71", "c330d77f", "c3d1e1dd"]
    assert run(MetadataFilter(key="year", value=1974, operator=FilterOperator.LT)) == ["c3ew11cd"]
    assert run(MetadataFilter(key="year", value=1974, operator=FilterOperator.LTE)) == ["c3d1e1dd", "c3ew11cd"]
    assert run(MetadataFilter(key="theme", value=["Mafia"], operator=FilterOperator.IN)) == ["c3d1e1dd", "c3ew11cd"]
    assert run(MetadataFilter(key="theme", value=["Mafia"], operator=FilterOperator.NIN)) == ["0b31ae71", "c330d77f"]
    mafia = MetadataFilter(key="theme", value="Mafia")
    assert run(king, mafia) == ["c3d1e1dd"]
    assert run(king, mafia, condition=FilterCondition.OR) == ["c330d77f", "c3d1e1dd", "c3ew11cd"]
    nested = MetadataFilters(filters=[mafia, MetadataFilter(key="year", value=1950, operator=FilterOperator.LT)])
    assert run(king, nested, condition=FilterCondition.OR) == ["c330d77f", "c3d1e1dd", "c3ew11cd"]
    assert run(king, doc_ids=["test-1", "test-3"]) == ["c3d1e1dd"]
    with pytest.raises(ValueError):
        run(MetadataFilter(key="publisher", value="x"))


def test_an_index_on_top(store):
    embed = MockEmbedding(embed_dim=8)
    index = VectorStoreIndex.from_documents(
        [Document(text="fennecdb is a database", doc_id="d1"), Document(text="a desert fox", doc_id="d2")],
        storage_context=StorageContext.from_defaults(vector_store=store),
        embed_model=embed,
    )
    found = index.as_retriever(similarity_top_k=2).retrieve("database")
    assert sorted(n.node.ref_doc_id for n in found) == ["d1", "d2"]
    index.delete_ref_doc("d1")
    found = index.as_retriever(similarity_top_k=2).retrieve("database")
    assert [n.node.ref_doc_id for n in found] == ["d2"]


@pytest.fixture()
def worded():
    s = FennecVectorStore(
        fresh("li"),
        url=URL,
        token=TOKEN,
        metadata_fields={"author": "text", "theme": "text", "year": "int"},
        full_text=True,
        quant="int8",
    )
    try:
        yield s
    finally:
        s.drop_collection()


def test_text_search_ranks_by_the_words(worded, nodes):
    worded.add(nodes)
    q = VectorStoreQuery(query_str="dolor amet", similarity_top_k=2, mode="text_search")
    assert ids(worded.query(q)) == ["c3d1e1dd"]
    # A filter still narrows what is ranked.
    q.filters = MetadataFilters(filters=[MetadataFilter(key="theme", value="Friendship")])
    assert ids(worded.query(q)) == []


def test_hybrid_fuses_the_words_and_the_vector(worded, nodes):
    worded.add(nodes)
    # The vector points at "lorem ipsum", the words at "sed do eiusmod":
    # found by both, "sed do eiusmod" -- nearest after it -- ranks first.
    q = VectorStoreQuery(
        query_str="eiusmod",
        query_embedding=[1.0, 0.1, 0.0],
        similarity_top_k=2,
        mode="hybrid",
    )
    assert ids(worded.query(q)) == ["0b31ae71", "c330d77f"]
    q.hybrid_top_k = 1
    # One a side: each search's best, the words' first on the tie-break.
    assert sorted(ids(worded.query(q))) == ["0b31ae71", "c330d77f"]


def test_modes_are_refused_without_their_index(store, nodes):
    store.add(nodes)
    with pytest.raises(ValueError):
        store.query(VectorStoreQuery(query_str="lorem", similarity_top_k=1, mode="text_search"))
    with pytest.raises(ValueError):
        FennecVectorStore(fresh("li"), url=URL, token=TOKEN, metric="l2", quant="bit")
    with pytest.raises(ValueError):
        FennecVectorStore(fresh("li"), url=URL, token=TOKEN, quant="pq")


def test_a_name_read_with_its_line_break_is_the_collection_s_name():
    """A name read from a file ends in one: kept in the name, a store nothing
    was written to raised the 404 that names the collection without it."""
    for words in NOT_THERE:
        store = FennecVectorStore("docs\n", client=Refusing(words))
        assert store.collection == "docs" and store.get_nodes(["a"]) == []
        store.clear()


def test_a_store_nothing_was_written_to_is_empty_and_any_other_refusal_is_raised():
    """Another collection's 404, a rule's, read as an empty store."""
    near = VectorStoreQuery(query_embedding=[1.0, 0.0, 0.0], similarity_top_k=2)
    for words in NOT_THERE:
        store = FennecVectorStore("docs", client=Refusing(words))
        assert ids(store.query(near)) == [] and store.get_nodes(["a"]) == []
        store.clear()
    for words in ANOTHER_404:
        store = FennecVectorStore("docs", client=Refusing(words))
        for asked in (lambda: store.query(near), store.clear):
            with pytest.raises(FennecError) as e:
                asked()
            assert str(e.value) == words
