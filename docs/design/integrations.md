# Integrations and deploy

The long form of the invariants [integrations/CLAUDE.md](../../integrations/CLAUDE.md), [deploy/CLAUDE.md](../../deploy/CLAUDE.md), [tools/CLAUDE.md](../../tools/CLAUDE.md) and [crates/fennec-server/CLAUDE.md](../../crates/fennec-server/CLAUDE.md) list under *Integrations and deploy*: `integrations/`, the Grafana data source, the desktop app, the `deploy/` kit, the install channels, the Flutter plugin's archive and the image's user. Each section below is a paragraph moved word for word from CLAUDE.md, which keeps its rule in a few sentences and links here; "above" and "below" in them refer to the order the invariants had there, which [README.md](README.md#the-original-order) lists.

## Integrations

**`integrations/` may use outside packages; the crates may not.** The
LangChain and LlamaIndex vector stores (`integrations/python`, one package,
the standard library for its client) and `useLiveQuery`
(`integrations/react`) are held to their frameworks' own tests, and each
language's docs example to a real server (`integrations/languages`: the
same flow over HTTP in Python, JavaScript, Go, C#, Java, PHP, Ruby and
Rust, each with its own HTTP client) -- `make python-test` runs LangChain's
standard suite and the tests LlamaIndex's integrations run from a
`python:3.13` container against a fennec-server started here, `make
languages-test` the eight examples (Python, Java, PHP and Ruby from their
images, the others with the toolchain on the machine), `make react-test`
runs the hook against a real replica, and CI runs all three
(`integrations`). The Go and .NET SDKs (`integrations/go`, module
`github.com/fennec-db/fennecdb/integrations/go`, package `fennecdb`;
`integrations/dotnet`, NuGet's `FennecDb`, `net8.0`) are the standard
library alone, the Python client's surface -- a statement and its rows,
typed rows, writes with their `Fennec-Seq`, `/batch`, an idempotency key,
`After` for a replica, a subscription, `/_changes`, a tenant, `/_health`,
a typed error -- and write a `float32` as the shortest text that reads back
as it through an `f64`, which is how the server reads a number, but for
`json::TIE`, which goes as its `f64`'s text: `encoding/json` wrote its
shortest `f32` text and the server stored the float above. A request is
bounded through its context or token, never the HTTP client's timeout,
which would cut a subscription short -- each try's own, its head and each
piece of its body -- and sent again by `FennecHttp`'s rule, as Python's
is ([js-client.md](js-client.md#retries)). `make go-test` and `make
dotnet-test` start the servers they need (`FENNEC_SERVER`, else
`target/debug/fennec-server`), CI runs both, and `make languages-test`
runs the docs' Go and C# examples through each SDK too (`go-sdk`,
`dotnet-sdk`). Python, Go and .NET have the JS builder too
(`fennecdb/builder.py`'s `db.collection(...)`, Go's `db.From(...)` and
.NET's `db.From(...)`), and all four make the same text of the same chain,
to the byte, refusals by the same message: `integrations/builder-golden.json`
holds the chains (`{op, args}`, the JS builder's names, what JSON has no
word for an object of one `$` key) and what the JS builder made of each --
`web/golden.mjs` holds the chains and writes the file (`make
builder-golden`), `web/fennec.test.js` runs every case through the JS
builder again so the file cannot drift, and `make python-test`, `go-test`
and `dotnet-test` run every case through their own builder, the
endpoints' statements read off a recording transport. A builder change
starts in `web/builder.js` and a case in `golden.mjs`, then the three
follow, and the Swift, Kotlin and Dart builders with them. Six forms a
page wrote and no builder could (#409's list) came in together, JavaScript,
Python, Go and .NET first and Swift, Kotlin and Dart after (a Swift
`Value.param(300)`, a Kotlin `param(300)`, a Dart `Param(300)`; Swift's
`Cond.in(field, query)`, since a `Query` is no `Value`, where Kotlin's and
Dart's maps hold one): `param(value)`, a value bound once wherever it
is used -- the binder keeps each param's `$n` by its identity, so the same
value given twice stays two parameters, as before -- spelt
`{"$param": [name, value]}`, one param a name within a case; an inner
query of `in`, which JavaScript alone took, spelt `{"$query": [steps]}`,
its parameters numbered where its text stands; `insertNew`, FennecQL's
`insert` (writes.md); an `order` key that is an expression; a `fuse`
written in the order its `match` and `near` were first called (the cases
that called `match` first were turned to call `near` first, keeping their
text); and `fuzzy: true` as FennecQL's `fuzzy` alone, a number of edits
still written (`fuzzy 2`, the case that wrote it and the tour taking `2`).
No case's text changed: the builders not yet taught failed only the new
cases. A sync replica needs no builder of its own for `insertNew`: the
native bindings run its text through the one state machine
(`fennec_abi::sync`), which `sync-scenarios.json` holds, and each binding's
sync test only shows its `insertNew` meets it. Go's object conditions are `Fields`/`Ops` and a document a
`D(...)`, names and values in turn, since a map has no order and the order
is the text's; its options are functional, since a struct cannot tell
`limit 0` from none. CI also builds the five packages as a release
publishes them and installs and uses them (`integrations/packages.sh`):
PyPI's `fennecdb`, npm's `@fennecdb/web` -- the client, the module and
`collate/`, `web/package.json`, and no test build -- `@fennecdb/react`,
`@fennecdb/cloudflare` and `@fennecdb/langchain`. They go out when a
release's draft is published (`packages.yml`), only after that same check,
with a token where the registry's secret holds one (`NPM_TOKEN`,
`PYPI_API_TOKEN`), with the workflow's OIDC identity (trusted publishing)
where it does not (RELEASING.md). NuGet's `FennecDb` is packed, installed
into a fresh console app and used against a server
(`integrations/dotnet/package.sh`) and only then pushed with a key
nuget.org's trusted publishing gives the job for an hour (`NuGet/login`),
or `NUGET_API_KEY` where the exchange fails, its job failing with neither,
and pushed by a job of its own that builds nothing; the Go
module has no registry, and `release.yml` pushes the tag
`integrations/go/vX.Y.Z` it is fetched by beside `vX.Y.Z`. With
`full_text=True` a store indexes its text for BM25 as well and searches by
the words (`match`) or by the words and the vector fused (`fuse`):
LlamaIndex's `TEXT_SEARCH` and `HYBRID`, LangChain's `mode="text"` and
`"hybrid"`. `alpha` is not read, since `fuse` adds ranks; `quant` passes
`int8` or `bit` codes to `@hnsw`. The same store for LangChain.js
(`integrations/langchain`, `@fennecdb/langchain`) runs over anything with
`run(sql, params)` -- a `Fennec` keeps a RAG index in the page -- and is
held, LangChain.js publishing no standard suite, to what its own vector
store integrations are tested for, over a database in the page and over a
fennec-server's HTTP endpoint (`make langchain-test`); the Vercel AI SDK has no
store interface, so `integrations/ai-sdk/rag.js` is three functions to copy,
held to the SDK's mock models (`make ai-sdk-test`). `web/fennec.d.ts` is
held to `web/fennec.js` by `make types-check`: every export and class method
read at run time and touched from a generated file, and a caller's code with
the lines the types must refuse, under `tsc --strict` -- the module stays
JS with no build step. A store names
its collection and metadata columns in the statement's text, so both are
checked against FennecQL's name pattern; values always go in as parameters,
and `in` takes one per element (`in [$2, $3]`), since a parameter binds a
value and not a list.

The FennecQL reference pages show an example's statement beside the same
query in each builder, in tabs, and Your language's builder section is a
tour in the same tabs. The tabs are written from golden cases by
`site/builder_tabs.py`, from `{{builder "case" ...}}` above the page's
block. Snippets written by hand in seven languages would drift from the
builders, which is what the golden file is there to stop; a tab rendered
from a case can be held to it.

- **A page's statement is the one the builders send.** The build holds
  each case's statement to the page's: the text, each parameter written in
  as FennecQL writes the value or matched to a `$n` the page has there. So
  only an example the builders make byte for byte gets tabs. Where the
  builders' order reads as well, the page took it: `order x asc` with its
  direction written, `facet` after `limit` and `order`, `select` before
  `where`, and a `lookup` level's list before its `order` and `limit` (the
  second pass, which also wrote JSON keys bare and split each
  `create`/`alter` group off into a block of its own, since no builder
  writes one). The rest stays as written, with no tabs, where the builders
  have no form for it or the page leans on its own wording: `explain` with
  its plan, a `create` or an `alter`, and a block holding any of these,
  which is not split to tab the rest. `fuzzy` without a number, `match`
  before `near` in a `fuse`, `insert`, one `$n` in two places, `in (get
  ...)` and an `order` key that is an expression were on that list until
  the builders learned them (row 68): seven blocks took tabs then, a
  `not (x in (...))` and an `order` key's direction written into the page
  as the builders write them.
- **A form reaches the builders in two changes, and a tab waits for its
  SDK.** The six forms came to JavaScript, Python, Go and .NET first, and to
  Swift, Kotlin and Dart in a second change. Between the two, a box whose
  cases used one had no tab in those three languages and their test files
  left the cases out: a tab is code its SDK's tests ran, and a call the SDK
  has not got would compile nowhere. A form the next time reaches the
  builders in two steps takes the same: a list of the languages that wait,
  and a test of whether a case needs the form, in `builder_tabs.py`, both
  deleted when the last language has it.
- **A placeholder over no block writes its FennecQL tab.** languages.html's
  tour of the builder has no statement of its own in the prose, so
  `{{builder ...}}` alone on its line makes the FennecQL tab of the cases:
  each statement with its parameters written in as FennecQL writes them (an
  object's key bare where it is a name, quoted otherwise), broken before a
  clause where it passes 72 characters, never before the first, and before
  every `lookup` level. FennecQL's strings escape `\n`, `\t`, `\r` and `\0`
  and have no `\u`, so a parameter text holding any other C0 control,
  U+0085, U+2028 or U+2029 fails the build: the block is the page's to
  write. `selftest` holds the refusal, the escapes, the quoted keys and the
  lines. The tour's collections are a block of their own above it, since
  its `if absent` passes over a row only where `slug` is `@unique`. The tour replaced two tables of the seven builders' spellings side
  by side, a call a cell: cut off on the right at a phone's width, written
  by hand and run by nothing.
- **Each language is proven its own way.** The JavaScript and Python tabs
  run as the page shows them, against `connect` with a recording `fetch`
  and a `Client` whose `query` records (`builder_tabs.py --check`, CI's
  integrations job). The Go, .NET, Swift, Kotlin and Dart tabs are tests
  of those SDKs: `make docs-builder` writes
  `integrations/go/docs_builder_test.go` and its four siblings, and each
  SDK's job runs its file against the SDK's recording transport.
- **A stale test file fails the check.** The comparison is token by token:
  whitespace outside strings and comments is dropped, since `gofmt` and
  `dart format` lay the files out, and so is a comma before a closing
  bracket, which `dart format`'s tall style (a 3.7 constraint on) adds.
  The first version dropped all whitespace, and a space put into a
  string passed it.
- **Every string goes through one escaper.** The C0 controls, U+0085,
  U+2028 and U+2029 are written as each language's `\u` escape; C#
  refuses U+2028 in a string literal. Two cases of the check's own, not
  the golden file's, run a text of every such character through every
  language's tab code, in the tests and in `--check`.
- **What a tab shows.** A tab's case ends at an endpoint (`rows`,
  `count`, `update` ...), since an app runs its query. The tab shows that
  call on `db` (and Go's `ctx`), under a label naming its import. The
  statement it sends is written once under the panels; the widget leaves
  it showing under every language's tab and CSS hides it under FennecQL's.
  A copy under each tab put six more of 3.2 KB of statements into the
  page text, its search sections and `llms-full.txt`: 19.4 KB.
- **One language name site-wide.** The tabs share the reader's remembered
  language (`fennec-lang`) with the Quickstart's and Your language's, so
  each names JavaScript one way: "JavaScript". Your language's tab still
  shows TypeScript code; its file labels say so.
- **A one-off sweep.** When the renderer was written, every golden case it
  can render (222, leaving out those with a `$date` or a `$f32` value) was
  rendered in all seven languages and run through each SDK. Each sent its
  case's text and parameters.

### What an SDK is given

An SDK sends what it is given or refuses it, before anything is written: a
filter, an option or a value passed over in silence deletes another's rows,
and an app hears of it from its users. The last look before the freeze found
these, one rule each in every language it touches.

- **A `raw` beside another condition is in parentheses.** `where owner = $1`
  joined with `raw('x = ? or x = ?')` was `owner = $1 and x = $2 or x = $3`;
  `and` binds before `or`, so the delete it filtered took anybody's rows with
  the second value. The parentheses are written whatever the raw holds,
  wherever it stands beside another condition -- in an `or`, before an
  `orWhere`, in a lookup's `where` -- and not where it stands alone or under a
  `not`, which has its own.
  Rejected: parentheses only where the raw holds an `or`, for which a builder
  would have to read FennecQL, strings and comments included. Five of the
  golden file's 551 texts moved by it, and none holds an `or`: each reads as
  the tree it was, by its digest (a raw holding an `and` is a tree of its own
  and finds the same rows). A clause written in a raw (`x > 0 limit 1`)
  went into the statement after the filter; the parser refuses it now where
  the parenthesis should close. The renderer of the site's tabs takes a
  chain's text for a page's where they differ by the parentheses of a raw
  holding no `or` (`builder_tabs.py`, `made`).
- **A comment in a `raw` or an `expr` ends with its text.** FennecQL's runs to
  the line's end and a builder writes one line, so `raw('n > ? -- open', 3)`
  at the end of a delete's filter took the `require 1` after it, and every
  open row went; in the parentheses it took the one that closes them. A line's
  end is written after a text holding a `--` or a `#` (`ended`), inside a
  string too, where it changes nothing: telling the two apart would be reading
  FennecQL.
- **What is the statement's text is no value.** An `expr`, an `inc` or a
  condition inside a list or a json value, or an `expr` as a filter's value,
  went out as the object it is made of: a json field held `{"by":1}` from
  JavaScript, `{}` from Go and .NET and a key of Swift's own, and a filter
  compared with one. Each is refused, as a `param()` inside a value was, in
  words the golden file holds. It is asked where a value is walked anyway, and
  again where a text's own parameters are written, which no builder meets:
  JavaScript's mark in a request's body and a page's `run` (`TEXT`), a
  `MarshalJSON` in Go and a converter in .NET that refuse, which an object's
  members meet too, and Swift's `Value.sent`. JavaScript's `inc` and
  conditions are plain objects, as a json field's value is, so each object of
  a value is asked for the one mark they share: +0.4% on the body of 100
  documents, where two marks and a class asked of each were 1%.
- **`like` is FennecQL's `like`.** The seven tables of operators gave it as
  one more name of `~`, the text anywhere whatever its case, where the
  language and SQL read the word as the pattern of `%` and `_`:
  `where('name', 'like', 'old%').delete()` looked for a percent sign, and
  `{ not: { like: 'old%' } }` was every row, the `old` ones among them. What it
  found is `contains`, which the tables had, and `~`. A condition on a
  point's distance takes neither.
- **An `or` of nothing is refused, and `first` asks an aggregate as it is.**
  `or(...teams)` of a user in no team was left out with its parentheses, and
  the query answered every row. `and()`, `{}` and `or({})` are still no
  condition, as a search form builds them. A `select` of an empty list, the
  query's or a lookup's, is refused so too: the fields a user may see, none of
  them, were every one. `select()` alone is every field still, so an empty list
  spread into it, Python's `select(*seen)`, is not told from it. `first` over a list that
  aggregates without `group` adds no `limit 1`: a limit there picks the rows
  folded, and `select('count(*)').first()` counted one. A builder knows such a
  list by the functions its expressions call, and the seven lists of them held
  seven of the engine's ten: `first` over `approx_count_distinct`,
  `hll_accumulate` or `hll_combine` still answered of one row, and a `group` or
  a lookup's fold of one of the three alone, which the engine takes, was
  refused. The golden file asks `first` over each of the ten, which every SDK's
  test reads, and `web/fennec.test.js` holds it and JavaScript's list to the
  engine's own (`AGGREGATES`): one the language gains fails there first.
- **A number JSON has no word for is refused by its field.** `null` went for
  a NaN and an infinity from JavaScript, Swift, Kotlin and Dart, over the
  value an update found, and `del docs where x != $1` was every row that had
  an `x`. The comments that let it through said a typed field refuses the
  null, and only a `required` one and a vector do. The builder names the
  field it binds the value for; a text's parameters name the member of the
  document holding it, or `value`. It is asked where the value is walked
  anyway: Swift's `Value.sent` as it writes the JSON, Kotlin's and Dart's
  `normalize` as they copy the value. An `f32` vector, which goes to the
  library as its bytes, nothing walked: it is looked through several numbers
  at a time, twice where a builder binds it. One `double` at a time was 4% of
  a nearest-rows query over 200 rows in Dart (626 000 instructions to
  651 000), four at a time is within what two runs of one build differ by.
  Python writes a `NaN` the server refuses; Go's and .NET's writers refuse it
  themselves.
- **Bytes are the list of their numbers.** Go's and .NET's JSON writers give
  base64, and a `bytes` field takes a text as its UTF-8, so it held the
  base64's letters: in Go wherever a `[]byte` went, in .NET inside an object
  and for a `Memory<byte>`. Go finds them by `encoding/json`'s own rule for a
  member's name, a type's shape kept once it is read (`shapeOf`), and what
  writes itself, a `json.RawMessage` or a `net.IP`, stays as it writes. A
  struct embedded under a name whose type is not exported is written by
  `encoding/json` and handed over by reflect to no one, so its members are
  laid over what the struct around it was written as (`under`). .NET goes by
  three converters, which read a field's list back, and a text's base64 and a
  null as before. JavaScript and Dart send a `Uint8Array` and a `Uint8List`
  so; Python and Kotlin refuse `bytes` and a `ByteArray`, and Swift has no
  parameter of a `Data`: there the list is given.
- **An option nobody reads is refused.** Go's options are one type, so the
  compiler lets any stand beside any step: `Delete(ctx, All(), Where(...))`
  deleted every row. Each step says what it takes, a bit an option, and
  `gather` refuses the rest by name, saying where one goes instead only where
  it is taken there and means the same: an insert's chain takes no filter, and
  a `Limit` beside a lookup's `Sort` is the lookup's, not the chain's.
  LangChain's and LlamaIndex's methods end in `**kwargs`:
  `delete(filter=...)` emptied the collection, `query(q, filters=...)`
  answered every tenant's nodes, and LlamaIndex's base class drops a name it
  has no field for, so two stores given `collection_name` shared the default's
  one. Each refuses what it does not read (`_only`), but for the names a
  framework hands on for itself, found by running them: `add_texts` takes the
  `batch_size` of LangChain's `index` and the `current_time` of its
  time-weighted retriever (langchain-core 1.9.6, langchain-classic 1.1.0), and
  LlamaIndex's `add` stays open, since an index hands what its `insert` was
  given to the transformations it runs and then to the store, all of it
  (llama-index-core 0.14.26).
- **A flag is true or false.** Python's `insert(doc, if_absent=np.True_)`, a
  numpy comparison's answer, wrote over the row that held the lock, its `is
  True` false, while `required="false"` and `schema(text, migrate="false")`,
  as an environment gives them, were true. Anything but a bool or None is
  refused (`_flag`), as JavaScript's `flag` refuses it; in the others the type
  is one.
- **A list is asked to be one.** Python's `list("red")` is three letters, so
  a text in place of a statement's parameters compared with `r`. One helper
  refuses a text, bytes and a dict where a list of values is meant, for the
  parameters and for the stores' ids, texts and `$in`, and does not repeat
  the value, which may be a secret. A set, which has no first, is refused as
  the parameters alone, and `{}` there, a wrapper's default, is none. The
  LangChain store's `filter` is a dict or None: one that came as `""` or `[]`
  was no filter, every document.
- **A value goes alike by every call.** Python's `insert` took a `datetime`,
  an `array.array`, a NumPy array and a mapping that is no dict, and `query`
  and `batch` threw `json`'s `Object of type datetime is not JSON
  serializable` at each; a `date` nothing took. `json` asks `_plain` for what
  it cannot write alone, and it answers by the builder's own `_normalize`, so
  a row is the same row by each. A `date` is its day's text, which a timestamp
  reads as that midnight UTC and a text or a json field keeps as the day.
  NumPy lists a `datetime64` of nanoseconds as integers, which a timestamp
  reads as milliseconds: it is asked in milliseconds first, the builder's
  too.
- **What a program taught `json` it goes on writing.** `query` and `batch`
  wrote with `json.dumps`, so a program that gave `json.JSONEncoder.default` a
  function of its own, as the recipe for a `UUID` and a `Decimal` has it, sent
  those; an encoder with a `default` of ours hid it, and each was refused.
  `_plain` asks it (`_JSON.default`), and asks it first for a `datetime`,
  whose rows in a text or a json field are found by the text it wrote them as;
  the builder's insert never asked it. What no one writes is `json`'s own
  error, which names the type, with the parameter's place before it and what
  to hand over after (`$2: Object of type Decimal is not JSON serializable:
  hand over what it has, ...`), the place looked for once it was refused. One
  encoder is kept (`_encode`), since `json.dumps` given a `default` makes one a
  call: a statement of five values costs 8.6% fewer instructions to write
  than by `json.dumps`, one of 20 documents 2.3%.
- **A token is read without the white space around it.** One read whole from a
  file ends in a line break, and each client had its own word for it. Python's
  `http.client`, Node's `fetch`, the JVM's `HttpURLConnection` and Dart's
  `HttpClient` threw all of the token (`Invalid header value b'Bearer ...'`),
  so a good one was in the traceback and the log, and Kotlin's replica threw
  it on a thread of its own, which ends an Android app; URLSession sent the
  request without its token, a 401 told as "none"; Go's and .NET's refused it
  at each request in a header's words. ASCII white space around it is left off
  now, as a server's own token has none (`fennec_abi::given::carried`), and
  white space alone is no token. A control character inside it is refused
  where it is given, and so is a letter outside ASCII by JavaScript, .NET,
  Swift, Kotlin and Dart, whose HTTP clients sent another byte, dropped it or
  threw; Python and Go write it as UTF-8, which a server reads. The words name
  the token and never show it. Go's `New` and Swift's `connect` hand back no
  error, so there it is every request's; a provider's such token is an ask
  that failed, told as one.
- **An empty idempotency key goes to the server,** which refuses it (400).
  Python and Go took it for none, so a write asked to run once was one that
  may run twice. A bool is no key either, `retried and key` where nothing was
  retried: Python sent the text `False`, one key for every such write.
- **The relay's line is held to what it does** before the server is asked for
  anything. `--to` is an http(s) URL: empty, as an unset variable leaves it,
  it was a traceback once a batch was read, and a `file:` was opened, its
  batches taken for sent. A second `--to` or `--consumer` is refused, the
  first being sent nothing and left where it stood, by the rule a server's
  flags that hold one thing go by; of any other flag the last is taken.

### What a later server says

A 1.x server adds members to its answers and values to its strings, and the
SDK that meets them is 1.0's, in an app nobody builds again (#1024). Each was
run against a server that says more, and these read it as something else.

- **An object whose `rows` is a list is an answer, whatever stands beside.**
  Go and Python asked for `facets` beside the rows, and .NET that nothing but
  `facets` stood there, so that a write's object was never taken for one. With
  a page's token beside them, `{"rows": [...], "next": "..."}`, the whole
  object was one row in Go and .NET, `RowsAs[T]` and `RowsAsync<T>()` answering
  one of defaults with no error, and a dict where `rows()` is a list in Python;
  JavaScript's `run` read `affected` before the rows, a write's count for an
  answer holding both. Grafana's data source, installed apart from the server
  as an SDK is, took `rows` and `facets` with nothing beside them, and a panel
  over anything more said "the statement answered no rows". No answer holds a
  list under `rows` that is not its rows; an object holding none is the one row
  it was.
- **A schema's 409 is its plan where it names a difference.**
  `/_schema/apply` answers 409 with the plan it refused, or with a refusal as
  any other's where the rows refuse what the schema asks:
  `{"error": "`users.email` cannot be unique: ..."}` over two equal ones.
  Python, Go and JavaScript took every 409 for the plan, so this one was a
  `KeyError`, a `*json.SyntaxError` and a `TypeError`; and a plan that said
  `error` too, as every other refusal does, would have lost its refusals in Go
  and .NET. They are what tells the two apart. A 409 naming none, an empty list
  among them, is the ordinary error: taken for a plan it had nothing to say,
  which a caller reads as done.
- **A chunked body is read past its trailer.** Python's `AsyncClient` reads
  HTTP itself, and read one line after the last chunk: the rest of a trailer
  was the next answer's status line on the kept connection, and a request the
  server had run raised. The server frames an answer by its length and a proxy
  in front of it may not.
- **A store's empty collection is told by its name.** A search of a store
  nothing was written to answers none, and what says so is a 404's words:
  LangChain.js held them to one text whole, Python's two stores to its
  beginning, and a word more on the server's side was an error where there had
  been no rows. They ask for the first name the words quote now, and whether it
  is the store's collection. The first, since a missing field's 404 names its
  collection after the field (``field `tenant` in collection `docs` ``): a
  store over a collection made without its columns, which is no empty store.
  A `code` of its own in the body was not taken: 1.x would keep it, for three
  stores.
- **A string that names a kind may grow.** An event's type, a change's `op`, a
  run's `outcome`, a quota and a refusal's `kind` are handed on as they came,
  one an SDK does not know too, and each doc comment says that later releases
  may add to it, as `code`'s did alone: a C# `switch` written from the three an
  event's named threw at a fourth. So is the `outcome` an error names, which
  JavaScript's and Python's have as a member: both passed over any word but
  `unknown`, and with it the `seq` that says where the write left the database.
  Go and .NET tell that one word by the error's code, `outcome_unknown`; over
  another it is the status's, `http_500`. Two words do not arrive. JavaScript's
  `subscribe` passes over an event it does not know, since it hands a caller a
  seed or a change, and an `else` written for the two would take a third for
  the second. And on the JVM a 401's code may be missing: `HttpURLConnection`
  keeps no body of a 401 whose request went with its length fixed, as
  `FennecRemote` sends what must not run twice, a text with no idempotency key.
  The status is 401 there and `errorCode` null. Rejected: asking once more for
  the body. The server refuses that as well, and makes each refusal in a row
  wait longer, so that five expired calls took 26 s where they take 3.
- **An aggregate a release does not know is read with `rows()`.** A builder
  knows one by the engine's ten names and takes any other call for a value of
  each row, so `first()` over a later server's, written through `expr()`, asks
  with the `limit 1` that picks the rows it folds. An unknown call taken for an
  aggregate instead was tried in three builders and left: `first()` over a
  plugin's function would read every matching row to hand back one. Each
  `first()` says it.

### How an SDK's types grow

1.x adds to an SDK's public API and takes nothing from it
([compatibility.md](compatibility.md)), and what counts as adding is the
language's to say. The additions that look smallest break what was built on
1.0, and the SDK's own tests pass over each: a test is built with the types it
runs over.

- **.NET: a record by an `init` property, a method by an overload.** A
  record's positional members are its constructor and its `Deconstruct`, and a
  method's optional parameters are part of its signature, which the caller's
  compiler wrote into the caller: one more, last and with a default, is another
  method. An app of eight calls built on 1.0 and run over a copy grown so --
  `FacetCount.Sum`, `ExecResult.Facets`, a `limit` before `ChangesAsync`'s
  token -- threw `MissingMethodException` at each of the eight, and built again
  it had seven errors, `var (value, count) = facet` among them; the SDK's own
  778 tests passed over that copy. Grown by `init` properties, as `Event` took
  `Part` and `More`, and by an overload whose older form keeps its parameters
  and loses its defaults, the app runs, and builds with no error; left on both,
  a call that leaves them out is ambiguous. A constructor is a method here,
  `FennecException`'s with its nine. `GrowthTests` holds each record's
  positional members by reflection; the methods are review's until the SDK's
  own package validation reads them against the published 1.0.0
  (`EnablePackageValidation`, from 1.0.1: run offline here it named the broken
  members, CP0002, and passed the other copy).
- **Python: a result tuple keeps its items.** `for value, count in
  rows.facets["brand"]`, a `dict()` of it, `== ("acme", 2)`, `[-1]` and a
  `match` each hold a `FacetCount` to two, and a third field, last and with a
  default, breaks all five. What a release adds is an attribute beside the
  items, on a subclass of the tuple, as `os.stat_result` holds what came after
  its ten: all five go on, and pickling and copying keep it. `test_growth.py`
  holds the fields. An option is a keyword with a default.
- **Kotlin: 1.0's declaration as it stands, the grown one beside it.** A
  function with defaults, a data class's constructor and its `copy` are each
  one method holding every parameter, so a library compiled over 1.0 finds none
  of them once an option is added in place: `NoSuchMethodError` for `Shape(..)`,
  `near(.., ef = 64)`, `connect`, `toUpdate`, `SyncStatus(..)` and its `copy`,
  though its source compiles again. So what 1.0 declared stays to the letter,
  its defaults and its `@JvmOverloads` with it, and the form beside it takes the
  option without a default: a call that leaves the option out has 1.0's to go
  to and one that gives it the other, neither ambiguous. Grown again, the
  newest option alone has no default. A data class grows so in its primary
  constructor, 1.0's a second one. Its `copy` alone is kept as
  `@Deprecated(level = DeprecationLevel.HIDDEN)`, which the compiler no longer
  offers and a compiled caller still finds: the compiler writes the new `copy`
  itself, defaults and all, and a call would fit both. An option stands before
  a last lambda, `Fennec.sync`'s `tokenProvider`: `{ refusal -> .. }` after the
  parentheses goes to the last parameter, and an option behind it cannot be
  given in the same call. Rejected: 1.0's functions and constructors hidden too,
  `@JvmOverloads` moved to them. Every compiled caller went on, and every Kotlin
  source; but the package is Java's as well, and `javac` sees neither a hidden
  function nor the shorter ones written of it: of a Java app's seven calls to
  `near`, `Shape` and `Computed.bucket`, none compiled again. With 1.0's left to
  stand all seven do (the SDK's own sources, Kotlin 2.0.21, JDK 17), Java giving
  the option by writing the new form out. What stops compiling is Java source
  that calls a grown class's `copy`, which Java always writes in full: it gives
  the new member too.
- **Swift: an overload beside, the option without a default.** An app is built
  from source and names an option by its label, so its calls go on over an
  option added in place. The method is another one, though: `run(_:params:)`
  given a `timeout: Double? = nil` no longer met the protocol an app writes to
  hand its tests a stand-in (`extension Fennec: Notes {}`), and was not there to
  pass on as `db.run(_:params:)`. With 1.0's left and the one that takes the
  option beside it, the calls, the protocol and the method passed on all compile
  (the SDK's own sources, Swift 6.2.4). An initializer is a method here.
- **Dart: a new method, or an option the changelog names.** There are no
  overloads. An option leaves every call as it was, and a method passed on. But
  a class is an interface too, and a test's stand-in that writes the method out
  stops compiling without the option (`invalid_override`), whether it `extends
  Fake` or not. A new method, as any member, reaches only a stand-in that writes
  out every one, `implements Replica` alone; one that `extends Fake`, or a
  mocking package's `Mock`, goes on. So a method a stand-in is likely to write
  out, `Replica.ready`, grows by one beside it where that reads well, and else
  the package's changelog says which took an option. The README says both. And
  what the package's libraries share is no member of a class: `Fennec`'s
  `lives`, `writing` and `runQuiet` were public since `live.dart` is a library
  of its own, and 1.x would have kept them. They are an extension
  `lib/fennecdb.dart` leaves out (`Inside`), and a test holds them off the
  class.
- **Go: a field on a struct, a function for an option.** A caller's literal
  names its fields, and a step takes its options as values, so both are
  additions, the first where a struct that can be compared stays so. A field
  that is a slice, a map or a function ends that: `a == b` and `map[HeldSlot]bool`
  stop compiling, so `FacetCount`, `LastRun` or `HeldSlot` gains a pointer to
  one, never the thing itself. `growth_test.go` holds the eleven that compare.

## Audit of the published packages' dependencies

The `audit` workflow (`.github/workflows/audit.yml`) reads what `packages.yml`
publishes for known advisories. It runs on a pull request that touches a
manifest, a lockfile, the workflow or `tools/osv_check.py`, weekly (Monday,
where a new advisory is found and read), by hand, and **at a release, before
anything is published** (below).

It is not a job of `ci.yml` and not a merge-queue check. An advisory is
published on its own day, not by a change: as a job of `ci.yml` it would
turn every pull request red the day one came out, and the queue with it, for
work that touched no dependency, until someone moved the dependency or wrote
the ignore entry. What must not go out past an advisory is a package, so the
audit is held where a package goes out.

**A release runs it twice, and publishes nothing past a failed one.** Until
2026-12-07 nothing ran it when a release was cut: `release.yml` and
`packages.yml` never named it, so a release could publish packages whose
dependency had gained an advisory since the Monday before. `audit.yml` is now
called by both (`workflow_call`):

- `release.yml`, at the tag: its `audit` job waits for nothing, so it has its
  answer in the run's first minutes (its job took 37 to 69 seconds in the
  six runs from 2026-11-23 to 12-07), and `publish` and `image-push` wait for
  it as they wait for `sizes`. A run it stops has written nothing: no draft,
  no Go module's tag (`integrations/go/vX.Y.Z`, which is the Go SDK's
  release), no image; `manifest` and `image-latest` wait for those two.
- `packages.yml`, at the publish: the draft waits for its notes' read, days
  where it must, and an advisory published in between is met here. The five
  jobs that send a package to a registry wait for it -- `pypi`, `npm`,
  `nuget`, `maven`, `pub`; PyPI's package has no dependency, and waits so
  that a release's packages go out together. `homebrew`, `image-latest` and
  `github-latest` do not wait: they send no package, each points at the
  published release's own files, which hold nothing the audit reads, and
  `github-latest` must not wait at all -- it takes GitHub's Latest back from
  a candidate published as one, within the minute its run takes.

Each caller hands it the release's tag (`with: tag:`), held to the tag's one
form in the job's first step, as `release.yml`'s jobs hold theirs. The tree
audited is the tag's; the tool, its tests and the ignore list are the
commit's the workflow runs from, checked out beside it under `workflow/`, as
`packages.yml` takes its ceilings. They are the same commit in the tag's own
run and at a publish. They differ where a workflow is dispatched from a
branch for a tag, which is how a release's packages are sent again
(`gh workflow run packages.yml --ref main -f tag=vX.Y.Z`): a tag from before
a change to the tool is read by the tool the workflow's steps are written
for, and the list is the owner's decisions as they stand on that branch.
`audit.yml` takes the same `tag` by dispatch, to read what `packages.yml`'s
audit will say of a draft before it is published.

**What a release does when it fails** is the owner's decision, and one of
two, each a pull request:

- *The dependency moves*: a range that no longer admits the version the
  advisory names, or the dependency gone.
- *The advisory is accepted for now*: an entry in `tools/audit-ignore.json`
  with the reason it does not reach a user, or what waits on a fix, and an
  expiry.

At the tag, either lands on `main` and the release takes the next tag (the
next candidate, or the next patch number): a tag is never moved, and a
dispatch of `release.yml` from `main` for the stopped tag would attach its
files unattested ([provenance](#provenance)). At the publish, the GitHub
release is already public and its registries are not: an ignore entry on
`main` and `packages.yml` dispatched from `main` for the tag sends them, by
`main`'s list over the tag's manifests; a dependency that must move ships in
the next version, and the stopped one never reaches the registries. Where the
advisory is of the newest version a peer's range admits and its fix is
released since, nothing of ours changes: the run is started again and
resolves the fixed version. Never by taking `audit` out of a `needs:`:
`tools/test_release_verify.py` holds both graphs -- every job of
`release.yml` that writes, and every job of `packages.yml` that writes or
names an environment but the three above, waits for the one job calling
`audit.yml`, with no `if:` on the way that runs a job past a failed one --
and `ci.yml`'s fmt job runs it on every change. The callers' `needs:` read
`audit.yml`'s job alone, which GitHub calls a success with a step failed
under `continue-on-error` or skipped by an `if:`, so the same file holds
that job too (`audit_lets_through`): neither it nor a step carries either
key, and each ecosystem's step is there once by its name -- the ignore
list's, npm's, Go's, NuGet's, and the Kotlin and Dart OSV query's --
ending in the line its exit is, a tool's reading with no `|| true` after
it, or npm's `exit "$failed"`. Each of eight changes of the file (the key
on the job or a step, a step renamed or gone, a last line changed) is
named by it.

**The Go module is out before the publish's audit.** It has no registry:
it is published by its tag, `integrations/go/vX.Y.Z`, which `release.yml`'s
`publish` pushes before the draft, waiting for the audit at the tag, and
which `go get` fetches from the repository from then on, `proxy.golang.org`
keeping a version once someone has fetched it. So the audit at the tag is
the one that can stop it. `packages.yml`'s audit at the publish reads the
module again, and its `govulncheck` line can fail -- a standard-library
advisory the module's code calls, published since the tag -- stopping the
five registries' jobs as any line does, but not the module, out since the
tag, whose tag is never moved. The owner's decision is the same two:
accepted for now (the entry, then `packages.yml` dispatched from `main`,
which sends the other registries their packages), or the module's code
moves, which the next patch tag carries (`integrations/go/vX.Y.(Z+1)`, from
`release/X.Y` for a minor that is not the newest, as RELEASING.md's
security release builds a patch), Go's proxy then answering `@latest` with
it; vX.Y.Z's module stays fetchable, replaced by the next version
(RELEASING.md, step 4).

No run of `release.yml` or `packages.yml` has made the call yet: either
would publish, so the first is the next tag's. What stands for it is a
rehearsal on a scratch branch, since deleted (2026-12-07): a workflow
calling `audit.yml` as they do, once for the run's own commit and once with
`tag: v0.2.0`, and two jobs of one `echo` standing where `publish` and
`manifest` stand, the first waiting for the audit and the second for the
first. In run 47915806840 both audits were green -- the commit's in 52
seconds, v0.2.0's tree, checked out at `refs/tags/v0.2.0` and read by the
branch's tool, in 67 -- and the job standing for `publish` started once the
audit had ended. In run 47916162361, on a commit giving `@fennecdb/react` a
peer of `ws` 8.17.0, the audit failed in its npm step, and both jobs after
it were skipped.

What each ecosystem's audit reads:

- **npm, the gate: what a user of the package installs.** For
  `@fennecdb/web`, `react`, `cloudflare` and `langchain`, the package's
  `package.json` is cut to what npm resolves for whoever installs it -- its
  `dependencies`, `optionalDependencies` and `peerDependencies`
  (`osv_check.py --npm-manifest`) -- and resolved in a copy with no lockfile
  (`npm install --package-lock-only --ignore-scripts`: no package's code is
  run), since a published package carries none and a user gets the newest
  version each range admits, as the Dart packages are read below. `npm audit
  --json` of that tree is read by `osv_check.py --npm-audit`, failing on high
  and critical advisories not in the ignore list, and on a file that is not
  a report: npm writes a failure of its own as JSON too (`{"error": ...}`
  with no lockfile, a `message` where the registry did not answer) and exits
  1 for it as for a finding, so the exit says nothing, and such a file,
  holding no `vulnerabilities`, was read as clean. It prints for each
  directory how many packages a user installs and how many of them npm
  counts as peers, and refuses a report that counts a dev package: that one
  was made from the package's own manifest. The step reads all four before
  it fails. A tree npm could not resolve is a line too: `npm install`
  exits 1 where the registry did not answer or a range admits no version
  or no tree, and under `--json` writes its failure as JSON, which
  `osv_check.py --npm-unresolved` reads into `npm <dir>: not audited: npm
  could not resolve what a user installs:` and npm's code and summary on
  one line, the rest of npm's words in the log above it; the step marks
  itself failed and reads the next package. Until 2026-12-12 the install
  ran bare under the runner's `bash -e`, and ended the step at the first
  such package with npm's error alone: no line of the gate's, the packages
  after it unread. Reproduced by hand under npm 11.19.0 on 2026-12-12: a
  peer range no version satisfies (`react` `>=999`, `ETARGET No matching
  version found for react@>=999.`), a dependency whose peer conflicts with
  the root's (`react-dom` 18.3.1 beside a peer `react` 17.0.2, `ERESOLVE
  unable to resolve dependency tree`), and `--registry` at a closed local
  port (`ECONNREFUSED`, after 70 s of npm's retries). `tools/test_osv_check.py`
  runs the step itself under `bash -e` over the four package.json files,
  with a stand-in npm failing the second package's resolve as the first of
  those did: the second's line names `ETARGET`, its dev line and the two
  packages after it are read, and the step exits 1; the step as it was
  stops after the first package's two lines, and one without its
  `failed=1` exits 0. The same by hand with npm itself, the four packages
  resolved from the registry and `@fennecdb/react`'s peer `react` made
  `>=999` in a copy: the step wrote all eight lines, the third `npm
  integrations/react: not audited: npm could not resolve what a user
  installs: ETARGET No matching version found for react@>=999.`, and
  exited 1 in 9 s; main's wrote `@fennecdb/web`'s two and exited 1 in 2 s.
  A manifest `--npm-manifest` refuses still ends the
  step: it is the tree's own file, held to the tool by the same tests on
  the change that writes it.
- **npm, the dev line: the package's own lockfile**, dev dependencies and
  all (`osv_check.py --npm-audit-dev` over `npm audit --json` in a copy of
  the package's two files; `web`, which has neither a dependency nor a
  lockfile, from the one npm resolves). Its advisories of every severity are
  counted, named once each, the gravest first, and fail nothing; npm's own
  failure there fails nothing either, and the line says the lockfile went
  unread. A test runner's advisory reaches no user of the package, so it
  must not stop a release; it is still ours to move, and the weekly run
  shows it, in the job's summary beside the gate's lines. The ignore list is
  not read for it.

  **What `--omit=dev` left out.** Until 2026-12-07 the one npm audit was
  `npm audit --omit=dev` over the package's own lockfile. npm's `--omit=dev`
  leaves out every package the lockfile flags `dev`, and keeps a peer: a
  package reached through a peer range alone is flagged `peer` and audited
  (measured: a scratch package whose one peer is `ws` 8.17.0 fails under
  `--omit=dev`, and passes under `--omit=peer`). But npm reads a name that is
  in both `peerDependencies` and `devDependencies` as a dev edge -- the
  devDependencies are loaded last and replace the peer edge -- so the
  lockfile flags it, and its whole tree, `dev`. Both packages with a peer a
  user installs name it as a devDependency too, to be tested against:
  `react` in `@fennecdb/react`, `@langchain/core` in `@fennecdb/langchain`.
  And none of the four has a runtime dependency. So the gate audited 0
  packages of each (0 of 0, 48, 91 and 12 on 2026-12-04, asking the registry
  nothing), and a `react` or a `@langchain/core` with an advisory would have
  passed it: the same scratch package naming `ws` 8.17.0 as a peer and a
  devDependency passes `--omit=dev` with its four advisories, three of them
  high. A peer marked optional npm does not install; the four packages' only
  one is `@fennecdb/web`, ours, audited as itself.

  **Measured** (2026-12-07; each line is the step's own, in run
  47915806840 under npm 11.19.1 and, the same, run by hand under 11.19.0):

  | package | a user installs | high or critical | its lockfile | advisories there |
  |---|---|---|---|---|
  | `@fennecdb/web` | 0 packages | 0 | 0 packages | 0 |
  | `@fennecdb/react` | 1 (`react` 19.3.1, a peer) | 0 | 48, all dev | 0 |
  | `@fennecdb/cloudflare` | 0 (its one peer is optional) | 0 | 91, all dev | 1 high, in 3 packages |
  | `@fennecdb/langchain` | 12 (`@langchain/core` 1.5.2 and its eleven, peers) | 0 | 12, all dev | 0 |

  The one advisory is `ws` GHSA-37g9-w4hg-h9qr (8.0.0 to 8.22.2, fixed in
  8.23.0), under `miniflare` under `wrangler`, which `@fennecdb/cloudflare`'s
  tests run: no user of the package installs it, and a lockfile's move takes
  it out: an override did on 2026-12-08 (the line then read 91 packages,
  all dev, 0 advisories), and wrangler 4.171.0 did on 2026-12-10, the
  override gone (133 packages, all dev, 0 advisories). The table is the
  2026-12-07 reading, before either. Had dev
  dependencies been the gate, that advisory would have
  stopped every release until then. Made to fail on purpose (run
  47916162361: `integrations/react/package.json` given `ws` 8.17.0 as a
  peer), the step exits 1 at `npm integrations/react: 2 packages a user
  installs audited (2 peer), 3 high or critical outside the ignore list`,
  after reading the other three packages, and the dev line beside it counts
  four advisories and fails nothing. The job ends there, as it did before:
  a release stopped by npm's step has not yet read Go's, NuGet's, Kotlin's
  or Dart's.

  **Rejected.** *Auditing the lockfile with the peers' flags mended* (the
  package's manifest without its devDependencies, its lockfile kept): it
  audits the version of a peer our tests were last run against, which no
  user is handed, and passes over a newer one a user's install resolves.
  v0.2.0's tree shows the difference: its `@fennecdb/langchain` lockfile
  holds a `zod` under `@langchain/core` with a high advisory
  (GHSA-mrhx-c7xc-m3w5), on the dev line, while what a user of that release
  installs today resolves a later `zod` and is clean at the gate.
  *Failing on dev dependencies too*: above. *A job of `ci.yml`*: above.
  *One audit job per registry, each publish waiting for its own*: five
  results to read at a release for one decision, and a release whose npm
  packages went out and whose NuGet package did not.
- `govulncheck` (v1.9.0, `-format json`, on the newest Go: `go 1.22` in
  `go.mod` is the oldest a user may build with, and a standard-library fix is
  theirs to take). The Go module has no `require`, so what it audits is the
  standard library; a called vulnerability fails.
- `dotnet list package --vulnerable --include-transitive` for `FennecDb`. It
  exits 0 whatever it finds, so `--nuget` reads its text: it fails on a
  vulnerable package, on NU1900 (the advisory data could not be fetched) and on
  a project that did not print "has no vulnerable packages".
- `tools/osv_check.py` for Kotlin and Dart: api.osv.dev about the Maven
  coordinates the Gradle files pin and the newest version a Dart constraint
  admits (as no lockfile of a library is kept, `pubspec.lock` is ignored, the
  newest version the constraint admits is what is audited; a caret on 0.x
  follows pub, `^0.3` is `>=0.3.0 <0.4.0`). A Gradle dependency line not read
  into a coordinate, or a version that is a variable, fails rather than goes
  unaudited; HTTP calls are retried three times. A binary scanner with a
  pinned checksum would add a download for two dependencies.
- PyPI's package has no runtime dependencies, so nothing is audited there.
- Test-only dependencies of the other ecosystems are not shipped and not
  audited; Dependabot reads them, as it reads npm's.

`tools/audit-ignore.json` is the one ignore list: each entry has an advisory
id (GHSA, OSV, GO or CVE), the package, a reason and an expiry date, and
every tool above reads it (npm, govulncheck, NuGet and OSV alike). An entry
past its expiry, or missing a field, fails the run, so an ignore is a dated
decision to revisit: a release's run too, which an entry gone stale stops
until it is renewed or its advisory fixed. It starts empty.
`tools/test_osv_check.py` holds the parsing, the list's rules, both npm
lines and the workflow's npm step to the commands the lines are true of; the
audit's job runs it first, from the workflow's own commit.

**A dev lock file's override says what it holds up.** Dependabot reads every
lock file, dev scope too (`integrations/grafana`, `examples/analytics` and
`shop`, `site/lighthouse`), so a transitive copy no range admits a patched
version of is an open alert until an `overrides` entry moves it. glob
GHSA-c6wh-w8c3-cv3g (`<= 14.0.5`, patched 14.0.6) is one: the copies at 7.2.3
come from `rimraf` 3.0.2 under `chrome-launcher` 0.13.4 under `@lhci/cli`
0.16.0 (0.16.1, the newest, asks the same), and from Jest 29.7's reporters,
config, runtime and `test-exclude`, and glob 7 has no patched release. The
lighthouse directories take `"rimraf": {"glob": "14.0.7"}` and Grafana's
plugin `"glob": "$glob"`, its own devDependency's `^14.0.6`. glob 14 has no
callback API, which `rimraf` 3 calls only for a path with glob magic in it:
`chrome-launcher` hands it a `mkdtemp` directory, and a path with a `*`, `[`
or `{` in its temp directory's name would fail with `glob is not a function`
where it used to be globbed, in a test tool and nowhere a user's data goes.
Jest 29's `test-exclude` 6 does `promisify(require('glob'))`, which fails
on glob 14 and with it `jest --coverage`, so Grafana's plugin also takes
`test-exclude` 7 (glob's sync API, `minimatch` held at 11.0.10 as beside
`typescript-estree`) and `test:ci` runs with `--coverage`, which fails
without that entry.
`rimraf` 6, which asks `glob ^14`, was not taken: its `rimraf(path, cb)` is
no callback call, and `chrome-launcher`'s `kill()` waits for that callback.
`site/lighthouse`'s lock file is edited by hand, as in 702268d5: `npm
install --package-lock-only` there also drops 14 entries it flags
`extraneous`, which `npm ci` does not install.

Two more, of 2026-12-08. `npm ci` holds each one way: with the entry gone
it refuses the lock file ("Missing: i18next@19.9.2 from lock file",
"Missing: ws@8.21.0 from lock file"). The other way it holds nothing. A
lock file that keeps the copy beside the entry -- main's of that day under
Grafana's new `package.json`, which is what a merge taking the other side's
lock file leaves -- passes `npm ci`, which installs the copy (1 169
packages where the lock file here gives 1 168), and `npm install
--package-lock-only` changes no line of it: npm 11.19.0 re-resolves no
nested copy a lock file already holds for an override written since, and
`npm update i18next` and `npm dedupe` keep it too. So Grafana's lock file
lost the nine lines of `node_modules/i18next-pseudo/node_modules/i18next`
by hand and nothing else -- that command is a fixed point on what is left,
and `npm ci` takes it -- where `integrations/cloudflare`'s, whose ws is a
hoisted copy, moved by the command alone. And `tools/overrides_check.py`
(CI's fmt job, each pull request and merge group) holds what `npm ci` does
not: every tracked `package.json`'s overrides against the lock file beside
it, a name an entry gives a version being that version in every copy the
entry binds -- every copy in the file for an entry at the top, under a
parent every copy its dependencies and theirs reach by node's walk up
`node_modules`, as npm hands a parent's rule down its subtree. Main's lock
file put back under either entry fails it, by the copy's place and version
(19 versions in eight `package.json` when it was written, 18 in seven once
the Cloudflare entry went, 16 once dispatch's two did). It reads an
exact version, a caret range and `$name`, and refuses any other spelling
rather than pass it unread, and an entry that binds no copy (below).

i18next GHSA-6jcc-5g8w-32mx (`< 26.3.4`) reached Grafana's plugin as 19.9.2
under `i18next-pseudo` 2.2.1, the newest there is, of 2021, which asks
`^19.1.0`; `@grafana/i18n` asks for it at 13.2.2 and still at 13.3.2, its
newest. The plugin takes
`"i18next-pseudo": {"i18next": "^26.3.6"}`, the range `@grafana/i18n` asks
of its own, so the tree holds one i18next: `i18next-pseudo`'s code imports
`./utils` and nothing else -- it names i18next in `index.d.ts` alone, for
the type `PostProcessorModule`, which 26 exports -- and `@grafana/i18n`
hands the module to the i18next it imports itself, 26, so the 19.9.2 beneath
was a copy nothing loaded. ws GHSA-37g9-w4hg-h9qr (`< 8.23.0`) stayed at
8.21.0 in `integrations/cloudflare`, the exact pin of the miniflare under
wrangler 4.156.0. wrangler 4.171.0 is the first whose miniflare asks 8.23.1,
and was four days old: it brings a workerd whose install script CI runs, and
it was held to the week [a crate waits](crates.md#zero-dependencies), by
hand, npm having no setting for it in this tree. So
`"miniflare@5.20261023.3-beta": {"ws": "8.23.1"}`, the version the
miniflare under wrangler 4.171.0 pins, two minors on and declaring the
engines and peers 8.21.0 does, the tarball seven lock files here already
hold: scoped to
the one miniflare, the entry does nothing under another, so it holds no
later one's ws back, and goes with the next wrangler taken. An upgrade and
no override where one exists: zod 3.25.76 left `studio/` and `web/browser/`
with puppeteer-core 25.16.0, whose chromium-bidi asks zod 4.

The ws entry went on 2026-12-10 with wrangler 4.171.0, then a week old: its
miniflare, 5.20261201.0-beta, pins ws 8.23.1 itself, the one ws the lock
file holds now that nothing moves it. The entry was taken out by hand:
under a miniflare no lock file holds it binds no copy, which
`overrides_check.py` then passed, and kept it would say something is still
held up. The lock file is `npm install --save-dev wrangler@4.171.0
--package-lock-only --ignore-scripts --before=2026-12-03T20:07:08Z` (a
week before), and the week reaches the tree beneath: without the date,
form-data, which `@types/node-fetch` asks `^4.0.4` of under the `cloudflare`
SDK wrangler has declared since 4.165.0, resolves 4.0.7, two days old; with
it, 4.0.6. The tree went from 91 packages to 133, 43 of them new and
blake3-wasm gone, every version a week old or more: workerd 1.20261201.1
and its five platform packages 8.9 days (workerd's `install.js`, which
CI's `npm ci` runs, is 1.20261023.1's but for its version strings),
miniflare, `@cloudflare/workers-utils` and wrangler 7.0, the rest older.
`allowScripts` names that workerd and esbuild 0.28.2, the one the lock file
already held, where it had named wrangler 4.144's. The recipes'
Worker (`examples/recipes/ci.sh`, CI's `examples (recipes)`) runs under
that wrangler, installed by `npm ci` of a copy of the package's
`package.json` and lock file: a version written in the script, 4.149.0, the
lock file's when it was written, had stayed through 4.156 and 4.171, and
`npm install wrangler@<version>` with no lock file resolves the ranges
beneath it afresh, past the week the lock file's tree waited.

**An override that binds no copy is refused.** Since 2026-12-12
`overrides_check.py` refuses, by its `package.json` and its key, an entry
whose name the lock file holds nowhere, a scoped one whose parent it holds
nowhere -- where the key names a version, at that version or the one the
entry's `.` gives, the ws entry's shape once its miniflare had gone -- and
a child no copy of that parent reaches. Such an entry holds nothing back,
`npm ci` takes the lock file with it or without it, and it says a copy is
still held up, so it outlives its reason unseen. npm binds a copy to a
keyed entry by either version (arborist's `OverrideSet.getNodeRule`): npm
11.19.0 resolving send 0.18.0 under `"debug@2.6.9": {".": "2.6.8", "ms":
"2.1.3"}` writes a debug at 2.6.8 with no ms 2.0.0 beneath it, which the
check, reading the key's version alone, refused as binding nothing. A
child key that names a version (`"ws@8.21.0"`) is refused as a spelling
not read. examples/dispatch's `"tmp": "0.2.7"` and `"uuid":
"11.1.1"` were the shop's, written for `@lhci/cli`'s tmp 0.1.0 and 0.0.33
and uuid 8.3.2 (e589e4de, dd18146e), and came with the example's first
commit into a tree that has held neither at any commit; they went with the
check, the lock file unchanged, `npm ci --dry-run --ignore-scripts` adding
the same 352 packages without them as with them. Every other entry in the
tree binds a copy. An entry written ahead of the copy it would hold is
refused too: an override is written for a copy a lock file holds, which is
what an advisory is raised on.

**What no override moves is dismissed, with this as its reason.**
react-router 6.30.6 in Grafana's plugin (GHSA-x8j4-g9rr-8j87 and
GHSA-7m2v-44vx-v55w, patched in 7.18.3; before them GHSA-337j-9hxr-rhxg and
GHSA-wrjc-x8rr-h8h6, 7.18.0) is `react-router-dom-v5-compat` 6.30.6's exact
pin, that package's newest, asked (`^6.26.1`) by `@grafana/ui` at 13.2.2 and
still at 13.3.2, its newest; 6.x has no patched release. Of the 55 names
v5-compat imports from `react-router`, 7.18.3 exports 49 -- not `json`,
`defer`, `AbortedDeferredError`, `UNSAFE_useRouteId`, `UNSAFE_useRoutesImpl`
nor `UNSAFE_logV6DeprecationWarnings` -- so an override to 7 is a
`@grafana/ui` that does not load, and a green run of the plugin's suite,
which imports no router, would not say so. Nothing of it ships:
`react-router` and `@grafana/ui` are webpack externals
(`.config/bundler/externals.ts`), the plugin's source imports neither
router, and the copy a user runs is their Grafana's.

## Grafana

**Grafana's data source binds a dashboard's values; it never splices them**
(`integrations/grafana`, plugin id `fennecdb-datasource`). The Infinity
plugin wrote variables into a body's text, sorted a frame's columns by name
and alerted on nothing a browser fills in, so a backend plugin (Go,
grafana-plugin-sdk-go 0.297, the Go SDK through `replace ../go`) and a
TypeScript frontend in `@grafana/create-plugin` 7.12.2's layout run the
queries server side. The backend reads a statement only where it must agree
with fennec-ql's lexer -- strings, comments, words, a `$` (`fennecql.go`) --
and makes each name a `$n` after the editor's parameter list: `$__from`,
`$__to`, `$__interval_ms`, `$__max_data_points` from the request, which an
alert rule has too, and `$sym` or `${n:int}` from the values the browser
sends beside the query (`values.ts`), a multi-value one after `in` a bracket
of them. Only `get`, `select` and `explain` are sent. The answer is read in
its order (`answer.go`: encoding/json's maps lose it, so the SDK grew
`QueryRaw`/`BatchRaw` and `IfNoneMatch`) and typed by the
`collections` schema, kept 30 s, where a column is a field and by its values
where computed; a group by time and a text column is a series a label (long
to wide), which a rule evaluates an instance a symbol. One query goes with
its last answer's `ETag` and a 304 is answered from the kept body: 3-5 ms
with the server's token against 10-82 ms run, nothing gained with a scoped
JWT, whose tag the server makes by running the query (`make grafana-check`'s
stack, `monitoring/grafana/bench.mjs`); several are one read-only `/batch`.
The client follows no redirect and sends the token alone, to the configured
URL and the plugin's paths. `monitoring/` builds Grafana with it
(`integrations/grafana/Dockerfile`), and `make grafana-check` holds every
panel's, variable's and annotation's frame to fennec-server's own answer, in
the select list's order, and the provisioned rule's firing instances to the
server's rows. The rule is waited for, a minute at most, until its state is
an instance a symbol with those firing, not until it holds a first instance:
Grafana fills a rule's state as it reads an evaluation, and a look that fell
into the first one found 10 instances of 20 (CI run 47731984263, a pull
request that touched nothing of it). A jest test importing `datasource.ts` -- `@grafana/runtime`
and `@grafana/ui` with it -- sat at 0% CPU for ten minutes, so the logic
jest runs lives in modules importing types alone. `site/build.py` writes
the editor's FennecQL colours into `src/fennecql/highlight.js` as it writes
the studio's.

## Studio desktop

**The desktop app is a window on a studio a `fennec-server` serves, one server
per file** (`integrations/studio-desktop`, Electrobun 2.0.4, macOS on Apple
silicon, beta). The app bundles `fennec-server` and starts `fennec-server
--file <path> --studio --http 127.0.0.1:0` for each open file, with a random
32-byte token in `FENNEC_HTTP_TOKEN` (the environment: `ps` shows every user's
arguments), finds it by the `listening on:` line on stderr, as every harness
of this repository finds a server on port 0, and opens a window on its own
`/_studio/`; closing the window sends SIGTERM (on Windows ends its stdin: the
process and security layer, below), which syncs and writes the
checkpoint. A saved server is a window on that server's own studio, same
origin, so no CORS, its token in the system's credential store, the Keychain on
macOS (`Bun.secrets`, service the app's
identifier, name `connection:<id>`: Electrobun has no keychain API, and the
`security` command-line fallback was dropped because `add-generic-password -w`
puts the secret in argv). The server is started in `server.ts` and a token reaches a page in
`session.ts`, each the one place. The server is given `--exit-on-stdin-close`
and a pipe on its stdin that the app holds for its life: a killed process sends
its children no signal, but the system closes every descriptor it held, so the
server sees the pipe end however the app ended and shuts down as on SIGTERM
(sync, checkpoint, `<file>.lock` let go, exit 0). The first design noted each
server in a file and stopped the strays at the next launch (SIGTERM, a wait,
SIGKILL, what survived kept): it went when this passed, and with it the file,
since no release of the app ever had a server that needed it. The write end must
stay in the app alone: `checks/orphan.mjs` opens two files one after the other,
reads the descriptor tables (lsof) to see that each server's stdin is written to
by the app's processes alone, with a control that starts a process holding
another's write end and requires the same reading to find it, then kills the app
and needs both servers to end and both files to be free (a descriptor not marked
close-on-exec would have the second hold the first's pipe). Both ending after the
kill is no proof of that, since the second ends when its own stdin does and lets
the first's go; the first version stopped the second server (SIGSTOP) and required
the first to end meanwhile, and on a hosted macOS runner a stopped process made
`ps` hang, which hung the runner's own cleanup and with it the job (it never
finished, its timeouts included), three times in a row.
A database served with `--metrics` says where they are on a line of its own,
`metrics on:`, which the metrics listener's thread writes as it starts serving,
as the data endpoint's thread writes `listening on:`: the two come in either
order. The start first took the server as up on the data line and read the
metrics' only before it, so a start whose metrics thread ran later had none:
the process test failed so twice on the hosted runner, and beside 8 or 16 busy
loops in 2 runs of 400, where the metrics' line came last in 8 starts of 200
and the start itself, looped, came back without them 4 times in 300. It now waits
for every line its plan asked for, within the start's 30 s, and a server that
never names its metrics is stopped and the start fails saying so; a line is
read for where the server listens only until then, after which what one says
is the data's. Under the same loads the test then passed 400 runs of 400 and
the start had its metrics 300 times in 300. MCP has no listener of its own (it
is POST /mcp on the data endpoint), so nothing else is waited for.
The exit codes (server.html: 0 stopped as asked, 1 could not start, 2 a flag
refused) are the notices': a held lock is "open in another program", 2 is "out of
step", the rest "could not open", and `get-server.sh` refuses a server without
both flags (the first release with `--studio` is 0.1.11, with both 0.1.12). The
session is a frozen `window.fennecHost` that the studio reads before storage,
defined by the preload only where `location.origin` is the server's (a preload
runs in every page the window loads, and a page of another origin that found
`fennecHost` would read the token) and never stored: `test/session.test.ts` runs
the script and then the studio's own `connect.js` on what it made,
`checks/sandbox.mjs` asks the running window (Electrobun's preload runs in the
page's world: an isolated one would show the studio no session).

The server's environment is an allowlist (`HOME`, `PATH`, `TMPDIR`, `LANG`,
`LC_*`, `USER`, `LOGNAME`, `TZ`, and the token), not "everything but ours": the
server reads `OTEL_EXPORTER_OTLP_*` (which turns trace export on) and
`FENNEC_JWT_SECRET`, and an app started from a shell must not hand a database it
opens whatever that shell exported (`env.ts`; `checks/environment.mjs` starts
the app with such variables and reads the server's own environment back through
a wrapper script). A quit waits for every server, one being started and one whose
window closed a moment ago included (`serversBusy`, `stopAll`), and an open of a
file waits for that file's server to finish stopping: a second server started
over the first's checkpoint would be refused, and the user told the file is open
elsewhere.

Windows. A studio window is `sandbox: true` (no call into Bun, only the
event-only `__electrobunSendToHost`, which `checks/sandbox.mjs` holds to the
six globals Electrobun's sandboxed preload defines) with navigation rules for
the server's origin and links out as web addresses to the browser, at most one
in three seconds from a window (2.0.4 does not say whether a click asked for a
`new-window-open`, and a page could otherwise open tabs without end). It does
not answer for `views://`, whose handler sends `Access-Control-Allow-Origin: *`.
**Every window of the app is held**, not only a studio window: the launcher and
the new-database window have the RPC bridge, and Electrobun's full preload is
added to every document a window loads (not the main frame alone), so a link or
a file dropped on one is a navigation, and what it loads is handed `openPath`,
`openConnection` and the saved servers. Each is held to its own `views://`
folder (`holdTo`; the constructor's `navigationRules` option did not take in
2.0.4, a navigation to another origin reported `allowed: true`, the setter does)
and `checks/pages.mjs` fails, as the launcher goes to example.com, if the rule is
taken away. A `file:` address is not even asked about: WebKit refuses it from a
page of another scheme. An origin that holds a `*` or a `?` is refused: it is
the rule's glob. Failures are windows of
the app's own (`messages.ts`, a bundled sandboxed page that draws with
`textContent`), never `Utils.showMessageBox`: that is a synchronous native call
in an `async` function, so the main process's JavaScript, every server's
supervision and the quit handler stood still until someone clicked (a check that
never clicked held the app for good). `exitOnLastWindowClosed` is false: the
default quits as the last window's close handlers return, too soon for a
server's SIGTERM to finish while the app still holds its lock; on macOS the app
stays in the Dock, as a document app does, and on Windows and Linux its last
window closed is a quit of its own (Desktop integration, below); either way it
stops its servers itself on quit (`before-quit` held until they have). A second open of a file the app is still
starting a server for waits for that one, and so does a second click on a saved
server while it is being looked at (a few seconds, up to the probe's timeout):
both are in `starting`, one open of a thing at a time.

The data store. What a page keeps (`localStorage`: the studio's query history,
saved queries and theme) lives in a WebKit data store, and `BrowserWindow`
makes its page's view in the one default store, told apart by origin alone: a
file's server listens on a port the system picks, so a window on a port used
before would show the earlier file's history. `BrowserWindow` has no `partition`
option, so the window is made with no page and the view made in it with one
(`BrowserView`'s `partition`, `autoResize`, `windowId`): a name without
`persist:` is `nonPersistentDataStore`, one store for that window, which a file
gets; `persist:remote-<id>` is `dataStoreForIdentifier`, kept between runs and
apart from every other saved server's, cleared when the connection is removed.
**`clearStorageData("all")` does nothing in Electrobun 2.0.4**: the native side
(`sessionClearStorageData`) takes a comma-separated list of exactly `cookies`,
`localStorage`, `sessionStorage`, `indexedDB`, `cache` and `serviceWorkers`
(its strings are those six and no "all"), and a name it does not know is
skipped, so the first version left a removed connection's history in the
store, to be shown to a new connection that got the same id's store (ids are
random, but the README promised removal clears). The list is explicit
(`STORE_KINDS`), the connection's own window is closed first (a page writes
again while its store is cleared), and the Keychain item goes before the store. The blank view Electrobun made for the window is
removed on Windows and Linux and kept on macOS (the window's own view, below).
`checks/storage.mjs` holds the stores apart by reading a store from
outside the window that wrote it: a test hook (`store-window`) opens a second
window on the same server's origin in the store it is told, so under one shared
store (the thing the partitions are for) the file window's history would show,
and a window in the very same store is the positive control. A removed
connection's store, opened again under its id, is empty, with a window open on
it at the removal or not. Two saved servers on one address do not share, a saved
server's survives its window, the page is the window's size and has focus.

The window's own view. `BrowserWindow` makes a blank view in the default store
under the page's. Windows and Linux remove it (`win.webview.remove()`): their
Electrobun removes a view on its UI thread, in order after making it (Linux by
`g_idle_add`, Windows through `dispatchWebviewOperation`). **macOS keeps it.**
There Electrobun 2.0.4 makes a view's WKWebView in a block WKWebViewImpl's
`initWithWebviewId:` queues on the main queue (`dispatch_async`), and
`webviewRemove` runs at once on the thread that asks, Bun's, with no hop to the
main thread. A removal straight after the window, as the app asked until now,
mostly did nothing: `-remove` returns while `self.webView` is nil, and the view
made after it stayed (a probe of the WKWebViewImpl's `nsView` through libobjc,
read at the removal: not made for the first window of every launch, and for
later ones 0 of 40 in one session, 2 of 60 beside six busy loops, 40 of 40 in
another). Falling inside the block, it cleared `webView` under it, and the
block's last `objc_setAssociatedObject(self.webView, "WKWebViewImpl", self,
...)` was handed nil: SIGSEGV at 0x0 in that block (`libNativeWrapper`, offset
0x16fd8). The finder check met it once on a hosted runner (run 43182618196, the
crash report among its evidence: the app died 0.8 s into its second launch,
which shows the launcher first and so warms WebKit, and the check saw only a
server that never started). Here a pause before the removal did it: 0 to 4.9 ms,
0.1 ms more each round of a file window opened and closed with the launcher up,
crashed 3 sessions of 4 (at rounds 35 to 88), and a fixed 3 ms a fourth, each at
the same frame and offset. Removed after the page's view is made, it is safe, as
that is `initWebview`'s `dispatch_sync` onto the main queue, which runs the
blank view's block first (1 020 rounds with the same pauses: every view made at
its removal, none crashed); but then it costs every open the removal's work and
frees nothing. On an M1 at load 1.4 to 2.0, the 50-row file opened 8 times a
session with the launcher up: 239-241 ms to the studio's collections kept,
267-273 ms removed (medians, 4 sessions each, interleaved); a launch with the
file 407-417 ms against 423-436 ms (3 each); idle RSS 256-258 MB after a launch
and 316-319 MB after the opens, either way. So it is kept, held to no address
(`^*`, which Electrobun sets on the main thread after the block); it loads
nothing, so the default store gets nothing from it, and the core removes it with
the window. The test variant reports whether a window kept it (`own-view`, read
when the window is made), and `waitStudio` holds every studio window a check
opens to it: kept on macOS, removed elsewhere. Put back straight after the
window, the removal fails the finder check on its first window, whatever the
timing. A failed check also says now whether the app still runs (`context`),
which the timeout did not.

The saved server. The probe asks `/_studio/` (served before any token), then
`/_whoami` **without** the token and sends it only if fennecdb's own 401 (a JSON
body naming an error) comes back, and follows no redirect (`redirect: "manual"`,
a message that says where, as an origin): an `Authorization` header goes wherever
a redirect says, and a proxy's sign-in page or a moved address would be told the
token. A token is for the address it was saved with: a connection pointed at
another origin with no token typed is refused (`tokenMayStay`), since keeping it
would send the old server's token to the new one; and the Keychain item holds
the token **with the origin it was saved for** (`token.ts`, `{origin, token}`),
read back only for that origin, and the connection is read again after the
Keychain answers (a Keychain read can wait on the user), the open stopping if
its address changed meanwhile: a token from an edit that landed between the two
never reaches the address it was not saved for. A saved token is taken away
alone with "Forget token" (a blank token field means keep it, as it did, so
there was no way to remove one but to delete the connection). The Keychain keeps it from
other users and from pages, **not from other programs of the same user**: the
client is the bundled `bun`, a general-purpose runtime that any such program can
run with a script of its own (`Bun.secrets.get` with the service and the id that
`state.json` names), and nothing here makes the Keychain ask first. Whether a
signed build's items are bound to its identity, so that the system asks, is a
thing to look at with the first signed build. There is no fallback to the
`security` command-line tool, whose `add-generic-password -w` puts the secret in
argv.

New database. Electrobun 2.0.4 has no save dialog, so the window takes a folder
from the folder dialog and a name, and `createDatabase` makes the file with
`open(path, "wx")`, which refuses a name that exists whatever its case (APFS),
and then starts a server on it: `fennec-server` takes a zero-length file as a
new database (an 8-byte head). It does not truncate or otherwise write to a file
that is not one: the signature is read first and refused (`invalid fennecdb
signature`), and the app says so and nothing changed (a check holds it). A server
that then fails to start does not leave the empty file behind. Open looks first
(`dbfile.ts`): `fennec-server` makes an empty file into a database and leaves
`<file>.lock` beside any file it opens, so a file that is empty (and not one New
database just made) or does not start with `FENECDB` is a message and a server
is never started on it; the panel is limited to `.fennec`.

The test variant. The checks drive the app through a control file and read its
reports, which a shipped app must not read: `build.bun.define` makes
`__TESTABLE__` a constant, `testhooks.ts` is imported only behind it, and
`FENNEC_DESKTOP_TEST_BUILD=1` builds the same app with it true under its own
identifier (so its `userData` and Keychain service are its own: a run never
touches an install's recent files or saved servers), into `build-test/`.
`checks/release.mjs` reads the shipped app's main bundle (out of the
self-extractor's `.tar.zst`, without running it) and fails on any hook marker,
and on the test variant's lacking one, so a rename cannot make it pass by
looking for what was never there. The checks wait for events -- a fact the app
reports, a process leaving, a page drawing -- and wait out a time only for what
must not happen (`waitNone`, 1.2 s, a link that must not be opened).

A check fails alone. The test variant keeps state between launches -- its
`state.json` (recent files, saved connections, the databases it served), its
Keychain items (service `dev.fennecdb.studio.test`) and its WebKit data stores
(`~/Library/WebKit/dev.fennecdb.studio.test`, one directory a `persist:` store,
named by the SHA-256 of the store's name) -- and `run.mjs` used to empty only
the first, once, before the first check. In run 42876456804 `storage` failed
after saving a connection and before removing it, and `remote`, two checks
later, failed on its last assertion (no saved connections) for that
connection. So `run.mjs` empties all three before each check (`freshState`),
`state.json` alone of its folder, whose rest is Electrobun's (its
self-extraction cache, its uninstall notes) and no check's state, and which
goes once a run, before `warmup`, as it went before (a CI run emptying the
whole folder before each check passed too, so this is less removed under
`~/Library`, not a fix):
the Keychain is emptied by service, one `security delete-generic-password -s`
an item until none is left, which matches the service exactly (checked: an item
under a longer service that begins with it stays), so a real install's
(`dev.fennecdb.studio`) is never touched. A `storage` made to fail where that
run did, then `remote`: on the old `run.mjs` both fail, `remote` on the same
assertion; with `freshState` `storage` fails and `remote` passes. The stores
went with nothing before: a Mac that ran the checks for a few weeks held 865 of
them (201 MB), every saved server's a check ever made, each emptied by its
removal and left in place.

A failed check keeps what the app cannot say (`keepEvidence`, before `run.mjs`
kills what is left): every fact the app reported (`<check>.report.jsonl`, each
window's load step by step, on every system: the next check's start empties the
file, and a failure prints only its last 12 lines), the unified log of the app
and of WebKit's processes since
the check started, a `sample` of the app's `bun` while it runs, and any crash
report written meanwhile, all in the logs CI uploads. A window whose page never
loads is otherwise silent: Electrobun 2.0.4's navigation delegate implements
neither `didFailProvisionalNavigation` nor
`webViewWebContentProcessDidTerminate`, so a load WebKit gave up on, or a web
process that ended under it, reaches the app as nothing at all. WebKit's own
log has each step (`WebPageProxy::loadRequestWithNavigationShared`, the web
process launched, `decidePolicyForNavigationAction` -- the app's
`will-navigate` -- then the navigation handed to a second, new web process,
`ProvisionalPageProxy::didCommitLoadForFrame`, `didFinishLoadForFrame`), and
the test hooks report `did-commit-navigation` as well, so the next such failure
says where its load stopped. That is what run 42876456804's `storage` was: the
first window in a new `persist:remote-<id>` store reported `will-navigate`,
allowed, and nothing more for 30 s. A slow load would have shown a tail: in 115
passing CI runs, the step it failed in (two windows in a new persistent store)
took 1.7 to 6.0 s, p99 5.8 s. It did not come back in 350 tries:
- 215 on a MacBook Air (macOS 26.1), each beside 12 CPU and 2 fsync busy loops,
  load average 15 to 30:
  - 65 `storage` runs on the old `run.mjs` and 60 on this one;
  - 70 new stores' windows in one process;
  - 80 launches that opened the first new store from an empty WebKit directory;
- 135 `storage` runs on hosted runners (macOS 26.7.2), each from an empty state.

So its cause is not known. The check's server was answering (a thread per
connection, an accept loop that reads nothing), the navigation rules allowed
the load, and the window and its view are made as every other window's are.
What the app could not see is the evidence these hooks now keep.

Windows and Linux on CI (phase 1 of the plan in #578, nothing shipped).
`desktop.yml`'s `other-systems` job builds the shipped app and the test
variant on `windows-latest`, `windows-11-arm`, `ubuntu-24.04` and
`ubuntu-24.04-arm` with a release's server and shell (pinned in the workflow;
the macOS job bundles this checkout's, and here the app is what is under test),
and runs the type check, the unit tests and the checks. `get-server.sh` takes
the release's Windows zip, held to `SHA256SUMS` as the tarballs are, and
unpacks it with `unzip` or, in Git's bash where there is none, Windows' own
`tar.exe` (bsdtar reads a zip); the machine's processor is read from the
registry, since an x64 Git runs emulated on Windows on Arm, where its
`PROCESSOR_ARCHITECTURE`, and Windows PowerShell's `OSArchitecture` (emulated
too), said x64 and fetched the x64 server. The checks' platform layer is
`checks/lib.mjs`: where the app is and how it is installed, its folders, the
processes (`ps`; on Windows WMI through PowerShell 7 where there is one, since
Windows PowerShell, emulated on `windows-11-arm`, took 42-45 s a query where
`pwsh` took 0.6 s, both 0.4 s on x64), the credential
store, a killed process's exit code (TerminateProcess's 1 on Windows), a path's
separator, and whether the file system tells case apart, asked of the folder
(`newdb`'s `FRESH` is another file on ext4). A stable build there is an
installer, so `warmup` installs the test variant with it and every other check
runs the installed copy: on Linux the installer starts that copy, on Windows it
said "Installation completed successfully" and then, 120 s on, had neither
started it nor ended, so `warmup` waits for either, ends both, and starts the
installed app itself. `freshState` removes the pages' stores (Electrobun keeps
WebKitGTK's under `$HOME/.local/share/<id>/stable/WebKit` and
`$HOME/.cache/<id>/stable/WebKit`, HOME and not `XDG_DATA_HOME`, and WebView2's
under `%LOCALAPPDATA%\<id>\stable\WebView2`) and the credential store's items
of the test variant's service: `secret-tool clear service <id>` (Bun.secrets
keeps libsecret's attributes `service` and `account`, matched exactly) and the
`cmdkey` targets `LegacyGeneric:target=<id>/...` (Bun's generic credential is
named `<service>/<name>`). Checked once on each system with items of the test
variant, of a service one character longer and of a real install's: the first
went, the others stayed (runs 43044414083 and 43060489878, a step since taken
out). `secret-tool clear` with no item to clear exits 1 and says nothing, which
is no failure; a store that cannot answer says why. On Windows a process of the app is also one that names
its folder, since WebView2's processes are told their user data folder and
outlive the app by a moment, and `run.mjs` waits for what it killed to be gone
before the next check removes that folder. A check that cannot pass on a system
until a later phase is skipped there by name, its reason and phase in
`run.mjs`'s list and the run's SKIP lines; a unit test likewise, its reason
beside it in `node --test`'s output (`test/platform.ts`). On Windows the unit
tests ask the system through the app's own calls (win32.ts), run by the Bun
the app runs on, the one `hutch-pin.json` pins (`test/win32-read.ts`): a
process's command line (`argvOf`, which holds a server's argv to no token)
by `processCommandLine` (NtQueryInformationProcess, as Task Manager reads
one), and a file's owner and DACL (`ownerAlone`, which holds a key file to
its user alone) by `pipeSddl`, as `pages.mjs` reads the pipe's: a protected
DACL of one entry, every right (FA) to this user. They asked PowerShell 7
before, WMI and `Get-Acl`, and `pwsh` itself crashed on the arm64 runner
about once in 600 to 1000 starts, "Fatal error. Internal CLR error.
(0x80131506)" and exit 0xC0000005, or a SynchronizationLockException in
Monitor.Exit, the process it was asked about alive (job 132046665510). Not
from the startup profile every `pwsh` rewrites as `node --test` runs test
files side by side: with `DOTNET_MultiCoreJitNoProfileGather=1`, which keeps
any from writing it, 3 and 6 of 3000 starts crashed, 7 and 3 without (jobs
132452559288, 132452559492). The app's reader under its Bun read a command
line 9000 times there in three jobs, four at once, with no failure, 41 s a
3000 where `pwsh` took 470 s (job 132462525107). Nothing the unit tests run
starts a .NET runtime.

The process and security layer (phase 2 of #578, nothing shipped). What
macOS gave the app for nothing is made on Windows and Linux, and every phase 2
skip went; what each rests on was measured on the four runners (runs
43072853201 and 43077312854, a probe of each call beside the checks, and
43080486766), and each is held by a check or a unit test on every system it
applies to.

- **The stop.** On Windows libuv's and Bun's `kill("SIGTERM")` is
  TerminateProcess: the spike's server ended in 1 to 3 ms with no shutdown line,
  and phase 1's `newdb` lost a new database's first collection, still buffered
  under `--sync 250`, that way. The end of the server's stdin is its one
  shutdown there (`--exit-on-stdin-close`, docs/design/windows.md, decision 4),
  so `process.ts` ends the pipe it holds (`Child.endStdin`, `STOP_BY_STDIN`)
  and keeps TerminateProcess for a server that has not ended 30 s later; the
  unit tests hold the stop to exit 0 on every system (TerminateProcess is exit
  1), and `files`, `newdb`, `serve` and `backups` now run on Windows. On both
  Windows runners the stop was exit 0 with the file free to the next server at
  once, and `newdb` found the first collection a server stopped so had
  buffered.
  Not taken: a console control event (CTRL_BREAK) needs the server in a
  console of its own the app shares, where Electrobun starts Bun with
  CREATE_NO_WINDOW; and the server has no route that stops it. The shell's
  one-shot runs are still terminated at a quit: they hold no lock past their
  run and write nothing in place.
- **The environment.** Windows reads a variable's name case-blind and sets
  `Path`, which the allowlist, compared as macOS's, dropped. `env.ts` compares
  names case-blind there and names Windows' own for the system's, temporary
  and user's folders: libuv's `required_vars`, which it hands a child from the
  parent whatever environment it is given, and `TMP`. `env.test.ts` holds each
  system's rule on every system (the platform is a parameter); `environment`
  reads the server's environment back through a stand-in, on Windows a program
  the app's Bun builds (`bun build --compile`), since Bun starts no script there
  without a shell. On x64 the server was handed its token, `HOME`, `PATH` and
  Windows' eleven, and nothing else. On arm64 it held `PROCESSOR_ARCHITECTURE`
  (`ARM64`) as well, the stand-in a native arm64 program: Windows sets it in a
  process's environment whatever the process is handed, which the check's
  control shows by starting the stand-in with `SystemRoot` alone, and the check
  allows only what that control holds.
- **One instance a user.** Linux's socket was in `/tmp`, which every user
  writes to; it is in `$XDG_RUNTIME_DIR` (the login session's, 0700), else the
  app's own data folder where that is the user's and no one else may write to
  it, else nowhere (the app runs unguarded rather than in a shared folder).
  Windows takes no socket path in Node and a pipe's name is one for the whole
  machine, so the guard there is `\\.\pipe\<identifier>.instance.<the user's
  SID>`, listened on through Bun's `node:net`: libuv makes the first instance
  with FILE_FLAG_FIRST_PIPE_INSTANCE, so a listen that succeeds is a pipe this
  process made, and the app then gives it a protected DACL of one entry, every
  right to the user's SID (`SetNamedSecurityInfoW` on its name as a file
  object, which opens it as a client would: its server sees a connection that
  ends at once). The kernel object type, tried first, takes by name only a
  semaphore, an event, a mutex, a waitable timer or a file mapping: every call
  answered 161 (ERROR_BAD_PATHNAME) on both runners, so no pipe was made its
  user's and a second instance, taking ours for someone else's, ran unguarded.
  `pages` reads that DACL back on Windows: `O:LAD:PAI(A;;FA;;;LA)` on the
  runners, whose user is the built-in Administrator (RID 500, which SDDL writes
  `LA`), `AI` the flag SetNamedSecurityInfo adds. There a first claim was
  "alone" and a second "another", the first asked once to show itself. Another user
  can still make a pipe of that name first; a pipe whose owner is not this user
  (its SID, its token's default owner, or Administrators, which only an
  administrator makes) is never asked or obeyed, and one this user cannot open
  is the same: the app runs unguarded rather than quit for someone else
  (`instance.ts`, its unit tests with stand-ins for the security calls).
  Rejected: the spike's hash of the user's temporary folder (anyone can
  compute it); an AF_UNIX socket in `%LOCALAPPDATA%`, which Bun takes and Node,
  running the unit tests, does not; and making the pipe through FFI with its
  DACL at creation, which needs a blocking accept loop or a Win32 last error
  read by a second FFI call, which the runtime may have changed in between.
  The Windows calls (`win32.ts`) are each one whose answer is its return value
  for that reason.
- **No shell.** Electrobun 2.0.4's Linux `openExternal` falls back to
  `system("xdg-open \"<url>\"")` and `showItemInFolder` always runs
  `system("xdg-open \"<file URI>\"")` (linux/nativeWrapper.cpp:10014 and
  10059); the spike's link made its marker through the first. The app calls
  neither on Linux: `opener.ts` starts `xdg-open` (`gio open` where there is
  none) with the address as one argument, and makes the address inert besides
  -- a link as the URL parser reads it with `$`, `` ` ``, `\`, `"` and `'`
  percent-encoded, a folder as a file: URI with every byte but letters,
  digits, `-._~` and `/` encoded -- since xdg-open is itself a script.
  `checks/opener.mjs` is the spike's probe inverted: the control runs the same
  link through `sh -c` as Electrobun would and requires the marker; then the app
  hands a link and a folder named `x$(cd$IFS~;touch$IFS<marker>)` to a stand-in
  xdg-open, which records one argument each, the encoding the check works out
  on its own, and to the real one with nothing it can start; no marker either
  time. On both Linux runners the stand-in was handed one argument each, as the
  check works them out, and the real xdg-open, with nothing it could start,
  exited 4; no marker. macOS (NSWorkspace) and Windows (ShellExecute, Explorer's
  `/select,"<path>"`, where a path holds no `"`) take no shell, and are handed
  the same normalised link.
- **The credential store.** Bun 1.4.0 writes every Windows item with
  CRED_PERSIST_ENTERPRISE and has no option for another
  (`src/jsc/bindings/SecretsWindows.cpp`): it roams with a domain profile to
  every machine the user signs in to. The app writes the item itself
  (`CredWriteW`, the same `<service>/<name>` target and UTF-8 bytes, kept with
  CRED_PERSIST_LOCAL_MACHINE) and reads and deletes it through Bun;
  `remote` asks `cmdkey` that the saved token is kept on this machine.
  On both Windows runners `cmdkey` lists the app's item as "Local machine
  persistence" and one Bun wrote with none, and Bun reads the app's back.
  Its calls go one at a time (`token.ts`'s `oneAtATime`, Windows alone):
  Credential Manager loses a delete or a write that another call of the
  process overlaps, a read of another item too, and answers it done, and Bun
  runs each call on a pool thread of its own with no lock. `remote` failed so
  three times (2026-11-13 on x64, 11-14 and 12-20 on arm64, in some 700
  desktop runs since, two Windows jobs each; no run on macOS or Linux): every removal reported,
  `cmdkey` still listing one item. In the 12-20 run it was a connection whose
  window was open: the window's close sends the launcher to read the other
  connections' items for its list (`overview`, a read of each at once) as the
  removal's delete starts. No notice of a failure was given: a lost delete,
  not a refused one. A probe on both runners with Bun 1.4.0 (a branch of its
  own, never merged; run 50685963889, 2026-12-21) wrote an item as the app
  does and deleted it beside eight reads of other items: the item stayed in
  41 of 1 500 trials on arm64 and 128 of 1 500 on x64, every delete answered
  `true` and `cmdkey` still listing it, and as often under four busy threads
  (12 and 103); a read of the same item beside its delete lost it too (1 and
  111), a `CredDeleteW` made on the JS thread beside Bun's pool reads as well
  (8 and 159), so the loss is the store's, not Bun's. The same calls one at
  a time lost none in 3 000 on either. Bun's own fix, a lock around every
  `Cred*` call (oven-sh/bun #42263, with a C++ probe and no Bun losing
  deletes in 22 of 30 trials, and nothing once reads took the lock too), was
  closed unmerged; the app's own write (`CredWriteW` through FFI) would be
  outside such a lock anyway. Not on macOS or Linux: neither lost an item,
  and in turn Linux's bounded ask before each call (3 s where no service
  answers) would add up across a list. A check of the item after the delete
  was not taken: a read beside another call is itself a trigger, and an item
  can come back after a read that saw it gone. Another process's calls, which
  no lock of the app's orders, still race the app's: the checks ask `cmdkey`
  only once the app has answered its write or delete (`remote`'s Forget token
  waits for the launcher's answer, not polling `cmdkey` beside the delete).
  On Linux libsecret answered neither "no store" nor "no keyring" in
  time (25 s a call where the service never answered; `get` null with no
  default collection). The app asks first, itself, over the session bus's
  socket (`secretservice.ts`: SASL EXTERNAL, `Hello`, then
  `org.freedesktop.Secret.Service.ReadAlias("default")`), bounded at 3 s: a
  collection is a store; "/" is no keyring to keep anything in; an error or no
  answer is no store. Each is refused in words, before Bun is called, and
  every caller takes the error as one: an open of a saved server says the
  token could not be read and sends nothing, and the main window shows "token
  store not answering", never "no token". The call opens no prompt (a locked
  keyring is unlocked by libsecret, with the user, when an item is read,
  unbounded), and needs no program outside the app. On the Linux runners
  `ReadAlias` named the login collection in 5 to 14 ms where the keyring was
  unlocked and answered "/" in 26 and 27 ms where gnome-keyring ran with none,
  and a bus that was not there was said in 6 to 8 ms; in `keyring` the app
  refused a token in 3.14 to 3.19 s on a bus whose Secret Service never
  answered, and in 163 ms, saying there is no default keyring, on one whose
  gnome-keyring has none. That case is a gnome-keyring of its own (its own
  runtime and data folders): one started beside the run's found the run's
  daemon by its control socket, registered nothing on the check's bus, and the
  case was the first again. Rejected: racing
  Bun.secrets against a timer (a `set` that lost the race may land after the
  app said it kept nothing, and an unlock prompt would be cut off); `gdbus`,
  `busctl` or `dbus-send` (none is on every desktop); and a file of the app's
  own where there is no store, never. On the arm64 runner gnome-keyring
  answered `ReadAlias("default")` with "/" now and then, right after a token
  was kept or cleared, and the app refused in words a store that was there:
  `serve`'s `serve-token` (132035918973, 132103481650), `remote`'s first save
  (1 of 12 looped runs in 43601158459) and its form's Forget token (1 of 15
  in 43603246274). The command threw in the test hooks unreported, and the
  check waited its 30 s out saying nothing; a command that throws is now
  reported with its words (`cmd-failed`, testhooks.ts), which fails the
  check's wait at once, and a failed check keeps gnome-keyring's journal.
  That journal said why, at the failure's millisecond:
  `gkd_secret_service_get_pkcs11_session: assertion 'client' failed`, then
  `gkd_secret_objects_lookup_collection: assertion 'session' failed`.
  gnome-keyring knows a connection as a client once an idle its D-Bus filter
  queues for each message has run (gkd-secret-service.c's
  `service_message_filter`, at G_PRIORITY_HIGH "to make sure this ... is
  scheduled before the actual method call"), and the app asks on a
  connection of its own made for the one call, so its first call met that
  race whenever gnome-keyring's loop was busy (it had just written the
  keyring); libsecret's one shared connection meets it once. A "/" is asked
  again on the same connection, three calls in all, each on the answer
  before it: that answer is the event that the idle was queued before the
  call was handled. A store with no default collection answers "/" to each,
  a few milliseconds more. Rejected: a time between the calls, and a call of
  another kind first (DBus.Peer.Ping is answered by GDBus in its own thread,
  before the idle). It did not come back in the container (200 asks each at
  once after an item was kept, 150 of `serve`'s token kept and read at once),
  where the daemon's loop was never as late.
- **WebView2's stores.** Electrobun's Windows `sessionClearStorageData` clears
  the first WebView2 view it finds, whatever partition it is asked for
  (win/nativeWrapper.cpp:14580, upstream #608): another window's store, while
  one is open. It is never called there. Every partition is a folder,
  `<LOCALAPPDATA>\<identifier>\<channel>\WebView2\Partitions\<name>` for
  `persist:<name>` and `Ephemeral\<view id>` for any other, the view id a
  counter that starts again each run (shared/windows_profile_paths.h), so a
  file window of the next run with an earlier one's id would open on its store:
  the store the partitions are for. A file's window there is given
  `persist:file-<uuid>`, a folder no later window is given, and removed once
  the window has closed; a removed connection's folder likewise; and the one
  instance sweeps at start what a run that ended left (`file-*`, `Ephemeral`).
  A folder is never removed while a window is in its partition (`stores.ts`
  counts them from before a view is made until its window closed, and asks
  before each try, each try one synchronous call on the main process's one
  thread), only under `Partitions\`, by Electrobun's own naming (a name not
  plain is hashed as Electrobun hashes it, so none climbs out); WebView2's
  processes hold its files a moment after the window closes, so a removal
  tries again for up to 20 s. A removal is done when the folder is not there,
  asked after each try, not when the call returned: on the arm64 runner the app
  once said a removed connection's folder was gone and the check found it
  there. `storage` now runs on Windows and holds each folder gone, a closed
  file window's too, on both runners. `remote` waits for each removal as long
  as the app gives one (3 s for its window to close, 20 s for its folder),
  failing at once where the app says it gave a store up: its 10 s for all nine
  was less, and on the x64 runner the first, the one with a window, was not
  done 10 s after its window closed, another window's WebView2 starting beside
  it (131970689776). Unloaded, the nine took 0.9 to 3.4 s (56 looped runs on
  both runners, the four runs named below).
- **New windows.** Electrobun 2.0.4 handles no WebView2 NewWindowRequested (it
  raises `new-window-open` only for a Ctrl+click it sees starting a
  navigation), so WebView2 opens a window of its own for a page's
  `window.open`, as it does wherever its host does not answer: a window held
  to no origin, in the page's store, and on both runners `sandbox`'s requests
  left WebView2's processes, three renderers each, running when the check's
  40 s for the app to be gone ran out. On Windows every window of the app is given a preload
  (`newWindowPreload`, opener.ts) that takes `window.open`, and a link that
  would open a window (a target other than the page's own, a modifier key, the
  middle button), before WebView2 does, opens nothing, and sends the address
  over the event bridge as `link-out`: a studio window's goes to `linkOut`, as
  macOS's `new-window-open` does, and the app's own pages drop it. Neither the
  studio nor the app's pages opens a window of its own. `sandbox` holds on
  Windows, as on macOS, that the page's request reaches the app and the filter
  is what refuses it, both links within the gap reached it, and no WebView2
  process of the app's has a window; `pages` the last for the launcher's
  `window.open`; `test/opener.test.ts` runs the preload as a page would. What
  this guessed it could not hold, a frame's own `window.open`, it did; what it
  did not, and the switches Electrobun starts WebView2 with, are below
  (WebView2's two holes).
- **The look for a window WebView2 opened.** `webviewWindows` (lib.mjs) reads
  the app's WebView2 processes from WMI, then their windows from Get-Process,
  and one can end between the two. Asked for them by id, Get-Process makes an
  error of one that is gone, and PowerShell exits 1 for an error silenced,
  with nothing on either stream: `menu` failed so on x64 (job 158003643178,
  "the windows were not listed: undefined"). The app dropped the store of the
  studio window `menu` had closed, which it can once that window's browser has
  let go of it, within the 0.6 s of the look, 1.9 s after the close. So
  Get-Process is asked for every process and the app's are kept, and a failure
  says PowerShell's exit code and both its streams. An error of WMI's own was
  written and gone past, and an empty list passed the check; it fails it now.
  `test/checks-lib.test.ts` holds all three, on Windows with PowerShell itself.
- **A preload that comes late.** Electrobun adds a view's preload
  (AddScriptToExecuteOnDocumentCreated, which completes later) and navigates
  in the same call without waiting for it (win/nativeWrapper.cpp:7828 and
  8077), so a first document can load before its script is there: on the x64
  runner a saved server's window, opened again at once, loaded with no event
  bridge (no session, no guard for new windows) and never reported. Each
  window is asked once it navigated, through ExecuteScript, which needs no
  preload, whether Electrobun's bridge is there, and loaded again if not, at
  most three times a view (`guardPreload`, webview2.ts; `latepreload` holds
  it, below).
- **The checks that could not ask.** `orphan` reads Linux's `/proc` (a pipe's
  two ends are one `pipe:[inode]`, told apart by the descriptor's access mode;
  a socketpair's are paired by `ss`), with the same control as macOS's; on
  Windows, which has no table a check reads without a handle walker of its
  own, it kills the app and needs every server to end and every file free:
  that no server holds another's pipe is what it no longer proves there.
  `sandbox` cannot see a page's `window.open` on WebKitGTK, which raises no
  `new-window-open` for a script's (a popup no gesture asked for); there it
  holds that nothing was opened and the window stayed, and asks the app's
  filter directly (`open-link`), which `test/opener.test.ts` holds as well:
  what it no longer proves on Linux is that a page's request reaches the filter
  at all. `pages` failed its eval step on Windows because WebView2 runs
  the check's script (ExecuteScript) as DevTools' Runtime.evaluate does, whose
  allowUnsafeEvalBlockedByCSP is on: the check's own `new Function` ran. A
  string given to `setTimeout` is compiled by the page in a task of its own
  after that script returned, and was refused on all three: the page's CSP
  holds. `keyPlacement` read a key's mode, which is 0666 for every Windows
  file; it reads the key's DACL there, by `icacls <key> /save` (SDDL, SIDs
  and no language's group names), open where an entry lets Everyone,
  Authenticated Users or Users read it, as the server reads a TLS key's
  (`owner_only::open_to`), and its folder test compared `/` paths, which
  Windows' are not.

WebView2's two holes (before phase 4 ships Windows). Measured on both Windows
runners, WebView2 156.0.4314.58 on each, by a spike since taken out (runs
43104202430, 43107758866 and 43109301246): a saved server's page with no CSP, a
stand-in's, asked for another origin's answers and for windows in every way it
has.

- **The same-origin policy is off, and the app cannot turn it on.**
  Electrobun 2.0.4 hands every WebView2 environment
  `--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection
  --allow-insecure-localhost --disable-web-security`
  (win/nativeWrapper.cpp:8262 on main 89b102c8d0; 2.0.4's libNativeWrapper.dll
  holds the same string), with no option to leave one out, where its CEF path
  has one. On both runners the page read another origin's answer that allowed
  no reader, by fetch and by XHR, and the document of a frame of another
  origin. `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS`, the route tried, is added to
  the host's arguments, not put in their place: Microsoft's reference for
  CreateCoreWebView2EnvironmentWithOptions says "appended", and an app started
  without an administrator's rights (a token SAFER made a normal user's, set
  to medium integrity), the variable set in its own environment, had WebView2's
  browser process
  started with its argument beside all three of Electrobun's, which WebView2
  sorts and keeps. Where the app is elevated the variable is ignored outright
  ("Develop secure WebView2 apps"; the runners' user is the built-in
  Administrator, TokenIsElevated 1, and the app started as the checks start it
  had none of it). The loader inside Electrobun's library names only the
  browser folder, channel, user-data and Edge View variables (the `WEBVIEW2_`
  strings 2.0.4's libNativeWrapper.dll holds); the arguments are the runtime's
  to merge, and no Chromium switch puts the policy back. So neither
  `--disable-web-security` nor `--allow-insecure-localhost` can be taken away,
  though nothing of the app's needs the second: the servers it starts are
  plain http on 127.0.0.1, and a saved https server's certificate is checked
  by Bun's fetch in the probe before any window opens on it. The ways left, none
  taken here: Electrobun's own (an option for WebView2's arguments, as CEF's
  `chromiumFlags`, or no such switch; then a version bump); the CEF renderer on
  Windows, whose switches can be left out (2.0.4's CEF archive is 169 MB for
  x64 and 166 MB for arm64, against 10.7 and 11.8 MB for its core); another
  shell (Tauri, re-decided above); a copy of Electrobun's library with the
  string patched out, which the pin (`hutch-pin.json`) holds to its release.
  What is open meanwhile is a saved server's own page: the studio's CSP
  (`connect-src 'self'`, `default-src 'self'` for frames) refuses those reads
  to the studio and to anything injected into it, before a request leaves;
  `sandbox` holds that on every system, Windows included: a studio window's
  fetch and XHR of another origin, one that allows any reader too, are
  refused and that origin is asked nothing, where the studio's own origin
  answers it (the control). `hostile` holds a page with no CSP to its origin's
  reads on macOS and Linux and, on Windows, that WebView2 is still started
  with the switch: an Electrobun that drops it fails the check until the reads
  are held there.
- **New windows.** Phase 2's preload runs in every document of the window,
  every frame's: the initial about:blank of a frame a moment old (reached by
  index too), a frame of about:blank, of srcdoc (its own script too), of a
  data: and a blob: address, of the page's origin and another's, one written
  by document.write and a frame in a frame each had the bridge and the
  preload's `window.open`, and none opened a window. What opened WebView2's
  own window on both runners, elevated or not, was every way a page names a
  window without `window.open`: `document.open` with three arguments, in the
  page and in a frame; `form.submit()` to a target, which fires no submit
  event; a script's click on a link in a shadow root, whose event, not
  composed, never reaches the window; and a link under `<base target>`. Run
  elevated, the five windows' processes outlived the app's quit. The preload
  now takes, in each document, `document.open` with three arguments as
  `window.open`; a link (`a`, `area`, SVG's `a`) whose target -- its own, else
  the document's `<base target>` -- is another window, or followed with a
  modifier key or the middle button, by the window's click listener,
  `click()` (a link outside the document is clicked where no listener hears
  it) and `dispatchEvent` (at the link or at any node in it); and a form so
  targeted, its submitter's `formtarget` first, by `submit()`,
  `requestSubmit()`, a click on its button and Enter in its field (a form in a
  shadow root raises a submit event the window never hears). Each replaced
  function is neither writable nor configurable, and no realm keeps WebView2's,
  every document having its own. `hostile` asks 27 kinds on every system and
  needs no address of the stand-in's loaded, and on Windows no window of
  WebView2's processes; `test/opener.test.ts` runs the preload as a page
  would. Not taken: `--block-new-web-contents=true`, which Microsoft's list of
  WebView2 flags says makes every popup fail: it reached the de-elevated app's
  browser process and the five windows opened as before; WebView2's
  NewWindowRequested and its frames' (FrameCreated), which Electrobun 2.0.4
  registers neither of and nothing outside its library reaches; a listener in
  each shadow root through `attachShadow`, which a declarative shadow root
  never calls. Not covered: what a person must click or allow first where no
  document's script is, a link in WebView2's PDF viewer and a notification's
  `clients.openWindow`, which Electrobun asks the user to allow.
- **WebView2's variables.** WebView2 reads `WEBVIEW2_*` from the app's
  process where the app is not elevated, so the app takes every one it was
  started with out of its environment before its first window (`webview2.ts`):
  `WEBVIEW2_USER_DATA_FOLDER` would put every window in one store, the one
  thing the partitions are for, and `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS`
  can add `--remote-debugging-port`, handing every page and a studio window's
  token to any program of the machine. They go through SetEnvironmentVariableW,
  each judged gone by GetEnvironmentVariableW after, not through `process.env`
  alone. Started de-elevated with `WEBVIEW2_USER_DATA_FOLDER` and
  `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS`, the app that only deleted them from
  its `process.env` had WebView2 make that folder on both runners (43107758866);
  the app that takes them out with SetEnvironmentVariableW had its browser
  processes in its own partitions' folders, without the variable's argument,
  and the folder never made, on both (43109301246). Why the delete did not
  reach WebView2 is not known. Electrobun runs the app's code in a Worker (its
  main.js, `new Worker(entry, {})`), but a Worker the bundled Bun made outside
  the app, deleting a name from its `process.env`, took it out of the block
  GetEnvironmentVariableW reads on both runners, as the main thread's delete
  did (43109301246); only the main thread's `process.env` kept it, a copy of
  its own. `hostile` starts the app with three of them and needs none left in
  the block; that no window got the named store it can only see where WebView2
  is not elevated, which on the runners it is: there it holds the block alone.
- **A late preload, held.** WebView2's race cannot be had on demand, so the
  test variant makes what it leaves: `FENNEC_DESKTOP_BRIDGELESS_FIRST=1` takes
  the bridge from the first document of each studio window. `latepreload`
  needs that window loaded again, with its bridge and its session, and the
  control, the guard turned off (`FENNEC_DESKTOP_NO_PRELOAD_GUARD=1`), the same
  window silent; the load again came 47 to 82 ms after the first on x64 and
  59 to 113 ms on arm64 (one each in 43104202430, 43107758866 and
  43109301246).
- **A first load WebKitGTK cancelled.** A studio window's first load on
  Linux sometimes ended 5 to 22 ms after its `will-navigate`, before anything
  committed, and the window stayed blank: 7 of the 146 Linux runs of the
  checks from 12 to 14 November failed so (`files`, `storage`, `remote`,
  `serve`, `backups`), each with the same reports, a `did-navigate` and no
  `did-commit-navigation` before it. Electrobun 2.0.4 hands the app WebKitGTK's
  `load-failed` as an event no main-process handler takes, and the
  `did-navigate` its load-changed FINISHED sends after it
  (linux/nativeWrapper.cpp's onLoadChanged) as a load that finished. A shim
  loaded into the app on the runners (`LD_PRELOAD`, a handler of its own on
  each view's `load-failed`, printing the error) caught one on x64 in
  43598872776: "Load request
  cancelled" (WebKitNetworkError 302) as the load started, a saved server's
  window opened again in its store 150 ms after it closed; WebKit draws no
  error page for a cancel. It came in 1 of the 14 looped runs of the six
  checks with studio windows there, and once in about 1 300 windows in an
  `ubuntu:24.04` container with the same WebKitGTK (2.52.6) beside busy
  loops; what cancels it is WebKit's. The app waits for that event, never a
  time: a first load that ended with nothing committed is loaded again, at
  most three times a window and only until a document of it commits
  (`loadAgainIfDropped`, firstload.ts). Linux alone: the drop was seen
  nowhere else, and on Windows Electrobun drops a NavigationCompleted that did
  not succeed, so a failed load raises no event. `firstload` holds it with a
  first load made to end the same way: the window's server is reached through
  a proxy whose first answer to the page is 204 No Content, which WebKit stops
  as it starts ("Frame load interrupted", WebKitPolicyError 102, no error
  page); the page was loaded again at once and the studio there 372 ms later
  in the container. Rejected: a time after `will-navigate` (a slow page would
  be loaded again under itself, and a dropped one waited for), and a longer
  wait in the checks (the window never loads).
- **GTK's start, before Electrobun's.** Twice on the Linux x64 runner the
  app stayed with no window and never reported `ready` (`firstload` in
  50565836851 on 20 December, `remote` and `keyring` in one run, 50749789053,
  the next day; the arm64 job of the same commit passed both): its last
  reports the launch and the instance guard, its log "GlobalShortcut event
  loop failed to initialize" and no "GTK EVENT LOOP STARTED". Electrobun
  2.0.4 runs the app in a Worker while the main thread runs gtk_init, and the
  Worker's first evaluation of `electrobun/main` sets the global-shortcut
  callback, whose thread opens a second X display at once
  (linux/nativeWrapper.cpp's setGlobalShortcutCallback; its main branch the
  same). GTK opens its display checking for an XSETTINGS manager under a
  server grab, and inside it sets an error trap (xsettings-client.c's
  check_manager_window, `XSetErrorHandler`), which takes libX11's
  process-wide lock; the second `XOpenDisplay` holds that lock across its
  connection (`_XConnectXCB`), which a grabbed server does not read until
  the grab ends. Each waits for the other for good, and so does every
  Electrobun call made to the main loop. In an `ubuntu:24.04` container
  with the runner's GTK (3.24.41), libX11 (1.8.7) and Xvfb (21.1.12), a
  program doing the same deadlocked every time the second display was
  opened while GTK's grab was held, and never once it was opened after
  `gtk_init` returned; unforced it came in none of 400 starts, the window
  being one round trip wide. So the app waits for that event before
  Electrobun's API loads: index.ts imports gtkfirst.ts first, which calls
  the native library's `getPrimaryDisplay` (beside the executable, where
  Electrobun's core loaded it), and that waits for gtk_init and then runs
  on the main loop (`waitForGtk`, gtk.ts; the bundle evaluates it before
  `init_main`, which sets the callback). `test/gtk.test.ts` holds the order
  of the imports and the call. Rejected: a time before the import (a
  gtk_init slower than it deadlocks as before), and waiting in the checks
  (the app never starts).
- **A window's first load on Windows.** Five Windows runs of the checks from
  12 to 14 November stopped at a studio window's `will-navigate` with no
  commit for the rest of their 30 s (`environment`, `storage`, `finder`,
  `serve` twice; the two `serve`s, on arm64, with no report readable at the
  failure at all). Each studio window there is a WebView2 browser of its own
  (Electrobun makes a user data folder for each partition, and the app a
  partition for each window), and its document waits for that browser before
  its request leaves: in 56 looped runs of the six checks with studio windows
  on the two runners (43594226957, 43598872776, 43601158459, 43601398293),
  1 119 windows, `will-navigate` to the commit took 1.0 to 1.7 s at the
  median, the page's own Navigation Timing putting that time before its
  connection, and up to 20.1 s on x64 (`storage`'s windows opened while
  another window's browser was ending and its folder being removed); every
  window loaded. Not WPAD: the runners have "Automatically detect settings"
  on and a `wpad` lookup that fails after 3 to 5 s, but with it off
  (43601398293) the wait was the same. Whether the five were that tail or a
  navigation WebView2 ended unseen (Electrobun drops a NavigationCompleted
  that did not succeed, and a cancel draws no error page) is not known, and
  none came back in those runs; a failed check keeps the window's every step
  now, and a page that loaded says where its load's time went (`nav`, its
  first state report).
- **The tail, caught with its steps.** In the last 100 runs of `desktop.yml`
  (13 to 15 November) two Windows jobs timed out waiting for a studio: `serve`
  on arm64 (job 132399673325, before the steps were kept) and `orphan` on x64
  (job 132701210526), the first with its steps kept (two Linux arm64 ones came
  before `loadAgainIfDropped`). `orphan` opens two files at once. Each window, a
  browser of its own, asked for its studio 0.5 and 0.9 s after the launch. Each
  page's Navigation Timing put its request 25.5 and 25.3 s after its navigation
  began, with no time spent connecting (the socket was already there) and the
  server's answer in the same millisecond. Both committed 26.1 and 26.2 s in,
  and the page's own files then took 4 s to its `dom-ready`, where the loops'
  99th percentile is 0.7 s. The check had waited 30 s for both studios loaded.
  So the windows did load, late, and the whole browser was slow rather than
  one load dropped. A Windows counterpart of `loadAgainIfDropped` would have
  no event to hear, and a load again would wait in the same cold browser.

  In 384 more windows on the two runners (runs 43680100667 and 43681265858,
  one window opened and closed at a time, two at once every fifth round), the
  first request left 1.1 to 1.5 s after the navigation began at the median,
  2.2 to 3.4 s for two windows at once, and up to 9.7 s on x64. The slow ones
  came three in a row with their pages' files slow too: a runner slow for a
  while, which every cold browser starting then waits out. The time is local
  work. With every outbound connection of `msedgewebview2.exe` blocked by the
  firewall in every other round, the medians were the same (1 404 against
  1 483 ms on x64, 1 136 against 1 141 on arm64), and the only names WebView2
  resolved were `wpad` and `config.edge.skype.com`. Where in the browser's
  start the time goes is not known: no argument reached the runners' elevated
  app's WebView2 to find out, neither a network log nor `--no-proxy-server`,
  through the variable or through its registry override
  (`HKLM\Software\Policies\Microsoft\Edge\WebView2\AdditionalBrowserArguments`,
  43680100667: Electrobun's switches alone).

  What a check can change is what it waits for. `orphan` tests the kill, the
  servers' end and the files freed, and waited for both pages. It now waits
  for each window's studio to be asked for and allowed (`waitWindow`), by
  which time the window's browser runs. Only a check that tests a page waits
  for its load. Rejected: a longer wait (a check bounds what must happen, and
  the page did load) and a load again on a timer. What can end a first load
  there unheard is a change of the machine's addresses, and that is heard (*A
  first page that never came*, below). Left open: the checks that test a page
  meet the same tail.
- **The tail where a check tests the page.** It was the Windows checks'
  commonest failure: from 22 November to 14 December, of the about 750 Windows
  jobs of 376 runs of `desktop.yml`, 22 failed waiting 30 s for a studio
  loaded (19 on x64, 3 on arm64), 25 checks in all: `backups` 7, `finder` 5,
  `serve` 4, `newdb` and `storage` 3 each, `menu` 2, `files` 1. No macOS or
  Linux check failed so. Two were #862's, which changed nothing they run (run
  49229451076, a failure and its rerun). In `serve` the third window was made
  15.2 s after the app started and asked for its studio at 21.2 s, its browser
  6.1 s in starting where the check's first two windows' took 0.6 and 0.3 s,
  and had not committed when the wait ended 24 s later. In `newdb` the window
  on `with-notes.fennec` was asked for 0.2 s after it was made, and its page's
  Navigation Timing put the connection's start 29 918 ms after the
  navigation's and the server's answer 4 ms after that: it committed 30.7 s
  after it was asked for, 0.9 s after the wait gave up, and its first state
  report came 110 ms later. Nothing was lost on the way: the report came,
  late. Nothing of the app's held it: the server had taken its file (and its
  lock) and said its address before the window was made, and answered in a
  millisecond once asked, and no other studio window was opening.

  Of the 19 of those checks whose reports are still kept (from 30 November),
  15 waited on a window's request: asked for 0.2 to 14.6 s after the window
  was made, three seen to commit, 24.0, 25.7 and 30.7 s after it was asked for
  (the request leaving 23.9, 25.6 and 29.9 s in), the others not within the
  wait. Three committed in about 1 s and their pages then drew nothing, which
  the studio does while its first request to its server (`/_whoami`) is out,
  for the rest of the wait (or where its script never came: "A page with no
  script", below). In one (`files`, 2 December) that request failed
  at once ("Failed to fetch", 125 ms after the commit, from the server that
  had just served the page) and the studio said its connection was refused: a
  failure a longer wait does not mend, left open. The launcher, in the same
  jobs a cold browser of its own at each start (each check removes every
  store), never waited so on its first load: its `views://` page, which
  Electrobun's main process serves, committed 0.1 to 1.3 s after it was asked
  for in every report kept. So the time is the browser's own, between a
  request's start and its socket (the network service, its stores, its proxy
  settings, which on the runners detect a proxy automatically), on a runner
  slow for a while: those jobs' other checks took longer too (`storage` 43.1
  s, `backups` 42.4 s and `newdb` 28.6 s in the first failed run, against 32.8
  to 36.8, 22.1 to 25.4 and 18.6 to 20.5 s in four passing x64 jobs that day,
  three of them main's).

  The app's log misled the reading of `newdb`'s: its last lines were
  `NavigationCompleted` and bridge messages of another window (the New
  database window), and it ended about 30 s before the failure, because
  Electrobun's native layer writes with printf, which a file takes a block at
  a time. A failed wait now says that window's own steps, from its own reports
  (`loadSteps`: made, asked for, committed, first state, loaded, when its
  request left, and its page's last title), and the log is said to be
  buffered.

  The loop (run 49267065541, a branch of its own, Windows x64 and arm64):
  `serve` and `newdb` round after round for 24 minutes, each round idle,
  beside a busy loop on every core, or beside a writer fsyncing 1 MB at a time
  on the system disk (C:, where `%LOCALAPPDATA%` and so every window's
  WebView2 store is), with the bound lifted to 180 s and a probe once a second
  timing a 4 KB write and fsync on C: and on the checks' D:, and a lookup of
  `wpad`. All 33 rounds passed, 14 on x64 and 19 on arm64 (the relaunch at
  `serve`'s end empties the reports, so its windows were not kept; `newdb`'s
  66 were). Every window committed 1.3 to 2.4 s after it was made (median 1.7
  s), whatever the load, its request leaving 1.0 to 1.9 s after its navigation
  began, but for one: 7.0 s, its browser 5.6 s in starting, while one fsync on
  C: took 4.9 s. That fsync was C:'s slowest of the 6 869 the probe timed
  there (median 6 to 7 ms, 15 past a second, in stalls of a few seconds), and
  the arm64 runner's slowest window (2.4 s) met its stall of 1.3 s; D: never
  passed 101 ms. Busy loops slowed the checks (`serve` 120 to 170 s on x64 and
  76 to 84 s on arm64, against 31 to 34 s idle) and not the windows' loads;
  the writer added 0.3 to 0.4 s to the request. `wpad` failed to resolve in
  2.7 s at the median, 6.0 s at most (in that disk stall). So the tail was not
  made in the loop: not by the CPU, a steady write load or the proxy's lookup.
  The one slow load there came with the system disk stalled, where each
  window's new store is made as its browser starts; a longer stall on a slow
  runner is the likeliest tail, and what is known of it is that the load comes
  once it ends.

  The bound for that wait on Windows is 90 s (`STUDIO_MS`, `waitStudio`,
  `waitWindow`, and `hostile`'s, `newdb`'s and `latepreload`'s own waits for a
  first load): three times the slowest load seen to the end (30.7 s from the
  request's start, 30.9 s from the window made), 59 s to spare. It is not a
  sleep lengthened: the wait reads the reports every 40 ms and returns at the
  load, so a passing check takes no longer than before (the loop's idle rounds
  took 31 to 34 s for `serve` and 19 to 24 s for `newdb`, those four jobs 31
  to 36 s and 19 to 21 s); only a load that will not come fails later, at 90 s
  and not 30, saying where it stood. 43b550da rejected a longer wait for
  `orphan`, which tests no page; a check that tests a page needs it loaded,
  and every load seen to the end came. Rejected: the checks' stores on D:
  (`LOCALAPPDATA` moved for the app: a file opened from Explorer starts the
  app in the system's environment, so `finder` would test another layout, and
  a user's stores are on the system disk), and a load again on a timer (a
  stalled disk stalls it again). Left open: the `files` fetch that failed.
  The launcher's own waits (20 s, `views://`), which timed out four times in
  the same span (the one whose reports are kept, 4 December, with its page
  drawn and the main process's answer not), had the next item's signature.
- **The main window's own files.** On 19 December `newdb` timed out again
  waiting 20 s from the app's start for the main window drawn with the main
  process's answer (job 155871639444, #935's, which changed nothing it runs).
  The window was made at 53 ms, its page asked for at 1.0 s and committed at
  1.1 s, its HTML's text drawn at 1.8 s, then nothing for 19 s: no
  `dom-ready`, and the text still the HTML's own, "This Mac" and no version.
  In the seven kept Windows reports whose main window loaded, its text turned
  to the stylesheet's capitals at the load and to "THIS PC" and
  "fennec-server 0.2.0", the answer's words, 41 to 326 ms after it. So the
  page's stylesheet and script never ran, and its script, which asks for the
  overview as it starts, never asked: no message was sent to be dropped, and
  the main process had nothing to answer. The app's log ends at the HTML's
  read, but it is buffered (the page's text, which came over the event
  bridge, has no line there either).

  In the 15 Windows check-log artifacts still kept (14 runs, 6 to 19
  December), the launcher's first launch in a fresh store, in the eight checks
  that open it (`warmup`'s installed copy, quit once its HTML is drawn, left
  out), had Electrobun read `views://ui/app.css` and
  `views://launcher/index.js` 0 to 5 s after its HTML in 111 of 120 launches,
  6, 8, 9, 12, 16, 17 and 30 s after it in seven, and not
  before the app was killed in `newdb`'s and in a `backups` that failed (run
  49329491676, its studio window never committing either); `serve`'s relaunch
  in the store its first launch made, 0 s in 13 of 13. Electrobun answers a
  `views://` request on the UI thread as it comes, and that thread logged the
  same page's bridge messages during the gaps: the requests reached it late.
  So the time is the cold browser's, a studio's first load's tail met by the
  first page of a WebView2 browser in a new store.

  A check now waits for the main window's page loaded (its `dom-ready`,
  after its stylesheet and script), bounded as a cold browser's first load
  is (`STUDIO_MS`), then for the answer, bounded at 20 s from that load
  (`waitLauncher`; `newdb`, `pages` and `menu`, the three that need it). A
  passing check takes no longer. On a Mac, with the built page's script held
  22 s by a busy loop at its top (in the built bundle only), the old wait
  failed as CI's had (24.4 s) and the new one passed (35.6 s: loaded at 22.4
  s, answered at 23.3 s). Rejected: the answer pushed by the main process once
  the page could take it (nothing had asked, and a page whose script never
  ran takes no message), and one longer wait for both (it would bound the
  main process's answer by the browser's load).
- **A page with no script.** `backups` timed out twice in two days on Windows
  arm64 (job 159008800847 on 23 December, 159720984985 on the 24th), each at
  its two restores into one name at once: the window on the restored file said
  a first state, blank, the main window's row for its server came 173 and 36
  ms later, and then nothing came of any window for the rest of the 90 s. It
  read as the whole app gone silent, and was one page. A healthy app at rest
  reports nothing (a page says only what changes, and the check asked
  nothing), and where another window was left so, in `serve` on x64 (run
  49068785004, 13 December), the main window went on counting its served
  database's seconds beside it, 14 reports in the 28 s to the end.

  Five windows of the reports still kept were left so: `serve` and `finder` on
  x64, `lastwindow` and `backups` twice on arm64, with WebView2 158 and 159,
  with a main window open or none, in front or behind. Each page committed 1.1
  to 1.9 s after it was asked for, as healthy ones do, and its `load` came 27,
  27, 28, 36 and 43 ms after the commit, where the 73 other windows whose
  `load` was kept took 47 ms at the least (79 ms at the median). A document's
  `load` waits for its script, run or failed, so one that comes before any
  healthy page's is that of a page whose script failed. The released studio
  (0.2.0) in Chrome 159, behind a proxy that closes the requests for `app.js`
  unanswered, is left the same: blank under the page's own title, its `load`
  20 ms after its navigation began against 28.5 (medians of 12), and not a word
  after. With one of the modules it imports lost, or with `/_whoami` never
  answered, it is as blank, its `load` hardly sooner (26 ms both). The
  studio's page has no words of its own, and a browser asks for a lost file no
  second time.

  What lost the files is not known. By its code 0.2.0's server ends a
  connection unanswered only where its client ended it or sent nothing for a
  minute (each connection has a thread, and a refusal is a 503), and it
  answered the main window meanwhile. Chromium fails
  every request that waits for a connection when an address of the machine
  changes, loopback's too (ERR_NETWORK_CHANGED,
  `TransportClientSocketPool::OnIPAddressChanged`), and asks for none of them
  again (`kRetryBeforeSendingOnNetworkChanged`, off in its main in December
  2026); and on Windows it takes its own watch's late start for such a change
  (`NetworkChangeNotifierWin::WatchForAddressChange`: NotifyAddrChange
  "occasionally fails" and is asked again 500 ms later), which each studio
  window, a browser of its own started cold, could meet as its page loads.
  Nothing kept says it was that, nor did a loop made to meet it: 800 windows on
  two windows-11-arm machines as they are lost no file, and where an address
  changed every second or so the page itself was lost, before any script of it
  was asked for (*A first page that never came*, below). What would say it is
  in the reports from now on: every file waiting lost at one moment, or one
  alone. A script's `error`
  comes for any module it imports and names the script, so one module lost is
  two lines, its own by its `modulepreload` and `app.js` by `script`: what named
  each file is said with it.

  On Windows the app loads such a page again (`loadAgainIfLost`, lostfile.ts).
  The preload hears the `error` of each script and link of the page and says it
  over the event bridge; the main process loads the page again for a script or
  a stylesheet of the studio's own that its HTML names, once a document and at
  most three times a window. It does so by `location.reload()`, as the late
  preload's guard does: the view and the collection open are in the page's
  address, so a page that loses its script at a person's own F5 comes back to
  them, where the studio's own address opened its rows. In Chrome a page that
  lost `app.js`, a module or its stylesheet once drew from its second document,
  36 times of 36.

  Two files raise the same `error` and need nothing. One is another origin's:
  Cloudflare writes its Web Analytics' script into the pages of a server it
  proxies, by default, and the studio's CSP refuses it. Such a page, with every
  file of its own, was loaded again three times at every open, and drawn for
  good 1.9 s after it was asked for instead of 0.6 (Chrome 159, the server 100
  ms away). The other is the views' stylesheet, which the studio links itself
  when the first view is opened: a person is at work by then, and lost what
  they had typed. No event of the document's tells that one from the page's
  own, so the elements the HTML names are noted once it is read, before the
  studio's script runs. Rejected: asking until `load` alone, which waits for
  the font too, the studio in use meanwhile; and until DOMContentLoaded, after
  which Chrome raises the `error` of the page's own stylesheet where that was
  the last file to go (8 pages of 8 left without it).

  Not on macOS and Linux, where it was not seen. There WebKit keeps a preload
  that failed in its memory cache and hands it to the documents after it
  (`SubresourceLoader::didFail` lets go only of what is no preload), and the
  studio's modules are preloads: the test variant's window on macOS 26.7.3
  loaded its page four times within 0.2 s and asked for `app.js` in the first
  alone, by a load as by `location.reload()`. With the `modulepreload`s taken
  out of the page the same guard had the studio there 156 ms after the load
  again. WebKit's main asks again since 1e726acd0e (10 October 2026): once the
  systems' WebKits hold it, the guard can serve there too, for the script:
  WebKit draws the studio without waiting for its stylesheet, so a page that
  lost that one is in use. Rejected: a load again on a timer (a slow page would
  be loaded again under itself), the count kept in the page (its server's page
  could undo it), and a load again for a module's preload lost alone (the
  script asks for that module again). Left open: words in the studio's own page
  for a script that did not come, which would serve a browser's tab too.

  `lostfile` holds it with a page whose script is taken from it, on Windows by
  the studio there after one load again and by no more than three where the
  script never comes. On every system it holds, too, what the next such failure
  says. A failed `waitStudio` or `waitWindow` says what it waited for at once,
  as its check may be killed before the rest, then asks (`whoAnswers`) and
  prints a line each: when each window was last heard; whether the main process
  answers, and the longest it was ever held; what the page shows (the browser's
  own error page names the network's error), which of its files came, which its
  server refused and which were lost, when, and what its script threw, or that
  nothing of it committed; what its server answers the check; and on Windows,
  where the main process does not answer, what each of its threads waits on (no
  stack: the runners have no tool that reads another process's). A window
  loaded again is named after its check with every file it had lost, since that
  check passes; a check that drops a report says them first (`dropReport`:
  `finder` dropped five unsaid).
- **A first page that never came.** The loop above ran `backups` over and over
  on windows-11-arm (run 51745819640). On two machines as they are 160 rounds
  drew every one of 800 studio windows. On two whose loopback interface gained
  and lost an address every second or so, 70 rounds of 70 failed, at 70 windows
  of 78: `will-navigate`, and nothing of the page committed in the 90 s the
  check waited, the app and its server answering all the while. The change ends
  the page's own request as it ends any other waiting for its connection, and
  Electrobun drops a NavigationCompleted that did not succeed, so the app heard
  nothing. A window's request waits there 1 to 2 s for a browser of its own to
  start, long enough for a laptop waking or a VPN connecting to change an
  address under it, once.

  That change is the event a Windows counterpart of `loadAgainIfDropped`
  lacked. While a window's first page has not come, the app looks at the
  machine's addresses once a second (`os.networkInterfaces()`) and loads the
  page again once they are others, at most three times (`loadAgainIfMoved`,
  firstload.ts): never on a time alone, a cold browser having taken 26 s to
  send its first request. The same loop with an address changing every 3 to 9 s
  (run 51763585167) then drew all 800 windows of 160 rounds, 238 of them loaded
  again, each once.

Desktop integration (phase 3 of #578). A `.fennec` opens from Explorer and a
file manager, the app registers itself for that, the menus' keys, the last
window and the app's words are each system's, and the app has its icon there.

- **What reaches the app.** Electrobun 2.0.4 registers a document type on
  macOS alone, and its launcher, the one program a registration can name,
  starts the main process as `[bun, main.js]`, its own arguments dropped
  (launcher/main.zig; upstream #483, #554). Measured on the four runners, the
  test variant started by GIO's `gio open` on a `.fennec` (Linux) and by the
  shell's ShellExecuteEx on one (Windows), reporting what it was given:
  - its own arguments: Bun's and the app's script alone, the file in neither
    (`[<app>/bin/bun, <app>/Resources/app/bun/index.js]`);
  - its environment: the caller's (gio's, or the program that asked the
    shell), with the launcher's own additions (`ELECTROBUN_LAUNCHER_PID`,
    `ELECTROBUN_INSTALL_ROOT_NAME`, `ICU_DATA`, and on Linux
    `LD_LIBRARY_PATH`) and GIO's (`GIO_LAUNCHED_DESKTOP_FILE`, `_PID`): no
    file;
  - its parent: the launcher, by `process.ppid`, the pid the launcher names
    in `ELECTROBUN_LAUNCHER_PID`, which waits on it for the app's life
    (`WaitForSingleObject` on Windows, a spawn and a wait elsewhere), and
    whose own command line holds the file whole -- on Linux
    `[<app>/bin/launcher, <file>]`, spaces and non-ASCII letters as given, its
    folder the caller's.

  So the app reads the file back from its launcher (`handover.ts`): on Linux
  `/proc/<parent>/cmdline`, the arguments as the system handed them,
  NUL-separated, and `/proc/<parent>/cwd` for a relative one; on Windows the
  command line through NtQueryInformationProcess (ProcessCommandLineInformation,
  with PROCESS_QUERY_LIMITED_INFORMATION, as Task Manager reads one), split by
  the C runtime's rules since 2008, the ones the launcher's own Zig runtime
  splits by. Only a parent whose program is the `launcher` beside the app's
  Bun is read (`/proc/<parent>/exe`, QueryFullProcessImageNameW): a terminal
  that ran Bun, a harness or a reparenting init hands nothing. Every argument
  after the program is a path but the launcher's own flags (Linux's
  `--automation`; with `--uninstall` it never starts the app), opened as
  Open… opens one, so a file that is not a database is said in words and a
  server is never started on it; nothing of it is run or read as a command.
  With the app running, the double-click starts a second instance, which
  hands its paths to the first over `instance.ts`'s channel, its user's alone,
  as one line of JSON (`show` otherwise, as before), and quits before it reads
  a list; a path is at most 32 767 characters on Windows, so an ask is bounded
  at a mebibyte and 256 files, and anything else that connects asks nothing
  (Windows' owner check opens the pipe and says nothing).
  Rejected, the plan's candidate first: an opener program of our own,
  registered as the handler, handing the path over and starting the app where
  none runs. On Windows it must be a GUI-subsystem executable, since the app's
  Bun is a console program whose window would flash at every double-click, so
  it is a binary to build for each system and processor, and a process more
  between the click and the app, for what the launcher already holds. Also
  rejected: an environment variable (nothing puts the file in one, and a
  variable the shipped app reads for itself is a hook, `release.mjs`); a
  shell, `cmd /c`, `sh -c`, PowerShell or a script host as the handler (a
  shell, and a console); waiting for upstream (#483 and #554, open). A way
  was found, so Tauri is not taken up again.
- **Who registers it: the app, at every start.** Electrobun's installer and
  Setup.exe run nothing of the app's, the release's zip and tarball (phase 4)
  are unpacked anywhere with no installer at all, and the install scripts
  (`install.ps1 -App`, `install.sh --app`) cover their own copies alone and
  would point nowhere once one was moved. So the one instance writes it at each
  start (`associate.ts`), only what differs from what is there: a moved copy
  points it at itself the next time it runs, and a start that changes nothing
  writes nothing (`finder` holds a second start to no write). On Windows,
  under `HKCU\Software\Classes`: a ProgID `<identifier>.fennec`, its name, a
  DefaultIcon (Hutch's `Resources\app.ico`) and `shell\open\command` =
  `"<launcher>" "%1"`, a REG_SZ, so nothing in it is expanded but the shell's
  own `%1`, and a launcher path holding a `%` (which the shell would
  substitute) or a quote is not registered; listed in
  `.fennec\OpenWithProgids`, and made `.fennec`'s default only where, as
  Explorer reads it (HKCR: the user's over the machine's), there is none, it
  is the app's already, or it names a ProgID whose quoted program is gone. A
  program the user picked is Explorer's own record (UserChoice, hash-sealed),
  which wins and is never written; another program's default is left, and a
  command this cannot read (unquoted, another type) is taken for another
  program's. Then SHChangeNotify(SHCNE_ASSOCCHANGED), so Explorer shows the
  icon. The calls are win32.ts's, each answered by its return value. On Linux,
  under `$XDG_DATA_HOME` (`~/.local/share`): the shared-mime-info type
  `application/x-fennecdb`, `*.fennec`, in `mime/packages/<identifier>.xml`,
  and a desktop entry `applications/<identifier>.desktop` with
  `MimeType=application/x-fennecdb;`, `Exec="<launcher>" %f` (quoted and
  escaped as the specification reads it: the string's escapes, then its
  quoting; a launcher path holding a `%` is not registered, since GIO looks
  for the program before it expands the `%%` the specification asks for, and
  ignored such an entry on the runners), `NoDisplay=true` (Electrobun's own entry,
  `fennecstudio.desktop`, with no `MimeType` and no `%f`, is the one in the
  menus) and `TryExec=<launcher>`; each written by a rename, and then
  `update-mime-database` and `update-desktop-database`, each started with an
  argument vector where it is installed (a missing one is said, not failed).
  Nothing is made the type's default: GIO took the only program for the type
  as its default with no `mimeapps.list` line, and a program the user picked
  there stays theirs. GIO reads a `.fennec` as the type once the database is
  made again (`gio info`); xdg-open with no desktop session asks `file(1)`,
  which knows no `.fennec`, so the check drives `gio open`, which GNOME's
  file manager is. KDE's (KService's cache over the same entries) is not
  checked.
- **What is left.** The download is the app unpacked, with no uninstaller
  (phase 4); removing its folder, and the shortcut or menu entry the install
  scripts made, leaves the registration, and so would Electrobun's
  uninstaller (Windows' Apps settings, the launcher's `--uninstall`), which
  removes its own records alone. On Windows the ProgID's command then names a
  launcher that is gone, and a double-click says Windows cannot find it, until
  the three `reg delete` lines in the README's Uninstall and the studio page's
  Windows tab; on Linux `TryExec` has GIO ignore the entry once its launcher is
  gone (`finder` removes the copy an entry names and the double-click starts
  nothing), so nothing points nowhere, and the two files stay, for the two
  `rm`s there. The owner's decision: those lines are the uninstall for now,
  written out in both places with every key and file, and an uninstall entry
  of the app's own is a later phase's. The per-start registration was asked
  whether it could drop one that names a path no longer there, cheaply: it has
  none to drop. It writes one ProgID and one entry for its identifier, pointed
  at the copy that starts, so a copy moved or removed is written over by the
  next start of any other; once the last copy is gone, nothing of the app runs
  to remove it. (`.fennec`'s default naming a ProgID whose program is gone is
  already taken over, above.)
- **The checks.** `finder` drives the double-click as close as a runner
  allows: on Windows .NET's Process.Start with UseShellExecute, which is the
  shell's ShellExecuteEx, as Explorer's double-click is; on Linux `gio open`.
  Its control takes the registration away as the README tells a user to, and
  the same double-click starts nothing of the app: on Linux gio says no
  program is registered for the type (`application/octet-stream` there); on
  Windows the shell hands a file of no known type to the Unknown class's
  openas verb, `OpenWith.exe` (`cmd /c start` would do the same through
  cmd), which is the event waited for, then closed, with the picker it
  started (PickerHost.exe on Windows 11), as a person closes them
  (CloseMainWindow, WM_CLOSE; a kill only where one has no window or does
  not end), and no dimming window of the shell's (Shell_SystemDim) it brought
  may be left. Such a picker dims the whole screen and takes every click: on
  the windows-11-arm runner the click `menu` made into its main window's page
  landed on the dim of a PickerHost.exe that was there from before `finder`
  ran. Two were started, by their start times when `test/process.test.ts`
  and then `serve` started fennec-server on 0.0.0.0: Windows 11's firewall
  asking whether a program listening on the network may be reached (Windows
  Server, the x64 runner, does not ask). `desktop.yml` tells the Windows
  runners' firewall not to ask (NotifyOnListen off), the tests and checks
  reaching every server over loopback, which it does not filter; `run.mjs`
  says what dims the screen when the run starts and after each check
  (`dimWindows`: each dimming window's program and when it started), asks it
  to close as a person would (`clearDimming`; never a kill, as a picker host
  outlives its window), and fails a check that left one. Then the app's first start
  registers it, the double-click starts the app with the file, which opens
  with no main window over it; a second file's is handed to the instance
  there; a `.fennec` that is not a database is said; on Linux, the app run
  from a folder named `odd "q" 'a' \`cd&&touch <marker>\`` registers itself
  there and a double-click starts that very launcher with the file, the name
  whole and no marker, and once the copy is removed the entry is ignored; the
  registration removed again, nothing starts. The app does not start at all
  from a folder whose name holds a backslash (Bun 1.4.0 reads one in its
  script's path as a separator: "ENOENT reading .../b/app/Resources/main.js")
  or `$(...)` (Electrobun's core could not open its native library,
  FileNotFound: its launcher puts the folder in `LD_LIBRARY_PATH`, where the
  loader reads `$` and splits at `:` and `;`), so the name holds neither. `run.mjs` removes the test variant's
  registration at the start and the end of every run.
- **Menus.** The File menu's accelerators were a bare letter, which
  Electrobun makes Command on macOS and Ctrl on Windows (its
  setMenuItemAccelerator takes a lone letter as Ctrl and the letter), and
  `shift+o`, which was Shift and O with neither on any system; they are
  `CmdOrCtrl+N`, `+O` and `+Shift+O`, Command and Ctrl. Windows gives each
  window a menu bar, and translates accelerators in the main process's
  message loop (TranslateAccelerator), which sees the keys of its own
  windows; WebView2 in a window is another process's window. Measured on the
  Windows x64 runner: with the main window in front and with a click into its
  page (text typed after it arrived in the search box), Ctrl+N, Ctrl+O and
  Ctrl+Shift+O reached no menu item, and nothing else either (no WebView2
  window of its own): WebView2 has the keys, and Electrobun 2.0.4 handles none
  of its AcceleratorKeyPressed. (On the arm64 runner the system took the keys
  a check typed, GetLastInputInfo moving, and the page got none of them: it
  had not the focus, `document.hasFocus()` false, which was on the bare window,
  GetGUIThreadInfo's focus the top-level BasicWindowClass; after Electrobun's
  `activate()` it was in WebView2's Chrome_WidgetWin_1 and the same text
  arrived, three keys seen. Fixed by the app, below: keys in a window's page.)
  So the main window takes the File menu's keys
  in its own page on Windows and Linux (src/launcher/index.ts, not on macOS,
  whose menu bar takes Command's first); a key the menu did take would never
  reach the page, so none runs twice. A studio window's page is a server's,
  with the event bridge alone: its menu bar works with the mouse, its keys do
  nothing. Not taken: a preload that sends them over the event bridge, which
  any page can send on as well, so a server's page could open the Open dialog
  at will.
  Linux has no application menu ("Application menus are not supported on
  Linux", linux/nativeWrapper.cpp), so the main window's own buttons are its
  File menu: New database, Open file…, the Databases list's Open (Open Recent),
  Remote connections (Connect to a Server…); with no Dock, the main window
  closed is shown again by starting the app a second time, which asks the one
  there. `menu` presses each of them, and the keys: on Windows as a person's
  (testkeys.ts: keybd_event, and a click as a mouse's, absolute, which also
  brings the window to the front), its control twice -- text typed into the
  main window as it opened, with no click into its page, arriving in its
  search box, then a click into its page reaching the page and text typed
  after it arriving --
  each key's effect asserted and taken once, by the menu bar or the page,
  never both; on Linux, which has no input a check can press as a person's
  under xvfb, dispatched in the page. Where the main window opened behind
  another program's, the app leaves it there, and the check brings it forward
  as a person would, by a click on its title bar (where WindowFromPoint names
  another window over every point of it, the window and whether DWM cloaks it
  are said, and the click made all the same: the window's coming forward is
  what is asked): the app's look once it is in front (its activation's, or
  the watch's for a window that was behind) is then the one that moves the
  focus, the other half of the rule. (The windows-11-arm image comes up
  with the Start menu open, its search in front, and a "Microsoft account"
  sign-in window, WWAHost.exe, each started before the job and in front of
  every window: the Start menu lay over the middle of the main window's title
  bar, whose right end ran off the screen, and the sign-in window was not
  among the visible ones when a step before the checks looked. `desktop.yml`
  asks each WWAHost window to close then, ends a WWAHost still running 15 s
  on, and closes the Start menu, in front, by Escape; the check looks along
  the whole visible title bar for a point that is the window's; `run.mjs`
  says when another program's window is in front. The same runner's
  provisioner, `provjobd.exe` in its user's temporary folder, started
  before the job, runs `wsl -u root -e ls` every 30 s for as long as the
  runner lives, and WSL is not installed there: the system's `wsl.exe`,
  with no console, opens `wsl.exe --update --confirm --prompt-before-exit`
  in a console of its own, a window asking for a key to install WSL that
  gives up 60 s on, one at a time, so a new one every 90 s, on an idle
  runner as during the checks (runs 43594225601 and 43594228435, every
  process start audited with its command line). Each comes over the
  window in front and takes the keyboard, whichever host its console has:
  Windows began hosting consoles in Windows Terminal a few minutes into
  the checks (on the idle runner it never did), and pinning conhost for
  the job (`HKCU\Console\%%Startup`) was tried and does not keep one
  behind. With a window of another process put in front by a click on its
  title bar, as `menu` puts the app's, a console a background process
  opened came over it 7 times of 7 hosted by conhost and 10 of 10 by
  Windows Terminal, and each of the runner's own prompts took the
  foreground (run 43605593298); three runs with conhost pinned passed only
  because no prompt opened while the app was in front (runs 43599997221,
  43600003350, 43600009843). `run.mjs` found one in front after
  `finder` or `menu` in 37 of 72 arm64 runs from 2026-11-12 on, on the
  runner images 20261101.203.1 (27 of 55) and 20261112.217.1 (10 of 17)
  alike, so no image update brought it; and three times `menu`'s click
  into its main window's page, or the chord after it, found one opened
  seconds before over the page (jobs 131999721552, 132400115646,
  132425554981). It cannot be put right in a job (`wsl --update` says WSL
  is not installed, and the feature wants a restart), and a prompt closed
  is opened again by the next poll, so closing it before each check, as
  `clearDimming` closes a picker, would leave one to open during `menu`.
  `desktop.yml` pauses the poll for the rest of the job (NtSuspendProcess,
  as Process Explorer's Suspend; resumed by the job's last step), lets a
  poll it had started end, and closes the prompt still open as a person
  closes it (WM_CLOSE to its console's or Windows Terminal's window, a
  cancel). No key is sent to it: a key installs WSL. Paused so, three arm64
  runs passed every check, `menu` among them, no prompt starting from the
  pause to the job's end where one would every 90 s, and gave the poll back
  (runs 43607163544, 43607170305, 43607177163, every process start
  audited).) Nothing
  else of the check's own brings a window forward or moves its focus: no Alt (the first version pressed and let
  go of one before a SetForegroundWindow, which can put the menu bar of a
  window in front by then in menu mode, where keys go), no activation, and no keys
  dispatched in the page on Windows, where the first version did so when the
  system seemed to take none, a reading that ran ahead of the system's input
  thread and hid the arm64 runner's failure. Keys or a click the page did not
  get fail it, with what the page saw, the click's point and the window
  under it, the focus and the menu mode of the window's thread, the windows
  within it and the app's looks at its focus.
- **Keys in a window's page (Windows).** Activating a window, Windows'
  DefWindowProc puts the keyboard focus on the window itself (WM_ACTIVATE),
  and a WebView2 page is a child window of WebView2's process, which has the
  focus only when the host moves it there (the controller's MoveFocus).
  Electrobun 2.0.4 moves it only in `activate()` (activateWindow's
  FocusActiveView, win/nativeWrapper.cpp:11496): not on WM_ACTIVATE (:6074),
  which it passes to DefWindowProc, and not once a view is made, which comes
  after its window was shown and activated. So a window shown in front had the
  focus on the bare window, and what a user typed before clicking into the
  page reached nothing (measured on the arm64 runner, above). The app moves it
  itself (`keysToPage`, webview2.ts; `focusesPage`, windows.ts, given every
  window the app makes): once a window's page has loaded (`did-navigate`) and
  at each of its activations (its `focus` event), where GetGUIThreadInfo on the
  window's own thread says the focus is on a window of the app's process or
  none (no page: a page's window is WebView2's process's) and no menu has its
  input, it calls `activate()`. That call also brings a window forward, by
  AttachThreadInput to the thread in front where SetForegroundWindow is
  refused, so it is made only for a window that is the one in front
  (GetForegroundWindow) and never brings one forward: a window behind another
  program's stays behind, and its page is given the focus when the user
  brings it forward. That needs a look of its own: a window Electrobun made
  the active one of its thread while another program's was in front (its
  creation's SetActiveWindow, where the foreground was refused) gets no
  WM_ACTIVATE when a click brings it forward. Measured on the arm64 runner,
  the Start menu open as the main window opened: clicked by its title bar,
  it came to the front with no `focus` event and its focus on the bare
  window. So a window a look finds behind is looked at every 100 ms
  (`BEHIND_LOOK_MS`) until it is in front, then given the focus (`forward`),
  or until it closes; one in front is never watched, so a window that opens
  in front costs no timer. What it does not change: Electrobun makes every window
  activated (`activate` defaults to true), by the same AttachThreadInput, so a
  window that opens while the user is in another program, a file handed over
  late, comes forward as it did before; and between the look and the call, a
  few milliseconds, the user may switch away, which the call would undo. On
  macOS and Linux the page is the window's own view, which AppKit makes its
  first responder and GTK gives the window's focus, and `activate()` would
  bring the app forward over another: nothing is done there (`menu` cannot
  press keys as a person's on either). `test/webview2.test.ts` holds the
  rule, `menu` the running app on both Windows runners.
- **The last window.** macOS keeps an app with no window in the Dock, and the
  app stays there as a document app does, a served database still running.
  Windows and Linux have no Dock: an app whose last window closed is gone from
  the taskbar and the switcher, and the convention is that it quits. So there
  the last window closed is a quit (`onLastWindowClosed`, index.ts): the same
  `Utils.quit()` File, Quit makes, whose `before-quit` holds it until every
  server has stopped by its one shutdown (the end of its stdin on Windows,
  SIGTERM on Linux, each writing its checkpoint, a hard kill only 30 s on), a
  served database's too. It is the owner's choice from the platforms'
  convention; a served database needs a window left open there. Not
  Electrobun's `exitOnLastWindowClosed`, which quits as the close handlers
  return, before any server has stopped (above). Every window the app makes
  is counted (`counted`, windows.ts: the main window, the new-database
  window, a notice, a studio window), and the count is read on the next turn
  after a close, with nothing opening (`anythingOpen`): a notice's Try again
  closes the notice, the last window then, and opens its file, which makes a
  window of its own, so that quits nothing. `lastwindow` holds both systems'
  rules, the notice's Try again with the app left up, and on Windows and
  Linux the quit: `last-window-closed`, the window's and the served
  database's servers each stopped with exit 0, nothing of the app left. The
  checks that close a file's only window and open it again (`files`,
  `environment`) show the main window too, and `menu` closes Linux's main
  window with a file's open.
- **The app's words.** The main window named the computer "This Mac" (its
  side bar, the Databases section, the serve sheet's reach and metrics, a
  served database's card) and its button "Reveal in Finder". Each system's own
  word is used: "This PC", as Windows' Explorer names it, and "This computer"
  on Linux, whose desktops each name it their own way; "Show in Explorer" and
  "Open its folder" (`xdg-open` opens the folder there). They come with the
  main window's first list (`Overview.machine`, `.reveal`; `thisMachine`,
  `revealLabel`), the HTML's own being macOS's; the credential store's name
  already came so. `pages` holds the words on each system and, on Windows and
  Linux, no Mac, Finder or Keychain left in any section of the main window;
  the notices name none.
- **Icons.** `icon/icon.ico` (16, 24, 32, 48, 64, 128 and 256 pixels, each a
  PNG entry, 48.9 KB) and `icon/icon.png` (512 pixels, 69.2 KB), made from
  `icon/icon.svg` by `scripts/make-icon.sh rasters` on a Mac (sips draws the
  SVG, as for the iconset) and kept in git with `icon/rasters.json`, their and
  the SVG's digests, since neither Windows nor Linux has an SVG renderer of its
  own to make them where they are built; `test/icon.test.ts` fails once the
  SVG changes until they are made again. `build.win.icon` and
  `build.linux.icon`: Hutch embeds the .ico in `launcher.exe` and the
  Setup.exe and keeps it as `Resources\app.ico`, and keeps the PNG as
  `Resources/appIcon.png` and `Resources/app/icon.png`; Electrobun's Start-menu
  shortcut and menu entry show them, and the registration names those copies
  rather than adding its own. What they cost, the release build of this
  branch beside main's on the same x64 runner, twice (the two differ by
  timestamps alone): Windows' `Setup.zip` 39 897 737 -> 40 014 917 bytes
  (+117 180, +0.29%; the second +120 113), its update archive (`.tar.zst`)
  +72 129 and +72 083, `launcher.exe` and the Setup.exe +49 664 each (the
  icon's images), `Resources\app.ico` 48 892; Linux's `Setup.tar.gz`
  41 806 525 -> 41 875 912 (+69 387, +0.17%; the second +69 315), the update
  archive +69 236 and +69 187 (Hutch's two copies of the PNG are one in
  zstd's window). In the Windows download (read from the x64 and arm64 zips of main's run 43210313114) neither exe carried it: `launcher.exe` had no resource section, and `bun.exe`, the process that owns every window, held Bun's own dumpling, the named group `IDI_MYICON` naming one 256-pixel image of 270 600 bytes (named groups come before numbered ones), so the taskbar and Alt-Tab drew Bun's icon. `scripts/dist.sh` therefore writes `icon/icon.ico` into both with `scripts/set-exe-icon.mjs` (plain Node: the resource section rewritten in place in `bun.exe`, Bun's group dropped and its version and manifest kept, a new section for the launcher; the certificate table, no longer a signature, cut off), and `scripts/checks/icons.mjs` holds the downloaded exes to 16, 32, 48 and 256 pixel images, each the size its entry declares and the app's own. No dependency: a resource editor would be a Windows-only step or a package for a table of a few hundred bytes. macOS's is the iconset it had. Without them the launcher, its shortcut, its menu entry and
  each window show a default program's icon, and a `.fennec` file none.

Toolchain. `electrobun init` installed Hutch (the build tool) in `~/.hutch` and
appended two lines to `~/.zshrc`, and the npm package's resolver would, were
its download to fail, run that installer. `scripts/electrobun.mjs` runs the
package's own resolver with `HUTCH_HOME` in the project (`.hutch-home/`,
ignored) and an `installHutch` that refuses; the archive is checked against
Electrobun's release index by the resolver, and `electrobun` is an exact
version in a lock file, so nothing is fetched that is not named by a hash or a
version. The npm package's `exports` map every subpath to a stub, so the
resolver is required by path. The index the resolver checks the archive against
is fetched from the same release as the archive, so `hutch-pin.json` holds, in
the repository, the SHA-256 of the archive as downloaded (checked through the
resolver's `download` hook) and of the two binaries in it (checked on every run,
cached or fresh: a CI cache of `.hutch-home/` is not trusted for being one);
`ELECTROBUN_HUTCH_BINARY`, which the resolver takes unchecked, is ignored, and
the resolver is told no file exists (`existsSync: () => false`), which is how it
decides on a Hutch "already at `$HUTCH_HOME/bin`" that it would run unchecked
when the paired download failed (a cache's, with no pin). That is not all that
ships: Hutch then fetches the Electrobun runtime (`libNativeWrapper.dylib`, the
launcher, the main process's API sources, `preload-sandboxed.js`), its Bun and
Cottontail, and puts the first two inside the app. It checks those against a
lock of its own (`.hutch/dependencies.lock`, not in git, no hash for its Bun) and
a tampered file in a restored cache would be in the lock that cache wrote. So
`hutch-pin.json` holds a digest of each directory too (`scripts/tree-digest.mjs`:
the path, executable bit and SHA-256 of every file, hidden ones too, and a
symlink as itself), and `scripts/electrobun.mjs` runs `sync` first (which runs
nothing of the app's), compares, and only then builds; tried with a byte added
to the preload, to the native library and to the Bun, each refused, and a
Hutch binary changed in the cache, which is not run. The digests are
deterministic (a fresh `.hutch-home/` gives them again, and the hosted runner
checks them each run). An Electrobun that Hutch could not fetch without its
install script was also considered: a lock file was not committed, since
Hutch's own is per project and per machine and with no Bun hash proved nothing
here. A Bun upgrade is a pin change by the same command
(`--print-runtime-pin`), which prints every directory Hutch fetched for the
system, pinned or not: a new Electrobun, Bun or system is a directory the pin
does not name yet (the first version printed only the pinned ones).

The pin is per system, since Hutch builds only for the one it runs on and each
system's archive, binaries (`bin/hutch.exe` on Windows) and runtime are their
own: macOS on Apple silicon, and Windows and Linux on x64 and arm64, each built
by `desktop.yml` on its own runner. The Windows and Linux runtimes' digests
were taken from the spike's runs (#578: 42997677468, 42999915984 and
43002802508, each printing them three times, the same every time) and are held
on every CI run as the Mac's are. A digest taken on Windows records no
executable bit (Node reports a file's mode there as 0666 or 0444) and joins its
paths with `\`: it is the same on Windows each time, and is compared only
there. A system with Hutch pinned and no runtime is refused: the first version
read a missing runtime as nothing to check, which would have built a new
system's app with whatever Hutch fetched.

The first launch. A stable Electrobun build is a self-extractor: the first run
unpacks the app in place with an installer window and starts it as a process of
its own, and the first process stays in its event loop, so quitting the app
leaves it alive (seen unsigned, from `open` and from a harness). The checks do
one launch first (`warmup`) and end the helper. Not verified, for want of a
Developer ID certificate: that an in-place unpacking leaves a signed and
notarized bundle's seal whole, and that Hutch gives the bundled `fennec-server`
the hardened runtime (`desktop.yml`'s signing job fails if `codesign` says
otherwise).

Signing. `desktop.yml` builds and checks on every pull request and push to the
paths the app is made from (the studio, `fennec-server`, `fennec-http`,
`fennec-core`, the app), and signs only when a maintainer starts it by hand from
`main`, in the Environment `desktop-signing` that holds the six secrets (the
Developer ID's name, the `.p12` and its password, the App Store Connect key's id,
issuer and `.p8`): a pull request's or another branch's code never meets one, and
a dispatch from another branch is skipped. The Environment is made, with a required
reviewer and `main` as its only deployment branch, **before any secret**: a
secret added to one without rules is readable from any branch that names the
Environment, and the order cannot be enforced by the workflow alone, since the
Environments API asks for administration rights that the job's token does not
have; the job's first step reads the rules back where the token can, and fails
unless they are those, and warns where it cannot (RELEASING.md has the `gh api`
commands). It reads them only where the Environment holds at least one of the
secrets: the first dispatch makes the Environment with no rules, and with
nothing in it to guard, failing would only stop the unsigned DMG, whose job
waits on this one. The signing job has read access only,
restores no cache (what a cache holds was written by runs without the secrets),
checks out without persisting the token, imports the certificate into a
keychain of its own with `-T /usr/bin/codesign -T /usr/bin/security` and not
`-A`, validates the release it is given before it reaches `make` (which
expands `$(shell ...)` in a value on its command line), runs `release.mjs` on the
signed bundle, and greps the bundled server's signature for the hardened runtime
and for the Developer ID separately (one `grep -E` with an alternation passes if
either is there). A second job, with a write permission and no secret, attaches
the DMG the first uploaded, by `attach.sh`, as the unsigned one is attached and
after it (one concurrency group: both write `SHA256SUMS`). It had moved the DMG
to a name of its own (`fennec-studio-v1.0.0-macos-arm64-fennecstudio.dmg`),
uploaded it with `--clobber` and listed it nowhere, so `install.sh --app`, the
download page and `release-verify.sh` would each have found no app on that
release. The script refuses the name Electrobun gives the DMG, and that is
meant: what the job signs is Electrobun's self-extractor, not what `dist.sh`
makes (The download, below), so until the job signs that one, a release run with
the secrets in place gets no DMG rather than one that breaks it. Making the job
ready was left for when there is a certificate to try it with; RELEASING.md and
the README say to add none before. Where the Environment holds no secrets the unsigned
DMG is attached instead (The download, below): a signed one wins, and a signing
job that failed or was not approved attaches nothing, so a maintainer who meant
to sign never finds an unsigned DMG in its place.

The download. The owner decided (2026-11-11) to ship the app without an Apple
Developer account, unsigned, as the Windows zip ships, until there is one.
Electrobun's stable build cannot be that download: it is a self-extractor, a
launcher (linker-signed ad hoc, identifier `extractor`) and the app as a
`.tar.zst` in its Resources, which the first launch unpacks into the bundle
itself, and `codesign --verify --deep --strict` fails on it ("code has no
resources but signature indicates they must be present"). A browser's
download is quarantined, and a quarantined app whose signature does not hold
is refused as "damaged" with no Open Anyway; and a quarantined app opened where
Finder did not move it runs translocated, from a read-only mount (it was seen
running from `/private/var/folders/.../AppTranslocation/...`), where an
extractor cannot write into its bundle. So `scripts/dist.sh` ships the state
the first launch leaves: it untars the same payload, clears the extended
attributes `codesign` refuses, signs each Mach-O file (found by `file`, the
deepest first: the six in `Contents/MacOS`, the bundled `fennec-server` and
`fennec`, and the extractor Electrobun keeps as `Contents/Resources/uninstall`)
and then the bundle, ad hoc (`codesign --force --sign -`), and verifies it.
That untarring is the first launch's result was checked once, on the test
variant: its payload untarred beside it and the bundle `warmup` left had the
same 25 files, the same digest (`tree-digest.mjs`, executable bits included)
and no difference under `diff -r`; only the system's `com.apple.provenance`
attributes differ. The extractor's other work (its installer window, the
quarantine it takes off, the tar it keeps under Application Support for bsdiff
updates, an uninstaller's record) is outside the bundle and for updates the app
does not have. Not used: `--deep` to sign (it signs nested code with the outer
bundle's options, and Apple advises against it), the hardened runtime (Bun's
JIT would need entitlements, and ad hoc code gains nothing from it). The image
is HFS+, the app beside a link to `/Applications`, LZMA-compressed (ULMO,
macOS 10.15 and later; Apple silicon starts at 11): 24.2 MB (24 202 568 bytes)
for an app of 79 MB on disk, against 32.8 MB as ULFO (LZFSE), 36.2 MB as UDZO
(zlib) and 25.9 MB for Electrobun's self-extracting DMG (25 876 994 bytes), the
same build, measured on the M1 above. It is made in steps: an empty read-write
image, attached by the script at a mount point of its own with
`.metadata_never_index` at its root, the app and the link written into it,
`sync`, a detach, then `hdiutil convert` (which mounts nothing). `hdiutil create
-srcfolder`, the first version, does the same with a detach of its own, and on
the hosted runner it failed once in the first two runs, after the copy, with
exit 1 and nothing said (`-quiet` closes stderr too): the classic "Resource
busy" of a scanner, XProtect or Spotlight, holding a file just written to the
volume, here ten Mach-O files where Electrobun's own DMG, which never failed, has
a tarball. A volume with a file held open was seen to refuse a plain detach
("Resource busy", exit 16) and take a forced one, so a detach refused is forced:
everything is written and synced by then, and `hdiutil verify` and
`checks/dist.mjs` hold the image file by file. `hdiutil makehybrid -hfs`, which
writes the volume from a folder with no mount at all, was tried and rejected:
it gives every file Finder information, which `codesign --verify --strict`
refuses ("resource fork, Finder information, or similar detritus"), and
`dist.mjs` failed it.

`checks/dist.mjs` holds the file that ships, on every CI run and first in `make
studio-desktop-test`: the image verifies and is ULMO, its volume the app and the
link alone; the app's signature holds, ad hoc, for `dev.fennecdb.studio`, its
resources sealed and not the linker's, and each Mach-O file verifies alone; no
payload is left and the launcher is not the extractor (it holds no
`Self-extractor` string); `release.mjs` finds no hook in it. It launches the app
from the image's own read-only mount, the stand-in for a translocated run, then
from a copy `ditto` took out (as Finder and `install.sh` take it) once the image
is let go: each time with a `HOME` and a `TMPDIR` of its own, up when the app's
instance socket is made there (the app's own code ran) and a window of its
process is on screen (CoreGraphics' window list through JXA: a window's owner
needs no permission, its title would), and quit with SIGTERM, the app's own
handler, exit 0 and none of its processes left. The copy's tree digest is the
same before and after its run and its signature still holds. The shipped app
has no hooks, so this is all a check can see of it; the test variant's checks
hold the rest. WebKit keeps a store for the identifier in
`~/Library/WebKit/dev.fennecdb.studio` whatever `HOME` says, and macOS at times
its preferences in `~/Library/Preferences/dev.fennecdb.studio.plist` (seen
after one run, not after three others): both take the home from the system. The check removes what
it made, the preferences through `defaults delete` first (cfprefsd would write
a plist removed under it again), leaves what a real install had, and tells
LaunchServices to forget both copies it ran.

The download on Windows and Linux (phase 4 of #578). The app ships unsigned
there as on the Mac, and as the payload unpacked: one folder,
`fennec-studio`, the files Electrobun's installer copies into
`<appdata>/dev.fennecdb.studio/stable/app`, in a zip on Windows and a `.tar.xz`
on Linux, x64 and arm64 (`scripts/dist.sh`, from the build's
`Resources/*.tar.zst`, decompressed by Node's own zstd and unpacked by
Windows' `tar.exe` or GNU tar). It runs where it is unpacked, which is what a
browser's download is; `install.ps1 -App` and `install.sh --app` put it where
Electrobun's installer would, so the two never make two copies (Install
channels, below). Rejected, Electrobun's own download, `win-<arch>-<name>-Setup.zip`
(`Setup.exe` and a hidden `.installer\` payload) and
`linux-<arch>-<name>-Setup.tar.gz` (a 45 MB `installer`): on the runners
`Setup.exe` said "Installation completed successfully" and then, 120 s on, had
neither started the app nor ended (phase 1's `warmup`), so a script could only
start it and leave it running (and `install.ps1`'s check refuses
`Start-Process`); it is an unsigned program a browser's download meets
SmartScreen with before anything is checked; Linux's installer run over a
running copy installed again under it ("File not found: launcher/index.html")
and starts the app itself; and both keep the whole payload again under
`stable/self-extraction/` as a tar for an updater the app does not have
(122 941 440 bytes beside Linux's 118 MB app). What they give and this does
not: Electrobun's uninstaller and its HKCU Uninstall entry, and a Desktop
shortcut; removal here is two paths, which the installers print. Sizes, the
first CI runs (the spike's installer download beside each):

| | download | installer's | unpacked (`du`, MiB) |
|---|---|---|---|
| Windows x64, zip | 49.3 MB | 39.9 MB | 107, 23 files |
| Windows arm64, zip | 45.0 MB | 35.9 MB | 95, 23 files |
| Linux x64, `.tar.xz` | 36.8 MB | 41.8 MB | 117, 24 files |
| Linux arm64, `.tar.xz` | 33.3 MB | 40.3 MB | 115, 24 files |

Linux's is xz because it was the smallest the systems open themselves: the x64
app was 36.8 MB as `xz -9`, 50.6 MB as `gzip -9` (the first version) and
40.2 MB as `zstd -19`, which tar hands to a `zstd` a desktop may not have;
`install.sh --app` asks for `xz` with the rest. Windows' is deflate, about 9 MB
more than Electrobun's zstd, because a zip's deflate is all `Expand-Archive`
and Explorer read. On disk an install is the app alone, about half of
Electrobun's (the app and its kept tar).

`checks/dist-archive.mjs` (which `dist.mjs` hands over to there) holds the file
that ships, on every CI run: the one folder, its launcher, Bun and main
process, the bundled `fennec-server` and `fennec`, executable bits kept on
Linux, no payload left, and a launcher that is not the extractor -- the
build folder's own launcher is, and must be found to hold `Self-extractor`,
`self-extracting` or "Installation completed successfully" (it held all three
on all four runners), so the words looked for are ones there to find;
`release.mjs`, now reading a Windows or Linux payload (zstd and a tar read in
memory) or an unpacked folder, finds no hook in it. It starts the app where it
was unpacked, then installs it through the installer a user runs (`install.ps1
-App` under Windows PowerShell 5.1 from a folder, `install.sh --app` from a
release served on 127.0.0.1) into a home of its own, holds the installed folder
to the archive's file for file and the Start-menu shortcut's target or the menu
entry's `Exec` (and `desktop-file-validate`) to its launcher, and starts it
again by that target. Each start has a home of the check's own (`HOME` on
Linux, the XDG folders unset; `LOCALAPPDATA`, `APPDATA` and the temporary
folder on Windows) and is up when the main process runs and a window of the
app's processes is on screen (`xdotool search --onlyvisible --pid` under
xvfb; a non-zero `MainWindowHandle` on Windows): 0.6 s on Linux, 1.7-3.3 s on
Windows and once 48.8 s (`windows-11-arm`, the installed copy's fresh WebView2
profile), within a bound of 240 s. Linux stops it with SIGTERM to the main process, the app's own
handler, the launcher's exit 0 and nothing left; Windows ends the tree
(`taskkill /T /F`), since a SIGTERM there is TerminateProcess and a quit by
the app's own hand is phase 2's. What it waits to see gone is the app's
processes as the check found them up -- those whose command names the app's
folder, and down from the launcher by parent -- and the same read again
after the end (`checks/tree.mjs`). On Windows a process's parent pid is the
pid its creator had, never changed after the creator ends, and an ended
process's pid is given to a later one: a process whose creator ended before
the app started is listed as the child of whichever of the app's processes
got that pid, and the walk took it for the app's. The two runs whose wait ran
out after the end (job 151031693055, arm64, 13 December; 155928337369, x64,
19 December) had counted 12 processes for the app where each of the 52
launches of 26 passing jobs of the week before the second counted 9, and a
minute after the tree was ended a process under one of the twelve's pids, or
of the walk, was still listed; their logs named none of them, but each shows
one process on the runner that could not end in that minute: the workflow's
own `provjobd.exe` (pids 8560 and 2956), started before the app and suspended by
the job until after the wait ran out, which the walk would have taken for the
app's had its creator's pid gone to one of the app's processes -- a lead, since neither
log shows its parent. So there a parent is the app's process only if it
started no later than its child (`procs()` reads each process's
`CreationDate`, and the check fails where the launcher's comes back unread),
a process under the launcher's pid that started after the launcher and
before whatever holds that pid now is still the launcher's, and a process seen up is waited for by its pid and its
start, never its pid alone, since the app's pids, ended, are given out again
-- to the PowerShell each listing runs, among others. The line a start logs
names the programs it counted (`bun.exe`, `msedgewebview2.exe x6`, ...), and a
wait that runs out names each process left with its parent and start. Linux
gives an orphan a living parent (init or a subreaper), so a parent pid there
is taken as it is. `test/checks-tree.test.ts` holds the walk and the wait to
those orders on made-up listings, where the walk before it counted the nine
as twelve and never saw them gone. A run changes no file of the app but one:
Electrobun's launcher writes its log beside itself on Windows, `bin\app.log`,
at every start (x64 and arm64), so the folder must be its user's to write --
an install in the profile is, and a download unpacked into Downloads. What a
run made under the real home for the shipped identifier is removed, where it
made it (nothing was, on any runner).

The release. A dispatch from `main` naming a release builds in the `app` job
itself, with the release's server and shell (`get-server.sh`, the tarball held
to the release's `SHA256SUMS`), and in each of `other-systems`' four jobs with
that release's tarball or zip, so every download attached is one every check
ran on. `attach-unsigned` (needs `app`, `sign` and `other-systems`, and runs
unless the run was cancelled) holds `contents: write` and no secret, checks
out one file, `scripts/attach.sh` (main's, as the workflow is, no token kept),
and runs it and `gh` alone. It attaches what nothing signs: the DMG where
`sign` ran and signed nothing, and Windows' and Linux's four downloads where
all four of their jobs passed (one system's failure holds back no other's, and
a release has all four or none), each named
`fennec-studio-v<version>-<system>-<arch>.<ext>`, and appends their lines to the
release's `SHA256SUMS`, the one place `install.sh` and `install.ps1` learn a
sum from, in one write. That is the one asset of a published release
replaced, and it only grows: the new file must start with every byte of the
old (`head -c`, not `cmp -n`, which macOS's `cmp` fails at the shorter file's
end), have one line more for each download it lists anew, and read back as
written, so no sum anyone took changes. A download of its name already on the
release is never replaced: one whose SHA-256 is this run's is a re-run's and
the job goes on to the line, another fails it -- and every file is held to the
release before anything is written, so a failure uploads nothing.

So a run that failed in one half leaves the other half attached for good, and
the missing one has to be had alone. Re-running the run's failed jobs does it
where nothing in the tree has to change: the attach job runs after them, finds
the files it attached before, and adds the rest. That is the likely case. Of the
20 failed runs in `main`'s last 100 (25 November to 25 December), the Mac's job
was never given a runner in 13 (`The job was not acquired by Runner of type
hosted even after multiple attempts`), the other four jobs passing in ten of
them. Where the app is fixed on `main` the new run's builds are other files (two
Linux builds of one tree gave two payloads), and all five were refused at the
first that was there: `systems` could leave the Mac out and nothing could build
it alone, so a DMG that failed once could not have been attached to that
release. It takes `macos` as well now (`tools/test_release_verify.py` holds the
two halves to be the whole). Not taken: passing over a file that is there and
differs, which would attest and drop a build without a word.

`test/attach.test.ts` runs the script against a stand-in `gh` that keeps each
release in a folder: the five attached and listed in order, a re-run writing
nothing, a run cut off after its uploads listed the next time, either half
attached after the other, another file of
a download's name or a line with another sum failing before any upload, a
`SHA256SUMS` with no last newline, one that does not read back, one lost between
its delete and its upload put back from the log, a candidate's
five beside names that hold one of theirs, and what is not
a release that takes the app, a download or a file. A dispatch from a branch builds and checks
every download and attaches nothing (run 43069634009: `attach-unsigned`
skipped). A separate sums file was considered and not taken: every installer
and the formula read `SHA256SUMS`, and a second file would be a second place to
trust. GitHub cannot write an asset in place, so `--clobber` deletes and
uploads, and for that moment the release has no `SHA256SUMS` and an install
fails saying it could not download it; RELEASING.md runs the dispatch after
`packages.yml`. An upload that fails there leaves it with none ("If the upload
fails, the original assets will be lost", `gh release upload --help`), and the
file was then in no place but a folder the script removes: it prints the new one
whole before it writes it, and RELEASING.md's step 5 puts it back from the log.

A candidate's release carries the app as a release's does, from `v1.0.0-rc.2`
on. `v1.0.0-rc.1` went out without one, `desktop.yml` taking X.Y.Z alone, and
the download page, whose first button is the app, gave 0.2.0's under a heading
that said release 1.0.0-rc.1: it read as 0.2.0 still being the release on
offer. So a dispatch takes the one form `release.yml` takes
(`tools/test_release_verify.py` holds the five copies here, `attach.sh`'s among
them, and runs each), its `v` always: `0.2.0` was taken beside `v0.2.0`, and
the concurrency group that keeps two attaches from writing one `SHA256SUMS` at
once is named by what was typed. What tells a release with the app from one
without is that one tag, `v1.0.0-rc.1`, by name in `tools/release-verify.sh`,
never that a candidate may lack it: one whose app did not get attached fails
its check. `attach.sh` refuses that tag, or a dispatch for it from `main` would
leave a published release that no longer verifies. `install.sh --app` and `install.ps1 -App` give a candidate's where
`FENNEC_VERSION` names it and Latest's otherwise, as they do the two programs.

The app's version is its release's: the bundled server's, which
`scripts/electrobun.mjs` asks of it (`--version`) and hands to
`electrobun.config.ts`. It was `package.json`'s 0.1.0, which no release moved,
so 0.2.0's About panel said "Version 0.1.0"; `make version` writing it there
would have been wrong for a patch, whose app is built from `main` with
`release/X.Y`'s server. It is whole in `version.json` and, as the server's own
line, at the foot of the main window's side. In macOS's Info.plist a
candidate's is two things. Launch Services reads numbers out of
`CFBundleVersion`: of `1.0.0-rc.2` it made `CFBundleNumericVersion` 0, of
`1.0.0` 16809984. `CFBundleShortVersionString` it keeps as a string
(`displayVersion: 1.0.0-rc.2`), which the About panel ("Version 1.0.0-rc.2
(1.0.0)") and System Events show as it is (macOS 26.7.3, a bundle of each form
registered with `lsregister -f`). So the first has the three numbers and the
second the version whole. Apple's page asks numbers of both, which App Store
Connect alone holds an app to, and this one never goes there (the XCFramework's
bundles do, inside others' apps, and have the numbers in both). Not taken: the
numbers in both and the candidate named in a `Credits.rtf`, an About panel
saying "Version 1.0.0 (1.0.0)" above a line that it is not; or in an
`InfoPlist.strings`, which the About panel read and Launch Services did not.
Hutch's hooks write it (`scripts/bundle-version.mjs`, after it makes the app
and after it wraps it), not `dist.sh`: where there is a Developer ID Hutch
signs both bundles after them, and no later step may touch what is signed.
Nothing else names a version of the app's: on Windows `launcher.exe` has no
version resource and `bun.exe` Bun's own, a Linux menu entry's `Version=1.0` is
the Desktop Entry Specification's, and the app asks no one for a newer one
(Electrobun's updater is not used), so a candidate is offered nothing and hides
no release.

Not verified: the Finder double-click of a quarantined copy and Open Anyway.
A terminal here is a developer tool Gatekeeper exempts, so `open` started a
quarantined copy without asking; it needs a person at a Mac, once a release
carries the DMG. Nor, on Windows, SmartScreen's prompt for a browser's copy of
the zip and Smart App Control's refusal: CI has neither a mark of the web from
a browser nor Smart App Control, so RELEASING.md has a person start a
browser's copy once. And no attach to a real release was run before this
landed: the script's every path is the test's, the job's `if` the dispatch's.

Rejected. webview-bun with `bun build --compile` (an 89.8 MB binary, studio
visible in 0.87 s): `Webview.run()` blocks the JavaScript thread in the native
loop, so with a `setInterval` and a SIGTERM handler installed it ticked 0 times
in 5 s and ignored SIGTERM; nothing in JavaScript can supervise the server while
a window is open, and it has no menus, no file dialog and one process per
window. Tauri is the better long-term shell (a save panel, a signing and
installing story on all three systems, `keyring`, an updater, single-instance,
and `fennec-http` could run in the app's own process: no child, no orphan, no
stderr parsing, the process's own `fcntl` lock) and a larger rewrite in Rust
outside the zero-dependency set (allowed under `integrations/`) at 3-10 MB for
the shell instead of Bun's 63; re-decided before Windows, below. No server at all, the
studio's local mode over the file's bytes, reads a 100 000-row file (8.3 MB)
in 5.3 ms in Node and the 64 MB graph file in 101 ms, and is the wrong design
for a file: the module has no mmap and the file is loaded whole into wasm
linear memory (+39 MB for the 8.3 MB file, +268 MB, 4.2x, for the 64 MB one,
never given back, wasm32 capped near 2-4 GB where the server opens a 10 GB
file on an 8 GB machine), writes would cross an RPC to Bun to be appended with
an fsync policy of our own (WKWebView has no File System Access API, and the
window would need the RPC bridge, so no sandbox), the `<file>.lock` is an
`fcntl` record lock a page cannot take, and it is a second engine on one thread
without `--warm`, auto-compact, `@ttl` sweeps, `/_changes`, MCP, the admin view
or metrics. It stays right for the site's playground.

Re-decided before Windows and Linux (2026-11-11), from a spike's runs on
`windows-latest`, `windows-11-arm`, `ubuntu-24.04` and `ubuntu-24.04-arm`
(42997677468, 42999915984, 43002802508; #578, closed unmerged): Electrobun
stays. 2.0.4 builds the app on all four and a file opens, is edited through
the studio and reopens on each. What this design rests on holds there: a
server whose holder is killed hard ends in 104-155 ms and frees its file. On
Windows that is only by the end of its stdin: `kill("SIGTERM")` there is
TerminateProcess, ending the server in 1-3 ms with no shutdown line, so no sync
and no checkpoint. Its gaps each have a way round in the app but one:
- The launcher drops its arguments (upstream #483, #554), so a `.fennec`
  double-clicked on Windows or Linux cannot reach the app. This one had none
  in sight then; phase 3 found one: the launcher stays the app's parent, and
  the app reads its arguments back from it (Desktop integration, above).
- WebView2's `sessionClearStorageData` clears the first open view's profile, not
  the partition it is given; the app removes the partition's folder itself.
- Linux's `openExternal` and `showItemInFolder` fall back to
  `system("xdg-open \"…\"")`, a shell over a URL or a path: a URL's `$(…)` ran on
  the runners. The app never calls them on Linux and spawns `xdg-open` with an
  argument vector.
- Linux has no application menu, so the main window's buttons stand in for it.
- Nothing signs on Windows.

Linux needs glibc 2.38 and WebKitGTK 4.1 (Ubuntu 24.04, Debian 13, Fedora 39 and
later; not Ubuntu 22.04, Debian 12 or RHEL 9). Tauri is taken up again only if
a double-clicked file finds no way to the app: neither an argument forwarded
upstream nor a small opener of our own. Phase 3 found a third, smaller than
either: the launcher's own command line, read back by the app.

Measured on a MacBook Air (MacBookAir10,1, Apple M1, 8 GB), macOS 26.1, with
other work running (load average 3 to 4), by `scripts/measure.mjs` on the test
variant after its first launch, five runs each, warm page cache (not a reboot):

| | 50 rows | 100 000 rows (8.7 MB) |
|---|---|---|
| studio showing the collections, from launching the executable | 436-529 ms, median 443 | 443-452 ms, median 445 |
| `fennec-server` listening | 138-211 ms | 142-204 ms |
| idle RSS, the app's processes and WebKit's | 250-251 MB | 274-276 MB |
| ... of which Bun and the launcher, WebKit, the server | 139, 106-107, 5 | 139, 107-110, 27 |
| quit, with the server's checkpoint | 183-449 ms | 326-449 ms |

The DMG is 23.6 MB (the update archive 22.6 MB), the unpacked app 74.7 MB (Bun
63.6, `fennec-server` 4.4), against 23.0 MB and 71 MB for the spike: the icon,
three pages and the failure wording. RSS counts a shared page in every process
that maps it, so a total is an upper bound, and a window is a server process:
the server's share is per open file. Not taken again: the first launch from the
DMG (3.7 s, n=1, in the spike) and the 100 000 x 128 file with a graph (64 MB,
server 145 MB, total 392 MB there). The figures are the test variant's, which is
the shipped app plus the hooks (10 KB of JavaScript). They are of the window as it was
before each got a data store of its own (a window with no page, and the page's
view made in it). The two were measured side by side afterwards, the commit
before and this one, interleaved, on a Mac whose load other jobs moved between
2 and 25: launch to the studio and idle memory are the same within that noise
(for the 50-row file, idle RSS 215-246 MB before and 212-219 MB after, medians of
five). A blank view left under the page's was measured then as about 20 MB more,
which is why it was removed; but that removal did nothing on the launch with a
file those figures take (the window's own view, above), so both sides kept the
view, and the difference was the load. Measured again with it removed for
certain, it frees nothing on macOS, and there it is kept.

## deploy

**`deploy/` is the kit for running regions, held to the binaries by two
checks** (`deploy/RUNBOOK.md`). systemd units for a tenant node, a region's
router and its standby, the global router and its standby, a node's
archiver (`fennec-archive@<node>`), which writes the node's root into a
bucket itself, and cloudflared; their environment files (`deploy/env/`),
alert rules for Prometheus and Grafana (`deploy/alerts/`) and the runbook.
A token goes in an environment file systemd reads as root
(`EnvironmentFile=`, 0600), the bucket's key pair too (`archive-s3.env`:
fennec reads `AWS_*` from the environment alone), the archive key and the
tunnel's credentials through `LoadCredential=`, and never on a command
line, which `ps` shows every user (every token has a variable, and an
empty one is none: An empty token is no token, above). Each role runs as a
user of its own (`fennec-node`, `fennec-router`, `fennec-archive`): a
process reads `/proc/<pid>/environ` of its own user's processes, which
`ProtectProc=` hides only from other users, so one `fennec` user let the
bucket sync read the archiver's replication token. No `ProcSubset=pid`: it hid `/proc/meminfo`,
and with it `cache::room`, the compact before a file outgrows the page
cache. The tunnel's hostname is public, so `cloudflared/config.yml` sends a
tenant's paths alone to the router and answers 404 to the rest -- a
tenant's `/t/<t>/_replication` first, which the router would forward to the
node and the one replication token opens: let through, it was every
tenant's rows behind one token from anywhere. cloudflared matches the path
decoded, so `%5F` and `%2F` meet that rule, and `deploy/test/ingress.py`
asks cloudflared's own matcher (`tunnel ingress rule`) of 28 paths. Access
in front says who: the entry sends a service token
(`ACCESS_CLIENT_ID`/`ACCESS_CLIENT_SECRET`, both or neither) and the router
drops `CF-Access-Client-*` before a node (`forwarded_headers`, which
`forward` now shares with `forward_near`: its own copy of the filter kept
the token once only the shared one dropped it). The node's
archive goes into its bucket from the archiver itself (`fennec archive
--tenants <node> s3://${FENNEC_ARCHIVE_BUCKET}/<node>`), under one lease
for the node, so the same unit on a second machine is a standby; until T2
of the node archive it wrote a directory that `deploy/bin/fennec-archive-sync`
copied every five minutes with `rclone copy` -- never `sync`, so a lost
archive took nothing from the bucket -- its own state for a new disk's
first copy, a chmod for the group's read, and a textfile metric for
node_exporter, each a check of its own, all gone with it: a fenced writer
in the bucket needs none of them. Its images that come on the stream wait
in `TMPDIR`, set to the unit's state directory since `PrivateTmp=`'s `/tmp`
is a tmpfs on many distributions; a refusal (exit 2) -- another node's
address than the root's -- stops the unit (`RestartPreventExitStatus=2`)
rather than restarting into it, and `FENNEC_ARCHIVE_FLAGS=--node-moved` in
the node's file, once, lets it follow a node that moved. A store with no
S3 API takes a directory archive and a sync tool, `rclone copy` with
`--local-no-check-updated` (the runbook's note). Access outside strict
service token authentication answers a service token's request with a
`CF_Authorization` cookie for the hostname, so the entry drops `Set-Cookie`
from every answer (no router or node sets one), the router drops every
`Cf-Access-*` header (the JWT Access adds too), and the entry refuses an
`http://` router with a token set. `FennecAutoFailoverIncomplete` is read
off the directory -- `fennec_router_tenants > 0` on a node
`fennec_router_node_failed_over` -- since the count of failed failovers,
reset only by a restart, held it after the fix and paged again at the next
node failed over whole; `FennecLeaseRenewalLate` passes over a node failed
over in the last ten minutes (its five-minute window held the outage
after the node came back) and holds a minute (the scrape before a failover
marks its node). The rules read
Prometheus's `up` by job for processes that export nothing because they
are down, a router's role (primary, standby) taken from its last
`fennec_router_following`; `tests/datadog.rs` passes over `job` and
`instance` matchers and holds the jobs to the rules' scrape config. A standby router's
unit carries its primary's flags and the same directory file and conflicts
with the primary's, and a promotion is `POST /_replication/promote` and the
switch of units at once: `--replica-of` makes any file follow again
(`replication::settle_history`), so the standby's unit started after a
promotion would have the promoted file follow the dead router. `make
deploy-check` runs promtool over the rules and their tests, then boots
systemd in two privileged containers (`deploy/Dockerfile`'s `systemd`, whose
boot script makes `/` shared first: systemd in a container leaves it
private, and `LoadCredential=` then hands a service an empty directory) and
installs, verifies, starts and uses every unit (`deploy/test/units.py`:
the archiver writing its node's sealed root into SeaweedFS, a container
on the run's network, while a tenant takes 64 KB rows as fast as it can,
the root restored row for row, a standby on the other machine taking it,
another address of the node refused and the unit left stopped, then both
machines' archivers on the root's address and the node moved by the
runbook's lines -- both stopped, the holder last, one started with
`--node-moved` until its start says `holding generation`, the other its
standby, which takes the moved root without the flag; every role's user
refused every other role's environment; `/proc/meminfo` read in the node's
mount namespace);
fennec-shard's `tests/datadog.rs` holds every metric and label value the
rules read to a scrape of every kind of process, a leasing router and a
replicated node among them, and Grafana's rules to Prometheus's. `make
drill` (`deploy/drill/drill.py`, the standard library and the Docker CLI)
runs two regions -- a router keeping each one's directory and its standby,
two nodes in two zones under `--lease --replicas --sync always`, an
archiver a node, the global router and its standby -- every token in the
environment and no port fixed, a writer a tenant putting rows by id 1..K
through the routers; it cuts the global routers off (each region writes
on), cuts a node off the network and `docker kill`s it -- a machine lost:
killed alone, its kernel closed its sockets and delivered what they held --
and starts it again, kills a region's router and promotes its standby as
the runbook does, restores a tenant from its node's archive to a moment it
marked, and reads every acknowledged write back from each primary and its
replica, the router's failover read off its log against the killed
container's end (`failed_over_after`, both by the Docker VM's clock). Three
runs at a lease of 2 s and an upstream timeout of 4 s, what they saw and
not bounds (a reviewer's machine saw a repair of 1.07 s, writes stopping
1.31 s after a router's kill before grants were numbered and gaps of 28-30
ms): 41 577
acknowledged, 0 lost; the node failed over 1.92, 2.56 and 1.90 s after the
kill, its tenants' writers writing again 3.90, 3.97 and 3.93 s after the
kill, the tenant whose replica it held losing 17, 18 and 17 ms at most, every other tenant
16, 18 and 17; the repair 0.51, 0.51 and 0.50 s after the node's start; a region
whose router was killed stopped writing 1.67, 1.61 and 1.66 s after and wrote
again 0.43-0.51 s after its standby's promotion -- since grants are
numbered, 1.02, 0.83 and 1.00 s and 0.42-0.48, the node killed failed over
1.90, 2.06 and 2.56 s after, its writers again 3.90-3.94 s, 40 588
acknowledged and 0 lost (three runs of this kit's drill). The writers' figure
was the upstream timeout's, not the failover's: a writer's request in
flight to the dead node waited there until the router let it go, which at
fennec-shard's 60 s was the writer's own 5 s client timeout, every run's
4.86-4.92 s -- quoted at first as a promotion waiting out the replica's
reconnect. The failover answers it now (the paragraph on what a failover
ends, above): in two runs a side in turns, the writers wrote again 2.52 and
1.93 s after the kill as the router failed the node over at 2.53 and 1.93,
against main's 3.94 and 3.95 beside failovers at 2.49 and 2.26. CI's runs met a worse one before #340 -- a dead node's name its
resolver was slow to refuse held up the router's whole lease round, the
region's healthy nodes unrenewed and failed over, 26.5-31.4 s to write again
and 12-18 s without a write for a tenant on a healthy node, the repair
missing its 60 s in four of six runs -- which #340 fixed (the lease
paragraph above). The kit's routers run `--upstream-timeout` at 10 s
(`FENNEC_UPSTREAM_TIMEOUT`), the drill's at twice its lease: chosen at twice
the lease so a failed-over node's requests were let go of, it now bounds
only what no failover ends -- a node not failed over, a relay to a router
gone, a standby's forwards -- and need not follow the lease; past it a
slow statement is a 502 while the node finishes it, and a request
carrying `Fennec-Wait` is allowed the timeout plus its wait. When
the drill fails it prints the last 300 lines of every router's and node's
log (`DRILL_LOG_LINES`), since the cleanup takes the containers and CI
leaves nothing else to read. CI's `deploy` job runs both checks.

The restore point is the writers paused, a moment noted a second and a
half after and a second and a half before they resume. The tenant
restored to it holds rows 1..c, where K is the last row the writer had
acknowledged by the moment and K <= c <= K+1 (`judge_restore`,
`drill/test_drill.py`, which `make drill` runs first). Every row
acknowledged by then must be there, and a row sent after the moment must
not, so nothing past K+1 can be: the writer sends row K+2 only once K+1
is answered. Row K+1 is allowed only where it was sent before the moment
and one of its tries may have run, that is, has the outcome `unknown`:
not answered (the writer's 5 s timeout, a reset) or answered a 5xx but a
503. Such a row may have landed then while the writer gave up on it, and
the writer's own rule is that a row sent again after an answer that never
came writes the same row. A 4xx, a 503 or no connection made did not run,
as chaos.py's clients judge a try, so those tries allow no K+1. More than
that is a row written after the moment (a restore keeping what came after
its time) or a refusal of a write that ran; fewer is an acknowledged write
the archive lacks or timed after the moment.

The check first stood as equality with the writer's count, and CI's run
43627518610 failed it: 397 rows against 396 acknowledged. Its writers had
stalled with no fault yet injected: the pause took 3.6 s where it takes
0.1 s (the poll interval of `until` in `deploy/drill/drill.py`, the
granularity of its wait for every writer to pause) in each of the job's
78 other runs among CI's last 150, and 718 writes were answered in the 2 s
before it against a median of 1 191. eu-t1's row 397 landed while its
writer waited for an answer it gave up on. A restore keeping a write from
after its moment is ruled out by the code: a record's time is its node's
clock as the record enters the feed under the write lock
(`replication::Feed::push`), the archive keeps it (`archive::take`) and
`--to` stops at the first record after the moment
(`archive::assemble_into`), the node's clock being the runner's. An
answer held past the writer's timeout just before the moment reproduced
the mismatch every time, with no stall: 201 rows against 200. Ten runs
here (Docker's 8 CPUs, nothing else running) saw no stall: pauses of
8-14 ms, gaps before them of 17-36 ms, no row unanswered, each restore
equal to its count. The restore point now says how long the pause took
and which writer was last, the longest gap between acknowledged writes
before it, and each row not acknowledged by then with its tries (sent and
ended, from the moment, and what came), and a failed restore says them
and whether eu-a's archive was of the tenant's primary or its replica, so
the next failure says which it was. A replica's node
times each write as it applies it, a little after its primary appended
it (its follower passes over the times the primary sent, and its own feed
stamps the record), so a restore from a replica's archive can hold fewer
rows than its primary had by the moment where the replica was more than
the margin behind -- against the reference's word that `--to` goes by
the primary's time, a gap left for a change of its own; the drill fails
it, never loosened.

### The chaos drill

**`make chaos` breaks a region by seed, one fault at a time, and holds its
history to an oracle.** The drill above runs one sequence, the same every
time; `make chaos SEEDS=N` (`deploy/drill/chaos.py`, the standard library
and the Docker CLI) draws a schedule of faults from each seed and holds
what the clients saw to `deploy/drill/oracle.py`. One region, as the kit
runs it: the global router, the region's router (`--replicas`,
`--auto-failover` at the kit's lease of 5 s, `--upstream-timeout` twice
that) and its standby, three nodes in three zones (`--dir --lease --sync
always`),
four tenants each with a replica in another zone, every token in the
environment. Every container is held to `--cpus` and `--memory`, the
driver too: it runs in a container of the chaos image on the same network,
Docker's socket handed in, so its clients reach the routers by name and
take no port of the machine running it -- loopback load once left 16 000
sockets in `TIME_WAIT` and cut every other process off the network -- and
a client refused or cut off dials again at most 20 times a second, less
as it goes on. The run is removed by its label however it ends, the driver
first when the process running `make` is stopped.

*The workload.* Two clients a tenant, a connection each, through the
region's router (its standby where the router cannot be reached). Each
writes registers -- `put regs {id: k, v: <a value no other write in the
run writes>, at: now()}`, four registers a tenant, and in the same block,
one `/batch`, `put wl {id: <that value>, k: k}`, the ledger -- reads them
back, and appends rows of values of its own (`put log`), and records every
operation
with when it was sent and answered, on the driver's monotonic clock, and
how: answered (2xx, with `Fennec-Seq` and `Fennec-History`); refused,
which cannot have run -- a 4xx, a 503 (every 503 says nothing landed,
[quotas.md](quotas.md#retry-after-in-bodies)), a connection never made;
or neither -- a 500 (`outcome: unknown` among them), a 502 or 504, a
request sent and never answered -- which may have run, then or later.
Each tenant starts with 200 rows of 1 KB, so a move's image and a copy's
catch-up over a slowed link take seconds.

*The faults*, drawn by weight from the seed, each held for half a lease to
four, then healed:

- `kill`: `docker kill` of a node -- the process lost, the kernel
  delivering what its sockets held, the case the replication paragraph's
  bound covers -- and started again;
- `pause`: `docker pause` of a node, shorter or longer than a lease. The
  freezer stops the process and not its clocks, so a node woken past its
  lease holds none, and a write it was answering is `outcome: unknown`
  (`answered_under_lease`), never a 200 its failover lost;
- `router`: tc netem between the region's router and a node, both ways: a
  delay of 50-400 ms with a quarter of it as jitter, a loss of 5-30%,
  both, or a partition (all of it lost). Never its standby's, which
  leases nothing and carries no client: drawn a third of the time as the
  drill first stood, it was a fault nothing met;
- `replica`: the same between two nodes a tenant's stream runs between,
  its primary's and its replica's as the router places them -- as first
  drawn, any two nodes, a pair that may share no tenant;
- `catch-up`: a node holding a primary killed long enough to be failed
  over, started again with its peers' links to it slowed to 256 kbit-1
  Mbit, and killed and started again while a copy the router named on it
  holds fewer appends than its primary -- the copy of a tenant it lost,
  which follows the new primary from an image, its history forked past;
  a node holding replicas alone has them taken off as it is failed over;
- `move`: a tenant moved to the third node, its source's link to the
  router slowed so that the image takes seconds, and the source killed,
  paused or cut off from the router once the tenant is seen `moving`, for
  more than a lease: a failover during a move;
- `clock`: the clock of a node holding a primary moved an hour to 30 days
  ahead or back, every copy on the node read back -- `get probe select
  now()`, the node's own reading -- the shift away from the system's clock
  before it holds, and the system's again, every one, after.

*Each fault lands, or is drawn again.* Each says whether it did: a kill
or a pause the container's state shows, a link's netem tc shows on both
ends, a catch-up a copy seen behind, a move a tenant seen moving, a clock
every copy on the node read shifted. As the drill first stood, a
catch-up whose copies caught up before it looked, a move that ended
before its source was hit or found no tenant, and a link fault on a pair
sharing no tenant or on the standby router went on as faults, and a seed
could pass with a kind never made. One that did not land is drawn again,
the same kind; three in a row fail the seed, naming why, and the run goes
on past its minutes until every kind has landed once. The summary counts
each kind landed and drawn again.

netem is applied from inside each container (`--cap-add NET_ADMIN`, the
image's `tc`) on a fourth band of a `prio` qdisc that no priority maps to,
filled only by a `u32` filter per peer address, so a fault touches the one
link it names; the run first applies one and reads it back, since a kernel
without `sch_netem` would make every link fault nothing and the run a
pass (CI's runner loads the module).

*The clock.* Docker cannot move one container's wall clock -- a time
namespace offsets `CLOCK_MONOTONIC` and `CLOCK_BOOTTIME` alone -- and the
kit's binaries are static musl, so no faked `clock_gettime` can be
preloaded. The nodes run fennec-server built with `test-clock`
(`crates/fennec-http/src/test_clock.rs`): where `FENNEC_TEST_CLOCK` names
a file, a thread sets every open tenant's clock (`Database::set_clock`, the
seam the browser module hands its time through) to the system's time plus
the milliseconds the file holds, every 50 ms while it holds one -- a
pinned clock stands still -- and back to the system's when it holds none.
The registry passes over a slot busy as it looks (an open, a close, an
install: `open_tenants`' `try_lock`), so the system's clock is set again
every 50 ms until no slot was passed over, for 10 s at most, the node
saying so past it: set once, as first built, a tenant whose slot was busy
at that moment stood at the shifted time for good
(`a_tenant_busy_as_its_clock_shift_ends_takes_the_systems_clock_back`, run
in CI's test job with the feature).
A file, not a route: a route is one the OpenAPI document lists
([http.md](http.md#openapi)) or one a test build answers that no release
does, and the file is reachable only from the node's own machine, as its
clock is. What it moves is what reads a database's clock: `now()` -- the
registers' `at`, which a replica must hold as the primary wrote it, read
in the digests -- the rows a `@ttl` leaves out and the sweep deletes, and
an idempotency key's stamp and age ([http.md](http.md#idempotency-keys)).
Not the lease, which runs on the boot clock and is no wall clock's to move
([tenants.md](tenants.md#scaling-out-by-tenant)), nor what reads the
system's time itself (a token's `exp`, the archive's stamps).
It stays out of a release by what is checked, not by care. Off, the
feature compiles nothing (`#[cfg]`). `tools/release_features_check.py`, in
CI's fmt job, holds that only fennec-http and fennec-server define it, as
`[]` and `["fennec-http/test-clock"]`, that no other feature -- `default`
above all -- nor any dependency turns it on, and that nothing builds with
it -- `--features ...test-clock`, `FEATURES=...test-clock` or
`--all-features` outside a `cargo clippy`, `test`, `check`, `doc` or
`metadata` -- but `deploy/Dockerfile`'s `chaos-build` stage, which only its
`chaos` stage copies from and no stage is built on. A binary built with it
says `fennec-server <version>+test-clock` on `--version`, and `release.yml`
refuses one: every tarball's fennec-server is run where its runner runs
it, its line held to `fennec-server <version>`, and read for the mark
where it does not (the Mac's x86_64), and the image's is run before it is
pushed; the `.deb` and the `.rpm`, made from the Linux tarballs, are held
to the same line once installed (`tools/linux-packages-check.sh`). As
first written, this paragraph said that last check ran on every release's
tarballs: it ran on the Linux packages alone, and nothing looked at the
Mac's tarballs or the image. CI's clippy job lints the gated code with the
feature, and fennec-server's `tests/test_clock.rs` holds both builds: the
shift moves `now()` a hundred years and back in a test build, and moves
nothing, and is never mentioned, in every other.

*Settling.* After each fault every node and router runs unpaused, no netem
is left -- read back with tc, five clears at most, before any copy is
compared: a clear's failure was passed over, and a link left delayed would
have held a copy behind through the next comparison -- every clock is the
system's, and every tenant is placed, active, with a replica, within 180 s.
The router repairs on its own as a node answers again; past 20 s
without, the drill does every 20 s what the runbook has an operator do
(*Replicas*, *Files left on nodes*): a repair (`POST /_shard/replicas`),
each file it lists as left removed on its node
(`DELETE /_admin/tenants/<t>`) where the directory places neither the
tenant nor its replica, and a repair again, every file removed recorded.
It was needed: a node killed lost its replica copies' identities, so the
router never took one back or followed over it, and a region of three
nodes, two of them failed over in turn, had no node left to put a tenant's
replica on -- the first runs stopped there, and seeds 8004 and 8046 of the
December soak. A kill keeps them now
([tenants.md](tenants.md#replicas-tried-again), *A swap names its image
before its rename*); what an operator still removes is an old primary's
file on a node that was down as its tenant's copy went elsewhere
(RUNBOOK.md, *Known gaps*;
[tenants.md](tenants.md#a-detached-copy-taken-back-by-its-identity)). Then
the clients pause, and each tenant's replica must hold its primary's rows
-- `regs`, `log` and `wl`, read from each node directly, a SHA-256 of them
by id -- within 60 s, the placement read again at each try, since a lease
missed under load moves the primary. A replica that never does is a
violation, and ends the run. So every fault starts from a region whose
copies are caught up. Last, each tenant's primary is written once on
`probe`, directly, and its `Fennec-History` is the term it answers in as
the next fault starts.

*The oracle.* At the end the clients stop, the region settles once more,
and every register is read once more through the router. Then:

- *registers*: fennec-bench's YCSB checker (`check` in
  `crates/fennec-bench/src/bin/ycsb.rs`, [benchmarks.md](benchmarks.md#ycsb))
  for one field a record, with a write whose outcome is unknown taken as
  one that may land at any moment after it was sent -- an end at infinity,
  overlapping every later read and never the last to end before one: a
  read must find the value of a write that could have been the last before
  it, one that ended before the read began and was followed by none that
  also did, or one that overlapped it, or nothing where no write had ended
  before it. A write answered and lost is found by the first read after it
  that finds an older value, the final reads at the latest; a read is held
  to the writes and not to the reads before it, as YCSB's is, so a read may
  see a write before its fsync and a later read the value before it (a
  plain read may, [named-statements.md](named-statements.md#where-a-run-happens-and-once));
- *the ledger and the appends*: every register write answered is in its
  tenant's `wl` and every append answered in its `log`, and none refused
  is in either -- a refusal that ran is a client told to send again what
  landed. The registers alone could not see every loss: a write lost and
  written over before any read of its register, or lost behind an earlier
  write whose outcome is unknown (w10 answered, w11 unknown, w12 answered
  and lost, a read finding 11, which may have landed after 12), passed;
  the ledger's row is in the write's own block and never written over;
- *epochs*: no tenant written by two primaries at once, read off the
  positions its answered writes were given. A promotion forks the history
  into the next term under a fresh id, and a move keeps it, so within one
  history no change number is given two writes, a history's id names one
  term and a term one id, and no write is answered in a term after one
  sent after a later term's write was answered: an older term answering
  after a newer has is the primary failed over still writing. The review
  found the check of a term's one id missing: two copies promoted from term
  2 both answer in term 3, each under an id of its own, and interleaved
  writes under the two passed every other check.

*What a failover may lose, and nothing more.* A write answered and lost is
a violation unless it is in the window the design names (*A node lost* in
RUNBOOK.md, the replication paragraph above): a write answered while its
replica is behind -- its stream past `SENT_WAIT` and not waited for until
it catches up, or no stream at all, the copy down or made anew -- is lost
with its primary. The oracle holds each lost write to that by what the
drill did (`documented`): each fault's span runs from the settle before it
to its own, and records each tenant's primary, replica and term as that
settle found them and what the fault held behind -- the nodes whose copies
it killed, paused or made catch up, the links it impaired. A loss is in
the window when its term is not the one its tenant ends in (a promotion
ended it) and either it was answered in the term its span began in, by
the primary whose replica the fault held behind, once the fault had begun
-- a replica fault's lag, say, and a lease missed under load failing the
primary over meanwhile -- or in a later term, one a failover of that span
began, whose new copy
starts behind, before the settle saw it caught up. Such a loss is counted
(`acknowledged_lost` in `result.json`) and named with its reason, and its
register write is taken as one whose outcome is unknown by the register
check; every other loss fails the seed. The window is the drill's
knowledge of what it held behind, never wider: a lag no fault made -- a
replica starved of CPU past `SENT_WAIT` -- with a failover beside it fails
the seed, and its logs say which it was.

`deploy/drill/test_oracle.py` holds each check to histories made by hand,
each failing where it must. A violation is reported with its seed, the
schedule (`result.json`), the history and every container's log; the
schedule is the seed's (`make chaos SEEDS=1 SEED0=<seed>` draws it again),
the moments are the machine's.

*One fault at a time.* The replication paragraph's bound is what is
tested, not past it: a durable write is answered once every stream has
written it into its socket, a lagging one not waited for past `SENT_WAIT`,
so a primary that dies while its replica lags, or a machine lost with a
write in its socket, loses what it answered -- the window the design names
([named-statements.md](named-statements.md#what-a-sender-is-told), the
failover table's last row). Faults overlapping on two links or two nodes
would find that window and nothing else; one at a time, each settled
before the next, a loss outside it is a bug. Load overlaps them anyway: a
lease missed on a loaded machine fails a node over beside whatever fault
runs, so a replica fault's lag can meet a failover no fault made. At a
lease of 2 s, on a runner of 4 CPUs under 5.5 CPUs of quota, that failed
seeds with no bug, which the window above now names and counts, and the
kit's lease of 5 s makes rare.

*In CI.* `.github/workflows/chaos.yml`, weekly and by hand: 50 seeds of 10
minutes each at a lease of 5 s, more than a hosted job's six hours, so
three jobs of a share each after one that builds the image, each run's
seeds its own (its number times 1000 on), every seed's result and a failed
one's history and logs kept for 14 days. Never on a pull request: hours
long. A dispatch's `seeds` is digits or the job stops before any
arithmetic -- bash evaluates a variable's text as an expression, so
`a[$(...)]` would run a command in `$(( n / 3 ))` -- and `minutes` a
number. `CHAOS_KEEP=1` leaves a failed seed's containers, volumes and
network for a look and runs no seed after it; the sweep after each seed
removed them as first written.

*What the first runs saw*, on a laptop whose load other work held at 50 to
110, seeds 1 to 4 (1.5, 2.5, 2.5 and 2.5 minutes of faults): 32 faults,
every kind in each seed of 2.5 minutes, 36 settles with every replica's
digest its primary's, 51 132 register writes and 22 603 appends answered
and 39 622 reads, 43 operations whose outcome was unknown, no violation.
Leases missed under that load failed nodes over besides the faults: a
tenant reached its fifth term in 4 minutes. Eleven files left on nodes were
removed as the runbook's operator removes them. The first runs stopped on
the drill's own faults, each fixed: a pad row of id 0 (an id is positive),
a region that had no node left for a replica (the operator's repair above),
and the oracle formatting a passing read's message with no write before
it, which ended two seeds' checks -- their histories, checked again, held.

*What the review's runs saw*, at a lease of 5 s on the same laptop, Docker
otherwise idle and other agents' test suites holding its load at 60 to
137, seeds 901 to 903 of 2 minutes each and 902 a second time: 27 faults,
every kind in each seed, each landing at its first draw; the clock read
the shift away on every copy of its node -- 3 599 982 to 3 599 985 ms of an
hour ahead, 2 591 999 953 to 2 591 999 978 of 30 days, -86 400 031 and
-86 400 077 of a day back -- and the system's clock again after. 901, 903
and 902's second run passed: 24 settles with every replica's digest its
primary's, 59 194 register writes, 26 260 appends and 46 321 reads
answered, 38 operations whose outcome was unknown, no acknowledged write
lost in the window the design names or out of it, 8 files left on nodes
removed as the runbook's operator removes them. 902's first run stopped
after its catch-up: t1's copy on n2 -- the old primary's file, which the
router's repair had follow the new primary on n1 as n2 answered again,
n2 then killed by the fault while that copy was behind -- held none of the
primary's writes since the first kill for the 60 s the settle waits, every
link read back clear and every node running, and n2 logged nothing of
replication once it started again. CI's run before the review (43464712047,
a lease of 2 s) stopped the same way on seed 1003, its copy on n1, while
its two other seeds passed, and so did all three of the review's hosted
run at a lease of 5 s (43482324234, seeds 2001 to 2003, each at its
catch-up fault). It was fennecdb's, not the drill's: the record making the
old primary's file a follower's was left in the sink's buffer as the
follow was answered, and a copy waiting on its image writes nothing that
would have written it behind. The kill took the record, and the restart
opened the file as a primary's, following nothing
([replication.md](replication.md#replication), *A restart reads a copy's
role from its file*). A follow now syncs it before it is answered, and an
image comes with it inside its rename. CI's run after the fix (43493883363)
drew seeds 2001 to 2006 at 3 minutes each, the three that had failed among
them, and every seed passed: 69 faults, every kind in each seed and every
catch-up restarting its node with copies behind, 75 settles with every
replica's digest its primary's, and no acknowledged write lost.

## Install channels

**A release is installed from its own files, each checked before it is used.** Four ways to install `fennec` and `fennec-server` other than a registry or the image -- Homebrew's formula, `https://fennecdb.com/install.sh`, a `.deb` and an `.rpm`, and on Windows `https://fennecdb.com/install.ps1` -- all take the archives `release.yml` built (the musl tarballs for Linux, which are static, the two macOS ones, and the two Windows zips) and build nothing themselves. Each names what it installs by a SHA-256, which is what holds them to one source: the formula carries the four sums of `SHA256SUMS`, each installer checks the tarball or the zip against the sum of the release it came from, and the packages are made from those tarballs and listed in `SHA256SUMS` with the rest. Because all three name the release's files by checksum, a published release's assets are never replaced: re-running `release.yml` for a tag whose release is public (`publish`) uploads only the files the release has no asset of, with a warning that its `SHA256SUMS` does not list them, where a draft's are replaced as before. A rebuild is not byte for byte the first build (the Rust toolchain, the runner image), so a replaced tarball would have failed every `brew install` and every sum already taken from the old `SHA256SUMS`. The image jobs still push `:X.Y.Z` again on a re-run, and `:latest` moves once the release is published, to the newest published release alone, never a draft, a pre-release or an older version (`tools/image-latest.sh`, which `packages.yml`'s `image-latest` runs once the release is published and `release.yml`'s once `<version>` exists, whichever runs second moving it, as the formula follows); the image is not named by a checksum anywhere here. The other pointers that mean "the newest" are held the same way, against a patch to an older minor (RELEASING.md, *A security release*) and a release candidate, each deciding the newest as `image-latest.sh` does -- `sort -V` over the published releases' X.Y.Z and the tag's own, which a list read just after the publish may not hold, any error of gh but the API's 404 for a draft failing -- in `tools/release-latest.sh`, held to each case by `tools/test_release_latest.py` against a stand-in `gh`, under dash. That 404 fails too in a run its release's publish started (`GITHUB_EVENT_NAME` `release`: `packages.yml`'s), where the release is there and the 404 is the API a moment behind it: both scripts read again, six times ten seconds apart, then fail, where they ended green before with the pointer left behind. GitHub's Latest, which `install.sh` and `install.ps1` read (`releases/latest/download/SHA256SUMS`), is set by GitHub at each publish to the release published, whatever its version, unless the owner publishes with `--latest=false` or the release is a pre-release, which GitHub never makes Latest; the release is a draft until then and `make_latest` is the publish call's to say, so nothing at the draft can keep it, and `packages.yml`'s `github-latest` (`contents: write`, the script's `github`) puts it back on the newest published X.Y.Z release where it moved, reads it back, takes a newer published release's own run having moved it there meanwhile as held, and reads the list again after, as `image-latest.sh` does. A release candidate was the case this missed: `release.yml` drafted every tag as a release and RELEASING.md published with `--draft=false` alone, so `v1.0.0-rc.1` would have been Latest and every `install.sh` would have installed it, and the script, run for a tag that is no X.Y.Z, said GitHub makes no pre-release Latest and ended green. Now `publish` drafts a tag with a pre-release part as a pre-release (`--prerelease`, set again on a draft run again), RELEASING.md publishes a candidate with `--prerelease --latest=false`, and the script holds Latest on the newest published X.Y.Z whatever tag it ran for -- a candidate, a draft's dispatch, an X.Y.Z published as a pre-release -- each left out of the newest, so a candidate published as a release by mistake is Latest for the minute the job takes. npm's `latest`, which `npm install` takes, is moved by every `npm publish` to the version it publishes unless `--tag` names another, and npm's trusted publishing moves no dist-tag afterwards (`npm dist-tag` wants a token), so the `npm` job asks the script for the tag right before it publishes (`npm-tag`): `latest` for the newest published release, `release-X.Y` for an older one, `next` for the newest pre-release -- which went out under `latest` before -- and `next-X.Y` for an older pre-release, so `next` follows version order among pre-releases as `latest` does among releases (`1.1.0-rc.1` after `2.0.0-rc.1` would have moved it back). The pre-releases are ordered by `sort -V` over a key that puts X.Y.Z after its own candidates (`X.Y.Z.1` against `X.Y.Z.0.rc.1`), as semver does and `sort -V` alone does not. A package's first publish ever is `latest` whatever `--tag` says: the registry gives a package with no `latest` the version published, so a package new in a candidate makes the candidate its `latest` until a release follows. `vX.Y`, the first spelling thought of, is no dist-tag npm takes: it refuses a tag that reads as a semver range, and `v1.4` reads as `>=1.4.0 <1.5.0`. Neither job waits for another: the decision reads the release list as it is when it runs, and two versions published within the same minutes are what RELEASING.md's one-at-a-time order rules out. The rest have no pointer this pipeline sets: PyPI, NuGet, pub.dev and Maven Central name their newest by version order (Central's `maven-metadata.xml` `<release>` is the highest version, not the last uploaded: `netty-common`'s names 5.0.0.Alpha2 after 4.1.140.Final was uploaded -- a pre-release among them, so a candidate is what Gradle's `latest.release` resolves to while it is the highest, which RELEASING.md says beside a candidate's publish; the others keep a pre-release apart), Go's proxy answers `@latest` with the highest tag and SwiftPM the highest a requirement allows, and the `.deb` and `.rpm` are files of the release. `swift-binary.yml`'s pull request is opened against the branch the run was started on (`--base`, the branch's name in the environment, never spliced into the script; a run started on a tag stops), so a patch's `Package.swift` lands on `release/1.N`, not `main`. Each architecture's image is run on the runner that built it before it is kept (`tools/image-check.sh`: its `--version` held to the tag's, and the server its own CMD starts, given a token, turning healthy by its own HEALTHCHECK, `fennec-server --ping`), so an image that does not start reaches no tag ([Workflows](#workflows)). One file of a published release is written again, and only by growing: `desktop.yml` appends the app's lines to `SHA256SUMS` -- the Mac's DMG, Windows' zips and Linux's tarballs -- every line before them kept byte for byte, and never replaces a download ([Studio desktop](#studio-desktop), The release).

The formula is `tools/homebrew-formula.py`'s output and nobody's text. The release job and a maintainer by hand run the same script on the release's `SHA256SUMS`. Two checks hold a copy, and neither is enough alone. `--check` writes the formula again from the version and sums the file holds, for `fennec-db/fennecdb`, and fails on any difference, so a hand edit of the text or of the repository is found by CI (the `packaging` job), as is a template change not followed by a new formula; it cannot find a sum edited to another value, since the sums are the file's own input, and a repository edited in the header and the urls together passes unless the repository must be this one, which it must (`--repo`). `--verify` downloads the four tarballs from the repository's own releases and holds them to the sums, which is what `brew install` will do and what finds that sum; CI runs both on the committed copy, which is the one a maintainer puts in the tap, and the release job runs both on what it is about to push. The formula is pushed by `packages.yml` (`homebrew`) once the release is published, not by `release.yml` at the tag, because it names the release's download URLs and a draft's are not public: a tap updated at the tag would send `brew install` to a 404 until someone published the notes, where a tap a few minutes behind sends it nowhere. A draft or a pre-release is not offered (the event says it, and a dispatch asks the release), since `brew upgrade` would hand a pre-release to everyone, and neither is a version older than the formula the tap holds (`sort -V` on the version in its url), so that a dispatch for an old tag, or two releases published close together and finished out of order, cannot move the tap back; the older run says so in a warning and in the summary and ends green. One run pushes at a time (`concurrency: homebrew-tap`, never cancelling one under way). The push takes `HOMEBREW_TAP_TOKEN`, a fine-grained token with Contents read and write on the tap alone, kept as a secret of the `homebrew` environment, which only `main` and `v*` tags may use (RELEASING.md has the commands), so a workflow on any other branch cannot read it; the repository-level secret of that name is deleted, because a repository secret is every workflow's. The job hands the token to `git` as an `http.extraheader` in `GIT_CONFIG_COUNT`/`GIT_CONFIG_KEY_0`/`GIT_CONFIG_VALUE_0`, which is in no URL, no argument and no `.git/config`, and the encoded form is masked as well as the token. A job with the secret set and a push that fails fails: a tap that silently stays a release behind is the failure nobody sees, so only the secret's absence is a notice. The formula's `test do` asks each binary for its version and runs a three-line script through the shell in memory. From 0.1.13 that is `fennec --version` and `fennec-server --version`, each held to `<name> <version>` on stdout and an exit of 0 (`shell_output`). A release before it has no version flag -- `fennec` rejects `--version`, and `fennec-server` names its version only on the first line of `--help`, on stderr -- so its formula asserts that line instead: the renderer picks the form by the version it writes (`VERSION_FLAG`), and the formula of a release from before the flag -- whichever one the tap holds, or one written again for an older tag -- comes out byte for byte as it did before, which `--check` on the committed 0.1.11 copy holds. Cutting over by version rather than by asking a binary keeps the script from downloading anything to write a formula. `tools/linux-packages-check.sh` makes the same choice by the binaries' version (`FENNEC_BINARY_VERSION`, else the package's), since CI runs it on the latest release, which may be one from before the flag. `brew audit --strict --online`, `brew style`, `brew livecheck` and `brew test` were run on it from a throwaway local tap (Homebrew installs no formula from a bare path), and `brew test` was seen to fail on a wrong version. The `--version` form was held to `brew style` and `brew test` the same way, on this code built as 0.1.13, and the packages check to both forms: 0.1.11's packages took the `--help` path, packages of binaries built as 0.1.13 the flag's, and 0.1.11's binaries named 0.1.13 failed it on `fennec --version`.

`site/install.sh` is served by the site's worker as a static asset (`site/build.py` copies it to `dist/install.sh`, and `_headers` serves it as `text/plain` so a browser shows it, cached five minutes so a fix reaches the next install). It is POSIX `sh`, and outside its functions there is nothing but `set -eu`, comments and plain assignments before `main "$@"` on the last line, so a copy cut short stops at a syntax error or before the call and runs nothing: `build.py` refuses a script that is not that, and `site/test_install.sh` cuts it at some 300 points and asserts none runs anything. It works the platform out (a Rosetta shell on an Apple silicon Mac gets the native build; Windows is refused, `install.ps1` and WSL named), finds the latest release by the tarball names in `releases/latest/download/SHA256SUMS` or takes `FENNEC_VERSION`, downloads over https, checks the sum before it unpacks, and puts the two files in `~/.fennecdb/bin` or `$FENNEC_INSTALL/bin` (made absolute, so the `PATH` line it prints is good from anywhere) by writing beside and renaming over, so a running server's file is not overwritten in place and a copy that fails leaves no staged file. It edits no shell file and prints the `PATH` line instead; it evals nothing, and a version is held to `[0-9A-Za-z.+-]` before it goes into a URL. The downloader is curl (`--proto =https --tlsv1.2`) or a wget that checks certificates: GNU's, run with `--https-only --secure-protocol=TLSv1_2`, and BusyBox's only where it hands the connection to `ssl_client`, which Alpine's does (it refused a self-signed certificate) and upstream's own TLS does not -- that one checks nothing, so a BusyBox wget without `ssl_client`, or one that says "certificate validation not implemented", is refused with the instruction to install curl, and any other wget is refused as unknown. `FENNEC_BASE_URL` moves the releases to a mirror, https or `http://localhost` and `http://127.0.0.1` with an optional port alone (matched whole, with any `@`, so `http://localhost:x@example.com`, a request to example.com, is refused, as is a space), which is how the test serves a release of its own. The sum is the same release's, so it catches a damaged or truncated download and not a release someone replaced, which the docs say. It was run for real on macOS (arm64, and under Rosetta) and in `alpine` (busybox `wget` and `sha256sum`; arm64, and x86_64 under emulation) and `debian`. On Windows it names `install.ps1` and stops ([windows.md](windows.md#6-a-windows-release) rejects extending it to Git Bash and MSYS).

`install.sh --app` installs the app instead of the two programs, by the same rules: the platform first (macOS on Apple silicon, a Rosetta shell's included by `hw.optional.arm64`, or Linux on x86_64 or arm64, below; an Intel Mac, FreeBSD or a 32-bit processor is told what the app is for, Windows' shells are sent to `install.ps1 -App`, and nothing is downloaded). On a Mac it takes the DMG: the release found as for the programs (the latest by its `aarch64-apple-darwin` tarball, or `FENNEC_VERSION`), and `fennec-studio-v<version>-macos-arm64.dmg`'s sum from that release's `SHA256SUMS` checked before the image is attached (`desktop.yml` appends the line, [Studio desktop](#studio-desktop)). It attaches it read-only, `-nobrowse` and at a mount point in its own temporary folder, copies the app out with `ditto` into a staging folder inside `~/Applications` (made if missing, so the rename that follows stays on one volume), lets the image go, holds the copy to `codesign --verify --deep --strict` (ad hoc, but it must hold: a copy cut short or an app changed after it was signed is refused), and only then renames the old app aside and the new one into place, putting the old one back if the second rename fails. An app running from that place is refused before anything is downloaded: a process whose command starts with the bundle's `Contents/MacOS/`, read from `ps` by `awk` (not `pgrep -f`, whose pattern is a regular expression, nor a `grep`, whose own command holds the path and matched itself in the first version). Its cleanup lets the image go before it removes the temporary folder that holds the mount point. It needs no `sudo` and writes nothing but the app. A file `curl` downloads carries no quarantine, so the app opens with no Gatekeeper prompt, where the same DMG from a browser asks once (Open Anyway). `site/test_install.sh` refuses `--app` on an Intel Mac, FreeBSD, a 32-bit ARM Linux and Windows' shells, under a `uname` and a `sysctl` that answer as told; on a Mac (CI's macOS `test` job) it installs a stand-in DMG (a bundle around `/bin/sleep`, signed ad hoc), again over it, under Rosetta and pinned, and refuses a tampered DMG, an app whose signature does not hold, a release with no DMG and an app running from the place (a `sleep` whose argv[0] is a path inside it: a copy of `/bin/sleep` there is killed at exec, arm64e running only as the system's own), each leaving no image attached and no staging folder; and `desktop.yml`'s app job runs the same on the DMG it just made (`FENNEC_TEST_DMG`).

On Linux, `install.sh --app` first asks whether the system has what the app links, before anything is downloaded, and says what to do where it does not: glibc 2.38 or later (`getconf GNU_LIBC_VERSION`; none, as on musl, is said as such), since Electrobun's native library takes `GLIBC_2.38` symbols; `libwebkit2gtk-4.1.so.0` and `libayatana-appindicator3.so.1`, in the loader's cache (`ldconfig -p`, looked for in `/sbin` and `/usr/sbin` too, off a user's `PATH` on some systems) or, with no `ldconfig`, the usual library folders, with the packages that hold them on Ubuntu and Debian, Fedora and Arch; and `xz`, which tar hands the `.tar.xz` to. The release is found by the musl tarball of the machine's processor, and `fennec-studio-v<version>-linux-<x64|arm64>.tar.xz`'s sum checked before it is unpacked -- into a staging folder beside its place, `${XDG_DATA_HOME:-~/.local/share}/dev.fennecdb.studio/stable/app` (where Electrobun's installer puts it; a relative `XDG_DATA_HOME` is ignored, as the spec says), the old app renamed aside, the new one into place, the old one put back if that fails; the folder above it is the app's own (`state.json`) and is never touched. An app running from its place is refused, as on the Mac (`ps -A -ww -o args=`, which both systems read alike). Its menu entry, `applications/fennecstudio.desktop` beside it (the name Electrobun's installer uses, so one entry either way), is written beside and renamed into place: `Exec` the launcher's path in double quotes, `StartupWMClass=fennecstudio`; a path holding a quote, a backslash, a dollar, a backquote, a percent sign or a newline -- each of which the entry spec would want escaped twice over -- gets no entry and is said, the app installed. It prints how to start the app and the two paths that remove it. `site/test_install.sh` holds it on any host, a `getconf` and an `ldconfig` answering as told: a stand-in app (a launcher that sleeps) installed for x64 and arm64, with and without `XDG_DATA_HOME`, pinned, again over it keeping the app's `state.json`, its entry's `Exec`, nothing else in the home; refused on glibc 2.35, with no glibc, without WebKitGTK, without AyatanaAppIndicator and without `xz`, each downloading and installing nothing; refused while it runs, for a tampered tarball and for a release with no Linux app; and a home with a dollar in its path, the app and no entry. `checks/dist-archive.mjs` runs it on the real tarball on each Linux runner and starts what it installed by the entry's `Exec` ([Studio desktop](#studio-desktop)).

The Windows zip and `site/install.ps1` are [windows.md](windows.md#6-a-windows-release)'s decision 6. `release.yml`'s `windows` job builds `fennec.exe` on the cli profile and `fennec-server.exe` on release for `x86_64-pc-windows-msvc` and `aarch64-pc-windows-msvc`, each on a runner of its architecture (`windows-latest`, `windows-11-arm`), with the C runtime linked in (`+crt-static`, `tools/windows-zip.sh`, under the runner's bash as the tarballs' build is), so they ask a fresh Windows for no Visual C++ redistributable, and zips them as `fennec-v<version>-<target>.zip`, the folder the tarballs hold with the same five files -- `tools/reproducible.py zip` writes it, as it packs every archive a release builds ([crates.md](crates.md#reproducible-builds)). Before it is kept, `tools/windows-zip-check.ps1` holds it as `linux-packages-check.sh` holds a package: the folder and its five files, neither program importing the Visual C++ runtime (`vcruntime140.dll`, `msvcp140.dll`, the UCRT's `api-ms-win-crt-*.dll`, read from each program's import directory), then `install.ps1` installing it from the folder it was made in under Windows PowerShell 5.1 and PowerShell 7, each program saying its version, and the shell writing a row into a file and reading it back in another process; a failure stops the release, as a package that does not install does. CI's `windows (release zip)` job runs the same two scripts on every change, so a tag meets no step of the Windows release CI has not run -- the Unix release's steps are held only by their pieces before a tag (the `build` job's profiles, the `packaging` job's installer and packages), which a Windows runner's slower start made worth a whole run here. A tag from before the scripts, dispatched again, builds no zip and says so. The zip is in `SHA256SUMS` with the rest (`publish` globs `*.zip`), and unsigned: signing is the owner's decision.

`install.ps1` is `install.sh`'s counterpart, run as `irm https://fennecdb.com/install.ps1 | iex`, and served the same way (`_headers`, `text/plain`, five minutes). `iex` runs a text in the caller's session, so the script is `function` definitions, each named for fennec, and `Install-Fennec @args` as its last statement, and ASCII, which Windows PowerShell 5.1 reads a file without a byte order mark as. `tools/install-ps1-check.ps1` holds the first with PowerShell's own parser (`Parser.ParseFile`), not a reading of lines -- one that let a quote inside a string end the check's idea of a string, and a `}; command` after a function's closing brace, through: it fails unless the file parses, its top level is those and nothing else (no other statement on any line, no param, begin/process/end block, trap or `using`), and no command anywhere in it, a nested block or a string's `$( )` included, is `Invoke-Expression`, `iex`, `Invoke-Command`, `Add-Type`, `Start-Job`, `Start-Process` or an alias-making command, under any module prefix or quoting, no command's name is computed but `& (Join-Path ...)`, and no member is `Create`, `NewScriptBlock`, `InvokeScript`, `ExpandString`, `InvokeCommand` or `Invoke`, nor `Run`, `Exec` or `ShellExecute` (the shell's COM objects' ways to start a program: `-App` makes its shortcut with WScript.Shell, which has the first two), or computed, nor a `[scriptblock]` type named (its strings and comments aside: the usage names `irm | iex`). CI's Windows job runs it under both PowerShells and fails copies made to run a command (`test_install.ps1`); `build.py` runs it with the `pwsh` on its PATH -- the site's deploy and CI's ubuntu job have one, a build without it says so, and under CI it is a failure -- and itself holds the ASCII and `text/plain`. A copy cut short parses to nothing or defines functions and runs none. Run in the caller's session, it assigns no variable there, but its fennec-named functions stay defined until the session ends; its settings (`Set-StrictMode`, `$ErrorActionPreference`, `$ProgressPreference`) set inside its functions, and the one process-wide setting it needs, Windows PowerShell 5.1's TLS versions (`ServicePointManager.SecurityProtocol`, held to TLS 1.2), is put back as it was. A failure is one line, `fennecdb install: ...`: run from a file it exits 1, through `iex` it throws, which fails the line it was run from -- `powershell -Command "irm ... | iex"` exits 1 -- and not the session. It finds the machine's processor in the system's environment (`HKLM\...\Session Manager\Environment`), since an x64 PowerShell on an arm64 Windows says AMD64 in its own, and takes that processor's zip and no other -- a release without the zip for an arm64 machine is refused, naming the release, since an x86_64 program runs on Windows 11's emulation and not on a Windows 10 for arm64, and a release has both Windows zips or neither; the latest release by the zip names in `releases/latest/download/SHA256SUMS`, or `FENNEC_VERSION`, held to `[0-9A-Za-z.+-]`; `FENNEC_BASE_URL` held to https or `http://localhost` and `http://127.0.0.1` as `install.sh` holds it; and `FENNEC_FROM`, a folder holding a release's zip and `SHA256SUMS`, from which it installs with nothing downloaded -- the release job's check, and a machine off the network. Downloads are `Invoke-WebRequest`'s, held to TLS 1.2 or 1.3 under PowerShell 7 (`-SslProtocol`), and a redirect from https that ends anywhere else is refused and its bytes removed, Windows PowerShell 5.1 following one that PowerShell 7 refuses. The sum is checked before `Expand-Archive`, then the zip's mark of the web, where it has one, is taken off (`Unblock-File`), so nothing it installs carries the mark into SmartScreen's warning. It installs into `%LOCALAPPDATA%\fennecdb\bin` or `$env:FENNEC_INSTALL\bin` (made absolute against the session's folder), both programs copied beside their places and then each renamed into its place, the first put back if the second cannot be (the failure names it, or the one it could not put back); Windows refuses to write over or delete a running program's file but lets it be renamed, so a program there already is renamed aside first, removed once nothing runs it -- at once, or by the next install, which sweeps what the last left -- and an upgrade under a running server installs, the server keeping its old file until it stops. It touches no profile and no `PATH`, user's or machine's: it prints the line that puts the folder on the session's `PATH`, and names the account's environment dialog for the user's `Path`, never a command writing the registry (.NET's `SetEnvironmentVariable` writes the user's `Path` back as `REG_SZ` with its `%...%` names expanded, and `setx` cuts it at 1 024 characters). It runs nothing it downloaded but the installed `fennec-server.exe --version`. `site/test_install.ps1`, in CI's `windows (release zip)` job, holds it under both PowerShells against the zip that job built, the release laid out on disk and served by Python on port 0: an install from the URL and from a folder, again over the first, over a running server and once it stopped; on the `PATH` and not; a pinned version with and without its `v`, one with no release, one not a version; a latest release with no Windows build (every one before slice 5), a tampered zip from either source, both sources named at once, a folder with no `SHA256SUMS`; every refused base URL `test_install.sh` refuses; a relative `FENNEC_INSTALL`, one that cannot be made, an unknown argument and `--help`; through `iex`, the session's settings unchanged and a failure failing the line; the script cut at every line's end, across its bytes and through its last line short of the call's name, each cut run through `iex` with nothing run; a zip marked as a browser marks one installing programs that carry no mark; and no profile and no value of the user's environment touched across all of it. It prints what Windows does with the mark of the web -- whether `Invoke-WebRequest` marks a download, from the internet and from the machine, and whether `Expand-Archive` carries a zip's mark onto what it unpacks.

`install.ps1 -App` (or `--app`) installs the app instead of the two programs. `irm | iex` hands a script no argument, so the line the docs give makes the downloaded text a script block and calls it with `-App`, `& ([scriptblock]::Create((irm https://fennecdb.com/install.ps1))) -App`: the same text, its functions defined in that block's scope and gone after it. The release is found as for the programs, by the zip of the machine's processor (or `FENNEC_VERSION`), and `fennec-studio-v<version>-windows-<x64|arm64>.zip`'s sum checked before anything reads it, from the URL or from `FENNEC_FROM` alike (`Get-FennecAsset`, which the programs' path takes too), its mark taken off. It refuses while a program runs from the app's place (`Get-Process`'s paths: Windows refuses to move a folder a running program's file is in), unpacks the zip into a staging folder beside that place, `%LOCALAPPDATA%\dev.fennecdb.studio\stable\app` (Electrobun's installer's, so one copy either way; the folder above it is the app's own and never touched), renames the old app aside and the new one into place, putting the old one back if that fails and saying where it is if it cannot, and sweeps what an earlier install could not remove. A Start-menu shortcut, `fennec studio.lnk` in `$env:APPDATA\...\Start Menu\Programs` (Electrobun's name too), is written through WScript.Shell's `CreateShortcut`, the one writer of the binary `.lnk` every Windows has; one that cannot be written is said, the app installed. No administrator, no `PATH`, no registry, and nothing it unpacked runs; there is no uninstall entry (Electrobun's installer writes one, with its own uninstaller), so it prints the two paths that remove the app. `site/test_install.ps1` holds it under both PowerShells with a stand-in (the folder `fennec-studio`, a copy of `ping.exe` as its launcher, which runs from anywhere and can be kept running): from a URL into a `LOCALAPPDATA` and an `APPDATA` of the test's own, the shortcut's target the launcher, nothing beside the app, the programs not installed; again over it, the app's `state.json` kept and no staging left; spelled `--app`; refused while the stand-in runs from its place, for a tampered zip, for a release with no app and for a latest release with no Windows build, each installing nothing; from a folder whose zip a browser marked, the launcher carrying no mark; and through the script block the docs give, the session's settings unchanged and no function of the script left defined. `checks/dist-archive.mjs` runs it on the real zip under Windows PowerShell 5.1 on each Windows runner and starts what it installed by the shortcut's target ([Studio desktop](#studio-desktop)).

The C library for Linux is the native library's channel for a program that is not Swift, Kotlin or Dart -- vulpes' GTK apps first among them -- where a release had carried only Apple's XCFramework and Android's AAR and the JVM's jar said to bring the library. `release.yml`'s `linux-ffi` job builds `crates/fennec-ffi` in the `ffi` profile on each architecture's runner (`ubuntu-24.04`, `ubuntu-24.04-arm`, `contents: read`, no stored credentials) with `tools/linux-ffi.sh`, and tars it as `fennec-ffi-v<version>-<target>.tar.gz` for `x86_64-unknown-linux-gnu` and `aarch64-unknown-linux-gnu`: the binaries' tarballs' pattern, the part named as the crate is, the target the Rust triple whose `gnu` says glibc where theirs say musl. The folder is a prefix -- `include/fennec.h`, `lib/libfennec_ffi.so`, `lib/libfennec_ffi.a`, `lib/pkgconfig/` -- so it is unpacked anywhere or into `/usr/local`, and its two `.pc` files name the folder from where they are (`${pcfiledir}`): `fennec-ffi` links the shared library, `fennec-ffi-static` the archive by its path and the system libraries rustc names for a static library (`--print native-static-libs`, read from an empty crate's build, since cargo prints nothing for a library it did not build again and fennec-ffi takes no dependency of its own), because pkg-config has no way to ask for the archive beside a shared library of the same name. Each library is built alone, as `make ffi` builds one. The shared library's SONAME is its name, so a program records `libfennec_ffi.so` whether it was linked with `-l` or by the file's path, as CMake links an imported library; it carries the `jni` feature's functions, so the JVM on Linux loads the same file. The archive takes none -- only a JVM loads them, from a shared library -- and is stripped of its debug sections, the standard library's, which the profile's `strip` does not reach in a file it does not link. The libraries are built against the runner's glibc and run on an older one: what fixes the baseline is the newest symbol version they ask for, which is `GLIBC_2.34` -- the threads' symbols moved into libc in 2.34 and took that version, so any build on a newer glibc asks for it -- and `tools/linux-ffi-check.sh` fails a library asking for a newer one rather than let the runner's image move the baseline. The check is the release's gate, as `linux-packages-check.sh` is the packages': the tarball's files and nothing else, its header the repository's, the shared library's machine and SONAME, its `NEEDED` held to glibc's libraries and `libgcc_s`, its exports the header's functions and `FennecNative.kt`'s JNI functions and nothing else, the archive defining the header's functions, each `.pc` file's version; then the header compiled as C++, and `tools/linux-ffi-check.c` compiled as C99 with every warning an error and linked to each library by the pkg-config lines the docs give, run on the runner and in `almalinux:9`, whose glibc is 2.34 (the container's glibc is held to it, so an image moving on fails the check rather than weaken it): the library's version, a file opened, a row written with parameters and read back, a second open refused (`FENNEC_LOCKED`), a statement that does not parse refused with its JSON, the row there after a close and an open, and a sync started on a database in memory and driven with no network, as `fennec-ffi`'s own tests drive it. CI's `linux (C library)` job runs both scripts on every change, so a tag meets no step of it CI has not run, and keeps the tarballs as the run's artifacts. Its two tarballs are in `SHA256SUMS` with the rest (`publish` globs `*.tar.gz`), and the names the installers read are held apart from theirs: `install.sh` and `install.ps1` look for `fennec-v<version>-`, which `fennec-ffi-v` is not.

The packages are nfpm's (`packaging/nfpm.yaml`): one description makes both formats on a runner of either architecture with no dpkg or rpmbuild, where `rpmbuild` would have wanted a spec, a build root per architecture and its strip and requires scripts turned off for a prebuilt static binary. nfpm itself is the release binary `tools/install-nfpm.sh` pins by checksum (copied from the release's `checksums.txt`), shared by `release.yml` and CI. The deb's version carries nfpm's `release: 1` as its Debian revision (`0.1.11-1`, in the file's name too), `version_schema: semver` turns a candidate's `-rc.1` into `~rc.1` in the package's version (`0.2.0~rc.1-1`, an rpm's `0.2.0~rc.1`; the file's name keeps the `-`), which sorts before `0.2.0` as a pre-release must, and `tools/linux-packages-check.sh` holds both packages to that form and to the ordering (`dpkg --compare-versions`, `rpm.vercmp`). `SOURCE_DATE_EPOCH` fixes the files' times: the same tarballs gave the same `.deb`, byte for byte, from nfpm on a Mac and on Linux, but the `.rpm` records the build host's name, so two machines' rpms differ by that and by nothing else. The files are `/usr/bin/fennec`, `/usr/bin/fennec-server` and the licence where each distribution looks. Each architecture is packed on a runner of its own (with `contents: read` and no stored credentials), and `tools/linux-packages-check.sh` installs the packages in `debian:12-slim` and `fedora:42` of that architecture, asserts their metadata and that they depend on nothing -- every assertion printing what it found and what it wanted -- runs both binaries, removes the package and checks the files are gone, before the artifact is kept: a package that does not install stops the release. CI's `packaging` job does the same with the latest release's tarball and again with it named as a pre-release. The job's checkout is the workflow's own commit and not a dispatched tag, which may be from before the packaging files. There is no apt or yum repository, only files on the release.

**A candidate's version is written in each ecosystem's spelling of one.** `make version` (`tools/version.py`) takes the one form a tag takes without its `v` -- X.Y.Z, or X.Y.Z-rc.N with N from 1 (`FORM`, the text of `tools/test_release_verify.py`'s `TAG_FORM` between its `^v` and its `$`, which `tools/test_version.py` holds it to) -- and refuses anything else before it reads a file (`tools/test_version.py` runs it alone in a directory, where a version of the form finds no tree), naming the part that is not of the form (a `v`, a leading zero, build metadata, another pre-release label): a version no job of `release.yml` takes a tag of could be written and never released. A candidate goes into every file a release's number does, since what a release publishes a candidate publishes too, as a pre-release, but for Homebrew's formula, which reads no file written here (nor does the app, whose version is its server's). What differs is the spelling. Cargo, npm, NuGet, Maven, pub, SwiftPM, a Go module's tag and an image's take semver's `1.0.0-rc.1` as it is; run on the files `make version V=1.0.0-rc.1` wrote, `fennec-server --version` says `fennec-server 1.0.0-rc.1`, which `release.yml`'s `binaries` job holds it to, `dotnet pack` names `FennecDb.1.0.0-rc.1.nupkg`, `dart pub publish --dry-run` passes with no warning (the changelog's `## 1.0.0-rc.1` among what it reads: what a break before 1.0 left under the Dart package's `## Unreleased` becomes the first candidate's entry, the first version a user meets it in, and each entry after it, 1.0.0's too, is its notes' link alone), `swift package dump-package` reads the zip's URL under `v1.0.0-rc.1` and the example's `from: "1.0.0-rc.1"` as the range from it to 2.0.0, and `go mod edit -json` the example's requirement. PyPI takes PEP 440's `1.0.0rc1`, written so into `pyproject.toml` and the Python example's `requirements.txt` (`pep440`) and not left for setuptools to normalise: the wheel's and the sdist's names carry it, and `integrations/packages.sh`, which held every package to the workspace's version letter for letter and installed `fennecdb-$version-py3-none-any.whl`, holds the Python package to that spelling of the workspace's, as `tools/release-verify.sh` looks PyPI's files up. npm needs one thing more. `@fennecdb/cloudflare` and `@fennecdb/langchain` take `@fennecdb/web` as an optional peer by `>=0.1.5`, and a range holds a pre-release only where one of its comparators names a pre-release of the same X.Y.Z. Measured with npm 11.19 on the packed candidates: the web client and `@fennecdb/cloudflare` installed together are `ERESOLVE could not resolve`, the registry's 0.2.0 being what the range holds; two packages the registry has no version of install with exit 0 under an `ERESOLVE overriding peer dependency` warning, the peer left out of `node_modules`. `packages.sh` installs the four tarballs together before anything is published, so a candidate's `packages.yml` would have stopped at `build`, npm and PyPI getting nothing. So a candidate is named in the range, `>=0.1.5 || >=1.0.0-rc.1` (`peer`, the floor kept as it stands), in each package and in its lock file's copy -- byte for byte what `npm install --package-lock-only` writes from that `package.json` -- and the next version takes it off, a release's range being the floor alone as before. No range holds every pre-release, and `*`, which npm takes for any version, would state no floor. The `.deb` and `.rpm` were held to a pre-release already, but CI's packaging job named it `-rc1`, a form no tag takes: it names it `-rc.1` now, which nfpm 2.48.0 packs as the deb's `1.0.0~rc.1-1` and the rpm's `1.0.0~rc.1`, release 1, under the names `tools/release-verify.sh` lists. Three places read a version back and took three numbers alone: the README's image tag, in `tools/version.py`'s pattern and in `site/build.py`'s claim (a second candidate would have been written before the first's `-rc.1`, and the site's build said `README.md: says 1.0.0, it is 1.0.0-rc.1`), and `integrations/swift/set-binary.sh`, which `swift-binary.yml`'s pull request runs with the candidate's version; each takes the form now. The Swift, Kotlin and Dart tests held the native library's version to three parts between its periods, and a candidate's has four (Dart's, run on the library built at `1.0.0-rc.1`: `Actual: ['1', '0', '0-rc', '1']`); `swift-binary.yml` runs the Swift tests at the candidate's version before it opens its pull request, so no candidate's XCFramework would have been built. Each holds the version to the form. The XCFramework's dynamic frameworks carry a candidate's three numbers alone as their bundle version (`build-xcframework.sh`), Apple's `CFBundleShortVersionString` and `CFBundleVersion` being period-separated integers. A candidate asks for no fixture set and no tag of its own ([compatibility.md](compatibility.md)), and a `1.0.0-rc.N` goes past the freeze of the API baselines that 1.0.0 waits for ([conventions.md](conventions.md#api-baselines)). The site names the tree's version, a candidate's as a release's: `site/build.py` writes the workspace's into every `{{version}}` and `site.yml` deploys from `main`, so from the pull request that writes a candidate's version to the one that writes the release's the pages say the candidate's. A visitor then reads `release 1.0.0-rc.1` as the download page's heading, with links to the candidate's own binaries, packages, checksums and image tag, which its pre-release has once it is published; the page's app being the release's that `APP_RELEASE` in `site/build.py` names: an earlier one's until the candidate's own is attached, which `desktop.yml` does once the release is published (its five links would be 404s till then), with a line saying so and the app's checksum taken from that release's `SHA256SUMS`, which the page names, the tarballs, packages and image tag below being the candidate's, and the candidate's own from the pull request that then moves that one line; the install page saying which of its commands give which (`{{install_note}}`): the scripts, Homebrew and a package manager asked for no version GitHub's Latest, the release before it, and the `.deb`, `.rpm`, tarball and image lines `1.0.0-rc.1`, which `FENNEC_VERSION=1.0.0-rc.1` has a script install, what the scripts take and what the programs they install print, the app's file names on the install and studio pages among them, being shown with that release's number (`{{latest}}`, `LATEST` in `site/build.py`); and the comparison pages saying fennecdb is at version `1.0.0-rc.1`. The alternative was pages that go on naming the last release while the tree holds a candidate's version -- a file `make version` writes for a release alone, read by the build in place of the workspace's -- and it was not taken: the pages keep the one place `make version` writes, and RELEASING.md's "1.0" says what they show for those weeks. `LATEST` and `APP_RELEASE` are constants, not git tags (the site job checks out none) and not a network read (no input of a build). They were one while no candidate carried the app, the release whose files have it being Latest then. At a full release the build refuses unless `LATEST` equals the workspace's version, so the version PR that writes a release's number moves it (`make version` does not: it would have to edit Python source) -- behind, it would be false from the publish on; and it refuses one past it, a patch's from `release/X.Y`: a page links the workspace's files, so `main` takes the patch's version, or its pages go on giving the release the patch mends. At a candidate it refuses unless `LATEST` is a full release before it. `APP_RELEASE` it refuses past the workspace's version, and at a candidate before `LATEST`. At a full release it had to equal the version too, so that a missed move was a red build and never a stale link; but the app is attached once the release is published, so the version's PR would have taken a working app off the page and put a 404 under its first button until then. 0.2.0's DMG came 16 h 44 min after its version PR and 8 h after its publish, and the page linked it only then. So no version's PR moves it, a release's as a candidate's, and what no build can tell, that the PR that moves it was forgotten, `release-verify.sh` says once the release verifies whole, with the files' bytes that PR writes into `tools/size-budgets.json`: the page's sizes are held to those, and a candidate's DMG was 25.1 MB where the page said 24 of 0.2.0's. Where the two differ the download page's install lines name the app's release (`FENNEC_VERSION=1.0.0-rc.2`), since the line on a card headed by one release must not install another. What a page says of another release's file is whose it is and no more: "not in the candidate's `SHA256SUMS`", or "the newest whose files carry the app", is false from the hour the candidate's is attached until the page is moved. `tools/test_version.py` stands in its own versions for the workspace, Latest and the app, reads the page at a candidate and at a release, each with an earlier release's app and with its own, and holds the five files the tree's `APP_RELEASE` links to the names `tools/release-verify.sh` lists for it. What the build owed a candidate was to read its own pages. Four claims read the comparison pages' `fennec.wasm <version>` as digits and periods alone and matched nothing at `1.0.0-rc.1` (`nothing matched ... -- reworded?`, under CI `refusing to ship stale numbers`), so the pull request writing a candidate's version could not have gone green, nor the site been deployed; they take a candidate's version now, and `tools/test_version.py` runs every claim on a page saying `{{version}}` with a candidate's version stood in for the workspace's. One thing no test here holds. Gradle's and CocoaPods' reading of `1.0.0-rc.1` was not run where this was written (no Android SDK, CocoaPods or Flutter there): CI's mobile jobs build the Kotlin library, the AAR and the plugin's pods from the tree, so the pull request writing a candidate's version is where they first meet one.

**Every crate the workspace names with a version takes the release's, read from Cargo.toml.** `make version` wrote the root `Cargo.toml`'s `[workspace.dependencies]` from a list of seven names in `tools/version.py`. fennec-bucket (#846) and fennec-archive (#861) joined the table at `version = "0.2.0"` beside it, and the list was not told: on main as it stood (9468f0bb), `make version V=1.0.0-rc.1` exited 0, wrote 34 files and left both at 0.2.0, a requirement of `^0.2.0` that no crate at the candidate meets, and `cargo metadata --offline --format-version 1` exited 101 (`failed to select a version for the requirement fennec-archive = "^0.2.0"`, required by fennec-http at 1.0.0-rc.1); every cargo command on the tree, the release's builds among them, would have stopped there. `tools/test_version.py` ran the tool on a copy of the real `Cargo.toml` and looked for the seven by the same list, so it passed. The names are now read from the file: `write_entries` takes every `fennec-*` entry of the table that holds a `version` by TOML's own reader (`tomllib`, Python's standard library from 3.11), writes each where its one line's inline table puts it, `version` anywhere in it, and holds the text to the same reading before the file is written -- an entry of a shape a line's pattern cannot write (a bare version, a table of its own) or one it writes wrong (a table nested in the entry naming a `version` before its own) stops the run naming it, nothing written, as a file whose shape moved stops `sub`. A list made longer would have been the same trap for the next crate; Python's standard library reads TOML and writes none, and cargo 1.99 has no command that sets a version (`cargo set-version` is cargo-edit's, a tool from outside). The Rust example's crates, which Cargo takes from the release's tag, are read from `examples/rust/Cargo.toml` the same way, as `examples/run-tests.sh` reads them to put each on this checkout's crate. And a member whose manifest says a version of its own in place of `version.workspace = true` is refused before any file is written (`own_versions`): every member takes the workspace's today, fennec-sim, -bucket and -archive among them, but one that did not would keep its number -- `fennec-server --version` is its package's, held to the tag by `release.yml` -- or, named in the table, be found at no number the workspace asks for. On this change's branch the same run wrote 35 files, `Cargo.toml`'s nine crates among them, and `cargo metadata --offline` exited 0, moving `Cargo.lock`'s 17 members to the candidate itself, so that `cargo metadata --offline --locked` passed after it; the other files version.py writes each have a pattern of their own, and a path that moved stops the run there, as before. `tools/test_version.py` runs the tool on a scratch copy of the tree holding one crate more in the table, its `path` before its `version`, which no list could name, and holds every entry to the candidate by its own reading of the file; the tool with the seven names put back, a mutation it makes of its own text, fails that check naming fennec-archive, fennec-bucket and the one added.

### The binary archives' format

**The target archives stay `.tar.gz`, at gzip's default level, for all of 1.x.** Decided 2026-12-05 (plan items B14 and, with it, the release's asset names, which [compatibility.md](compatibility.md) freezes): `.tar.xz` was to be taken only if it saved at least 20% of each archive's bytes against what ships and every system the install page and `install.sh` name unpacked it with what a fresh install of that system has; `gzip -9` in its place only if it saved 1% or more. `.tar.xz` saves 34 to 39% and fails the second condition, and `gzip -9` saves under 0.5%.

Measured on v0.2.0's four target archives (`gh release download v0.2.0 -p 'fennec-v0.2.0-<target>.tar.gz'`, each unpacked into an empty directory and nothing run from it). The same tree, `fennec`, `fennec-server`, `LICENSE`, `README.md` and `CONTRIBUTING.md` in one folder, was packed again as a ustar archive in a fixed order (the folder, then its files by name; owner 0, mtime 0, by Python's `tarfile`) and compressed by `gzip -n -6` (the default), `gzip -n -9`, `xz -T1 -6`, `xz -T1 -9`, `xz -T1 -9e` and `zstd -19`. Two runs of the whole matrix gave the same bytes for every file (`diff -r`). A saving is against the bytes that ship, which GNU tar and a runner's gzip made, so the default level's row differs from them by a header, under 0.1%:

| archive | ships (`gzip` default) | `gzip -9` | `xz -6` | `xz -9` | `xz -9e` | `zstd -19` |
|---|---|---|---|---|---|---|
| macOS arm64 | 5 669 088 | 5 659 728 (-0.17%) | 3 453 880 (-39.1%) | 3 452 972 (-39.1%) | 3 452 484 (-39.1%) | 3 921 488 (-30.8%) |
| macOS x64 | 6 128 615 | 6 107 842 (-0.34%) | 4 031 900 (-34.2%) | 4 030 892 (-34.2%) | 4 033 664 (-34.2%) | 4 263 540 (-30.4%) |
| Linux arm64 | 5 985 383 | 5 973 649 (-0.20%) | 3 640 620 (-39.2%) | 3 640 160 (-39.2%) | 3 641 908 (-39.2%) | 4 157 718 (-30.5%) |
| Linux x64 | 6 448 843 | 6 418 617 (-0.47%) | 4 235 124 (-34.3%) | 4 233 472 (-34.4%) | 4 236 312 (-34.3%) | 4 502 567 (-30.2%) |

The Windows zips (`-aarch64-pc-windows-msvc.zip` 5 923 895 bytes, `-x86_64-pc-windows-msvc.zip` 6 327 888) are out of this decision: a zip's deflate is what `Expand-Archive` reads ([windows.md](windows.md#6-a-windows-release)), as for the desktop app above.

Unpacking is what an installer runs once: `tar -xf` into a new directory on the Mac the measurements ran on (macOS 26.7.3, bsdtar 3.5.3 with liblzma 5.4.3), the median of three, in milliseconds:

| archive | shipped `.tar.gz` | `gzip -9` | `xz -6` | `xz -9` | `xz -9e` | `zstd -19` |
|---|---|---|---|---|---|---|
| macOS arm64 | 51 | 51 | 184 | 184 | 185 | 44 |
| macOS x64 | 53 | 55 | 202 | 203 | 201 | 46 |
| Linux arm64 | 52 | 52 | 191 | 192 | 193 | 45 |
| Linux x64 | 55 | 57 | 216 | 220 | 220 | 49 |

xz costs about 130 to 165 ms more an install against the saving of 2 to 2.2 MB, which a download slower than about 13 to 15 MB/s pays back in the bytes it no longer fetches; time is not what decided it. A `.zip` unpacked in 57 to 68 ms (the arm64 and x64 zips, `tar -xf`, the median of three).

**Who unpacks a `.tar.xz` with `tar -xf` and nothing added.** `tar -xf` hands an xz stream to an `xz` program on GNU tar, which a system has or has not:

| system (what ran) | result |
|---|---|
| macOS (this Mac's own `tar`, bsdtar 3.5.3 on libarchive 3.7.4, liblzma 5.4.3) | unpacks |
| Debian 12 (`debian:12-slim`, GNU tar 1.34, the image `tools/linux-packages-check.sh` installs the `.deb` in) | **fails**: `tar (child): xz: Cannot exec: No such file or directory` |
| Fedora 42 (`fedora:42`, GNU tar 1.35, the `.rpm`'s image, `/usr/sbin/xz`) | unpacks |
| AlmaLinux 9 (`almalinux:9`, GNU tar 1.34, `tools/linux-ffi-check.sh`'s container, the stand-in for RHEL 9; `/usr/bin/xz`) | unpacks |
| Windows | out of the decision: the zip |

Each Linux line is `docker run --rm -v <dir>:/d:ro <image> sh -c 'tar -xf /d/t.tar.xz -C /tmp && echo ok'` over a small `.tar.xz` made from the aarch64 Linux archive's tree. Ubuntu is named by the install page and no test of the repository runs it in a container (CI's installer job runs on a runner), so it was not pulled; Debian's slim image and `site/install.sh`'s own refusal for the app (`the app comes as a .tar.xz, and this system has no xz`, with `sudo apt install xz-utils` as its remedy) are the same lack: a minimal Debian-family system has no xz until a package is added (the evidence is the image the repository's own test installs in, not a desktop install, which normally carries `xz-utils`). `almalinux:9` was the one image pulled, and was removed afterwards. Alpine and other BusyBox systems were not tried: no test of the repository names an Alpine image.

So the first condition holds and the second does not, and a zero-dependency project's installer runs on a fresh machine: `install.sh` unpacks with `tar -xzf` and checks for `tar gzip awk sed grep head mktemp uname`, no `xz`. The desktop app's `.tar.xz` is the one place the installer asks for `xz`, and says so: its saving there is 27% over `gzip -9` of a 36.8 MB download, and `--app` is for desktops, which have it or are told how to add it, while the two programs are 6 MB and are wanted on servers and containers.

`gzip -9` saves 0.17 to 0.47% (9 360 to 30 226 bytes), under the 1% bar, so the pack line of `release.yml` is not touched and no workflow changes. The name and format of a 1.x archive are what `site/install.sh`, `tools/homebrew-formula.py`, `tools/linux-packages.sh`, `tools/release-verify.sh` and `integrations/studio-desktop/scripts/get-server.sh` read.

### Provenance

**Every file a release attaches, and the image, carries a build provenance attestation made by the workflow that built it.** `SHA256SUMS` proves that a file is the one listed beside it, but it is fetched from the same place as the file: whoever could replace one could replace the other. An attestation says who built the file: a SLSA provenance statement of its SHA-256, signed with a certificate Sigstore's public instance gives for the run's OIDC token, naming the repository, the workflow, the ref the run was on and its commit, and the run, stored by GitHub's attestations API (free for a public repository, no account). `actions/attest-build-provenance` makes it, pinned by its commit (v4.2.2; a composite action whose one step is `actions/attest` by its commit too, v4.2.1, a JavaScript action, so `sha_pinning_required` holds under it), in a job that holds `id-token: write` and `attestations: write` beside the write it publishes with, never in a job that builds: `release.yml`'s `publish` over the files its run built, once the artifacts are in and before `SHA256SUMS` is written and the draft made, so no file of its goes out without one; `swift-binary.yml`'s `pull-request` over the three XCFramework files (the two zips and the `.checksum`) its `build` made before the tag, which `release.yml` attaches and sets aside while `publish` attests the rest; `desktop.yml`'s `attach` (the signed DMG) and `attach-unsigned` (the unsigned DMG and the four Windows and Linux downloads) over what they downloaded, before `attach.sh` attaches it under the release's name -- the same bytes, and the attestation names a digest; and `release.yml`'s `manifest` over the image's list by its digest and each architecture's manifest by its own, so `oci://<image>:X.Y.Z`, `:X.Y.Z-amd64` and `:X.Y.Z-arm64` each verify, and `latest`, a copy of the list, has the list's digest (`image-latest` holds it to it). Each image attestation is pushed to ghcr.io beside it too (`push-to-registry`, with the login the job has), where a registry's own tools look, which writes no byte of a manifest; no storage record (`create-storage-record: false`), which would want `artifact-metadata: write` for a page nothing here reads. `SHA256SUMS` is attested too, by `publish` once it is written and before the draft: `desktop.yml` appends the app's lines to it after the publish (v0.2.0's has 19 lines, 5 of them the app's, at its end), every line before them kept byte for byte (`attach.sh` holds the new file to start with the old and reads it back), so the lines before the app's are the file `publish` attested, and that is what the verification reads (below). It was left unattested at first, for that append; the review of the branch found what that left open: an attestation names bytes and not a name, so two files of the tag's run swapped under each other's names, `SHA256SUMS` rewritten to match by anyone who may edit a release, would each verify, and only an attested `SHA256SUMS` ties a file to its name in the release.

An attestation's source is the run's ref and commit (`GITHUB_REF`, `GITHUB_SHA`), not the tree a step checked out, so `release.yml` attests only in the tag's own run: `publish` where the run's ref is `refs/tags/<tag>` and its checkout's `HEAD` is `GITHUB_SHA`, `manifest` where the ref is the tag and both architectures' `org.opencontainers.image.revision` labels -- the commit `image` built from -- are `GITHUB_SHA`. That is the tag's push, or a dispatch at the tag (`gh workflow run release.yml --ref vX.Y.Z -f tag=vX.Y.Z`), which runs the tag's own workflow. A dispatch from a branch -- `--ref main` for a fix to the workflow made after the tag, `--ref release/1.N` for a patch -- builds the tag's tree and would sign the branch and its head commit as the source, a statement that is not true of the files: its files and image go out unattested, with a warning, and the verification below fails on them. The other way, attesting such a rebuild and verifying it against the branch, was not taken: it makes the verification take a branch for a release's source, and any run of that branch could then vouch for a release's file. A workflow fix after a tag ships in the next version; RELEASING.md's security release rebuilds at the tag. `swift-binary.yml` runs on a branch before the tag, so its attestation names that branch and the commit its build checked out, which is true: `main` for an X.Y.0 and its candidates, `release/X.Y` for a patch (Z above 0) and its, one ref a version and never the other, each job's first step refusing the other branch. The verification first took either for any version; but a `release/*` branch is any writer's to push, and the signer check matches the workflow's path, not its content, so a writer's `release/1.0` with an edited `swift-binary.yml`, dispatched, attested whatever bytes it was given as `swift-binary.yml`'s at `refs/heads/release/1.0`, which then verified as 1.0.0's XCFramework. Held to one ref, `release/X.Y` vouches for a patch alone, and a ruleset on `release/*` (the owner's, RELEASING.md's list) makes who pushes one the owner's choice, where `main`'s ruleset, which asks no approval, decides how a change lands on it (a pull request and its checks) and not who lands it, so an X.Y.0's branch is `main` held by its checks alone; the tag's `Package.swift` names the static zip's checksum, and `release.yml`'s `apple` holds the zip it attaches to it. Attested again by `publish` they would have been said to be the tag run's build, which they are not. `desktop.yml` is dispatched from `main` alone, so its attestations name `refs/heads/main`.

Not in the build jobs, where the files are made: `id-token: write` is a write, and a job holding one runs no build (*Workflows*, below), so a build job would hand the token to the crates' build scripts. Attesting in the job that attaches says the same -- the statement names the run, and the run built the file in a job that read alone -- with the token where no build is. `subject-checksums` over `SHA256SUMS` was the other way to name the files, and is not taken: the action hashes each file itself from `subject-path`, and `SHA256SUMS` does not list the `.checksum` file. `actions/attest`, which v4 of `attest-build-provenance` wraps and which its README now points new workflows to, is the same code one level down: a later swap is one line a job. An SBOM per release is left out: the whole third-party set is the 16 crates of `tools/deps_check.py`'s `TLS_TREE`, pinned by name and version already.

**Verified against the workflow and the ref that built it.** `gh attestation verify <file> -R fennec-db/fennecdb` alone takes an attestation by any workflow of the repository at any ref: a branch's workflow, or `desktop.yml`'s `attach` vouching for a server tarball. Every verification the docs and the runbook give names `--signer-workflow fennec-db/fennecdb/.github/workflows/release.yml`, `--source-ref refs/tags/vX.Y.Z` and `--deny-self-hosted-runners`; the XCFramework's `swift-binary.yml` and the one ref of its version, the app's `desktop.yml` and `refs/heads/main`; `install.html` gives `SHA256SUMS`'s too, its lines before the app's cut off with `head -n`. RELEASING.md's step 6 is `tools/release-verify.sh vX.Y.Z` (POSIX sh, under dash), which printed `ok` and a count before, the expected count kept by hand. It holds the release's assets to exactly the list `release.yml` and `desktop.yml` attach -- 29, the app's five among them, for a candidate as for a release, and `v1.0.0-rc.1`'s 24, published before a candidate carried the app -- a list `tools/test_release_verify.py` holds to the workflows' matrices, the names their steps and scripts give the files (`windows-zip.sh`, `linux-ffi.sh`, `linux-packages.sh`, `build-aar.sh`, `attach.sh`) and swift-binary's kept artifact; holds a candidate to a pre-release, an X.Y.Z to none and Latest to an X.Y.Z; verifies `SHA256SUMS`'s lines before the app's as `release.yml`'s file at the tag before it reads a sum from it, then holds it to every asset but itself and the `.checksum`, the app's lines after release.yml's; verifies each asset with those flags and the image's three tags each by the digest ghcr.io serves, read anonymously through the registry's API, which the verified statement must name; and once published, each of npm's four packages' `dist.attestations` (SLSA provenance whose workflow is `packages.yml` of this repository, read from the registry's attestations API), `npm audit signatures` over them, and PyPI's PEP 740 attestations of each file, whose publisher must be `packages.yml` of this repository. `npm audit signatures` alone is not a check of provenance: it fails on a registry signature or an attestation that does not verify and passes a package that has none, exit 0. One line an asset, and the first thing missing or wrong ends it non-zero, its last lines naming each check it did not make (the assets a loop had not reached, then every check after), as a stop at the first `FAIL` read as if the rest had passed; but where the app's downloads alone are missing it makes every other check and fails after them, since a release is public from step 4 on and its app waits for `desktop.yml`'s run, hours where GitHub has no Mac to give it, so a candidate would have stood unverified for as long (one `SHA256SUMS` lists and the release lacks was attached and is gone, and fails at once); verified whole, it says whose app the download page links where that is another release's, since nothing else says the pull request that moves it was forgotten; the list is held to every job of `release.yml` that uploads a `dist-*` artifact, which `publish` attaches, a job the test derives no name from failing by its name rather than as an extra asset at a release; its tests run it under stand-ins for `gh`, `npm` and `curl` against a release, a candidate and a draft that verify and each failure -- an attestation missing, by another workflow or at another ref, on a self-hosted runner, of other bytes; an asset missing or beside the list; a sum wrong; the image unattested or attested under another digest; a package without provenance or from another workflow; a PyPI file without attestations -- and each of its guards, undone in a copy, fails a case. 0.2.0's `@fennecdb/web` carries SLSA provenance naming `packages.yml` at `refs/tags/v0.2.0` and its two PyPI files PEP 740 attestations by `packages.yml` in the `pypi` environment, in the forms the script reads; v0.2.0 has no attestation of a file or the image (`gh attestation verify oci://ghcr.io/fennec-db/fennec-server:0.2.0` answers the API's 404). What no check here can prove before a release candidate runs: that GitHub's attestations API takes the statements under these jobs' tokens, that ghcr.io takes the pushed ones beside the manifests, and that every asset verifies; `rc.1`'s step 6 is the first run of all three. The app's attest step, `attach-unsigned`'s, first runs at `v1.0.0-rc.2`, and RELEASING.md's step 6 says what to look at after it; while a candidate had no app it was to be run on v0.2.0 instead, `attach.sh` refusing the rebuilt bytes, which would have shown the attest step alone and never the attach after it. `attach`'s, the signed DMG's, has run at no release, and the job that signs it is not ready for one ([Signing](#studio-desktop)).

**What each check proves, and what none does.** `SHA256SUMS`'s attestation (`release.yml` at `refs/tags/vX.Y.Z`): the tag's own run wrote these names with these digests, so each of `release.yml`'s twenty files and the XCFramework's two zips is the file of that name in that release. A `release.yml` file's own attestation: those bytes are a build of the tag's run, on GitHub's runners (said again of the same bytes, and what a user checking one download reads). The XCFramework's three: those bytes are a build of `swift-binary.yml`'s run on its version's one branch; the two zips belong to the release by `SHA256SUMS`, and the static one's checksum is the tag's `Package.swift`'s, which `apple` held it to; the `.checksum` is in no `SHA256SUMS` line and is bound by its attestation alone. The app's five: those bytes are a build of `desktop.yml` on `main`; their lines are appended after the publish by `attach.sh`, which no run attests, so nothing proves an app file is this version's app rather than another `desktop.yml` build from `main` (the attestation names the run, and the run's `release` input is not among what is verified): the name and the line do, with nothing signed behind them. The image's three: those manifests are the tag's run's, and the tag ghcr.io serves names them now (it may be moved later; `latest` is no part of it). npm's and PyPI's: the package was published by `packages.yml` of this repository, which built it from the tag it was given. None proves the source: an attestation names a commit and a workflow, not that the commit is what the reviewers read or that the code does what it says; none proves a build reproducible -- a rebuild does: a release's Linux and Mac tarballs and their symbols and its Windows zips are the same bytes rebuilt from the tag at any path under any `CARGO_HOME` on the release's Ubuntu 24.04 or Xcode, which ties them to the tag's source for whoever rebuilds them, and the release's own run built each again on other runners and held it to the first before the draft ([crates.md](crates.md#reproducible-builds), the recipe on the install page), and every other file is other bytes; none covers a file a published release went out without (it stays unverifiable, and the next version carries the fix); and none says who could push the ref it names, which is the rulesets' to say (`v*` tags, `main`, `release/*`).

### Asset ceilings

**Every file a release attaches, and every file a registry is sent, is under a ceiling before it is published.** The binaries, the browser module and the native library are held as CI builds them ([benchmarks.md](benchmarks.md#binary-sizes), [browser-module.md](browser-module.md#the-modules-bytes-held), `integrations/ffi-sizes.md`), but what a user downloads is an archive of them made on release day by other steps -- `tar`, `zip`, nfpm, Gradle, `npm pack`, `hdiutil` -- and nothing held the archive: `release.yml`'s one size line was an `echo` of `wc -c`, and `packages.yml` held the Flutter plugin alone. That plugin is what the lack costs: 0.2.0's went to pub.dev at 34 514 079 bytes, its library packed under two directories and three times in each ([Flutter plugin](#flutter-plugin)), where main's is 13 809 812, and a registry keeps a version for good, as a published release keeps its assets. `tools/size-budgets.json`'s `assets` gives a pattern to each of the 27 sized files a release attaches -- `release.yml`'s 20, six of them [the binaries' symbols](crates.md#stripping-and-debug-info), and the XCFramework's two zips (`release`), the app's five (`desktop`); `SHA256SUMS` and the `.checksum` are sums, listed apart -- and to each file of the ten registry packages, PyPI's in two, and `tools/size_check.py` holds a file to the ceiling of its pattern where it is in hand, before the step that publishes it:

| group | held in | by whose ceilings |
|---|---|---|
| `release` | `release.yml`'s `sizes`, over the files `publish` will gather; `publish` and `image-push` wait for it. Twelve of the twenty-two in the six `ci.yml` jobs that pack them too, each over what it packed | the run's own commit's: the tag's tree in the tag's own run, a pull request's in CI |
| `desktop` | `desktop.yml`'s `app` and `other-systems`, each over the download it made, before it is kept for the attach jobs | the checkout's: main's at a release, a pull request's on a change to the app |
| `pypi`, `npm` | `integrations/packages.sh`, once it has packed, installed and used them | the tree's: CI's `integrations` job on every change, `packages.yml`'s `build` at a release |
| `nuget` | `integrations/dotnet/package.sh`, as it packs | the same two |
| `maven`, `pub` | `packages.yml`'s `maven` and `pub`, before the upload | the workflow's own commit's |

**A ceiling is a measurement, scaled by the figure it moves with, and a tenth of room.** A ceiling written as a number is a release behind by the next tag: `fennec` and `fennec-server` (x86_64 musl) were 13 026 624 bytes together in 0.2.0's tarball and are 13 858 592 at 7477c513, 25 days on (+6.39%), and were 8 337 344 in 0.1.12's (+56% to 0.2.0, TLS among it). And the tag's own run is where a stale ceiling cannot be raised: a tag is never moved, and a dispatch from a branch attaches its files unattested ([Provenance](#provenance)), so a correct release stopped by a ceiling nobody rewrote would cost a version number. So an entry whose bytes are made of something CI already holds on every change names that figure (`with`) and what it was when the file was measured (`at`), and the check scales the measurement by how far the figure has moved since: `binaries`, what `fennec` and `fennec-server` measure in the same file; `module`, the browser module and the client, gzip; `library`, `integrations/ffi-sizes.md`'s nine rows. The pull request that grows a binary rewrites its budget, as it always has, and the ten archives made of it, and the six of its symbols, follow with no line of theirs touched. The eight archives of the binaries 0.1.12 attached, scaled so to 0.2.0, against what 0.2.0 attached (`gh release view <tag> --json assets` for the sizes, each release's x86_64 Linux tarball read for the figure):

| archive | 0.1.12 | scaled by +56.24% | 0.2.0 | the asset over it |
|---|---|---|---|---|
| `-x86_64-unknown-linux-musl.tar.gz` | 4 082 434 | 6 378 570 | 6 448 843 | +1.10% |
| `-aarch64-unknown-linux-musl.tar.gz` | 3 781 800 | 5 908 847 | 5 985 383 | +1.30% |
| `-aarch64-apple-darwin.tar.gz` | 3 572 591 | 5 581 969 | 5 669 088 | +1.56% |
| `-x86_64-apple-darwin.tar.gz` | 3 868 049 | 6 043 606 | 6 128 615 | +1.41% |
| `_amd64.deb` | 4 135 560 | 6 461 576 | 6 534 736 | +1.13% |
| `_arm64.deb` | 3 900 670 | 6 094 574 | 6 167 040 | +1.19% |
| `.x86_64.rpm` | 4 251 397 | 6 642 565 | 6 711 060 | +1.03% |
| `.aarch64.rpm` | 3 976 327 | 6 212 784 | 6 287 021 | +1.19% |

One figure, x86_64 musl's, stood in for six targets across the largest growth the binaries have had, and what it missed, how the new bytes compress and how each target's grew beside x86_64's, is 1.0 to 1.6%. The room is a tenth, six times that, and under anything a wrong archive is -- the plugin above was 2.5 times itself -- and never under 16 KiB: a tenth of `@fennecdb/react`'s 3 457 bytes is one hook's worth, and what goes wrong with a package of sources is megabytes (`node_modules`, a build directory, the module packed into a package that imports it). Rounded up to a thousand bytes, in fractions (a float's tenth of 900 000 is a hair over 90 000, and a thousand bytes more of ceiling). An entry that moves with no figure -- the app's downloads, whose bytes are mostly Electrobun's runtime, and the packages of sources -- stands where it was measured.

What was measured, and where. The ten archives of the binaries are 0.2.0's own (`gh release download v0.2.0`, each file held to its line of `SHA256SUMS`). What main builds was taken from main where a run keeps it: the AAR, the C library's two tarballs and the XCFramework's two zips from CI's artifacts at 7477c513 (`gh run download 47645265065`), the app's five from `desktop.yml`'s run at 61d82946 (`gh run download 47588473666`: the Mac's with that checkout's server, the others with 0.2.0's, as a run that names no release bundles them), the Flutter plugin from the same CI run's summary. The web bundle, npm's four, PyPI's two, NuGet's and pub.dev's `fennecdb` were packed from 7477c513's tree on macOS arm64 by the commands their workflows run (`make wasm`, then `release.yml`'s `tar -czf`, `npm pack`, `python -m build`, `dotnet pack`, `dart pub publish --to-archive`), nothing published. Maven Central's jar is not built without Gradle's plugins and a signing key: 0.2.0's file there is 328 961 bytes, and scaled by the AAR's `classes.jar` (329 718 then, 337 059 at 7477c513) it is 336 285.

| file | 0.2.0 | measured for main | ceiling at 7477c513 |
|---|---|---|---|
| `fennec-v*-x86_64-unknown-linux-musl.tar.gz` | 6 448 843 | 0.2.0's, `binaries` at +6.39% | 7 547 000 |
| `fennec-v*-aarch64-unknown-linux-musl.tar.gz` | 5 985 383 | the same | 7 005 000 |
| `fennec-v*-aarch64-apple-darwin.tar.gz` | 5 669 088 | the same | 6 635 000 |
| `fennec-v*-x86_64-apple-darwin.tar.gz` | 6 128 615 | the same | 7 173 000 |
| `fennec-v*-x86_64-pc-windows-msvc.zip` | 6 327 888 | the same | 7 406 000 |
| `fennec-v*-aarch64-pc-windows-msvc.zip` | 5 923 895 | the same | 6 933 000 |
| `fennecdb_*_amd64.deb` | 6 534 736 | the same | 7 648 000 |
| `fennecdb_*_arm64.deb` | 6 167 040 | the same | 7 217 000 |
| `fennecdb-*.x86_64.rpm` | 6 711 060 | the same | 7 854 000 |
| `fennecdb-*.aarch64.rpm` | 6 287 021 | the same | 7 358 000 |
| `fennec-ffi-v*-x86_64-unknown-linux-gnu.tar.gz` | none | 4 560 170 (`library`) | 5 017 000 |
| `fennec-ffi-v*-aarch64-unknown-linux-gnu.tar.gz` | none | 4 322 890 (`library`) | 4 756 000 |
| `fennec-web-v*.tar.gz` | 540 102 | 578 236 (`module`) | 637 000 |
| `fennecdb-android-*.aar` | 5 068 169 | 5 331 266 (`library`) | 5 865 000 |
| `FennecFFI.xcframework.zip` | 15 811 797 | 16 958 766 (`library`) | 18 655 000 |
| `FennecFFIDynamic.xcframework.zip` | 7 979 521 | 11 843 180 (`library`; the Mac's library beside the frameworks since) | 13 028 000 |
| `fennec-studio-*macos-arm64.dmg` | 24 203 340 | 24 570 305 | 27 028 000 |
| `fennec-studio-*windows-x64.zip` | 49 275 641 | 49 403 109 | 54 344 000 |
| `fennec-studio-*windows-arm64.zip` | 45 047 176 | 45 173 991 | 49 692 000 |
| `fennec-studio-*linux-x64.tar.xz` | 36 719 864 | 36 606 580 | 40 268 000 |
| `fennec-studio-*linux-arm64.tar.xz` | 33 268 536 | 33 532 136 | 36 886 000 |
| PyPI `fennecdb`, the wheel | 56 518 | 57 246 | 74 000 |
| PyPI `fennecdb`, the sdist | 84 884 | 86 123 | 103 000 |
| `@fennecdb/web` | 555 525 | 581 997 (`module`) | 641 000 |
| `@fennecdb/react` | 3 446 | 3 457 | 20 000 |
| `@fennecdb/cloudflare` | 22 179 | 22 245 | 39 000 |
| `@fennecdb/langchain` | 4 643 | 4 631 | 22 000 |
| NuGet `FennecDb` | 97 643 pushed (nuget.org serves 110 734, the repository's signature added) | 97 310 | 114 000 |
| Maven `fennecdb`, the jar | 328 961 | 336 285, scaled | 370 000 |
| Maven `fennecdb-android`, the AAR | 5 068 169 | 5 331 266 (`library`) | 5 865 000 |
| pub.dev `fennecdb` | 98 212 | 102 807 | 120 000 |
| pub.dev `fennecdb_flutter` | 34 514 079 | 13 809 812 | 14 900 000, its own check's |

0.2.0's columns are the release's assets, `packages.yml`'s artifacts of its run (42960475885: the wheel, the sdist, npm's four, the `.nupkg`) and the registries' own answers for the rest (`repo1.maven.org`'s `Content-Length`, pub.dev's archive). The Flutter plugin keeps the one ceiling it had, `tools/flutter_archive_check.py`'s `LIMIT_PACKED`, which CI's Flutter job holds on every change with the archive's layout: its entry names that figure (`ceiling`, `held`), and `tools/test_size_check.py` holds the two to each other, so the plugin has not two ceilings to raise.

**A binary that shrank where its archive did not.** The studio's files went into `fennec-server` as the gzip its build makes ([http.md](http.md#the-studios-files-as-gzip), #767), and `binaries` went from 13 858 592 to 13 666 080, +4.91% over 0.2.0's where the table has +6.39%: the ten archives' ceilings came down by 92 000 to 109 000 bytes each -- x86_64 musl's tarball to 7 442 000, the Windows zips to 7 303 000 and 6 837 000 -- and no other entry's moved. It is the first move of the figure its archives do not follow. What the binary lost was text it held raw, which an archive's own gzip packed about as the build packs it now, and what it gained, an inflater and bytes packed already, an archive packs no further. macOS arm64's tarball, packed by `release.yml`'s lines from both trees' builds on one Mac (the size report's, stripped by `strip -x`), went from 6 063 911 bytes at 39b1924c to 6 080 124, 16 213 more, while `fennec-server` inside it went from 7 405 488 to 7 157 952: 2.2% over what the scaling gives where it was 0.5%, and 7.1% under its ceiling of 6 543 000 where it was 8.6% under 6 635 000. The Windows zips CI packs went the same way: 6 721 489 and 6 317 079 bytes at eb559e7d, they are 6 740 759 and 6 335 094 with the studio's files as gzip (#767's run 47668484921, at c27a60fe; the merged tree's, 47674323520 at 42474eee, packed 6 740 759 and 6 335 095), 19 270 and 18 015 more: 1.5% and 1.9% over what the scaling gives where they were 0.16% under and 0.24% over, and 7.7% and 7.3% under their ceilings where they were 9.2% and 8.9%. So the scaling errs here on the side that stops a release, never the side that passes a wrong archive, by under two points of the tenth, and no entry is rewritten for it; a second change of the kind would take as much again. `python3 tools/size_check.py --ceilings` prints the ceilings of the tree it is run in.

**Six archives more, and one a third smaller.** The binaries' symbols are a release's assets since #773 ([crates.md](crates.md#stripping-and-debug-info)): six entries of `release`, `fennec-v*-<target>-symbols.tar.xz`, each measured where a run packed it -- CI's at e08a08c9 (run 47683423266) for five of them, aarch64 Linux's in an alpine container, no CI job building that target -- and moving with `binaries` from 13 666 080. Their ceilings are 1 408 000 and 1 289 000 (Linux, x86_64 and aarch64), 280 000 and 219 000 (the Macs, Apple silicon and Intel) and 1 119 000 and 1 157 000 (Windows). The same change strips the static XCFramework's libraries of the standard library's DWARF: CI's zip went from 16 958 766 bytes to 11 598 575, its entry's `measured` was written again, and its ceiling is 12 759 000 where the table above has 18 655 000. No other entry's moved.

**What stops a run, and what does not.** A file past its ceiling does, by its name, its bytes and the ceiling, with what to write where the bytes are meant. A file matching no pattern does not: a new artifact on release day is no error, and it is printed as unheld in the run's summary, apart from the checksums, so that the list is short enough to be read. A pattern matching no file does, where the run has its group whole: the patterns are the names the tree's own workflows give their files -- `tools/test_size_check.py` holds them, one asset a pattern, to the list `tools/release-verify.sh --assets` prints, which `tools/test_release_verify.py` derives from the workflows -- so a pattern with no file is a file missing from what is about to be published, or one renamed past its ceiling and sitting among the unheld; said only in a green run's log, the ceiling would be lost in silence. Where a run has part of a group (`--some`: a desktop job makes one download of five, a job of CI's one or two archives of twenty-two, a branch's dispatch of `release.yml` builds an older tag's fewer files) a pattern with no file stops nothing, and a run that holds no file at all fails for the same reason. It said nothing there either, so a branch that names an archive differently would pass its dispatch for a tag with the file among the unheld and nothing naming the ceiling it had lost (#765's review found it by reading; no run has done it). So where a file given matches no pattern, the summary says under the unheld, for each group, the patterns that hold no file (`lost`), one of which the file may have been renamed from: `` `release`: 22 files given, none held by `fennec-web-v*.tar.gz` ``. A line a group, and only beside an unheld file: a line a pattern, or the line whenever a pattern has no file, would be four patterns in every desktop job and twenty or twenty-one in each of CI's that the job was never to make, and what every green run prints is not read in the run where it matters. A run whose files are all held prints what it did before. `sizes`'s two lines are read out of `release.yml` by `tools/test_size_check.py` and run as they are spelled over a release's files: the tag's own run holds them whole and by `release`'s patterns alone, the app's and the registries' finding no file there, and only a branch's dispatch takes the group in part. A file two patterns match is held to both: neither entry is passed over, the lower ceiling is the one it meets, and the test above keeps the repository's own patterns apart.

**Why a job of its own in `release.yml`.** The files are all in hand in `publish`, which holds the repository's write and so runs only what `tools/workflow_check.py` lists ([Workflows](#workflows)): a step there would have put a Python script into `WRITE_SCRIPTS`, read from then on as part of what a job with a write runs. `sizes` reads alone and gathers the same artifacts, one short job more; `publish` needs it, and so does `image-push`, which before pushed each architecture's image whatever became of the release: a run stopped at `sizes` has drafted nothing, tagged no Go module and pushed no image. A check in each build job, beside the `wc -c` it replaces, would see one job's files and could not say that a pattern found none. The app's are held in the jobs that make them and not in `attach-unsigned`, which writes: there a pull request that changes the app meets its ceiling on the change, on all five systems, and main's scheduled run holds them twice a week.

**Rejected: ceilings as numbers, rewritten when CI says so.** The fmt job could have held each archive's number to the binaries' and failed a pull request once the room ran low, as it holds a budget. A pull request that grows a binary would then, whenever the room ran out under it, rewrite ten ceilings of archives it never built, and two such in the merge queue would conflict on them. **Ceilings from 0.2.0's bytes alone**: a tenth over 0.2.0's x86_64 tarball is 7 093 727, and the same archive of main's binaries is about 6 860 710 by the scaling above, 3.3% under it: room the binaries' growth of the last 25 days takes in 13. **Holding the bundle Maven Central is sent**: one zip of both components, their sources, Javadoc and signatures, whose size says less of either than the jar's and the AAR's own.

**What is held by a pull request's CI, and what at the release alone.** PyPI's, npm's and NuGet's files are packed and held by CI's `integrations` job on every change, and the Flutter plugin by its own job, so none of those can meet its ceiling first at a release. Of the twenty-two files of `release`, twelve are held on every change too and ten in `sizes` alone. What CI holds of all twenty-two on every change is the figure each moves with -- the binaries' budgets, the module's, `integrations/ffi-sizes.md` within 1% in the mobile jobs -- so growth of what an archive is made of never meets a ceiling; a file added to the archive itself moves no figure, and where no job packs the archive before a tag it is met first in the tag's run, where the remedy is the next tag (a candidate's number, where a candidate comes first). CI packs twelve of the twenty-two on every change as a release packs them: `windows (release zip)`'s two zips and, from the same builds, their two archives of symbols; `linux (C library)`'s two tarballs; x86_64 Linux's symbols in `build` and the two Macs' in `symbols (macOS)`; the mobile jobs' AAR and the XCFramework's two zips. It printed their bytes under no ceiling (the seven that are not symbols: #765, whose review found it). Each of the six jobs now runs `size_check.py --of release --some` in a step after its packing step, over what that step wrote -- the folder its script packs into (`dist`, `dist-mobile`, the build job's `$RUNNER_TEMP/dist`), and the XCFramework's two zips by their names, since given their folder one renamed would pass unheld beside the other, held -- its table in the job's summary: a file added to one of the twelve meets the ceiling in the pull request that adds it, which writes the measurement again there. No job is new and none builds more, the step reading the sizes of files its job had made; none of the six is a perf job. Two of the folders hold two archives each since the symbols, the Windows job's (a zip and its symbols) and `symbols (macOS)`'s (both Macs'), under names that carry the version and the target: one of the two renamed passes its step unheld beside the other, the line under the unheld naming the pattern it left, and what stops that pull request is the fmt job, where `tools/test_release_verify.py` holds `tools/windows-zip.sh` and `tools/symbols.sh` to the names, and the tag's own run after it. The zip under another name stops its own job too, a step later: `tools/windows-zip-check.ps1` takes a zip by the release's name alone; the symbols' archives nothing in theirs. And `symbols (macOS)` is a job nothing waits for ([conventions.md](conventions.md#reruns), the jobs left out of the required checks): a Mac's symbols past their ceiling are a red job a pull request can merge past, and `sizes` holds them at the tag. `tools/test_size_check.py` reads the six lines out of `ci.yml`, each held to be the whole of a step of the job that packs its files, with no `if` and no `continue-on-error` on the step or the job -- three of the six are given `dist` and no more, and a line moved to another job, skipped or passed over reads as it did and holds nothing -- and runs each as spelled over files of the names CI gave (run 47655044432, at 74d01f66; the symbols' from #773's run 47702747611, at b997d143), each of them an asset of `release-verify.sh --assets`'s list: twelve rows by twelve patterns, one a byte past its ceiling stopping its job, and so does a folder's one archive under another name, or an XCFramework zip. At eb559e7d (run 47652180064) the zips were 6 721 489 and 6 317 079 bytes, 0.16% under and 0.24% over what the scaling gives from 0.2.0's (two more targets it was tried on, at main), the tarballs 4 560 123 and 4 322 892, the AAR 5 331 266, the XCFramework's 16 958 766 and 11 843 180, each 8.9% to 9.2% under its ceiling of that commit. At b997d143 (run 47702747611) the zips were 6 740 757 and 6 335 092 and their symbols 1 010 384 and 1 051 184, the tarballs 4 559 472 and 4 322 905, Linux's symbols 1 279 940 and the Macs' 254 212 and 198 776, the AAR 5 331 266, the XCFramework's 11 598 572, stripped, and 11 843 180: files of those sizes pass the six lines as `ci.yml` spells them, the zips 7.7% and 7.3% under their ceilings and the other ten 9.1% to 9.7%. A PDB is not the same bytes twice, and a ceiling's tenth is over it: x86_64 Windows' symbols packed to 1 017 180, 1 011 964, 1 005 668 and 1 010 384 bytes in #773's four runs, 1.1% apart, the entry's `measured` the largest of them; Linux's and the Macs' were the same bytes each time. The other ten -- the four tarballs, the `.deb`s and `.rpm`s, the web bundle, and aarch64 Linux's symbols, a target no CI job builds -- are packed at a release alone, and a file added to one of those is still met first at a tag. The jar and pub.dev's `fennecdb` are packed by no CI job: theirs is met at `packages.yml`, after the release is published, which is why that workflow reads the ceilings of its own commit -- a pull request raises one on main, and `gh workflow run packages.yml --ref main -f tag=vX.Y.Z` sends the packages again. That dispatch does not lift the plugin's: `pub` holds its archive by the tag's own `tools/flutter_archive_check.py` as well, after `fennecdb` has been published, so a plugin past its limit at a release takes the next version, which is why CI packs and holds it on every change. The app's are met on main before a release, and at one by a dispatch from main. Not held at all: the image (its binary is, within 1% of `fennec-server`'s figure, [benchmarks.md](benchmarks.md#binary-sizes)), a DMG the `sign` job would make once there is a Developer ID (today's is the unsigned one, which is held), and Homebrew's formula and the Go module, which are no archive.

**The Download page's figures of the app.** `site/content/download.html` quotes three of the five downloads in MB -- the DMG in three places, the x64 Windows zip and the x64 Linux tarball; the arm64 zip and tarball are linked with no figure, and none was added -- each written by hand from a release's assets, under no claim. `site/build.py` holds each to its `desktop` entry's `measured` (`app_facts`, five claims): in MB of 10^6 bytes, the site's MB, as the image's figure is ([benchmarks.md](benchmarks.md#binary-sizes)), and by the judge every size the site quotes meets (`size_drifted`), under which a whole MB is held within one of the measurement. The page says 24, 49 and 37 MB. The entries are 24 570 305, 49 403 109 and 36 606 580 bytes (`desktop.yml`'s at 61d82946), and 0.2.0's files, which the page's links download until the next release, 24 203 340, 49 275 641 and 36 719 864 (`gh release view v0.2.0 --json assets`): the figures are right of both, and the page is as it was. Each of the five moved by 2 MB, up and down, fails the build by its line (`download.html:56: says 51 MB, it is 49.40 MB`), and so does an entry's `measured` written more than 1 MB from the page's figure, in the pull request that writes it. The plan's item this closes (B12) asked for `desktop.yml` to fail past round numbers; what holds a download there is its measurement and a tenth, as every asset's, and neither set was changed for the other:

| download | measured | the plan's ceiling | the ceiling held (`size_check.py --ceilings`) |
|---|---:|---:|---:|
| the Mac's DMG | 24 570 305 | 26 MB (+5.8%) | 27 028 000 |
| Windows x64's zip | 49 403 109 | 52 MB (+5.3%) | 54 344 000 |
| Windows arm64's zip | 45 173 991 | 48 MB (+6.3%) | 49 692 000 |
| Linux x64's tarball | 36 606 580 | 39 MB (+6.5%) | 40 268 000 |
| Linux arm64's tarball | 33 532 136 | 35.5 MB (+5.9%) | 36 886 000 |

## Workflows

**A workflow runs actions pinned by commit, and a job that writes builds nothing.** An action is code from another repository that runs with this one's token and secrets, and what a `uses:` names by a tag or a branch is whatever its owner -- or whoever takes their account -- points that name at next: in March 2025 every tag of `tj-actions/changed-files` was moved to a commit that printed the runners' secrets into public logs, and each workflow naming it by tag ran it. So every `uses:` in `.github/workflows/` names a 40-hex commit, with the tag it was taken from in a comment: `actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1`. The pins were taken from the commits CI was already running: each tag resolved with `gh api repos/<owner>/<repo>/git/ref/tags/<tag>` (an annotated tag through `git/tags/<sha>` to its commit), and the comment is the most specific tag at that commit, X.Y.Z, since Dependabot rewrites a pin's comment only where it names that tag -- a `# v7` stays `# v7` over a pin it moved to v8 -- so the check refuses a `# v7` or a `# v7.0`; `MAJOR_TAGS` would let off an action that publishes no X.Y.Z tag, with its reason, and lists none. 137 `uses:` of eleven actions in nine workflows when this was turned (main had 131 before the image and swift-binary jobs were split and the two `image-latest` jobs took their script by a sparse checkout); 207 of twelve in fifteen once main's of 2026-11-15 was merged in (213 of thirteen with `actions/attest-build-provenance`, *Provenance* above, and the two sparse checkouts of `tools/release-latest.sh`; 217 with the architectures' attestations in `manifest` and `swift-binary.yml`'s download and attestation of its XCFramework), its new workflows (`audit`, `chaos`, `coverage`, `fuzz`, `model`, `perf-holdout`), its new jobs and the cache's `restore` and `save` steps pinned the same way, and `actions/setup-java` moved to the commit its `v6` names now, v6.3.0, which main ran. Two moved when this was turned: `site.yml` took the `checkout` and `cache` every other workflow ran (v4 to v7.0.1 and v6.1.0; `site-lighthouse.yml` runs the same steps under them on each pull request), and `pypa/gh-action-pypi-publish` was named by its branch `release/v1`, whose tip is v1.14.3's commit (that action runs the image ghcr.io holds under the ref it was given, and holds one under the pinned commit's name). `.github/dependabot.yml` keeps them current: once a month, minor and patch releases together in one pull request, a major alone. A local action (`./...`) is the commit's own; a `docker://` image would be pinned by its digest. The repository's Actions setting `sha_pinning_required` makes GitHub refuse an unpinned `uses:` itself, a pull request's workflows among them -- and a composite action's own steps too: a pinned action whose `action.yml` names another by its tag fails the job under it (tried on 2026-11-02 by [Classmethod](https://dev.classmethod.jp/en/articles/github-actions-require-sha-pinning/), where a local action and a `docker://` image by tag passed). So a pin holds only where what the action runs is pinned as well, and each action's `action.yml` at its pinned commit was read: the eight of `actions/` (`cache`'s `restore` and `save` among them), `gradle/actions/setup-gradle`, `NuGet/login` and `cloudflare/wrangler-action` are JavaScript actions (`runs: using: node24`), which name no other; `pypa/gh-action-pypi-publish` is composite, its steps naming `actions/setup-python` by commit (`# v6.2.0`) and a local action it writes, which runs its image under the pinned commit's name; `subosito/flutter-action` was composite and ran `actions/cache@v5` by its tag, which would have failed the jobs that ran it (`mobile-android`, then `mobile-apple`, now `flutter-plugin`, and `pub`) once the setting is on, `cache: false` or not. It is gone. `tools/install-flutter.sh` takes Flutter's own archive in its place: the one Flutter's list of its releases (`releases_linux.json`, `releases_macos.json`, whose URL the workflow names) gives for the version, the runner's system and its processor, held to the sum that list gives it and to the sum the workflow writes beside the version, so a list or a download that is not what was looked at is refused and a raise is the version and its sum, made on purpose. Then the SDK unpacked is held to the version Flutter reports (`flutter --version --machine`'s `frameworkVersion`, the JSON read past any notice a first run prints before it), not to the list's word for it. An SDK already in the directory was taken as it stood while a cache kept one there; nothing caches it now, so one there is refused, never taken unchecked. The 3.50.0 archives for Linux x64 and macOS arm64 were fetched once and their SHA-256s found to be the list's. The SDK goes where the action put it on `PATH` (`flutter/bin`, then its Dart's `bin`, `FLUTTER_ROOT` set), so `make dart-test`, `flutter build` and `flutter pub publish` run as they did. No job caches it: ci.yml's `mobile-android` and `flutter-plugin` kept it with `actions/cache` by its version and system, as the action's `cache: true` had, until main dropped the Flutter caches (an entry of 1.6 and 2.0 GiB saving 16 and 28 s of a download, [conventions](conventions.md)), and packages.yml's `pub`, which publishes, takes nothing another run wrote; each fetches the archive every run. `pub`'s installer is the workflow's own commit's (a dispatch for a tag from before it has none), as `homebrew`'s files are. The check here names an unpinned line first, in CI's fmt job, but reads no action's `action.yml`: a new action's is read before it is pinned.

Every workflow says `permissions:` at its top, `contents: read` in all nineteen, so a job that names none reads and nothing more, whatever the repository's default (read today; a default is a setting, and a setting changes without a pull request). Where a workflow says none, the check names each job that names none either, by its file and its name, besides the workflow: that job runs with the default token, write on a repository whose default is write. Main before this had two such workflows, `ci.yml` (24 jobs) and `site.yml` (`deploy`), and `release.yml` said `contents: write` and `packages: write` at its top, which its `wasm`, `apple`, `android`, `image`, `manifest` and `publish` took, the first four building under it; each job of the nineteen now runs with `contents: read` from its workflow's top or declares its own, and a job declares a write only where it attaches to a release, attests, opens a pull request, publishes or moves a "newest" pointer (the list below). A job widens only what it uses: `release.yml`'s `publish` writes contents (the release, the Go module's tag), its `image-push`, `manifest` and `image-latest` packages, and `publish` and `manifest` take `id-token: write` and `attestations: write` to attest what they publish (*Provenance*, above); `packages.yml`'s `pypi`, `npm` and `nuget` take `id-token: write` for the registries' trusted publishing (`npm` reads contents too, the release list its dist-tag is decided by), its `image-latest` writes packages and its `github-latest` contents, GitHub's Latest; `swift-binary.yml`'s `pull-request` writes contents and pull requests, and attests the XCFramework as `publish` does; `desktop.yml`'s `attach` and `attach-unsigned` write contents, and attest as `publish` does; the power-cut rigs' `vm` jobs and `release.yml`'s `apple` read actions, an artifact taken through the API (the job beside's, swift-binary.yml's run's).

A job that writes builds nothing. A build runs code from outside the repository -- the crates' build scripts (`ring`, `cc`), Gradle's and SwiftPM's plugins, npm's install scripts, a Dockerfile's steps -- and a token in reach of it is that code's to use: a write token left in `.git/config` by a checkout, or handed to `docker login`, outlives the step that wanted it. So a build runs in a job that reads alone, its checkout keeping no token (`persist-credentials: false`), and hands what it made to the job that writes as an artifact. `release.yml` did this for `binaries`, `windows` and `linux-packages`; its `wasm` and `android` built, and `apple` read another run's artifact, under the workflow's `contents: write` and `packages: write`, and now each reads alone. Its image was one job per architecture that logged in to ghcr.io and then built; it is three now. `image` builds each architecture's on a runner of its own, runs it (`tools/image-check.sh`: `--version` through its entry point, held to the tag's version; then the server as its own CMD starts it, on `0.0.0.0:8080` with `/data`, given a throwaway token of 32 random bytes, until its own HEALTHCHECK -- `fennec-server --ping`, `GET /_health` -- turns it healthy, bounded by the check's start period and its three retries; an image with no HEALTHCHECK, a container that stops or one that turns unhealthy fails at once, with its log) and keeps it as the file `docker save` writes, for a day. Its `org.opencontainers.image.revision` is the commit checked out, the tag's, and not `github.sha`, which on a dispatch is the branch's. The script is the workflow's own commit's, as `linux-packages`'s files are, so a dispatch for a tag from before it checks that tag's image too, and CI's Grafana job runs it on every change on the image its compose builds from the same Dockerfile, so a tag meets no step here CI has not run. `image-push`, which holds `packages: write` and nothing else, loads both, holds each to the platform its tag names (`linux/amd64`, `linux/arm64`), and pushes `<version>-amd64` and `<version>-arm64`. It runs on `ubuntu-24.04`, the Docker that built and saved them (28, its classic image store), and not `ubuntu-latest`: that is Ubuntu 26.04 now, whose Docker 29 keeps images in containerd's store and pushes one it loaded from `docker save`'s file as it stored it, under an OCI manifest naming uncompressed layers -- 8.18 MB an architecture, where v0.2.0's Docker v2 manifest names 4.08 MB of gzip layers. So the push takes a Docker whose store is the classic one and no other (`docker info`'s `Driver`, `overlay2`): containerd's reads `overlayfs`, as this Mac's Docker 29.2.1 does, and is refused, and so is a store not yet seen, where looking for containerd's name would have let it by. Each tag is read back from ghcr.io after (`docker buildx imagetools inspect --raw`) and held to v0.2.0's media types: one platform's Docker v2 manifest, a Docker image config, every layer gzip. `manifest` joins them into `<version>`, on `ubuntu-24.04` too, and holds the list to v0.2.0's: a Docker manifest list of two Docker v2 manifests, linux/amd64 and linux/arm64, each the one its arch tag names. Should 24.04's Docker move to containerd's store as well, the release stops there and says why, instead of shipping an image twice the size in another format. Both checks pass on v0.2.0's own tags, and refuse an OCI manifest of uncompressed layers, a Docker manifest with one, an OCI index, a list carrying a third manifest and one naming another digest. `manifest` runs only once `publish` has drafted the release, which follows every job that builds its files: it waited for the images alone, so the multi-arch tag could name the image of a release whose binaries had failed. `latest` is no longer moved there. A tag's run cannot know whether a newer release is out, and a draft is no release yet, so `latest` moves once the release is published, as the Homebrew tap follows it: never to a draft or a pre-release (a `1.0.0-rc.N` would hand every pull naming no tag a release candidate), and never to any version but the newest published release's (`sort -V` over `gh release list` and the version itself, which a list read just after the publish may not hold yet: left out, a lagging list kept `latest` where it was and the job green), so a dispatch for an old tag, or two releases published close together and finished out of order, cannot move it back. `tools/image-latest.sh` moves it, and two jobs run it: `packages.yml`'s `image-latest` once the release is published, and `release.yml`'s own `image-latest` once `manifest` has made `<version>`, so whichever runs second moves it. Both jobs' tokens read alone (`contents: read`), and a token that reads sees no draft: the script asked `gh release view`, which looks a draft up in the release list, where such a token finds none, so at every tag's push `release.yml`'s job, whose release is still `publish`'s draft, read "release not found" and failed (astral-sh/setup-uv met the same, and widened its job's token to `contents: write` in its #860). Rather than widen the token, it asks the API for the release by its tag now (`gh api repos/<repo>/releases/tags/<tag>`), which answers a published release alone and a draft with a 404 whatever the token: that 404 says the release is not published yet and ends the run green, `packages.yml`'s run moving `latest` once it is, and any other error fails. So does any error of the registry but a tag's not found (`<ref>: not found`), where every error was read as a list not made yet, which after a move ended the run green with `latest` behind a newer release. `publish` drafts the release before `<version>` exists, and a release published while an image job had failed finds no list: `packages.yml`'s job fails saying so -- it read an empty digest before, with no `pipefail`, and failed on the copy with nothing said -- and the failed jobs of the tag's `release.yml` run, re-run, move `latest` once `manifest` has made the list, where nothing moved it before -- not a new run, which would build the images again and push the arch tags under new digests, and nothing at all where the release was published while `manifest` was still running; RELEASING.md asks for `image (manifest)` green before the publish. The two jobs share one concurrency group a version, never cancelling one under way: a group's pending job is cancelled by the next one queued, so one group for every version let an old tag's dispatch cancel a newer release's pending move, and the move is a job of its own in `release.yml`, not a step of `manifest`'s, so that a queued move never cancels the job that makes `<version>`. Two versions' runs may then run at once, so after a move the script reads the release list again, and a release published meanwhile -- whose own run may have moved `latest` before this one's move -- gets it back from its list, where that exists. That run may move `latest` between this one's create and its read-back, too: the read-back takes a newer published release's list as held, that run having put it there, and fails on any other. It copies `<version>`'s list -- from one list `imagetools create` writes the same bytes, as a dry run on v0.2.0 shows (683 bytes, its own digest) -- holds `latest` to that digest after, and writes nothing where `latest` names it already. It is POSIX sh, as the other scripts here are, which has no `pipefail`: each command whose failure matters runs in a substitution of its own. `tools/test_image_latest.py` holds it to each case against stand-ins for `gh` and `docker` keeping releases and a registry in a folder and answering as those do -- a draft a 404 by its tag, the release list by the flags it is given, a registry's not found and its other errors apart -- under dash, the runners' `sh`, in CI's fmt job. The tags and the lists are the ones the single job pushed; what changed is when: neither architecture's tag is pushed unless both built and ran, where the arm64 build failing used to leave `-amd64` alone on ghcr.io, `<version>` moves only with a release whose every file was made, and `latest` only with the newest published one. The published 0.2.0 image passes `tools/image-check.sh` in 6 s, healthy at the HEALTHCHECK's first probe; a CMD the server refuses fails it in under a second. `swift-binary.yml` built the XCFramework, ran the Swift tests and opened the pull request in one job holding `contents: write` and `pull-requests: write`; the build now reads alone and hands the zip's checksum to `pull-request` as a job output, which reaches `set-binary.sh` in the environment, never spliced into the script, and which that script takes as 64 hex digits alone. The run's name and its artifact are as before, so `release.yml`'s `apple` finds it the same way.

A job that reads a stored secret names its environment. A repository secret is read by any workflow of any branch: a dispatch of a branch's `site.yml` deployed that branch with the Cloudflare token. An environment's secret is read only by a job naming the environment, and only where its rules let the run: its deployment branches and tags, its reviewers. `packages.yml`'s registries and `desktop.yml`'s `sign` name theirs (`pypi`, `npm`, `nuget`, `maven`, `pub`, `homebrew`, `desktop-signing`). A job naming its environment reads a repository secret of the same name too, so the workflows name the environments first and the secrets move after, with nothing to change here: the Maven Central, signing, pub.dev and NuGet secrets still in the repository's own move into `maven`, `pub` and `nuget` (RELEASING.md), each environment limited to `main` and, where a release runs it, `v*` tags (a `release` event's ref is its tag). `site.yml`'s `deploy` names none yet: an environment a job names that does not exist, GitHub creates at the job's next run, with no rules -- a settings change, made by a merge, that no one reviewed as one. So the owner creates `site` first, limited to `main`; then the job names it again (`environment: { name: site, url: https://fennecdb.com }`) and the Cloudflare secrets move into it. Until then `REPOSITORY_SECRETS`, the check's list of a job let off with its reason, holds it: "until the owner creates a main-only site environment". An entry for a job that no longer needs it -- `deploy` naming its environment again --, for a job that is gone, or for a workflow that is gone or was renamed is a finding itself, so the list cannot outlive its reasons and let off whatever next takes the name; so is an action in `MAJOR_TAGS` no pin names by its major alone, and a script in `WRITE_SCRIPTS` no job that writes runs. Those that look across workflows are held where every workflow is read, as CI reads them, and not when one file is named on the command line. `secrets.GITHUB_TOKEN` is the job's own token, bounded by its `permissions:`, and no stored secret. A secret read at a workflow's top level (`env:`) reaches every job and is refused there. Two waits are the registries': pub.dev publishes by its own OIDC trust only from a workflow a tag's push started, and `packages.yml` follows a published release, so `PUB_CREDENTIALS` stays until that trigger changes; nuget.org's trusted publishing is set up by the package's owner on nuget.org, and `NUGET_API_KEY` is the fallback until then.

No value a person outside the workflow chooses is spliced into a script. GitHub evaluates `${{ }}` in a `run:` and pastes the result into the script's text before its shell reads it -- in a comment too -- so a value someone else chose runs there as code: a dispatch's `tag` input, or a tag's own name, since git takes `$`, `(`, `;`, `|` and a backquote in one (`v1$(curl ...|sh)`). `release.yml` spliced the tag into four scripts and `swift-binary.yml` its version into one, and two of them ran in `publish`, which holds `contents`, `id-token` and `attestations: write` -- what it takes to sign provenance for any file. Such a value now reaches a step as an environment variable, read as `"$TAG"`, and each job that takes the tag holds it to `^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-rc\.[1-9][0-9]*)?$`, no number with a leading zero in its first step, before any checkout or use (bash's `[[ =~ ]]`, which a newline in the value does not get past as it would `grep`'s line-by-line match, and an error that does not echo the value, which could carry a workflow command of its own); `swift-binary.yml` its version to the same without the `v`, and its branch to the one its version is built on; `desktop.yml` held its `release` already, but by `printf | grep -Eq`, which matches line by line: a first line `v0.2.0` and a second `version=$(shell ...)` passed and both lines went to `$GITHUB_OUTPUT` and to `make`. Every such check of a value a person chooses is now whole -- bash's `[[ =~ ]]` in a workflow's step (`desktop.yml`'s four, `packages.yml`'s Homebrew version, `release.yml`'s digests), a refusal of a newline and `grep -Eqx` in a POSIX script (`attach.sh`, `image-latest.sh`, `release-verify.sh`'s `whole`) -- and `tools/test_release_verify.py` runs each copy over a value of two lines (either one valid), one ending in a newline, one holding a carriage return or another control character, and none. That is the one form of a release's tag, `vX.Y.Z` or `vX.Y.Z-rc.N` with N from 1: the first steps took any pre-release part (`-[0-9A-Za-z.]+`), so `v1.0.0-1` passed them and was a candidate everywhere while `release-verify.sh` found no PEP 440 spelling for it; now `release-verify.sh` and `release-latest.sh` take the same form, a value of two lines refused as well (`grep -x` matches line by line), and `tools/test_release_verify.py` holds each copy -- twelve of `release.yml`'s first steps and two of `swift-binary.yml`'s, which run before any checkout and read no file of the tree -- to one definition, running each under bash over the forms it must take and refuse. `perf-release.yml`'s job ([benchmarks.md](benchmarks.md#the-gate), *A release against its tag*) takes two such values, a dispatch's `base` and `head`: its first step holds the base to the same form, one more copy, and the head to a ref's name -- a letter or a digit, then letters, digits, `.`, `_`, `/` and `-`, 200 characters at the most, with no `..`, since `git rev-parse --verify` given a range fails while printing both its ends, which the count's step kept as the head -- and the same test runs that step over the tag's forms and the refs', holds each input to the one variable that carries it, and runs the count's step up to its builds in a repository it makes: the base a tag alone, the newest release's below the tree where the label's run names none, and the head one commit, a tag before origin's branch of its name. The workflow check passes that workflow with the step loosened or deleted, so the test is what holds it. `tools/workflow_check.py`'s fifth rule refuses, in every workflow and every job, a reading one's too, a `run:` whose expression names a value of `CHOSEN`, the one list: `inputs`, `github.event` (a release's, a tag's or a branch's name, a pull request's, an issue's or a commit's title and text), `github.ref` and `github.ref_name`, `github.head_ref`, `github.base_ref`, `github.workflow_ref`, the whole `github` context, and `env`, which holds such a value once a job has taken it, spliced whatever it holds. `github['ref_name']` is read as `github.ref_name`, a string literal as nothing, and `github.event_name`, `github.ref_type`, `github.repository`, `github.run_id`, `matrix`, `vars`, `steps` and `needs` are the workflow's, the repository's or GitHub's own. An `env:` or `with:` value, a step's `name:` and an `if:` are where such values belong. `actions/github-script`'s `script:` is held as a `run:` is (`SCRIPT_INPUTS`): GitHub pastes into it the same way, and it runs as JavaScript, a value reaching it through `env:` as `process.env.NAME`. A local action (`uses: ./...`) is refused in every job, its steps unread here; a job of its own calling a reusable workflow of this repository is one of the files read. Not seen, none being in the tree: a `matrix` built from a chosen value (`fromJSON(inputs.targets)`), whose `${{ matrix.* }}` in a script is then that value; a chosen value carried through a step's or a job's outputs into a script (`${{ steps.x.outputs.tag }}`); and a remote action's own scripts. Each wants following a value through the workflow, not reading one script, and the rule's comment names them. Its tests hold each form refused, in a script's line and its comment, and an `env:`, a `with:`, a name and the workflow's own values passed; run over the workflows at the commit before, it names the six splices and nothing else.

The `v*` tags are what `release.yml` builds and SwiftPM, Go's checksum database and the packages name: the repository's tag rulesets (RELEASING.md, *GitHub*) let only the owner create or delete one and nobody move one, which GitHub enforces and nothing in a workflow can (a ruleset's *Restrict tag names* may not be on the repository's plan; `release.yml`'s first steps hold the form either way, before anything is built); a ruleset on `release/*` does the same for the branches a patch's XCFramework is attested on; a release run again -- a job retried, or a dispatch for the tag once a fix to the workflow is in -- finds its tag where it was. `sha_pinning_required`, each environment's rules and the `site` environment itself are settings of the same kind: what the workflows here are written for, and what no check of their text can hold.

`tools/workflow_check.py` holds every workflow, nineteen now, to the five rules -- the pins, the permissions at the top, no write beside a build, secrets under an environment, no chosen value spliced into a script -- and `tools/test_workflow_check.py` holds it to a failing workflow of each, to the look-alikes each must let through (`docker buildx imagetools`, `npm publish --ignore-scripts`, a `# cargo build` comment, an echo's text, Python's `secrets.token_urlsafe`, a `uses:` inside a script) and to the repository's own workflows passing. What a job that writes runs is read from its `run:` scripts as their shell reads them (`Shell`; PowerShell's under `shell: pwsh` and on a Windows runner, its backquote an escape and its here-strings text): the words of each command where the shell starts one, quotes taken off, past assignments, keywords and the commands that run another (`sudo`, `env`, `xargs`, `timeout`). The commands of `$(...)`, backquotes, `<(...)`, a parameter's default (`${X:-$(...)}`), an arithmetic expansion, an unquoted here-document's substitutions, `sh -c`, `eval`, `trap` and a here-document a shell reads as its script (`sh <<EOF`, `bash -s arg <<EOF`) are read too, and a quoted `;`, an echo's text, a comment, a `case` pattern, a `for` list, a `[[ ]]` test's operators or a here-document `cat` writes out is none. Each command must then be on a list that says why it builds nothing: the shell's own words, a function the script defines (its body read where it stands), a program in `WRITE_COMMANDS` put to a use it lists -- `gh release` and `gh pr`; `git` with no `-c` and no configuration but the committer's, since configuration names the programs git starts; `docker` on the registry's side (`login`, `load`, `push`, `info`, `buildx imagetools`); `npm view` and `npm publish --ignore-scripts`; `dotnet nuget push`; `node -p` on the workflow's own expression; `tar` with no option that starts a program -- or a script in `WRITE_SCRIPTS` by its path, wherever the repository is checked out (`set-binary.sh`, the desktop app's `attach.sh`, `image-latest.sh`, `release-latest.sh`), whose entry says what it runs, since what a script runs inside is not read. Each action must be in `WRITE_ACTIONS`. Anything else is a finding: a program or a use no one listed, a local action or an image, a shell reading a script piped to it, a step under another `shell:`, a script handed to a shell more than eight deep. The rule was a list of builds before -- cargo, gradle, make, an npm install, a script named for building -- and passed every spelling it did not name: `npm --prefix web run build`, `npm -w pkg ci`, `node --run`, bun, `cmake --build`, ninja, `xcrun xcodebuild`, `go -C dir build`, corepack, `uv build`, msbuild, each now refused for not being listed. A list of what may run fails closed where a list of what may not fails open; the price is that a new command in a job that writes is a line here with its reason. It holds what those jobs ran when it was turned, about twenty programs besides the shell's own: `npm publish` took `--ignore-scripts`, which changes nothing for the tarballs published (npm runs a package's scripts only publishing a folder) and lets the listed use say that no package script runs, and the move of `latest`, whose step ran `sed`, `sort` and `tail`, went into a listed script. `WRITE_AND_BUILD` lists a job let off, with its reason, as `REPOSITORY_SECRETS` does for the last rule; it lists none. Python has no YAML of its own and the tools here take nothing from outside the standard library, so the check reads the workflows with a reader of its own -- block and flow collections, plain, quoted and block scalars, comments -- which read each of the fifteen there were on 2026-11-15 as Ruby's Psych does, value for value (held again after main's of that day was merged in, 2 471 values, every block scalar's final line break aside, which the reader drops on purpose; the workflows added since are not in that count). What it does not read, anchors, aliases and tags, is a finding and not a pass: GitHub reads anchors, and a `uses:` taken from one would go unchecked.

### A runner's packages

A step that installs Ubuntu's packages runs `tools/apt_install.sh`, thirteen of them in eight workflows. An x86-64 runner's lists name a mirror beside it, which is fast (`/etc/apt/apt-mirrors.txt`: that mirror, then `archive.ubuntu.com` and `security.ubuntu.com`): Azure's (`azure.archive.ubuntu.com`) in nine of *Linux packages*' twelve runs from 04:25Z to 18:38Z on 22 December, EC2's (`us-west-2.ec2.archive.ubuntu.com` or `us-east-1`'s) in three. Where the first line's refuses or stops answering apt goes on to the next, and it waits for one that answers slowly for as long as it takes. On 2026-12-22 Azure's gave some KB a second: `desktop.yml`'s *Linux packages*, 56.8 MB, ran out of its 10 minutes in the runs of 15:24Z and 17:10Z with packages still to come, where 78 others of 21 and 22 December took 18 to 117 s. The 404s in both logs are another thing, there in the log of a run that passed too: the image's lists are weeks old, some ten of the packages have moved on since, and the lists are fetched again for them.

So what is asked of the image's mirror -- its lists' packages, the lists again, the rest -- has 120 seconds in all, and past them, or where a package is missing after the second lists, every list naming a host in front of `archive.ubuntu.com` or `ports.ubuntu.com`, whichever it is, is made to name Ubuntu's own and the install goes on with the rest of the step's time, three tries of it ten seconds apart, since no mirror stands behind that one: in a run of the container below its name was not resolved for a moment, the update passed with no list, as apt's does, and the install found no package. What an update says is asked nowhere for the same reason, and because another repository's refusal fails one: the packages are. The 117 s run had fetched at 625 KB/s, its last package there 104 s in: it would have stayed on the image's mirror. An arm64 runner's lists name `ports.ubuntu.com` alone: with nowhere to go its fetches have no clock, which would only cut one that fits in the step's time and have the lists asked of the same mirror once more. What came is kept, a package cut in its middle too: apt holds each to the lists' sum whichever mirror it came from. The clock ends downloads alone (`--download-only`, then an install with no clock): apt ended while dpkg unpacks leaves a package half installed. The two refusals the steps had met before are kept there: a mirror the runner's resolver does not answer for is asked of 1.1.1.1 (2026-11-11), and the image's Microsoft repository, whose 403 fails a whole update (2026-12-14), is taken out before one.

Tried in an `ubuntu:24.04` container with a stand-in for `azure.ports.ubuntu.com` passing the archive's bytes on at 20 KB/s, all connections together, and *Linux packages*' list, 205 MB on that bare image: 178 and 240 s with the mirror in `apt-mirrors.txt`, 156 there under EC2's name, 176 with it in `ubuntu.sources`, 120 of each the patience and the rest at the archive's speed of the minute (2.0 to 13.4 MB/s), the 2 MB that had come not fetched again and every package configured. A healthy mirror gave brotli in 2 to 6 s, one answering a package with a 404 in 11 and 15, no time waited out. `tools/test_apt_install.py`, in the fmt job, holds the order of the calls against stand-ins: a mirror slow, stale, without a package and not resolved, no clock over an install or over Ubuntu's own. It reads the workflows too: a job calling `apt-get install` itself is one its `APT_ITSELF` lists, and a workflow a pull request runs by its `paths:` names the script there, so that one changing the script alone runs `desktop.yml`, whose list is the longest. `site.yml`'s and the power cuts' lists do not: they are a push's to main alone, which deploys the site or cuts a machine's power, and the script has run by then.

Left as they were: the perf jobs' steps (`ci.yml`'s, `perf-holdout.yml`, `perf-release.yml`), and `release.yml`'s two and `reproducible.yml`'s, which check out the tag asked for -- one from before the script has none -- and whose musl must be the archive's newest on both runners whose bytes are compared, not each image's own.

## The image's user

**Started as root, a server becomes its user before it touches a file** (`fennec-server`'s `user`, [crates/fennec-server/CLAUDE.md](../../crates/fennec-server/CLAUDE.md); added after the move). The image ran as `USER 65534:65534`, with a `/data` made 65534's at build time, and that reached only a Docker named volume, which Docker fills from the image's directory, ownership and all. A volume a platform makes -- a Fly volume, a Render disk, a Railway volume, a bind mount, Docker's own under `volume-nocopy=true` -- is an empty file system whose root is root's, and the server could not make its lock file there: `docker run --rm --mount type=volume,dst=/data,volume-nocopy=true -e FENNEC_HTTP_TOKEN=t ghcr.io/fennec-db/fennec-server:0.2.0` exited at once with `could not open /data/data.fennec: its lock file: Permission denied (os error 13)`. Each platform had its own way around it in the docs -- a derived image with `USER 0:0` on Render (which then served as root and left a root-owned file a later non-root start could not open), `RAILWAY_RUN_UID=0` on Railway, `fsGroup` on Kubernetes, a hope that Fly chowns the mount to the image's user. The postgres, redis and mongo images solve it in an entrypoint script that starts as root, chowns the data directory and `exec`s the database through `gosu` or `su-exec`; a scratch image has no shell to run one, so the binary does the same between reading its arguments and opening anything. The image sets no `USER` and sets `ENV FENNEC_USER=65534:65534` -- a variable, not a flag in `CMD`, so it holds when a deployment writes its own command, as the Fly `Dockerfile` on the cloud page does -- and `--user <uid>:<gid>` names one over it, as `--http-token` stands over `FENNEC_HTTP_TOKEN`; set empty, the variable is unset.

**Where.** `main` reads the arguments and then, before anything else of the start, asks `user::wanted` whom to become and runs `user::start_as`: the hand-over, then the drop. Before any file is opened, so that every file the server makes is the user's and every file it reads is read as the user will read it again. The arguments' loop had opened two kinds itself: `--audit`'s log, made there, which would have been root's, and the files read where their flag stood -- `--jwt-secret-file`, `--policy` and `--tls-ca`'s CAs -- read as root: a file only root may read would have worked at the start and failed later, as `--jwt-keys`, read after the loop and again as it changes, would at its first rotation had its first read been root's. Each is now kept as a path in the loop and opened after the drop (`--jwt-secret` and `--jwt-secret-file` still the later one of the two given); `--hooks` and its secrets, the TLS certificate and key, the keys file and `<file>.lock` were opened after the loop already. And before any thread: the kernel keeps credentials a thread, and only libc's `setuid` carries them to threads already there, so a thread made before the drop is one that might keep root; none is, tracing's among them, started after it. `--ping` -- the image's `HEALTHCHECK`, run as root in the container every 10 s -- and `--mint-token` drop root the same way and hand nothing over: a probe that walked the volume every 10 s would be a cost for nothing, and neither makes a file. `--help` and `--version` print and end inside the loop, having opened nothing. Any other process an operator starts in the container (`docker exec`) is `fennec-server` too, the only binary in the image, under the same variable.

**The drop.** `become_user` calls libc's `setgroups(0, NULL)`, `setgid` and `setuid`, declared in `extern "C"` as `durability`'s `signal` is (no dependency: std links libc), in that order -- each step needs the root the next gives up -- and then checks that the real, effective and saved ids are the user's alone (`getuid`, `geteuid`, `getgid`, `getegid`), that no supplementary group stayed (Linux; Apple's `getgroups` answers the effective group as one), and that `setuid(0)` fails, and `setgid(0)` where the group is not 0. A call that succeeds there means the process is root again, and the start ends. The kernel clears the permitted and effective capabilities as the uids leave 0, so the server keeps none. Any failure ends the start with 2 and says what it needs: a container that dropped `SETUID` and `SETGID` (Kubernetes' `drop: ["ALL"]` with no `runAsUser`) cannot drop root, and is never let run as root instead. A uid of 0 is refused as a value (it would drop nothing), as is 2^32 - 1, which `setuid` and `chown` read as "leave it", and names: the image holds no `/etc/passwd` to look one up in.

**Not started as root.** Only root becomes anyone, so a server started as another user -- `docker run --user 1000:1000`, a pod's `runAsUser`, systemd's `User=` -- passes the variable over unread, whatever it says: the image sets it in every container, and those keep working as they did, the volume theirs to own. A `--user` flag is refused there unless it names the user and group the process is already: a flag that cannot be done is never let go by in silence. On Windows the flag is refused and the variable passed over; a service runs as the account it is given.

**The hand-over** (`user::plan`, `user::hand_over`). The directory the server writes in -- `--file`'s, `--dir` itself, or, where a node's directory is not made yet, the one it will be made in -- and the entries in it that are the database's, each where its owner is not the user. Where nothing is to change -- every start after the first, a named volume Docker filled from the image, a pod whose `fsGroup` made the volume 65534's -- nothing is asked, and nothing is said. Otherwise the directory must be:

- not `/`, and reached through no symbolic link or `..`: `canonicalize` gives back the path as named. A link among the directory's ancestors is one a server running as the user may have planted, in a directory a hand-over gave it, and would lead the next start's hand-over anywhere.
- a volume of its own: not on the file system `/` is on. An image's directory and a host's were given their owner by whoever built them, which a hand-over must not undo; a volume a platform made has an owner no one chose. A container's `/` is its image's overlay, so a named volume, a `volume-nocopy` one and a bind mount are each another device, and so is a directory inside one (`--file /data/db/x.fennec`). Rejected: reading `/proc/self/mountinfo` for a mount point, which is Linux's alone and would refuse that subdirectory.
- no one's to share: neither writable by others nor sticky (`mode & 0o1002`), as `/tmp` and `/dev/shm` are, where a hand-over would give the user other people's files to delete.
- holding nothing but the database's files and a `lost+found` directory (a fresh ext4 volume's, left root's). The database's are regular files of one name each -- never a link, a directory, a device or a file whose other name is elsewhere -- named `<file>` or `<file>.<suffix>` beside a file (`fs::beside`: `.lock`, `.sync`, a compaction's or an import's file before its rename), `<tenant>.<anything>` in a node's directory (a tenant's name is `[a-z0-9_-]`, `tenants::shaped`; loose on purpose, since a node keeps many -- `.fennec` and what is beside it, `.follows`, `.quota`, `.hooks`, `.instance`, `.tmp`, `.restoring`, their `.writing` -- and more will come; the scheduler's `schedules.hint` has that shape too), and `--audit`'s log where it is in the directory.

So a hand-over gives the user a directory and the database in it, and nothing of anyone else's: a `--file` pointed at `/etc`, a home, `/tmp` or a project's checkout is refused, and so is a link or a hard link planted among the files. A refusal is said -- `warning: <dir> is not handed to <user>: <why>` -- and the start goes on as the user, whose open then says whether it can write there: a directory the group may write in, or an ACL, may let it. The drop is never skipped for it. What was handed over is said too (`handed /data to 65534:65534`, `... and 2 of its files`).

**Through descriptors.** Each entry is opened read-only (a directory too), `fstat`ed, and changed with `fchown` only if its device and inode are the ones `plan` saw with `lstat`, and a file is still a regular file of one name: an entry swapped for a link or for a name of another file between the look and the change is refused, never followed. `lchown` alone would not do: it follows no link, but changes a hard link's other file. The open is `O_NOFOLLOW | O_NONBLOCK` (`sys::AS_FOUND`): the first open followed a link put in an entry's place and only then found the inode another's, so root had opened whatever the link named -- a FIFO, whose open waits for a writer and held the start, or a device -- before refusing it; only a process writing the volume beside the start could plant one, and a container's start has none, but a pod's sidecar sharing the volume is such a process. With the flags a link is refused by the open itself (`ELOOP`) and a FIFO swapped in directly opens at once and fails the inode's check. Their numbers are each target's own and std exposes none without a dependency: `O_NOFOLLOW` is fennec-core's (`fs::NOFOLLOW`, Linux's by processor, the BSDs' and Apple's, illumos'), `O_NONBLOCK` written beside it for the same Unixes from each one's libc (Linux's generic `0o4000`, mips' `0x80`, sparc's `0x4000`; the BSDs' and Apple's `0x4`; illumos' `0x80`), and a Unix with neither listed fails to build. They were written for Linux and Android on x86-64 and aarch64 and for Apple's systems alone, and 0 elsewhere -- a FreeBSD or a 32-bit Arm build following the link, the inode's check standing alone after the open -- unsaid. The owner and the group change together, and only where the owner is not the user already: an entry the user owns keeps its group, which an operator may have chosen for a backup reader. No mode is changed. The directory goes last, so a start that stopped half-way is seen by its files at the next start, which does the rest. The look is one `lstat` an entry, made only by a start as root.

**Rejected.** Keeping `USER 65534` and a workaround per platform: what it was, and each workaround ran as root or asked for a derived image. A shell and `su-exec` in the image: what a scratch image is for not holding. File capabilities on the binary (`CAP_CHOWN`, run as 65534): they need `allowPrivilegeEscalation` on Kubernetes and an image tool keeping extended attributes, and the server would keep a capability while it serves. An init container: Kubernetes' alone, where `fsGroup` does it already. A recursive `chown` of the directory, as postgres's entrypoint does: neither a file nor a node keeps a subdirectory, and a walk is a walk into whatever was mounted there. Serving as root: a connection's bug would be root's.

**Kubernetes.** The image's user is root, so `runAsNonRoot: true` needs `runAsUser` beside it, or the kubelet refuses the pod (the image names no user, which is root); the cloud page's StatefulSet has both, with `fsGroup`, and runs as 65534 from the start, every capability dropped. A pod naming neither starts the server as root, which hands the volume over and drops root, and needs `CHOWN`, `SETUID` and `SETGID` for it.

**Checked in Docker** (the image built from the change, Docker Desktop 29.2's Linux VM, arm64), each run's logs, `/proc/1/status` read from a container sharing the server's PID namespace, and `/data` listed after it. An empty volume under `volume-nocopy=true`: `handed /data to 65534:65534`, `running as 65534:65534, started as root (FENNEC_USER)`, `/_health` 200; the process's ids 65534 four times over, no supplementary group, `CapPrm` and `CapEff` 0; `data.fennec`, its `.lock` and `.sync` 65534's; `docker exec` of `--ping` (0), `--version` and a second server over the file (refused by the lock, 1), none leaving a file of root's; stopped (0) and started again on the volume, a row written before read back, nothing handed over. A root-owned subdirectory of a volume bind-mounted at `/data` (`volume-subpath`, `volume-nocopy`), holding the `data.fennec` and `.lock` a server run as root had left (`FENNEC_USER=` empty, as a derived image with `USER 0:0` ran): `handed /data and 2 of its files to 65534:65534`, and served. A host directory through Docker Desktop's file sharing: the directory handed over, and the files the server then made shown as root's, which that sharing does with every file a container makes. `docker run --user 1000:1000` on a volume 1000 owns: served as 1000, nothing handed over, no line said. A volume holding `notes.txt`: the warning naming it, then the open's `Permission denied` (1), the volume as it was. `--cap-drop ALL` as root: `could not become 65534:65534 (setgroups: Operation not permitted ...)`, 2. `--dir /data/n1` on an empty root-owned volume: `/data` handed over, the node made `n1`, and a tenant made through `/_admin` wrote its files as 65534 (`acme.fennec`, `.lock`, `acme.instance`, `schedules.hint`). `docker run --user 65534:65534` on a root-owned volume: `Permission denied`, as the image of 0.2.0 did.

**Size.** The static `fennec-server` of the image grew by 22 276 bytes of sections (6 974 465 to 6 996 741; `.text` 20 112 of it), its file by one 64 KiB page on arm64, which aligns its segments so; nothing else is built with it, the browser module and the native library included. It buys the image starting on every platform's volume with no derived image, and serving as 65534 where the workarounds served as root. A start told no user, or not as root, asks its effective ids and nothing more; nothing after the start is changed.

## Flutter plugin

**The Flutter plugin ships each platform's library once, and no symbolic
link.** pub keeps no link: it packs the file a link points at, so whatever
reaches a binary through one goes out as another copy of it. Through 0.2.0,
`prepare.sh` copied the whole dynamic XCFramework -- the iOS device's and
the simulator's frameworks, and macOS's -- under `ios/` and again under
`macos/`, and a macOS framework is versioned, its binary in `Versions/A`
reached through `Versions/Current` and the top level. The archive pub.dev
served held that 6.36 MB binary six times and each iOS one twice: 34 514 079
bytes packed, 65 705 431 unpacked (main's, packed the same way on
2026-11-13: 34 580 807 and 65 718 131). An app was no larger, since
CocoaPods embeds one platform's slice, but nothing built a macOS app from
what pub had made of the links.

Now each platform's directory holds its own library alone: `ios/` the
XCFramework's two iOS slices, its Info.plist written again to list only
them (by awk, since `packages.yml` runs `prepare.sh` on Linux), `macos/` a
plain `libfennec_ffi.dylib`, arm64 and x86_64, `android/` the `.so` of each
ABI: 13 111 191 bytes packed and 24 596 463 unpacked, each Mach-O once
(main's libraries, this layout, 2026-11-13). The ceilings
`tools/flutter_archive_check.py` holds the archive to, 14 MB packed and 26
MB unpacked, are the 1.0 plan's: the libraries once, with room for them to
grow by about the 5% the plan gives a native library.

By 15 December they had: main's archive was 13 932 251 bytes packed and
25 998 341 unpacked, 1 659 under the ceiling. A stream's history (F3, pull
request #873) grew each Apple slice by about 8 KB and each Android library
by about 5.5 KB -- the run's note at a writing open, the history kept per
shape and sent on a resume -- to 13 962 055 and 26 064 821, and the
ceilings rose to 14.2 MB and 26.4 MB: that and about 1% room, rounded up to
a hundred thousand bytes, so the next growth is a pull request stating its
cost again.

On 22 December main's was 14 132 389 bytes and 26 350 453. The bound on what a
statement makes over its rows (#996) and a row charged by its weight (#997)
grew each library by about 100 KB, two thirds of it the second's
([quotas.md](quotas.md#a-rows-weight)): 14 694 916 and 27 362 345, and the
ceilings rose to 14.9 MB and 27.7 MB, that and about 1% room.

What 1.0 refuses of a statement, a parameter and an option (#1019, #1021,
#1023) grew each library by some 3.5%: 15 232 557 and 28 342 413 on
26 December. The job that measures it needs a Mac runner and is not among the
required ones, so the archive stood past its ceilings through three pull
requests, and they rose to 15.4 MB and 28.7 MB. A replica beside a later
server (#1024) grew each library by about 1% more, 15 422 204 and 28 661 805
on 27 December, and they were 15.6 MB and 29.0 MB. What 1.0's last readings
refuse (#1025 to #1029) brought it to 16 248 789 and 30 140 949 on 2 January,
5% in a week: 16.45 MB and 30.5 MB now.

macOS takes a dylib, the owner's choice over a framework: a framework
without versions is iOS's layout, which code signing on macOS refuses.
`build-xcframework.sh --dynamic` makes it from the macOS framework's
binary, its install name rewritten to `@rpath/libfennec_ffi.dylib` and
signed again ad hoc, rather than linking the library twice, and the
release's `FennecFFIDynamic.xcframework.zip` holds it beside the
XCFramework: 11 234 051 bytes where it was 7 991 814. The XCFramework
keeps all three frameworks, macOS's included: vulpes embeds that one in
its apps itself. Nor could the dylib go inside it: `xcodebuild
-create-xcframework` stops at "an xcframework cannot contain both
frameworks and libraries" (Xcode 26.3). The pod vendors the dylib
(`vendored_libraries`): CocoaPods embeds a vendored dynamic library in the
app's `Frameworks` with the script that embeds a framework, and signs it.
Dart opens it by name, `DynamicLibrary.open('libfennec_ffi.dylib')`, which
dyld looks up through the executable's `LC_RPATH`, Flutter's Runner's
being `@executable_path/../Frameworks`: a bundle of that shape found the
dylib, and a database opened, written and read through it, whether its
executable linked the dylib or not, and without the rpath found nothing
(macOS 26.1).

The macOS slices are built for macOS 11, the lowest aarch64-apple-darwin
builds for, where they said 12 (vulpes, an app on the library alone, asked
for 11), and the iOS ones for iOS 15; the pods and `Package.swift` declare
the same, and the check refuses a slice built for a newer system than its
pod's `s.platform`, which is what CocoaPods holds an app to.

CI's `flutter-plugin` job runs after the Android and Apple jobs, whose
artifacts are a release's libraries: the AAR's `.so`s are built by the NDK
on Linux, the XCFramework and the dylib on macOS. It takes them as
`packages.yml` takes them from a release, runs `prepare.sh`, copies the
plugin out of the repository -- pub lists a package inside a repository by
the version control's own listing, and the libraries `prepare.sh` copies
are ignored there, so a copy under `target/` packed to nothing -- and packs
it with pub itself: `flutter pub publish --to-archive` writes the archive a
publish would upload, and `--skip-validation` leaves the version of
`fennecdb` it names unresolved, which before a release is on no registry.
The example in that archive is then built on the plugin beside it, for
macOS -- the release build both architectures, then its integration test,
which opens a file through the dylib the app embeds -- and for the iOS
simulator. Before this job the iOS app was built from `prepare.sh`'s output
in the repository, as the Android one still is, and no macOS app at all.
