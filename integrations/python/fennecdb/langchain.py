"""A LangChain vector store over fennecdb's HTTP endpoint.

    from fennecdb.langchain import FennecVectorStore

    store = FennecVectorStore(embeddings, "docs", url="http://127.0.0.1:8080", token="...")
    store.add_documents(documents)
    store.similarity_search("how do I compact", k=4)

A document is a row: its id, its text, its metadata as JSON, and its vector
under `@hnsw` -- over int8 or bit codes with `quant="int8"` or `"bit"`. The
collection is created on the first write, when the embedding's size is known.
A metadata field named in `metadata_fields` also gets a column of its own,
under `@hash`, and `filter` takes equality over those -- `filter={"source":
"handbook"}` is `where source = $2`, answered by the index, before the search
ranks what passed.

With `full_text=True` the text is indexed for BM25 as well (`@text`), and a
search takes `mode`: `"text"` ranks by the words alone (`match`), with no
embedding of the query, and `"hybrid"` ranks the words and the vector each to
their own depth and fuses the two rankings (`match ... near ... fuse`). A
retriever passes it through `search_kwargs={"mode": "hybrid"}`. The scores
are then BM25's, or the fusion's, not similarities.

Writing an id that is already there replaces it: the old row out and the new
one in, sent as one batch and run under one write lock.
"""

from __future__ import annotations

import json
import re
import uuid
from collections.abc import Mapping
from typing import Any, Callable, Iterable, Sequence

from langchain_core.documents import Document
from langchain_core.embeddings import Embeddings
from langchain_core.vectorstores import VectorStore

from fennecdb import Client, FennecError, _kind, _listed, _only, _unmade, _whole, placeholders

__all__ = ["FennecVectorStore"]

# Names go into the statement's text, so they are held to FennecQL's.
_NAME = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*$")
_TYPES = {"text", "int", "float", "bool", "timestamp"}
_RESERVED = {"id", "lc_id", "content", "metadata", "embedding"}
_METRICS = {"cosine", "l2", "dot"}
_QUANT = {None, "int8", "bit"}
_MODES = {"similarity", "text", "hybrid"}
# What LangChain hands a store's writes for itself: `index` the size of its
# batches, a time-weighted retriever the time it has put in the metadata.
_ITS_OWN = {"batch_size", "current_time"}


def _beside(texts: list, given: Iterable[Any] | None, what: str) -> list:
    """`given`, one for each text, or none. Cut to the shorter list, texts
    were lost whose ids came back as stored, and an id too many had its
    document deleted."""
    given = [] if given is None else _listed(given, f"{what} is")
    if given and len(given) != len(texts):
        raise ValueError(f"{len(texts)} texts and {len(given)} {what}: one each, or none")
    return given


class FennecVectorStore(VectorStore):
    """A collection in fennecdb, holding LangChain documents."""

    def __init__(
        self,
        embedding: Embeddings,
        collection: str = "langchain",
        *,
        url: str = "http://127.0.0.1:8080",
        token: str | None = None,
        client: Client | None = None,
        metric: str = "cosine",
        metadata_fields: dict[str, str] | None = None,
        quant: str | None = None,
        full_text: bool = False,
    ):
        if not _NAME.match(collection):
            raise ValueError(f"not a collection name: {collection!r}")
        if metric not in _METRICS:
            raise ValueError(f"metric is one of {sorted(_METRICS)}, not {metric!r}")
        if quant not in _QUANT:
            raise ValueError(f"quant is None, 'int8' or 'bit', not {quant!r}")
        if quant == "bit" and metric != "cosine":
            raise ValueError("quant='bit' keeps signs, which only cosine can order by")
        fields = dict(metadata_fields or {})
        for name, ty in fields.items():
            if not _NAME.match(name) or name in _RESERVED:
                raise ValueError(f"not a metadata field this store can index: {name!r}")
            if ty not in _TYPES:
                raise ValueError(f"{name}: a field is one of {sorted(_TYPES)}, not {ty!r}")
        self._embedding = embedding
        # `$` takes a line break after the name, as one read from a file has:
        # no part of it, and the server's words quote the name without.
        self.collection = collection.removesuffix("\n")
        self._client = client or Client(url, token)
        self._metric = metric
        self._fields = fields
        self._quant = quant
        self._full_text = full_text
        self._dimension: int | None = None

    @property
    def embeddings(self) -> Embeddings:
        return self._embedding

    # ------------------------------------------------------------ writing

    def add_texts(
        self,
        texts: Iterable[str],
        metadatas: list[dict] | None = None,
        *,
        ids: list[str | None] | None = None,
        **kwargs: Any,
    ) -> list[str]:
        """Writes the texts, each with the metadata and the id beside it: one
        a text, or none."""
        stray = {k: v for k, v in kwargs.items() if k not in _ITS_OWN}
        _only("add_texts", "metadatas and ids", stray, ": nothing was written")
        texts = _listed(texts, "texts is")
        metadatas = _beside(texts, metadatas, "metadatas") or [{} for _ in texts]
        ids = _beside(texts, ids, "ids") or [None] * len(texts)
        if not texts:
            return []
        # A document that came without an id gets one, and so does each of
        # the documents without one among some that have theirs.
        ids = [i or str(uuid.uuid4()) for i in ids]
        # numpy's floats are not JSON's.
        vectors = [[float(x) for x in v] for v in self._embedding.embed_documents(texts)]
        self._ensure(len(vectors[0]))

        docs, params = [], []
        for doc_id, text, meta, vector in zip(ids, texts, metadatas, vectors, strict=True):
            values = [doc_id, text, json.dumps(meta, default=str), vector]
            values += [meta.get(f) for f in self._fields]
            names = ["lc_id", "content", "metadata", "embedding", *self._fields]
            first = len(params) + 1
            docs.append(
                "{" + ", ".join(f"{n}: ${first + i}" for i, n in enumerate(names)) + "}"
            )
            params += values
        self._client.batch(
            [
                (f"del {self.collection} where lc_id in [{placeholders(1, len(ids))}]", ids),
                (f"put {self.collection} [{', '.join(docs)}]", params),
            ]
        )
        return ids

    def delete(self, ids: list[str] | None = None, **kwargs: Any) -> bool | None:
        """Deletes these ids, or every document when `ids` is None."""
        _only("delete", "ids", kwargs, ": nothing was deleted")
        if ids is None:
            statement, params = f"del {self.collection}", []
        else:
            params = _listed(ids, "ids is")
            if not params:
                return True
            statement = (
                f"del {self.collection} where lc_id in [{placeholders(1, len(params))}]"
            )
        self._run(statement, params)
        return True

    def drop_collection(self) -> None:
        """Drops the collection, documents and index together."""
        self._client.query(f"drop collection if exists {self.collection}")
        self._dimension = None

    # ------------------------------------------------------------ reading

    def get_by_ids(self, ids: Sequence[str], /) -> list[Document]:
        ids = _listed(ids, "ids is")
        if not ids:
            return []
        rows = self._run(
            f"get {self.collection} select lc_id, content, metadata "
            f"where lc_id in [{placeholders(1, len(ids))}]",
            ids,
        )
        return [self._document(r) for r in rows]

    def similarity_search(
        self,
        query: str,
        k: int = 4,
        filter: dict | None = None,
        *,
        mode: str = "similarity",
        **kwargs: Any,
    ) -> list[Document]:
        """`mode` as `similarity_search_with_score` takes it."""
        _only("similarity_search", "k, filter and mode", kwargs)
        return [d for d, _ in self.similarity_search_with_score(query, k, filter, mode=mode)]

    def similarity_search_with_score(
        self,
        query: str,
        k: int = 4,
        filter: dict | None = None,
        *,
        mode: str = "similarity",
        **kwargs: Any,
    ) -> list[tuple[Document, float]]:
        """Documents with fennecdb's score: the cosine similarity under
        `cosine`, higher is nearer; the distance under `l2`; the product
        under `dot`. With `mode="text"` or `"hybrid"` (`full_text=True`)
        BM25's score, or the fusion's."""
        _only("similarity_search_with_score", "k, filter and mode", kwargs)
        if mode not in _MODES:
            raise ValueError(f"mode is one of {sorted(_MODES)}, not {mode!r}")
        if mode == "similarity":
            vector = self._embedding.embed_query(query)
            return self.similarity_search_with_score_by_vector(vector, k, filter)
        if not self._full_text:
            raise ValueError(f"mode {mode!r} needs the store made with full_text=True")
        if mode == "text":
            rank, ahead = "match content $1", [query]
        else:
            vector = [float(x) for x in self._embedding.embed_query(query)]
            rank, ahead = "match content $1 near embedding $2 fuse", [query, vector]
        where, params = self._where(filter, first=len(ahead) + 1)
        # `k` a parameter, as the builder sends a limit: one text whatever k.
        rows = self._run(
            f"get {self.collection} select lc_id, content, metadata{where} "
            f"{rank} limit ${len(ahead) + len(params) + 1}",
            [*ahead, *params, _whole(k, "k")],
        )
        return [(self._document(r), r["_score"]) for r in rows]

    def similarity_search_by_vector(
        self, embedding: list[float], k: int = 4, filter: dict | None = None, **kwargs: Any
    ) -> list[Document]:
        _only("similarity_search_by_vector", "k and filter", kwargs)
        pairs = self.similarity_search_with_score_by_vector(embedding, k, filter)
        return [d for d, _ in pairs]

    def similarity_search_with_score_by_vector(
        self, embedding: list[float], k: int = 4, filter: dict | None = None, **kwargs: Any
    ) -> list[tuple[Document, float]]:
        _only("similarity_search_with_score_by_vector", "k and filter", kwargs)
        where, params = self._where(filter, first=2)
        rows = self._run(
            f"get {self.collection} select lc_id, content, metadata{where} "
            f"near embedding $1 limit ${len(params) + 2}",
            [[float(x) for x in embedding], *params, _whole(k, "k")],
        )
        return [(self._document(r), r["_score"]) for r in rows]

    def _select_relevance_score_fn(self) -> Callable[[float], float]:
        # Under `cosine` the score already is 1 - distance, LangChain's
        # relevance; under `dot` the product is, for normalised vectors.
        if self._metric == "l2":
            return self._euclidean_relevance_score_fn
        return lambda score: score

    @classmethod
    def from_texts(
        cls,
        texts: list[str],
        embedding: Embeddings,
        metadatas: list[dict] | None = None,
        *,
        ids: list[str] | None = None,
        **kwargs: Any,
    ) -> "FennecVectorStore":
        store = cls(embedding, **kwargs)
        store.add_texts(texts, metadatas, ids=ids)
        return store

    # ------------------------------------------------------------ inside

    def _ensure(self, dimension: int) -> None:
        if self._dimension == dimension:
            return
        extra = "".join(f", {f} {t} @hash" for f, t in self._fields.items())
        quant = f", quant={self._quant}" if self._quant else ""
        content = "content text @text" if self._full_text else "content text"
        self._client.query(
            f"create collection if not exists {self.collection} ("
            f"lc_id text @hash, {content}, metadata text, "
            f"embedding vector<{dimension}> @hnsw({self._metric}{quant}){extra})"
        )
        if self._full_text:
            # A collection made before without it takes the index now.
            self._client.query(
                f"create index if not exists on {self.collection} (content) @text"
            )
        self._dimension = dimension

    def _run(self, statement: str, params: list) -> Any:
        """A statement over a collection that may not be there yet: a store
        nothing was written to is an empty one, not an error."""
        try:
            return self._client.query(statement, params)
        except FennecError as e:
            if _unmade(e, self.collection):
                return []
            raise

    def _where(self, filter: dict | None, first: int) -> tuple[str, list]:
        """` where f = $n and g in [$m, ...]` over the indexed fields; None
        and `{}` are no filter. A filter that came as `""` or `[]`, read as
        none too, answered every tenant's documents."""
        if filter is None:
            return "", []
        if not isinstance(filter, Mapping):
            raise TypeError(f"filter is a dict of metadata fields, not {_kind(filter)}")
        if not filter:
            return "", []
        terms, params = [], []
        for name, want in filter.items():
            if name not in self._fields:
                raise ValueError(
                    f"`{name}` is not in metadata_fields: only those can be filtered on"
                )
            if isinstance(want, dict):
                if set(want) == {"$eq"}:
                    want = want["$eq"]
                elif set(want) == {"$in"}:
                    want = _listed(want["$in"], f"{name}: $in takes")
                else:
                    raise ValueError(f"{name}: only $eq and $in are supported, not {want}")
            if isinstance(want, (list, tuple, set)):
                values = list(want)
                n = first + len(params)
                terms.append(f"{name} in [{placeholders(n, len(values))}]")
                params += values
            else:
                terms.append(f"{name} = ${first + len(params)}")
                params.append(want)
        return " where " + " and ".join(terms), params

    @staticmethod
    def _document(row: dict) -> Document:
        return Document(
            id=row["lc_id"],
            page_content=row["content"],
            metadata=json.loads(row["metadata"] or "{}"),
        )
