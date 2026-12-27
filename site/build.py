#!/usr/bin/env python3
"""Static site generator for fennecdb.

Standard library only, on purpose: the repo's hard rule is zero dependencies,
and the site is the first thing a reader sees. A generator exists at all
because the page chrome (nav, sidebar, footer) would otherwise be duplicated
across a dozen files and drift.

    python3 site/build.py            # -> site/dist
    python3 site/build.py --serve    # build, then serve on :8788
"""

import gzip as gziplib
import hashlib
import html
import importlib.util
import html.parser
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.parse

import builder_tabs
import figures

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "integrations"))
from ffi_sizes_check import ROW as FFI_ROW  # the one table-row pattern, shared

ROOT = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(ROOT)

# tools/size_budgets.py, the one judge of tools/size-budgets.json: the build
# job's of the binaries, and here of what a page downloads.
_spec = importlib.util.spec_from_file_location("size_budgets", os.path.join(REPO, "tools", "size_budgets.py"))
size_budgets = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(size_budgets)
OUT = os.path.join(ROOT, "dist")

REPO_URL = "https://github.com/fennec-db/fennecdb"

# esbuild, when it happens to be on PATH. The generator itself stays
# stdlib-only -- the repo's zero-dependency rule -- so a missing esbuild is a
# note, not an error, and the readable source ships instead. It is worth
# wiring up: the four JS/CSS assets are 38 KB gzipped as written and 23 KB
# minified, and every page waits on them.
ESBUILD = shutil.which("esbuild")
_ESBUILD_NOTED = []


def minify(body, ext):
    if ESBUILD is None:
        if not _ESBUILD_NOTED:
            print("  note: esbuild not on PATH -- shipping JS/CSS unminified")
            _ESBUILD_NOTED.append(True)
        return body
    loader = "js" if ext == ".js" else "css"
    args = [ESBUILD, f"--loader={loader}", "--minify"]
    if loader == "js":
        # Everything here is an ES module; without this esbuild is free to
        # pick a different module syntax for the output.
        args += ["--format=esm", "--target=es2022"]
    run = subprocess.run(args, input=body, capture_output=True, text=True)
    if run.returncode != 0:
        raise SystemExit(f"esbuild failed on a {loader} asset:\n{run.stderr}")
    return run.stdout

# Ordered docs navigation. Groups are rendered as the sidebar sections, in the
# order of what a reader is doing: Start gets a first query running, Clients
# is how an app talks to the database, Guides are what one builds with it,
# Reference is where one looks a thing up, Operate is for whoever runs a
# server, Design and comparisons is why it is built as it is and how it sits
# beside others, and Benchmarks is what was measured. A page that fits two groups sits with the task that
# brings the reader to it: HTTP endpoint is in Clients, for the reader with no
# SDK for their language, and the reference of that client (every route, the
# statuses, the tokens and policies) is in Reference, where the Limits page
# points; File format is Reference, the place one looks a byte up, though it
# is also why the file is as it is; Studio is Operate, an admin page the
# server serves.
NAV = [
    # The Quickstart is one path, the server's, and no step of it stops to
    # choose between installs: every way is on Install. The browser's path is
    # beside it, not under Clients, since a reader who wants the database in a
    # page would not look there to begin.
    ("Start", [
        ("docs/index", "Overview"),
        ("docs/quickstart", "Quickstart"),
        ("docs/quickstart-browser", "Quickstart: in the browser"),
        ("docs/install", "Install"),
    ]),
    ("Clients", [
        ("docs/languages", "Your language"),
        ("docs/javascript", "JavaScript and TypeScript"),
        ("docs/mobile", "Mobile and native apps"),
        ("docs/http", "HTTP endpoint"),
        ("docs/embedding", "Embedded Rust"),
        # A way to talk to a file, which the FennecQL tour is run in.
        ("docs/shell", "The shell"),
        ("docs/integrations", "Integrations"),
        ("docs/mcp", "Agents and MCP"),
    ]),
    ("Guides", [
        ("docs/sync", "Sync"),
        # What a backend platform bundles, done with fennecdb and a standard
        # service, each run against a real server: sign-in from the identity
        # provider an app already has, files in an object store, and code
        # that reacts to a write. No server feature of their own.
        ("docs/auth", "Auth with your identity provider"),
        ("docs/files", "Files with S3 and R2"),
        ("docs/functions", "Functions and webhooks"),
        # Another service's events taken by a statement: the inbound half of
        # what Functions and webhooks reacts to on the way out.
        ("docs/webhooks", "Webhooks from Stripe and GitHub"),
        # What an app adds Redis for, a page a family of patterns: this one
        # says which page holds each, and is named for what it replaces now
        # that no group is.
        ("docs/redis", "Instead of Redis"),
        ("docs/queues", "Job queues"),
        ("docs/geo", "Points and distances"),
        ("docs/analytics", "Analytics and market data"),
        ("docs/microservices", "Services and events"),
        ("docs/serverless", "Serverless and Cloudflare"),
        ("docs/import", "Import"),
    ]),
    ("Reference", [
        ("docs/fennecql", "FennecQL"),
        # The reference this page once held, a page a family of statements,
        # the general-database ones first and vectors last (the tour on
        # docs/fennecql lists them); labelled as the pages are titled, since
        # the group says what they are. A fragment of the old page is
        # followed to its new one by moved.json.
        ("docs/fennecql-reading", "Reading data"),
        ("docs/fennecql-writing", "Writing data"),
        ("docs/fennecql-schema", "Collections and types"),
        ("docs/fennecql-indexes", "Indexes"),
        ("docs/fennecql-lookup", "Lookup and subqueries"),
        ("docs/fennecql-aggregates", "Aggregates and grouping"),
        ("docs/fennecql-search", "Text search"),
        ("docs/fennecql-vector", "Vector search"),
        ("docs/sql", "From SQL"),
        # What `docs/http` once held beyond the way in (which is HTTP
        # endpoint, in Clients): the routes and everything a request can
        # carry or be answered with, and who may ask. A section of the old
        # page is followed to its new one by moved.json.
        ("docs/http-reference", "HTTP reference"),
        ("docs/http-access", "HTTP security and scoped access"),
        ("docs/limits", "Limits"),
        ("docs/file-format", "File format"),
        ("docs/compatibility", "Compatibility and upgrades"),
    ]),
    ("Operate", [
        ("docs/server", "Server"),
        ("docs/cloud", "Cloud platforms"),
        ("docs/studio", "Studio"),
        ("docs/replication", "Replication"),
        ("docs/monitoring", "Monitoring"),
        ("docs/datadog", "Datadog and others"),
        ("docs/grafana", "Grafana"),
    ]),
    # What `docs/sharding` once held, in a group of its own for what a reader
    # is doing with it: the tutorial, a guide to each part, the reference to
    # look a thing up in and the design. A section of the old page is followed
    # to its new one by moved.json. The labels of the last two keep "Sharding":
    # the previous and next links and llms.txt show a label with no group.
    ("Tenants and sharding", [
        ("docs/sharding", "Tenants and sharding"),
        ("docs/sharding-tenants", "Tenants"),
        ("docs/sharding-failover", "Replicas and failover"),
        ("docs/sharding-regions", "Regions"),
        ("docs/sharding-entry", "The global entry"),
        ("docs/sharding-read-replicas", "Read replicas"),
        ("docs/sharding-reference", "Sharding reference"),
        ("docs/sharding-design", "Sharding design"),
    ]),
    # The comparisons are labelled "vs ...", since the group does not say
    # what the three are beside.
    ("Design and comparisons", [
        ("docs/concepts", "How it works"),
        ("docs/compare", "Compare"),
        ("docs/vs-postgres", "vs PostgreSQL"),
        ("docs/vs-sqlite", "vs SQLite"),
        ("docs/vs-pglite", "vs PGlite"),
    ]),
    # What `docs/benchmarks` once held, in a group of its own, as the
    # sharding pages are: the overview, then a page for each family, the
    # general database and text search before vectors. A section of the old
    # page is followed to its new one by moved.json. The labels of the family
    # pages keep "benchmarks": the previous and next links and llms.txt show
    # a label with no group, and "Text search" and "Vector search" are the
    # Reference group's.
    ("Benchmarks", [
        ("docs/benchmarks", "Benchmarks"),
        ("docs/benchmarks-ycsb", "YCSB benchmarks"),
        ("docs/benchmarks-requests", "Concurrency and request benchmarks"),
        ("docs/benchmarks-text", "Text search benchmarks"),
        ("docs/benchmarks-vector", "Vector search benchmarks"),
        ("docs/benchmarks-size", "Size and memory benchmarks"),
    ]),
    # Last, after the reader has what they came for: Install installs a
    # release, and what is left for a clone is here.
    ("Contribute", [
        ("docs/build", "Build from source"),
    ]),
]


def is_benchmark(key):
    """Whether `key` (as NAV keys it) is the benchmarks overview or one of
    its family pages: the header's Benchmarks link is current on all of
    them, and the search files them under one kind."""
    return key == "docs/benchmarks" or key.startswith("docs/benchmarks-")


# ---------------------------------------------------------------- highlighting

KEYWORDS = {
    "fennecql": """create drop collection index if not exists get put set del select
        from where near order limit offset count ef exact asc desc and or in has is
        null true false collections describe compact begin commit on match fuse
        lookup group insert set del rerank absent returning fuzzy prefix like ilike
        between require else end call statement statements claims public scans
        replace after new old every slot hook""".split(),
    "js": """import export from const let var async await function return new class
        extends if else for of while try catch finally throw typeof null undefined
        true false this default""".split(),
    # TypeScript is JavaScript's words and its own for types.
    "ts": """import export from const let var async await function return new class
        extends if else for of while try catch finally throw typeof null undefined
        true false this default type interface declare as satisfies keyof
        readonly implements private public protected""".split(),
    "rust": """use pub fn let mut struct enum impl trait for in if else match return
        loop while const static crate mod self Some None Ok Err true false as where
        dyn ref move unsafe""".split(),
    "bash": """cd make cargo curl echo npx python3 docker export sudo cp mv rm set
        if then fi for do done""".split(),
    "json": "true false null".split(),
    "python": """import from as def return if else for in while with try except
        True False None and or not lambda class await async""".split(),
    "go": """package import func return if else for range var const defer go
        nil true false type struct map""".split(),
    "sql": """INSTALL LOAD ATTACH AS SELECT FROM WHERE GROUP BY COPY TO TYPE
        FORMAT count avg sum INSERT INTO VALUES UPDATE SET DELETE ON CONFLICT DO
        NOTHING RETURNING ORDER LIMIT OFFSET DESC ASC AND OR NOT IN BETWEEN LIKE
        ILIKE ESCAPE IS NULL DISTINCT HAVING JOIN INNER LEFT OUTER EXISTS CREATE
        TABLE INDEX UNIQUE PRIMARY KEY USING WITH""".split(),
    "swift": """import let var func return if else for in while do try await async
        throws catch struct class enum init self some any guard case switch
        nil true false as is static private public""".split(),
    "kotlin": """import package val var fun return if else for in while try catch
        class object companion override suspend null true false is as by
        when this private""".split(),
    "dart": """import final const var return if else for in while try on catch
        async await class extends super this null true false void required
        late static""".split(),
    # The C ABI's page: a program against fennec.h.
    "c": """include if else for while return const static struct void char int
        size_t uint8_t uint64_t int32_t NULL""".split(),
    # The home page's sessions in the languages the docs show as text.
    "csharp": """using var new await async return if else for foreach in while try
        catch throw class static public private void null true false""".split(),
    "java": """static final var new return if else for while try catch throw throws
        class public private void null true false""".split(),
    "php": """function return if else foreach as new throw array null true
        false""".split(),
    "ruby": """def end return if else elsif unless do require nil true false
        raise""".split(),
}
# A page whose script is the point of showing it (the browser Quickstart's): the
# tags are plain words and the script's words are JavaScript's.
KEYWORDS["html"] = KEYWORDS["js"]

TYPES = """bool int float text bytes timestamp vector f16 cosine l2 dot
    Fennec FennecSync Database Collection Value Error String Vec Option Result""".split()

COMMENT = {
    "fennecql": r"--[^\n]*",
    "js": r"//[^\n]*|/\*[\s\S]*?\*/",
    "ts": r"//[^\n]*|/\*[\s\S]*?\*/",
    "rust": r"//[^\n]*|/\*[\s\S]*?\*/",
    "bash": r"#[^\n]*",
    "http": r"#[^\n]*",
    "text": None,
    "json": None,
    "python": r"#[^\n]*",
    "go": r"//[^\n]*",
    "sql": r"--[^\n]*",
    "swift": r"//[^\n]*|/\*[\s\S]*?\*/",
    "kotlin": r"//[^\n]*|/\*[\s\S]*?\*/",
    "dart": r"//[^\n]*|/\*[\s\S]*?\*/",
    "c": r"//[^\n]*|/\*[\s\S]*?\*/",
    "csharp": r"//[^\n]*|/\*[\s\S]*?\*/",
    "java": r"//[^\n]*|/\*[\s\S]*?\*/",
    "php": r"//[^\n]*|/\*[\s\S]*?\*/",
    "ruby": r"#[^\n]*",
    "html": r"//[^\n]*|/\*[\s\S]*?\*/|<!--[\s\S]*?-->",
}


def token_pattern(lang):
    """The one alternation a language is tokenised by, in the syntax Python
    and JavaScript share and ASCII-only (`re.ASCII` here, a JS regex without
    the `u` flag there), so the playground's highlighter (`highlight_js`)
    compiles this same text and splits a statement where the docs do."""
    parts = []
    comment = COMMENT.get(lang)
    if comment:
        parts.append(f"(?P<comment>{comment})")
    parts.append(r"(?P<string>\"(?:[^\"\\\n]|\\.)*\"|'(?:[^'\\\n]|\\.)*')")
    parts.append(r"(?P<param>\$\d+)")
    parts.append(r"(?P<anno>@[A-Za-z_][\w]*)")
    if lang == "fennecql":
        # A schedule's `at '<cron>'` (or `"<cron>"`): a keyword only before
        # its text, since `at` is a field many of the docs' examples read
        # (`bucket(at, 1h)`). And a webhook consumer's `event`: a keyword
        # beginning a path into the event (`event.data.id`), never one
        # through a key `event` (`payload.event.type`, `new.event.x`), and
        # as the whole event right after `from` (`$e json from event`),
        # before what may follow it in a signature -- SQL's `from event
        # where ...` names a collection. A field otherwise (`put deliveries
        # {event: "evt_1"}`). Python's lookbehind is of a fixed width: one
        # blank after `from`, as `statements` writes a signature. The
        # lookarounds stay on their line, as every token does.
        parts.append(r"(?P<kw>\bat(?=[ \t]+['\"])|(?<![.\w])event(?=\.)|(?<=\bfrom[ \t])event(?=[ \t]*[,)=]))")
    parts.append(r"(?P<word>[A-Za-z_][\w]*)")
    parts.append(r"(?P<num>\b\d[\d_]*(?:\.\d+)?\b)")
    return "|".join(parts)


def highlight(code, lang):
    """Tokenise `code` and return escaped HTML with <span class=t-*> wrappers.

    Deliberately small: a full parser per language would be a dependency in
    everything but name, and the pages only ever show short excerpts.
    """
    if lang in ("text", "", None):
        return html.escape(code)

    kw = set(KEYWORDS.get(lang, []))
    pattern = re.compile(token_pattern(lang), re.ASCII)

    out, pos = [], 0
    for m in pattern.finditer(code):
        out.append(html.escape(code[pos:m.start()]))
        pos = m.end()
        kind = m.lastgroup
        raw = html.escape(m.group())
        if kind == "word":
            low = m.group()
            if low in kw:
                out.append(f'<span class="t-kw">{raw}</span>')
            elif low in TYPES:
                out.append(f'<span class="t-type">{raw}</span>')
            else:
                out.append(raw)
        else:
            out.append(f'<span class="t-{kind}">{raw}</span>')
    out.append(html.escape(code[pos:]))
    return "".join(out)


# The languages a page highlights as they are typed: the playground's. Every
# other code on the site is highlighted above, as it is built.
JS_LANGS = ("fennecql",)


def highlight_js(langs=JS_LANGS):
    """`highlight.js` with the rules above written into it, so the editor and
    the docs cannot colour a statement two ways; `site/test_highlight.py`
    holds the two to the same HTML over sample statements."""
    rules = {"types": TYPES, "langs": {
        lang: {"pattern": token_pattern(lang).replace("(?P<", "(?<"),
               "kw": KEYWORDS.get(lang, [])} for lang in langs}}
    src = open(os.path.join(ROOT, "highlight.js"), encoding="utf-8").read()
    marker = "/* rules: build.py */ null"
    if marker not in src:
        raise SystemExit("site/highlight.js lost its rules marker")
    return src.replace(marker, json.dumps(rules, separators=(",", ":")))


PRE_RE =re.compile(r'<pre(?P<attrs>[^>]*)>(?P<body>[\s\S]*?)</pre>')


def render_code_blocks(body):
    def sub(m):
        attrs = m.group("attrs")
        lang = re.search(r'data-lang="([^"]*)"', attrs)
        lang = lang.group(1) if lang else "text"
        label = re.search(r'data-label="([^"]*)"', attrs)
        # Code may be written with raw `<` or with entities; normalise both to
        # raw text here so highlight() does the only escaping that happens.
        code = html.unescape(m.group("body"))
        if code.startswith("\n"):
            code = code[1:]
        code = code.rstrip("\n ")
        # `data-bare` highlights in place, for type set as a design element
        # rather than as a code block (the home page headline).
        if "data-bare" in attrs:
            keep = re.sub(r'\s*data-(lang|bare)(="[^"]*")?', "", attrs)
            return f"<pre{keep}>{highlight(code, lang)}</pre>"
        head = ""
        if label:
            # An attribute's entities read back first (a builder tab's label
            # names Go's import path in quotes), so a label is escaped once.
            head = f'<div class="code-label">{html.escape(html.unescape(label.group(1)))}</div>'
        return (f'<div class="code" data-lang="{html.escape(lang)}">{head}'
                f'<pre><code>{highlight(code, lang)}</code></pre></div>')
    return PRE_RE.sub(sub, body)


# ------------------------------------------------------------------ structure

SLUG_STRIP = re.compile(r"[^a-z0-9]+")
HEAD_RE = re.compile(r"<h(?P<lvl>[23])(?P<attrs>[^>]*)>(?P<text>[\s\S]*?)</h(?P=lvl)>")


def slug(text):
    text = re.sub(r"<[^>]+>", "", text)
    text = html.unescape(text).lower()
    return SLUG_STRIP.sub("-", text).strip("-") or "section"


def headings(body):
    """Give every h2/h3 a stable id and collect them for the table of contents."""
    toc, seen = [], {}
    def sub(m):
        lvl, attrs, text = m.group("lvl"), m.group("attrs"), m.group("text")
        found = re.search(r'id="([^"]*)"', attrs)
        if found:
            hid = found.group(1)
        else:
            hid = slug(text)
            n = seen.get(hid, 0)
            seen[hid] = n + 1
            if n:
                hid = f"{hid}-{n+1}"
            attrs = f' id="{hid}"{attrs}'
        toc.append((int(lvl), hid, re.sub(r"<[^>]+>", "", text)))
        return (f'<h{lvl}{attrs}><a class="anchor" href="#{hid}" '
                f'aria-label="Link to this section"></a>{text}</h{lvl}>')
    return HEAD_RE.sub(sub, body), toc


# Cloudflare's static-asset router canonicalises to extensionless URLs, so a
# link written as `foo.html` is answered with a 307 to `foo`. Links are emitted
# without the suffix and the file on disk keeps it.
LINK_RE = re.compile(r'(href=")(?!https?:|mailto:|data:|#)([^"#]*?)\.html(#[^"]*)?(")')


# The tags whose link a reader follows, which load nothing: one to the
# stable `fennec.js` is the module's. A file any other tag names is loaded:
# `href="./styles.css"`, `src="../images/studio-grid-dark.webp"`, and from
# the root on the 404 page, `href="/styles.css"`.
FOLLOWED = ("a", "area")
ASSET_RE = re.compile(r'(?P<at><(?!(?:' + "|".join(FOLLOWED) + r')\b)[a-z](?:[^<>"]|"[^"]*")*?\s(?:href|src|poster)="(?:\.{0,2}/)*)'
                      r'(?P<name>[^"?#:]+)"')


def hashed_names(page, assets):
    """`page` with the files its tags load named by their hash (`assets`,
    plain name to hashed), and its text as written. The docs are full of
    those names: `./fennec.js` in an example is the client's module, where
    the site's own `fennec.js` draws the mark, and while every place of a
    page was rewritten each sample importing the client named the drawing's
    file, `fennec.<hash>.js`, which no package holds."""
    return ASSET_RE.sub(lambda m: f'{m["at"]}{assets.get(m["name"], m["name"])}"', page)


class Loaded(html.parser.HTMLParser):
    """Every file a page's tags load, by the name they give it."""

    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.names = []

    def handle_starttag(self, tag, attrs):
        if tag not in FOLLOWED:
            for k, v in attrs:
                if v and (k in ("href", "src", "poster") or (tag, k) == ("object", "data")):
                    self.names.append(v)
                elif k == "srcset" and v:
                    # A `data:` URI holds a comma of its own, with no space after.
                    self.names += [part.split()[0] for part in re.split(r",\s+", v) if part.split()]


def missing_files(out, page):
    """The files the built `page` loads that `out` does not hold: a tag
    `hashed_names` passed over keeps the plain name, which no file has, and
    neither the reader of links nor the page says so. A page is found
    without its `.html`, as the site serves it, and 404.html answers at any
    address, so it is judged as if it were at one below the root."""
    loaded = Loaded()
    loaded.feed(open(page, encoding="utf-8").read())
    here = os.path.relpath(os.path.dirname(page), out)
    if os.path.relpath(page, out) == "404.html":
        here = "any/address"
    gone = []
    for name in loaded.names:
        if re.match(r"[a-z][a-z0-9+.-]*:|//", name):
            continue
        path = name.partition("#")[0].partition("?")[0]
        if not path:
            continue
        at = os.path.normpath(os.path.join(out, path.lstrip("/") if path.startswith("/") else os.path.join(here, path)))
        if not any(os.path.isfile(f) for f in (at, at + ".html", os.path.join(at, "index.html"))):
            gone.append(name)
    return gone


def clean_links(html):
    def sub(m):
        open_, path, frag, close = m.group(1), m.group(2), m.group(3) or "", m.group(4)
        if path.endswith("index") or path == "index":
            path = path[: -len("index")]  # foo/index -> foo/ ; index -> ""
            if not path and not frag:
                path = "./"
        return f"{open_}{path}{frag}{close}"
    return LINK_RE.sub(sub, html)


META_RE = re.compile(r"^<!--\s*(?P<meta>[\s\S]*?)-->\s*")


def docs_map():
    """Every page of NAV, a group at a time, for the docs index: written
    from the navigation, so a page added there is reachable from the index
    with nothing else to remember. Links are relative to docs/."""
    groups = []
    for group, items in NAV:
        links = "".join(
            f'<li><a href="{key[len("docs/"):]}.html">{html.escape(label)}</a></li>'
            for key, label in items if key != "docs/index")
        if links:
            groups.append(f'<div><p class="docmap-group">{html.escape(group)}</p><ul>{links}</ul></div>')
    return f'<div class="docmap">{"".join(groups)}</div>'


# The tabs of Your language that talk to a server with the HTTP client the
# language has, as the HTTP endpoint page shows them. The others embed the
# database in an app and their first example opens a file, so they stay on
# Your language; a tab in neither list is a build error, or a new HTTP
# language would be skipped here with nothing said.
HTTP_TABS = ("Python", "JavaScript", "Go", "Rust", ".NET", "Java", "PHP", "Ruby")
EMBEDDED_TABS = ("Swift", "Kotlin", "Dart")
LANG_TAB = re.compile(r'<div class="lang" data-name="([^"]+)">\n([\s\S]*?)\n</div>')
CODE_BLOCK = re.compile(r'<pre[^>]*>[\s\S]*?</pre>\n')


def first_example(name, body):
    """A tab's first example: its install line, if it has one, then the
    program, and nothing after that. A tab goes on from there with prose and
    the builder's example, and the example is cut at the prose: with the
    prose gone a third block would be taken in with no word said, so a tab
    that is not an install line (labelled `install`) and one program, or a
    program alone, is an error."""
    blocks, at = [], 0
    while (m := CODE_BLOCK.match(body + "\n", at)):
        blocks.append(m.group(0))
        at = m.end()
    installs = ['data-label="install"' in b for b in blocks]
    if installs not in ([False], [True, False]):
        raise SystemExit(
            f"docs/languages.html's `{name}` tab does not start with an install line "
            "(labelled `install`, optional) and one program, then prose: docs/http.html "
            f"takes that much of it, and found {len(blocks)} blocks in a row")
    return "".join(blocks)


def language_tabs():
    """The first example of each of Your language's tabs in `HTTP_TABS`, as
    the tabs of another page's `data-langs` box: the HTTP endpoint page's
    examples are the languages page's, taken from it when the page is read,
    so the two cannot say different things (`make languages-test` holds that
    page's statements to the programs it runs)."""
    src = open(os.path.join(ROOT, "content", "docs", "languages.html"), encoding="utf-8").read()
    tabs = {name: body for name, body in LANG_TAB.findall(src)}
    unplaced = [n for n in tabs if n not in HTTP_TABS + EMBEDDED_TABS]
    missing = [n for n in HTTP_TABS + EMBEDDED_TABS if n not in tabs]
    if unplaced or missing:
        raise SystemExit(
            "docs/languages.html's tabs are not the ones docs/http.html is made for: "
            f"{'a tab named ' + ', '.join(unplaced) if unplaced else 'no tab named ' + ', '.join(missing)}"
            " -- put it in HTTP_TABS (a language the server is reached from with the "
            "language's own HTTP client) or EMBEDDED_TABS (one that opens a file) in build.py")
    out = []
    for name in HTTP_TABS:
        out.append(f'<div class="lang" data-name="{name}">\n{first_example(name, tabs[name]).rstrip()}\n</div>\n')
    return "\n".join(out)


# Where the sections of a page that was split went (`moved.json`: the page,
# then each fragment it had and the page and fragment that hold it now), for
# a script on the old page to follow: a fragment never reaches the server, so
# no redirect rule can. `{{moved_script}}` in a page is that script with the
# page's own map, `{{moved}}` the map alone as an object literal;
# check_links.py holds every target to a page and an id that were built, and
# every page moved.json names to carry the script (`data-moved`).
MOVED = os.path.join(ROOT, "moved.json")
MOVED_SCRIPT = """<script data-moved>
(function(){
  /* A link to a section this page once held (a fragment of its address) is
     sent where the section went. */
  var moved=@@MAP@@;
  function go(){
    var h=location.hash.slice(1);
    try{h=decodeURIComponent(h)}catch(e){}
    if(h&&Object.prototype.hasOwnProperty.call(moved,h))location.replace(moved[h]);
  }
  go();
  addEventListener('hashchange',go);
})();
</script>"""


def moved_map(page):
    """The map of `page` (as NAV keys it: `docs/sharding`) in moved.json, as
    the object literal the page's script reads."""
    with open(MOVED, encoding="utf-8") as f:
        pages = json.load(f)
    if page not in pages:
        raise SystemExit(f"{page} asks for its moved sections, and moved.json has none for it")
    return json.dumps(pages[page], separators=(",", ":"), sort_keys=True)


def filled(raw, page=None):
    """A page's text with what the build writes into it: the release's
    number wherever the page says `{{version}}`, from the one place
    `make version` writes it (the workspace's Cargo.toml), so a release moves
    the install lines, the image's tag and the sample output with it; the
    docs index's map of every page; `{{latest}}`, the release GitHub calls
    Latest, which the scripts, Homebrew and a package manager asked for no
    version give and whose number their programs print -- the workspace's
    own, or at a candidate the release before it; `{{app_version}}`, the
    release whose app the download page links, the notes that say which is
    which (`{{app_note}}`, `{{install_note}}`, and where the app's sums are,
    `{{app_sums}}` for the download page's and `{{latest_sums}}` for the
    install page's, which the scripts give), and the
    variable an install line of the app takes where that release is not
    Latest (`{{app_pin}}`, and `{{app_pin_ps}}`, which `{{app_unpin_ps}}`
    takes back: PowerShell's is the window's, not the line's); the HTTP
    endpoint page's
    tabs of languages; and, for a page that was split (`page` is its NAV key), the
    script that sends a reader to where a section went (`{{moved_script}}`);
    and a FennecQL example's tabs of the same query in each SDK's builder
    (`{{builder "case" ...}}` over the block, `builder_tabs.py`), each case
    held to its statement. Claims are checked against this text, as it is
    read."""
    if "{{language_tabs}}" in raw:
        raw = raw.replace("{{language_tabs}}", language_tabs())
    if "{{builder" in raw:
        raw = builder_tabs.expand(raw, f"site/content/{page}.html" if page else "a page")
    if page is not None and "{{moved" in raw:
        raw = (raw.replace("{{moved_script}}", MOVED_SCRIPT.replace("@@MAP@@", moved_map(page)))
                  .replace("{{moved}}", moved_map(page)))
    if "{{measured:" in raw:
        raw = re.sub(r"\{\{measured: *([\w, ]+?) *\}\}", lambda m: measured_note(m.group(1)), raw)
    v = workspace_version()
    candidate, (last, app) = is_candidate(v), named_releases()
    # Which release a file or a command is of, and no more: that another has
    # none, or lists none, is false from the moment its app is attached.
    note = "" if app == last == v else (
        '<p class="dl-note">' + (f"fennec studio here is release {app}'s; the" if app != v else "fennec studio, the")
        + " tarballs, the .deb and .rpm packages and the image tag below are "
        + (f"the {v} candidate's. Homebrew, and an install command that names no version, give release {last}, "
           f"GitHub's Latest." if candidate else f"release {v}'s.") + "</p>")

    def first_line(release):
        return ("the first line takes "
                f"<code>https://github.com/fennec-db/fennecdb/releases/download/v{release}/SHA256SUMS</code>")

    install = (f"The scripts, Homebrew and a package manager asked for no version install release <b>{last}</b>, "
               f"GitHub's Latest, and print its number. The .deb, .rpm, tarball and image lines here are "
               f"<b>{v}</b>'s, a release candidate, which the script installs too: "
               f"<code>curl -fsSL https://fennecdb.com/install.sh | FENNEC_VERSION={v} sh</code>"
               + (", its studio app with <code>sh -s -- --app</code>" if app == v else "") + ".") if candidate else (
               f"The commands here install release <b>{v}</b>, so what they print is what that release prints.")
    return (raw.replace("{{app_note}}", note)
               .replace("{{app_sums}}", f" (release {app}'s: {first_line(app)})" if app != v else "")
               .replace("{{latest_sums}}", f"named above are release {last}'s, listed in its own: for them {first_line(last)}"
                        if last != v else "are listed there too")
               .replace("{{install_note}}", install)
               .replace("{{app_pin}}", f"FENNEC_VERSION={app} " if app != last else "")
               .replace("{{app_pin_ps}}", f"$env:FENNEC_VERSION = '{app}'; " if app != last else "")
               .replace("{{app_unpin_ps}}", "; $env:FENNEC_VERSION = $null" if app != last else "")
               .replace("{{latest}}", last)
               .replace("{{app_version}}", app)
               .replace("{{version}}", v)
               .replace("{{docs_map}}", docs_map()))


def measured_note(families):
    """The dated note of a benchmarks page whose figures are not claims of
    the build: the commits and days its families' rows were recorded at, and
    the machines, from `results/<family>.tsv`. A `hand` row is a figure a
    page carried before a run was recorded for it, and says so."""
    rows = [r for r in result_rows() if r["family"] in {f.strip() for f in families.split(",")}]
    if not rows:
        return ""
    stamps = sorted({(r["date"], r["commit"], r["machine"], r["run"] == "hand") for r in rows})
    measured = [f"<code>{c}</code> ({d})" for d, c, m, hand in stamps if not hand]
    hand = [f"<code>{c}</code> ({d})" for d, c, m, hand in stamps if hand]
    machines = sorted({m for _, _, m, hand in stamps if not hand})
    parts = []
    if measured:
        parts.append("Measured at " + ", ".join(measured) + (" on " + ", ".join(machines) if machines else ""))
    if hand:
        parts.append(("Figures first written into the pages at " if not measured else "and some first written into the pages at ")
                     + ", ".join(hand) + ", not yet measured by a recorded run (hand-measured in the results)")
    names = ", ".join(f"<code>{f.strip()}.tsv</code>" for f in families.split(","))
    return (f'<p class="note"><small>{" ".join(parts)}. Results: {names} in '
            "<code>crates/fennec-bench/results/</code>; a release candidate's night measures the "
            "hand-measured ones again.</small></p>")


def read_page(path):
    raw = open(path, encoding="utf-8").read()
    meta = {}
    m = META_RE.match(raw)
    if m:
        for line in m.group("meta").strip().splitlines():
            if ":" in line:
                k, v = line.split(":", 1)
                meta[k.strip()] = v.strip()
        raw = raw[m.end():]
    key = os.path.relpath(path, os.path.join(ROOT, "content"))[:-len(".html")]
    return meta, filled(ycsb_redis(raw), key)


def nav_html(active, base):
    rows = []
    for group, items in NAV:
        rows.append(f'<p class="side-group">{group}</p><ul class="side-list">')
        for key, label in items:
            href = f"{base}{key}.html"
            cls = ' class="here"' if key == active else ""
            rows.append(f'<li><a{cls} href="{href}">{label}</a></li>')
        rows.append("</ul>")
    return "".join(rows)


def toc_html(toc):
    if len(toc) < 3:
        return ""
    items = "".join(
        f'<li class="lvl{lvl}"><a href="#{hid}">{html.escape(text)}</a></li>'
        for lvl, hid, text in toc)
    return f'<nav class="toc" aria-label="On this page"><p>On this page</p><ul>{items}</ul></nav>'


def prev_next(active, base):
    flat = [(k, l) for _, items in NAV for k, l in items]
    keys = [k for k, _ in flat]
    if active not in keys:
        return ""
    i = keys.index(active)
    out = []
    for label, j in (("Previous", i - 1), ("Next", i + 1)):
        if not 0 <= j < len(flat):
            continue
        key, text = flat[j]
        href = f"{base}{key}.html"
        side = "prev" if label == "Previous" else "next"
        out.append(f'<a class="pn {side}" href="{href}"><span>{label}</span>{text}</a>')
    return f'<nav class="pagenav">{"".join(out)}</nav>' if out else ""


# Measured numbers end up copied into prose, and prose does not recompile. Every
# place one is written down is listed here, with the pattern that finds it: the
# module's size alone had drifted across eight files by 13 KB before this
# existed. `tol` is for the figures written as approximate ("~175 lines").
#
# A miss is a warning locally -- a rebuild that moves the module by forty bytes
# should not stop you working -- and an error under CI, which is the build that
# ships the number. A size passes while it is within one unit of the claim's
# last digit or 1% of the claim, whichever is wider (`size_drifted`). Rounding
# to the digit written failed a pull request that added a few hundred bytes,
# and the merge queue, which tests main plus the pull request, failed one
# whose own CI had passed: two that each grow the module a little push a
# figure past its rounding together, a tree neither CI ever built. The room
# also covers the compressed sizes' noise: gzip and brotli move by up to 0.3 KB
# with nothing but the layout of the bytes changed -- two lines of comment at
# the top of engine.rs moved brotli 46 bytes, through the line numbers the
# panics carry. A figure that is further off is stale, and fails as before.
#
# The binaries a release ships and the image are held to what CI's build job
# measures (`binary_facts`): x86_64 Linux, static with musl, as release.yml
# builds the tarball, the image's figure its one file, fennec-server. A site
# build makes no binary, so it reads tools/size-budgets.json, which that job
# holds within 1% of what it builds. They were quoted for an Apple M-series,
# to be re-measured by hand at each release, until 0.2.0 shipped a `fennec`
# and a `fennec-server` of 3616 and 6730 KB on macOS against the 3357 and
# 5922 the docs said, and an image whose binary was 8.18 MB against 7.18.
def size_drifted(written, measured, tol=0):
    """Whether a size the docs quote (`written`, as the page writes it) is
    further from `measured` than one unit of its last digit or 1% of it,
    whichever is wider, and `tol` more where a figure is written approximate.
    The unit is a KB for "274" and a tenth for "332.1"; for a whole KB, 1% is
    the wider from 100 up, which is what a few hundred bytes of growth stay
    inside."""
    quoted = float(written)
    unit = 10 ** -len(written.partition(".")[2])
    return abs(measured - quoted) > max(unit, 0.01 * quoted) + tol + 1e-9


# The browser client's modules, each after those it imports: what
# `@fennecdb/web` ships of JavaScript. client.js is `@fennecdb/web/client`,
# builder.js and http.js without the engine.
CLIENT_MODULES = ("builder.js", "http.js", "client.js", "fennec.js")
# An app that runs its queries on a server, bundled as an app is (esbuild,
# minified): `connect`, a builder query and its rows, through the package
# and through its client entry.
APP = (
    "import {{ connect }} from '{entry}';\n"
    "const db = connect('https://db.example.com', {{ token: 't' }});\n"
    "console.log(await db.from('docs').where('year', '>=', 2024).limit(10).rows());\n"
)
# The benchmarks pages a claim is on: docs/benchmarks is the overview, whose
# glance holds the headline YCSB cells and the sizes a page loads, and each
# family has a page of its own (a sentence a claim holds is on the page its
# table is on; the YCSB page also holds the full grid, `ycsb_grid_claims`).
BENCH = "site/content/docs/benchmarks.html"
BENCH_YCSB = "site/content/docs/benchmarks-ycsb.html"
BENCH_SIZE = "site/content/docs/benchmarks-size.html"
BENCH_PAGE = BENCH
CLAIMS = [
    # fennec studio's first load as fennec-server sends it (`studio_sent`),
    # which crates/fennec-server/tests/studio.rs holds to 80 000 bytes.
    ("site/content/docs/studio.html", r"first load is\s+(\d+) KB of JavaScript and CSS, gzipped", "kb_studio_gz", 0),
    ("site/content/download.html", r"Embedded in the binary, gzipped: (\d+) KB of JavaScript and CSS", "kb_studio_gz", 0),
    ("README.md", r"embedded gzipped and sent so \(\[(\d+) KB at first load\]", "kb_studio_gz", 0),
    ("README.md", r"\*\*Runtime size\*\* \| (\d+) KB gzip wasm", "kb_gz", 0),
    ("README.md", r"gzip wasm \+ (\d+) KB gzip client", "kb_client_gz", 0),
    # A candidate's tag whole (`1.0.0-rc.1`, which tools/version.py writes
    # there as it does a release's): its three numbers alone never equal it.
    ("README.md", r"fennec-server:(\d+\.\d+\.\d+(?:-rc\.\d+)?)", "version", 0),
    ("README.md", r"(\d+) KB of gzipped WebAssembly and", "kb_gz", 0),
    ("README.md", r"as (\d+) KB of\s+gzipped WebAssembly", "kb_gz", 0),
    ("README.md", r"and an? (\d+) KB gzipped client", "kb_client_gz", 0),
    # The site quotes what a visitor downloads: the module gzipped.
    ("site/content/index.html", r"compiles to (\d+) KB of gzipped WebAssembly", "kb_gz", 0),
    ("site/content/index.html", r"(\d+) KB of gzipped WebAssembly with no", "kb_gz", 0),
    ("site/content/playground.html", r"\((\d+) KB\s+gzipped\)", "kb_gz", 0),
    ("site/content/download.html", r"<b>(\d+) KB</b> of gzipped WebAssembly", "kb_gz", 0),
    ("site/content/docs/concepts.html", r"(\d+) KB gzip<br><small>the wasm", "kb_gz", 0),
    (BENCH_SIZE,
     r'wasm32, browser</td><td class="n"><b>(\d+) KB</b>', "kb", 0),
    (BENCH_SIZE,
     r'<b>\d+ KB</b></td><td class="n"><b>(\d+) KB</b></td><td class="n">\d+ KB</td>',
     "kb_br", 0),
    (BENCH_SIZE,
     r'<b>\d+ KB</b></td><td class="n"><b>\d+ KB</b></td><td class="n">(\d+) KB</td>',
     "kb_gz", 0),
    (BENCH_SIZE,
     r'the client</td><td class="n">(\d+) KB</td>', "kb_client", 0),
    (BENCH_SIZE,
     r'the client</td><td class="n">\d+ KB</td><td class="n">(\d+) KB</td>',
     "kb_client_br", 0),
    # Its gzip cell, which no claim held: it said 60 KB while the client
    # grew to 66.
    (BENCH_SIZE,
     r'the client</td><td class="n">\d+ KB</td><td class="n">\d+ KB</td><td class="n">(\d+) KB</td>',
     "kb_client_gz", 0),
    # Both places the page says it: the first breaks its line between the
    # figure and "brotli", and a pattern that wanted them on one line held
    # the second alone while the first stood 11 KB behind.
    (BENCH_SIZE,
     r"browser pays is\s+<b>(\d+) KB\s+brotli</b>", "kb_br_all", 0),
    # The comparison pages set the module beside another engine's files,
    # under the version the build writes there (`{{version}}`), a
    # candidate's `1.0.0-rc.1` as a release's: read as digits and periods
    # alone, these four matched nothing at one and the build CI runs
    # refused the pull request writing it (tools/test_version.py).
    ("site/content/docs/vs-sqlite.html",
     r'<code>fennec\.wasm</code> [\d.]+(?:-rc\.\d+)?</td><td class="n"><b>(\d+) KB</b>', "kb_br", 0),
    ("site/content/docs/vs-sqlite.html",
     r'<code>fennec\.wasm</code> [\d.]+(?:-rc\.\d+)?</td><td class="n"><b>\d+ KB</b></td><td class="n"><b>(\d+) KB</b>',
     "kb_gz", 0),
    ("site/content/docs/vs-sqlite.html",
     r"<tr><td>Browser module, brotli</td>\s*<td>(\d+) KB", "kb_br", 0),
    ("site/content/docs/vs-pglite.html",
     r'<code>fennec\.wasm</code> [\d.]+(?:-rc\.\d+)?</td><td class="n"><b>(\d+) KB</b>', "kb_br", 0),
    ("site/content/docs/vs-pglite.html",
     r'<code>fennec\.wasm</code> [\d.]+(?:-rc\.\d+)?</td><td class="n"><b>\d+ KB</b></td><td class="n"><b>(\d+) KB</b>',
     "kb_gz", 0),
    ("site/content/docs/vs-pglite.html",
     r"<tr><td>Download, brotli</td>\s*<td>(\d+) KB", "kb_br", 0),
    # The packages a page picks between (javascript.html#packages), and
    # wherever else their sizes are quoted.
    ("site/content/docs/javascript.html",
     r'<code>@fennecdb/web/client</code>: <code>connect</code>, no module</td><td class="n">(\d+) KB</td>',
     "kb_app_client_br", 0),
    ("site/content/docs/javascript.html",
     r"<code>sync\(\)</code> loads it too</td><td class=\"n\">(\d+) KB</td>", "kb_br", 0),
    ("site/content/docs/javascript.html", r"make wasm +# every feature: (\d+) KB brotli", "kb_br", 0),
    ("site/content/docs/javascript.html",
     r"make wasm FEATURES=language SCHEMA=0   # no index, nor the schema check: (\d+) KB", "kb_lite_br", 0),
    ("site/content/docs/javascript.html",
     r"make wasm FEATURES=none SCHEMA=0       # no feature at all: (\d+) KB", "kb_min_br", 0),
    ("site/content/docs/javascript.html", r"modules it\s+imports, (\d+) KB brotli", "kb_client_br", 0),
    ("site/content/docs/javascript.html", r"bundles to\s+(\d+) KB brotli through it", "kb_app_client_br", 0),
    ("site/content/docs/javascript.html", r"and to (\d+) KB through <code>@fennecdb/web</code>", "kb_app_br", 0),
    ("site/content/docs/integrations.html", r"no module, (\d+) KB brotli of client", "kb_app_client_br", 0),
    ("site/content/docs/integrations.html", r"<td><code>fennec.wasm</code>, (\d+) KB brotli</td>", "kb_br", 0),
    (BENCH,
     r'<code>fennec.wasm</code></td><td class="n"><b>(\d+) KB</b></td>', "kb_br", 0),
    (BENCH,
     r'<code>fennec.wasm</code></td><td class="n"><b>\d+ KB</b></td><td class="n">(\d+) KB</td>', "kb_gz", 0),
    (BENCH,
     r'<code>fennec.js</code> and its modules</td><td class="n">(\d+) KB</td>', "kb_client_br", 0),
    (BENCH,
     r'<code>fennec.js</code> and its modules</td><td class="n">\d+ KB</td><td class="n">(\d+) KB</td>',
     "kb_client_gz", 0),
    (BENCH,
     r"in an app's bundle, <code>@fennecdb/web/client</code></td><td class=\"n\">(\d+) KB</td>", "kb_app_client_br", 0),
    (BENCH_SIZE,
     r"<code>@fennecdb/web/client</code> in an app's bundle, <code>connect</code> and a query's rows, esbuild, minified</td><td class=\"n\">(\d+) KB</td>", "kb_app_client", 0),
    (BENCH_SIZE,
     r"<code>@fennecdb/web/client</code> in an app's bundle, <code>connect</code> and a query's rows, esbuild, minified</td><td class=\"n\">\d+ KB</td><td class=\"n\">(\d+) KB</td>", "kb_app_client_br", 0),
    (BENCH_SIZE,
     r"<code>@fennecdb/web/client</code> in an app's bundle, <code>connect</code> and a query's rows, esbuild, minified</td><td class=\"n\">\d+ KB</td><td class=\"n\">\d+ KB</td><td class=\"n\">(\d+) KB</td>",
     "kb_app_client_gz", 0),
    (BENCH_SIZE,
     r'<code>make wasm FEATURES=language SCHEMA=0</code></td><td class="n">(\d+) KB</td>', "kb_lite", 0),
    (BENCH_SIZE,
     r'<code>make wasm FEATURES=language SCHEMA=0</code></td><td class="n">\d+ KB</td><td class="n">(\d+) KB</td>',
     "kb_lite_br", 0),
    (BENCH_SIZE,
     r'<code>make wasm FEATURES=language SCHEMA=0</code></td><td class="n">\d+ KB</td><td class="n">\d+ KB</td><td class="n">(\d+) KB</td>',
     "kb_lite_gz", 0),
    (BENCH_SIZE,
     r'<code>make wasm FEATURES=none SCHEMA=0</code></td><td class="n">(\d+) KB</td>', "kb_min", 0),
    (BENCH_SIZE,
     r'<code>make wasm FEATURES=none SCHEMA=0</code></td><td class="n">\d+ KB</td><td class="n">(\d+) KB</td>',
     "kb_min_br", 0),
    (BENCH_SIZE,
     r'<code>make wasm FEATURES=none SCHEMA=0</code></td><td class="n">\d+ KB</td><td class="n">\d+ KB</td><td class="n">(\d+) KB</td>',
     "kb_min_gz", 0),
    ("README.md", r"`@fennecdb/web/client`, (\d+) KB brotli\s+in its bundle", "kb_app_client_br", 0),
    ("web/README.md", r"`fennec.wasm` \|[^\n]*: (\d+) KB brotli", "kb_br", 0),
    ("web/README.md", r"`@fennecdb/web/client`, (\d+) KB brotli in an app's bundle", "kb_app_client_br", 0),
    # The binaries a release ships and the image, as CI's build job measures
    # them (`binary_facts`): x86_64 Linux, static with musl, the image its
    # one file, fennec-server.
    (BENCH_SIZE, r'<code>fennec</code>, as a release ships it: <code>--profile cli</code>, default features</td><td class="n">(\d+) KB', "kb_bin_fennec", 0),
    (BENCH_SIZE, r'no import, backup or MCP: <code>make small</code></td><td class="n"><b>(\d+) KB', "kb_bin_small", 0),
    (BENCH_SIZE, r'<code>fennec-server</code>, as a release ships it: <code>--release</code>, default features</td><td class="n">(\d+) KB', "kb_bin_fennec-server", 0),
    (BENCH_SIZE, r'container image, scratch \+ musl, amd64: its one file, <code>fennec-server</code></td><td class="n">([\d.]+) MB', "mb_image", 0),
    ("README.md", r"\*\*Container\.\*\* ([\d.]+) MB on amd64", "mb_image", 0),
    ("README.md", r"· (\d+)–\d+ KB binary", "kb_bin_small", 0),
    ("README.md", r"· \d+–(\d+) KB binary", "kb_bin_fennec", 0),
    ("README.md", r"· ([\d.]+) MB container image", "mb_image", 0),
    ("site/content/docs/concepts.html", r'<td class="n">(\d+)–\d+ KB<br><small>x86-64 Linux', "kb_bin_small", 0),
    ("site/content/docs/concepts.html", r'<td class="n">\d+–(\d+) KB<br><small>x86-64 Linux', "kb_bin_fennec", 0),
    ("site/content/docs/concepts.html", r'<td class="n">([\d.]+) MB image', "mb_image", 0),
    ("site/content/docs/vs-postgres.html", r"An? ([\d.]+) MB server image", "mb_image", 0),
    ("site/content/docs/server.html", r"<p>The image is (\d+) MB: the binary and nothing else", "mb_image", 0),
    ("site/content/docs/server.html", r"The image is <b>([\d.]+) MB</b> on\s+amd64", "mb_image", 0),
    ("site/content/download.html", r"fennec-server(?:</code>)? alone, (\d+) MB on amd64", "mb_image", 0),
    ("site/content/download.html", r'<p class="dl-fig"><b>(\d+) MB</b> the amd64 image', "mb_image", 0),
    # The Install page's two, which no claim named: they said 7 MB of an
    # image whose one file had grown to 8.6.
    ("site/content/docs/install.html", r"<code>fennec-server</code> alone, (\d+) MB</td>", "mb_image", 0),
    ("site/content/docs/install.html", r"no shell, no\s+libc, (\d+) MB\.", "mb_image", 0),
    # fennec studio's downloads, as desktop.yml's jobs last made them
    # (`app_facts`): the Download page wrote each by hand from a release's
    # assets, under no claim. In MB of 10^6 bytes, the image's MB, and a
    # whole MB held within one (`size_drifted`): the links are the files of
    # `APP_RELEASE` and the measurement main's, 0.1 to 0.4 MB apart when
    # these were written. The arm64 zip and tarball are linked with no
    # figure, so nothing of theirs is held.
    ("site/content/download.html", r"<small>\.dmg · (\d+) MB · Apple silicon</small>", "mb_app_macos-arm64", 0),
    ("site/content/download.html", r"fennec studio's \.dmg</a>, (\d+) MB\.", "mb_app_macos-arm64", 0),
    ("site/content/download.html", r'<p class="dl-fig"><b>(\d+) MB</b> the \.dmg, Apple silicon', "mb_app_macos-arm64", 0),
    ("site/content/download.html", r"<small>\.zip · (\d+) MB · x64</small>", "mb_app_windows-x64", 0),
    ("site/content/download.html", r"<small>\.tar\.xz · (\d+) MB · x64</small>", "mb_app_linux-x64", 0),
    ("site/content/docs/build.html", r"<code>--profile cli --no-default-features</code>: (\d+) KB on x86-64 Linux", "kb_bin_small", 0),
    ("site/content/docs/import.html", r"<code>fennec</code> is (\d+) KB on x86-64 Linux", "kb_bin_fennec", 0),
    ("site/content/docs/import.html", r"and (\d+) KB without its default features \(<code>make small</code>\)", "kb_bin_small", 0),
    ("CLAUDE.md", r"WASM glue \(~(\d+) lines\)", "glue", 8),
    ("AGENTS.md", r"WASM glue \(~(\d+) lines\)", "glue", 8),
    ("site/content/docs/concepts.html", r"glue is about (\d+) lines", "glue", 8),
    # YCSB, in thousands of operations a second (`ycsb_facts`).
    ("README.md", r"fennecdb does B with 16 threads at ([\d.]+) k operations", "ycsb:fennec:buffered:B:16", 0),
    ("README.md", r"second against SQLite's ([\d.]+) k, and C on one thread", "ycsb:sqlite:buffered:B:16", 0),
    ("README.md", r"and C on one thread at ([\d.]+) k against", "ycsb:fennec:buffered:C:1", 0),
    ("README.md", r"k against\s+([\d.]+) k, its file compacted", "ycsb:sqlite:buffered:C:1", 0),
    ("README.md", r"does B at 16 clients, durable, at ([\d.]+) k against", "ycsb:server-docker:durable:B:16", 0),
    ("README.md", r"durable, at [\d.]+ k against\s+PostgreSQL's ([\d.]+) k, both in Docker", "ycsb:pg:durable:B:16", 0),
    # The benchmarks page's glance, ahead of the section the cells are in.
    (BENCH, r"B, 95% reads, 16 threads, buffered</td><td class=\"n\"><b>([\d.]+) k", "ycsb:fennec:buffered:B:16", 0),
    (BENCH, r"B, 95% reads, 16 threads, buffered</td><td[^>]*><b>[\d.]+ k</b></td><td class=\"n\">([\d.]+) k", "ycsb:sqlite:buffered:B:16", 0),
    (BENCH, r"C, reads, one thread, after the updates</td><td class=\"n\"><b>([\d.]+) k", "ycsb:fennec:buffered:C:1", 0),
    (BENCH, r"C, reads, one thread, after the updates</td><td[^>]*><b>[\d.]+ k</b></td><td class=\"n\">([\d.]+) k", "ycsb:sqlite:buffered:C:1", 0),
    (BENCH, r"A, 50% updates, 16 threads, durable</td><td class=\"n\"><b>([\d.]+) k", "ycsb:fennec:durable:A:16", 0),
    (BENCH, r"A, 50% updates, 16 threads, durable</td><td[^>]*><b>[\d.]+ k</b></td><td class=\"n\">([\d.]+) k", "ycsb:sqlite:durable:A:16", 0),
    (BENCH, r"B, 95% reads, 16 clients</td><td class=\"n\"><b>([\d.]+) k", "ycsb:server-docker:durable:B:16", 0),
    (BENCH, r"B, 95% reads, 16 clients</td><td[^>]*><b>[\d.]+ k</b></td><td class=\"n\">([\d.]+) k", "ycsb:pg:durable:B:16", 0),
    (BENCH, r"B, 95% reads, 16 clients</td>(?:<td[^>]*>(?:<b>)?[\d.]+ k(?:</b>)?</td>){2}<td class=\"n\">([\d.]+) k", "ycsb:mongo:durable:B:16", 0),
    (BENCH, r"A, 50% updates, 16 clients</td><td class=\"n\"><b>([\d.]+) k", "ycsb:server-docker:durable:A:16", 0),
    (BENCH, r"A, 50% updates, 16 clients</td><td[^>]*><b>[\d.]+ k</b></td><td class=\"n\">([\d.]+) k", "ycsb:pg:durable:A:16", 0),
    (BENCH, r"A, 50% updates, 16 clients</td>(?:<td[^>]*>(?:<b>)?[\d.]+ k(?:</b>)?</td>){2}<td class=\"n\">([\d.]+) k", "ycsb:mongo:durable:A:16", 0),
    (BENCH, r"A, 50% updates, one client</td><td class=\"n\"><b>([\d.]+) k", "ycsb:server-docker:durable:A:1", 0),
    (BENCH, r"A, 50% updates, one client</td><td[^>]*><b>[\d.]+ k</b></td><td class=\"n\">([\d.]+) k", "ycsb:pg:durable:A:1", 0),
    (BENCH, r"A, 50% updates, one client</td>(?:<td[^>]*>(?:<b>)?[\d.]+ k(?:</b>)?</td>){2}<td class=\"n\">([\d.]+) k", "ycsb:mongo:durable:A:1", 0),
    ("site/content/index.html", r"YCSB B over HTTP, 16 clients, durable</dt><dd><b>([\d.]+) k ops/s", "ycsb:server-docker:durable:B:16", 0),
    ("site/content/index.html", r"PostgreSQL ([\d.]+) k, both in Docker", "ycsb:pg:durable:B:16", 0),
    ("site/content/docs/vs-sqlite.html", r"B, 95% reads, 16 threads, buffered</td><td class=\"n\"><b>([\d.]+) k", "ycsb:fennec:buffered:B:16", 0),
    ("site/content/docs/vs-sqlite.html", r"B, 95% reads, 16 threads, buffered</td><td[^>]*><b>[\d.]+ k</b></td><td class=\"n\">([\d.]+) k", "ycsb:sqlite:buffered:B:16", 0),
    ("site/content/docs/vs-sqlite.html", r"A, 50% updates, 16 threads, durable</td><td class=\"n\"><b>([\d.]+) k", "ycsb:fennec:durable:A:16", 0),
    ("site/content/docs/vs-sqlite.html", r"A, 50% updates, 16 threads, durable</td><td[^>]*><b>[\d.]+ k</b></td><td class=\"n\">([\d.]+) k", "ycsb:sqlite:durable:A:16", 0),
    ("site/content/docs/vs-sqlite.html", r"C, reads, one thread, after the updates</td><td class=\"n\"><b>([\d.]+) k", "ycsb:fennec:buffered:C:1", 0),
    ("site/content/docs/vs-sqlite.html", r"C, reads, one thread, after the updates</td><td[^>]*><b>[\d.]+ k</b></td><td class=\"n\">([\d.]+) k", "ycsb:sqlite:buffered:C:1", 0),
    ("site/content/docs/vs-postgres.html", r"B, 95% reads, 16 clients</td><td class=\"n\"><b>([\d.]+) k", "ycsb:server-docker:durable:B:16", 0),
    ("site/content/docs/vs-postgres.html", r"B, 95% reads, 16 clients</td><td[^>]*><b>[\d.]+ k</b></td><td class=\"n\">([\d.]+) k", "ycsb:pg:durable:B:16", 0),
    ("site/content/docs/vs-postgres.html", r"A, 50% updates, 16 clients</td><td class=\"n\"><b>([\d.]+) k", "ycsb:server-docker:durable:A:16", 0),
    ("site/content/docs/vs-postgres.html", r"A, 50% updates, 16 clients</td><td[^>]*><b>[\d.]+ k</b></td><td class=\"n\">([\d.]+) k", "ycsb:pg:durable:A:16", 0),
    ("site/content/docs/vs-postgres.html", r"A, 50% updates, one client</td><td class=\"n\"><b>([\d.]+) k", "ycsb:server-docker:durable:A:1", 0),
    ("site/content/docs/vs-postgres.html", r"A, 50% updates, one client</td><td[^>]*><b>[\d.]+ k</b></td><td class=\"n\">([\d.]+) k", "ycsb:pg:durable:A:1", 0),
    ("site/content/docs/vs-postgres.html", r"B, 95% reads, one client</td><td class=\"n\"><b>([\d.]+) k", "ycsb:server-docker:durable:B:1", 0),
    ("site/content/docs/vs-postgres.html", r"B, 95% reads, one client</td><td[^>]*><b>[\d.]+ k</b></td><td class=\"n\">([\d.]+) k", "ycsb:pg:durable:B:1", 0),
    ("site/content/docs/vs-postgres.html", r"E, scans of 1 to 100 rows, one client</td><td class=\"n\"><b>([\d.]+) k", "ycsb:server-docker:durable:E:1", 0),
    ("site/content/docs/vs-postgres.html", r"E, scans of 1 to 100 rows, one client</td><td[^>]*><b>[\d.]+ k</b></td><td class=\"n\">([\d.]+) k", "ycsb:pg:durable:E:1", 0),
    ("site/content/docs/vs-postgres.html", r"C, reads alone, one client, buffered</td><td class=\"n\">([\d.]+) k", "ycsb:server-docker:buffered:C:1", 0),
    ("site/content/docs/vs-postgres.html", r"C, reads alone, one client, buffered</td><td class=\"n\">[\d.]+ k</td><td class=\"n\"><b>([\d.]+) k", "ycsb:pg:buffered:C:1", 0),
    ("site/content/docs/vs-postgres.html", r"its median now ([\d.]+) k", "ycsb:pg:buffered:C:1", 0),
    ("site/content/docs/vs-postgres.html", r"fennec-server leads C,\s+([\d.]+) k", "ycsb:server-docker:buffered:C:16", 0),
    ("site/content/docs/vs-postgres.html", r"fennec-server leads C,\s+[\d.]+ k against ([\d.]+) k", "ycsb:pg:buffered:C:16", 0),
    (BENCH_YCSB, r"buffered C ([\d.]+) k against [\d.]+ k and F", "ycsb:server-docker:buffered:C:1", 0),
    (BENCH_YCSB, r"buffered C [\d.]+ k against ([\d.]+) k and F", "ycsb:pg:buffered:C:1", 0),
    (BENCH_YCSB, r"here it does ([\d.]+) k against\s+PostgreSQL's [\d.]+ k buffered", "ycsb:server-docker:buffered:E:1", 0),
    (BENCH_YCSB, r"here it does [\d.]+ k against\s+PostgreSQL's ([\d.]+) k buffered", "ycsb:pg:buffered:E:1", 0),
    (BENCH_YCSB, r"k buffered, ([\d.]+) k against [\d.]+ k durable", "ycsb:server-docker:durable:E:1", 0),
    (BENCH_YCSB, r"k buffered, [\d.]+ k against ([\d.]+) k durable", "ycsb:pg:durable:E:1", 0),
    (BENCH_YCSB, r"3.27 k on 2026-10-04; here ([\d.]+) k against", "ycsb:server-docker:durable:A:1", 0),
    (BENCH_YCSB, r"here [\d.]+ k against PostgreSQL's ([\d.]+) k\)", "ycsb:pg:durable:A:1", 0),
    (BENCH_YCSB, r"and F ([\d.]+) k against [\d.]+ k\. A read", "ycsb:server-docker:buffered:F:1", 0),
    (BENCH_YCSB, r"and F [\d.]+ k against ([\d.]+) k\. A read", "ycsb:pg:buffered:F:1", 0),
    (BENCH_YCSB, r"2026-10-05, ([\d.]+) k here", "ycsb:pg:buffered:C:1", 0),
    (BENCH_YCSB, r"fennec-server's [\d.]+ k and ([\d.]+) k\. E was", "ycsb:server-docker:buffered:C:1", 0),
    (BENCH_YCSB, r"A ([\d.]+) k at one client and [\d.]+ k at 16, F", "ycsb:server:durable:A:1", 0),
    (BENCH_YCSB, r"A [\d.]+ k at one client and ([\d.]+) k at 16, F", "ycsb:server:durable:A:16", 0),
    (BENCH_YCSB, r"at 16, F ([\d.]+) k and [\d.]+ k\. Half", "ycsb:server:durable:F:1", 0),
    (BENCH_YCSB, r"at 16, F [\d.]+ k and ([\d.]+) k\. Half", "ycsb:server:durable:F:16", 0),
    # A cache in front of fennec-server (concepts.html tells the architecture,
    # these pages the comparison with Redis): the cells they quote, their
    # latencies, the count of cells Redis led in and the read by key taken
    # apart, each held to what the results (or benchmarks-requests.html's
    # round-trip table) say.
    ("site/content/index.html", r"YCSB C, all reads, 16 clients, buffered</dt><dd><b>([\d.]+) k ops/s", "ycsb:server-docker:buffered:C:16", 0),
    ("site/content/index.html", r"<span>p99 ([\d.]+) ms; Redis [\d.]+ k", "ycsbms:server-docker:buffered:C:16:slowest_p99", 0),
    ("site/content/index.html", r"<span>p99 [\d.]+ ms; Redis ([\d.]+) k, p99", "ycsb:redis:buffered:C:16", 0),
    ("site/content/index.html", r"Redis [\d.]+ k, p99 ([\d.]+) ms; both in Docker", "ycsbms:redis:buffered:C:16:slowest_p99", 0),
    ("site/content/index.html", r"<span>Redis ([\d.]+) k, PostgreSQL [\d.]+ k, both in Docker", "ycsb:redis:durable:B:16", 0),
    ("site/content/index.html", r"<b>(none) of \d+</b>", "redis:lost", 0),
    ("site/content/index.html", r"<b>none of (\d+)</b>", "redis:both", 0),
    ("site/content/index.html", r"spends\s+([\d.]+) ms\s+inside\s+the\s+server\s+of\s+a\s+[\d.]+ ms\s+round\s+trip", "rt:docker:read:inside", 0),
    ("site/content/index.html", r"inside\s+the\s+server\s+of\s+a\s+([\d.]+) ms\s+round\s+trip", "rt:docker:read:round_trip", 0),
    ("site/content/docs/redis.html", r"C: 100% read, 16 clients, buffered</td><td class=\"n\"><b>([\d.]+) k", "ycsb:server-docker:buffered:C:16", 0),
    ("site/content/docs/redis.html", r"C: 100% read, 16 clients, buffered</td><td class=\"n\"><b>[\d.]+ k</b><br><small>p99 ([\d.]+) ms", "ycsbms:server-docker:buffered:C:16:slowest_p99", 0),
    ("site/content/docs/redis.html", r"C: 100% read, 16 clients, buffered</td>(?:<td[^>]*>.*?</td>){1}<td class=\"n\">([\d.]+) k", "ycsb:redis:buffered:C:16", 0),
    ("site/content/docs/redis.html", r"C: 100% read, 16 clients, buffered</td>(?:<td[^>]*>.*?</td>){1}<td class=\"n\">[\d.]+ k<br><small>p99 ([\d.]+) ms", "ycsbms:redis:buffered:C:16:slowest_p99", 0),
    ("site/content/docs/redis.html", r"B: 95% read, 5% update, 16 clients, durable</td><td class=\"n\"><b>([\d.]+) k", "ycsb:server-docker:durable:B:16", 0),
    ("site/content/docs/redis.html", r"B: 95% read, 5% update, 16 clients, durable</td><td class=\"n\"><b>[\d.]+ k</b><br><small>p99 ([\d.]+) ms", "ycsbms:server-docker:durable:B:16:slowest_p99", 0),
    ("site/content/docs/redis.html", r"B: 95% read, 5% update, 16 clients, durable</td>(?:<td[^>]*>.*?</td>){1}<td class=\"n\">([\d.]+) k", "ycsb:redis:durable:B:16", 0),
    ("site/content/docs/redis.html", r"B: 95% read, 5% update, 16 clients, durable</td>(?:<td[^>]*>.*?</td>){1}<td class=\"n\">[\d.]+ k<br><small>p99 ([\d.]+) ms", "ycsbms:redis:durable:B:16:slowest_p99", 0),
    ("site/content/docs/redis.html", r"(none)\s+of\s+the\s+\d+\s+cells\s+measured\s+both\s+ways", "redis:lost", 0),
    ("site/content/docs/redis.html", r"none\s+of\s+the\s+(\d+)\s+cells\s+measured\s+both\s+ways", "redis:both", 0),
    ("site/content/docs/redis.html", r"behind\s+fennec-server\s+buffered\s+in\s+(none)\s+of\s+the\s+\d+\s+cells", "redis:snapshot_lost", 0),
    ("site/content/docs/redis.html", r"behind\s+fennec-server\s+buffered\s+in\s+none\s+of\s+the\s+(\d+)\s+cells", "redis:snapshot_both", 0),
    ("site/content/docs/redis.html", r"takes\s+([\d.]+) ms\s+at\s+the\s+median\s+from\s+fennec-server", "ycsbms:server-docker:buffered:C:1:READ_p50", 0),
    ("site/content/docs/redis.html", r"and\s+([\d.]+) ms\s+from\s+Redis", "ycsbms:redis:buffered:C:1:READ_p50", 0),
    ("site/content/docs/redis.html", r"spends\s+([\d.]+) ms\s+inside\s+the\s+server\s+of\s+a\s+[\d.]+ ms\s+round\s+trip", "rt:docker:read:inside", 0),
    ("site/content/docs/redis.html", r"inside\s+the\s+server\s+of\s+a\s+([\d.]+) ms\s+round\s+trip", "rt:docker:read:round_trip", 0),
    ("README.md", r"fennec-server's C at 16 clients, buffered, is ([\d.]+) k against", "ycsb:server-docker:buffered:C:16", 0),
    ("README.md", r"buffered, is [\d.]+ k against Redis's ([\d.]+) k, and its B", "ycsb:redis:buffered:C:16", 0),
    ("README.md", r"and its B, durable, ([\d.]+) k against [\d.]+ k \(one node", "ycsb:server-docker:durable:B:16", 0),
    ("README.md", r"and its B, durable, [\d.]+ k against ([\d.]+) k \(one node", "ycsb:redis:durable:B:16", 0),
    ("README.md", r"Redis does more operations a second in (none) of the \d+ cells", "redis:lost", 0),
    ("README.md", r"Redis does more operations a second in none of the (\d+) cells", "redis:both", 0),
    # The native library's size: what CI's mobile jobs measure
    # (integrations/ffi-sizes.sh), kept in integrations/ffi-sizes.md, which
    # those jobs hold to a fresh run within 1%.
    ("site/content/docs/mobile.html", r'macOS, Apple silicon</td><td class="n">([\d.]+) MB', "ffi:aarch64-apple-darwin", 0),
    ("site/content/docs/mobile.html", r'macOS, Intel</td><td class="n">([\d.]+) MB', "ffi:x86_64-apple-darwin", 0),
    ("site/content/docs/mobile.html", r'Linux x86-64, with the JNI functions</td><td class="n">([\d.]+) MB', "ffi:x86_64-unknown-linux-gnu", 0),
    ("docs/design/native-and-sync.md", r"([\d.]+) MB stripped on aarch64-apple-darwin", "ffi:aarch64-apple-darwin", 0),
    ("docs/design/native-and-sync.md", r"aarch64-apple-darwin, ([\d.]+) on\s+x86_64 Linux with JNI", "ffi:x86_64-unknown-linux-gnu", 0),
    # The scenarios both sync runners are held to, counted from the file: the
    # home page said 88 and the mobile page 112 of its 119.
    ("site/content/index.html", r"are both held to</dt><dd><b>(\d+)</b>", "scenarios", 0),
    ("site/content/docs/mobile.html", r"(\d+) scenarios of shapes, writes, answers and server events", "scenarios", 0),
    ("docs/design/native-and-sync.md", r"says what both do: (\d+) scenarios", "scenarios", 0),
]


# Every figure the site quotes as a measurement is the median of the runs of
# its (family, cell, metric) in the bench's results, which are committed with
# the pages that quote them: a number copied by hand from a terminal is how
# the sizes above drifted. `crates/fennec-bench/results/<family>.tsv` has one
# line a value -- run, commit, machine, date, family, cell, metric, value --
# only appended to; `superseded.tsv` names the runs a later one replaced
# (family, run, the cell's leading fields, why), whose lines stay and count
# in no median. A figure with no recorded run behind it is a `hand` run on
# the machine `hand-measured`, its commit the one that first wrote the
# figure into a page: it is held like any other, and a night that measures
# it replaces the row.
#
# The files read are the families', in the directory itself. `base/` beside
# them holds the rows of the release a candidate was measured against, in
# turns with it (crates/fennec-bench/ycsb/run-ab.sh): the same schema, the
# same families and cells, at another commit. They are the comparison's
# (tools/bench_compare.py) and no page's: read here, three runs of the
# release before would join the candidate's three in every median, and the
# pages' figures would be neither's (site/test_results.py holds it).
RESULTS_DIR = os.path.join(REPO, "crates", "fennec-bench", "results")
RESULTS_COLUMNS = ("run", "commit", "machine", "date", "family", "cell", "metric", "value")
# A line's machine is a label for the hardware it was measured on, one this
# lists with what it names -- never a host's name: the label is published
# with every figure, and a host's name is its owner's to choose (soak.tsv's
# and ycsb_larger.tsv's lines carried the Mac's, its owner's first name in
# it, until the owner had them relabelled on 2026-12-05). A run script asks
# for the label (FENNEC_BENCH_MACHINE) before it starts; the build refuses
# a line, base/'s too, naming one not listed here (`unlabelled_machines`),
# so a new machine is a line added here on purpose.
MACHINES = {
    "m1-air": "an Apple M1 MacBook Air (MacBookAir10,1), 8 cores, 8 GiB, macOS",
    "hand-measured": "no machine: a figure a page carried before a run was recorded (a `hand` run)",
}


def unlabelled_machines():
    """Every results line whose machine MACHINES does not list, the
    families' files and base/'s: `<file>:<line>: ...`, a line each."""
    bad = []
    for sub in ("", "base"):
        directory = os.path.join(RESULTS_DIR, sub)
        if not os.path.isdir(directory):
            continue
        for name in sorted(os.listdir(directory)):
            if not name.endswith(".tsv") or name == "superseded.tsv":
                continue
            path = os.path.join(directory, name)
            shown = os.path.relpath(path, REPO) if path.startswith(REPO + os.sep) else path
            lines = open(path, encoding="utf-8").read().splitlines()
            for n, line in enumerate(lines[1:], 2):
                fields = line.split("\t")
                machine = fields[2] if len(fields) > 2 else ""
                if machine not in MACHINES:
                    bad.append(f"{shown}:{n}: the machine {machine!r} is no label MACHINES lists")
    return bad


def result_rows():
    """Every line of every family's file, in file order, as dicts: the
    `.tsv` files of the directory itself, none of a directory under it."""
    rows = []
    if not os.path.isdir(RESULTS_DIR):
        return rows
    for name in sorted(os.listdir(RESULTS_DIR)):
        if not name.endswith(".tsv") or name == "superseded.tsv":
            continue
        lines = open(os.path.join(RESULTS_DIR, name), encoding="utf-8").read().splitlines()
        if not lines:
            continue
        assert tuple(lines[0].split("\t")) == RESULTS_COLUMNS, f"{name}: the header is not {RESULTS_COLUMNS}"
        for line in lines[1:]:
            rows.append(dict(zip(RESULTS_COLUMNS, line.split("\t"))))
    return rows


def superseded_runs():
    """What `superseded.tsv` names: `(family, run, cell)`, the cell by its
    leading fields."""
    out = set()
    path = os.path.join(RESULTS_DIR, "superseded.tsv")
    if os.path.exists(path):
        for line in open(path, encoding="utf-8").read().splitlines()[1:]:
            family, run, cell = line.split("\t")[:3]
            out.add((family, run, cell))
    return out


def is_superseded(superseded, family, run, cell):
    """Whether an entry names this run's cell: by the cell's first field
    (YCSB's system, every cell of it), or by more of its leading fields
    where several systems share the first -- `scale_1m_128:fennec-server`
    names fennec-server's cells of a hand run and leaves pgvector's
    `scale_1m_128:pgvector` beside them counting."""
    fields = cell.split(":")
    return any((family, run, ":".join(fields[:n])) in superseded for n in range(1, len(fields) + 1))


def results_medians():
    """`(family, cell, metric)` to the median of its runs' values, the upper
    of the two middle runs when there are an even number, as `ycsb report`
    takes them. A run's cell measured again (a run cut short, completed
    later under its own id) counts once, as its last line; a value that is
    not a number is left out. A run's cell whose last `failed` or
    `env_failed` is 1 counts in no median, none of its metrics: a cell the
    system or the environment failed measured nothing (`ycsb` writes it no
    figure, and a line written before that rule could hold `ops_s 0`)."""
    superseded = superseded_runs()
    latest = {}
    for r in result_rows():
        if is_superseded(superseded, r["family"], r["run"], r["cell"]):
            continue
        latest[(r["family"], r["cell"], r["metric"], r["run"])] = r["value"]
    failed = {(family, cell, run) for (family, cell, metric, run), v in latest.items()
              if metric in ("failed", "env_failed") and v.strip() in ("1", "1.0")}
    runs = {}
    for (family, cell, metric, run), v in latest.items():
        if (family, cell, run) in failed:
            continue
        try:
            runs.setdefault((family, cell, metric), []).append(float(v))
        except ValueError:
            pass
    return {k: sorted(v)[len(v) // 2] for k, v in runs.items()}


def results_runs(family, cell, metric):
    """What a median rests on: the (run, commit, machine, date) of each line
    it takes, for the notes on a page and for the report of a miss."""
    return sorted({(r["run"], r["commit"], r["machine"], r["date"]) for r in result_rows()
                   if (r["family"], r["cell"], r["metric"]) == (family, cell, metric)})


YCSB_WORKLOADS = ("A", "B", "C", "D", "E", "F")
YCSB_OPS = ("READ", "UPDATE", "INSERT", "SCAN", "RMW")


def ycsb_cells():
    """Each line `ycsb` wrote -- a cell, a load, a size, a memory -- as the
    median of its runs, by `(system, mode, workload, threads)`: `ops_s`,
    `ops` (where a size or a memory line keeps its bytes) and each
    operation's `<OP>_p50` and `<OP>_p99`, each column's median on its own
    as `ycsb report` takes them."""
    names = {"ops_s", "ops"} | {f"{op}_{q}" for op in YCSB_OPS for q in ("p50", "p99")}
    out = {}
    for (family, cell, metric), v in results_medians().items():
        if family == "ycsb" and metric in names:
            out.setdefault(tuple(cell.split(":")), {})[metric] = v
    return out


def ycsb_facts():
    """Each YCSB cell's median ops/s, as `ycsb report` takes it."""
    return {"ycsb:" + ":".join(key): cell["ops_s"] for key, cell in ycsb_cells().items()
            if key[2] in YCSB_WORKLOADS}


def ycsb_latency_facts():
    """A latency a page quotes beside a cell, in microseconds, held to the
    last digit it shows: `ycsbms:<system>:<mode>:<workload>:<threads>:<stat>`,
    the stat being `slowest_p99` (the p99 the tables put under a figure) or
    an operation's `READ_p50` or `READ_p99`. The pages that say what a cache
    in front of fennec-server can and cannot take off a read quote these, so
    they cannot drift from the results they rest on."""
    out = {}
    for key, cell in ycsb_cells().items():
        if key[2] not in YCSB_WORKLOADS:
            continue
        base = "ycsbms:" + ":".join(key)
        if any(f"{op}_p99" in cell for op in YCSB_OPS):
            out[base + ":slowest_p99"] = slowest_p99(cell)
        for stat in ("READ_p50", "READ_p99"):
            if stat in cell:
                out[f"{base}:{stat}"] = cell[stat]
    return out


# fennec-server's mode against Redis's: the same against the same, and
# fennec-server buffered against Redis with its snapshots alone (no append-only
# file), which keeps no log and is the nearest to a cache.
SAME_MODE = (("durable", "durable"), ("buffered", "buffered"))
AGAINST_SNAPSHOTS = (("buffered", "snapshot"),)


def redis_compared(cells, modes=SAME_MODE):
    """The cells measured for fennec-server in Docker and for Redis alike, as
    (mode, workload, clients, ours, theirs), durable first: the same mode
    against the same, or whatever `modes` pairs (ours, Redis's)."""
    out = []
    for mode, redis_mode in modes:
        for wl in YCSB_WORKLOADS:
            for n in sorted({int(k[3]) for k in cells if k[0] == "redis" and k[1] == redis_mode}):
                ours = cells.get(("server-docker", mode, wl, str(n)))
                theirs = cells.get(("redis", redis_mode, wl, str(n)))
                if ours and theirs:
                    out.append((mode, wl, n, ours, theirs))
    return out


def redis_facts():
    """How many cells were measured both ways (`redis:both`) and in how many
    Redis did more operations a second (`redis:lost`); and the same against
    Redis with its snapshots alone (`redis:snapshot_both`,
    `redis:snapshot_lost`). A page may say "none of the 33 cells", and the
    build fails when one stops being so."""
    cells = ycsb_cells()
    out = {}
    for both, lost, modes in (("redis:both", "redis:lost", SAME_MODE),
                              ("redis:snapshot_both", "redis:snapshot_lost", AGAINST_SNAPSHOTS)):
        compared = redis_compared(cells, modes)
        if compared:
            out[both] = len(compared)
            out[lost] = sum(1 for *_, ours, theirs in compared if theirs["ops_s"] > ours["ops_s"])
    return out


# A read by key in Docker taken apart (`make roundtrip-bench`): its medians
# are in results/requests.tsv, and benchmarks-requests.html's table is held to
# them like any page (`rt:docker:read:<part>`, microseconds).
ROUND_TRIP_ROWS = (
    ("rt:docker:read:round_trip", "round_trip_us"),
    ("rt:docker:read:inside", "inside_us"),
)


def round_trip_facts():
    medians = results_medians()
    return {fact: medians[("requests", "fennec-server-docker:read", metric)]
            for fact, metric in ROUND_TRIP_ROWS
            if ("requests", "fennec-server-docker:read", metric) in medians}


# Every other figure the pages quote (`figures.FIGURES`), by
# `res:<family>|<cell>|<metric>|<scale>`: the median of its results, which
# the claim reads in the page's unit by the scale.
def res_fact(family, cell, metric, scale):
    return f"res:{family}|{cell}|{metric}|{scale}"


def res_facts():
    medians = results_medians()
    out = {}
    for _, _, family, cell, metric, scale in figures.FIGURES:
        v = medians.get((family, cell, metric))
        if v is not None:
            out[res_fact(family, cell, metric, scale)] = v
    return out


# What a YCSB cell did on a day whose runs a later night replaced
# (`ycsbwas:<date>:<system>:<mode>:<workload>:<threads>`): a page that says
# what a cell read before a change, or on another day, quotes a median the
# current one has left behind. The lines are still in results/ycsb.tsv,
# superseded and in no current median, so the figure is held to them: the
# median of that day's runs of the cell, each run its last line of the day.
def ycsb_was_facts():
    wanted = {fact for _, _, fact in figures.YCSB if fact.startswith("ycsbwas:")}
    if not wanted:
        return {}
    latest = {}
    for r in result_rows():
        if r["family"] == "ycsb" and r["metric"] in ("ops_s", "failed", "env_failed"):
            latest[(r["date"], r["cell"], r["run"], r["metric"])] = r["value"]
    runs = {}
    for (date, cell, run, metric), v in latest.items():
        if metric != "ops_s" or any(latest.get((date, cell, run, f), "0").strip() in ("1", "1.0")
                                    for f in ("failed", "env_failed")):
            continue
        try:
            runs.setdefault(f"ycsbwas:{date}:{cell}", []).append(float(v))
        except ValueError:
            pass
    return {fact: sorted(v)[len(v) // 2] for fact, v in runs.items() if fact in wanted}


# A ratio a page draws from two figures (`figures.RATIOS`) is computed from
# the two facts, so it moves with them: "about 21 times fennecdb's module"
# stood on vs-pglite.html while the module grew from 174 KB to 292 and the
# ratio fell to 13, each size beside it held and the sentence held by
# nothing. `lead_pct` is how far the first is ahead of the second, in
# percent; `times` the first over the second.
RATIO_KINDS = {
    "lead_pct": (lambda a, b: (a / b - 1) * 100, "%"),
    "times": (lambda a, b: a / b, " times"),
}


def ratio_fact(kind, over, under):
    return f"ratio:{kind}:{over} over {under}"


def ratio_units(ratios):
    return {fact: RATIO_KINDS[fact.split(":")[1]][1] for fact in ratios}


def ratio_facts(truth):
    """Each ratio of `figures.RATIOS` whose two facts `truth` holds."""
    out = {}
    for _, _, kind, over, under in figures.RATIOS:
        a, b = truth.get(over), truth.get(under)
        if a is not None and b:
            out[ratio_fact(kind, over, under)] = RATIO_KINDS[kind][0](a, b)
    return out


# What the bench's figures give: every fact with the unit a drifted claim is
# reported in, and the prefixes that say a fact is one of them.
BENCH_FACTS = ("ycsb:", "ycsbwas:", "ycsbms:", "redis:", "rt:", "res:")
SIZE_FACTS = ("ffi:", "sz:")


def bench_facts():
    ycsb = {**ycsb_facts(), **ycsb_was_facts()}
    latency = {**ycsb_latency_facts(), **round_trip_facts()}
    counts = redis_facts()
    # The counts are of cells; a page says `none` for how many Redis led in.
    res = res_facts()
    unit = {**{k: " k ops/s" for k in ycsb}, **{k: " ms" for k in latency},
            **{k: " cells" for k in counts}, **{k: " (results)" for k in res}}
    return {**ycsb, **latency, **counts, **res}, unit


# ---- Redis on benchmarks-ycsb.html#ycsb
#
# Redis's part of the YCSB section is in the page only once the results hold
# a Redis cell: until then there is no Redis column at all, rather than an
# empty one. Its prose is the page's, between `<!-- ycsb redis: begin -->`
# and `<!-- ycsb redis: end -->` (a span or several, all kept or all taken
# out), and its figures are written in at `<!-- ycsb redis: tables -->`,
# `lost`, `memory` and `grid` from the medians -- so each is the median, and
# the full grid's claims, which read the page as built, hold it so.

REDIS_SPAN = re.compile(r"<!-- ycsb redis: begin -->([\s\S]*?)<!-- ycsb redis: end -->")
REDIS_MARK = re.compile(r"<!-- ycsb redis: (tables|lost|memory|grid) -->")
YCSB_LABELS = {
    "A": "A: 50% read, 50% update",
    "B": "B: 95% read, 5% update",
    "C": "C: 100% read",
    "D": "D: 95% read the latest, 5% insert",
    "E": "E: 95% scan, 5% insert",
    "F": "F: 50% read, 50% read-modify-write",
}


def kops(ops):
    """Operations a second as the YCSB tables write them: thousands, to
    three figures."""
    k = ops / 1000
    return f"{k:.2f}" if k < 10 else f"{k:.1f}" if k < 100 else f"{k:.0f}"


def ms(us):
    """A latency in microseconds as the YCSB tables write it, in ms."""
    m = us / 1000
    if m < 1:
        return f"{m:.2f}"
    if m < 100:
        return f"{m:.1f}"
    return f"{m:,.0f}".replace(",", " ")


def megabytes(n):
    return f"{n / 1e6:,.0f}".replace(",", " ") + " MB"


def slowest_p99(cell):
    """The p99 of a cell's slowest operation, which the tables put under it."""
    return max(cell[f"{op}_p99"] for op in YCSB_OPS if f"{op}_p99" in cell)


def redis_figure(cell, bold):
    if cell is None:
        return '<td class="n">&nbsp;</td>'
    figure = f"{kops(cell['ops_s'])} k"
    if bold:
        figure = f"<b>{figure}</b>"
    return f'<td class="n">{figure}<br><small>p99 {ms(slowest_p99(cell))} ms</small></td>'


def redis_tables(cells):
    """fennec-server in Docker beside Redis, mode for mode, at 1 and 16
    clients, each pair's leader in bold; Redis's snapshots alone beside the
    buffered pair, against neither."""
    get = lambda system, mode, wl, n: cells.get((system, mode, wl, str(n)))
    out = []
    for mode, caption, extra in (
        ("durable", "<p>Durable: fennec-server's <code>--sync always</code> against Redis's "
                    "<code>appendfsync always</code>, an fsync before each answer, both in "
                    "Docker's virtual machine:</p>", None),
        ("buffered", "<p>Buffered, both in Docker as well: <code>--sync 250</code> against <code>appendfsync "
                     "everysec</code>, and beside them Redis with its snapshots alone, which "
                     "nothing here is measured against:</p>", "snapshot"),
    ):
        head = []
        for n in (1, 16):
            clients = "1 client" if n == 1 else f"{n} clients"
            head.append(f'<th class="n">fennec-server, {clients}</th><th class="n">Redis, {clients}</th>')
            if extra:
                head.append(f'<th class="n">Redis, snapshots, {clients}</th>')
        rows = []
        for wl in YCSB_WORKLOADS:
            tds = []
            for n in (1, 16):
                ours, theirs = get("server-docker", mode, wl, n), get("redis", mode, wl, n)
                lead = ours and theirs and (ours["ops_s"] >= theirs["ops_s"])
                tds.append(redis_figure(ours, bool(lead)))
                tds.append(redis_figure(theirs, bool(ours and theirs and not lead)))
                if extra:
                    tds.append(redis_figure(get("redis", extra, wl, n), False))
            if all(t == '<td class="n">&nbsp;</td>' for t in tds):
                continue  # C writes nothing and is measured buffered alone
            rows.append(f"<tr><td>{YCSB_LABELS[wl]}</td>{''.join(tds)}</tr>")
        if rows:
            out.append(f'{caption}\n<div class="tbl">\n<table>\n<thead><tr><th>{mode}</th>'
                       f'{"".join(head)}</tr></thead>\n<tbody>\n' + "\n".join(rows)
                       + "\n</tbody>\n</table>\n</div>")
    return "\n".join(out)


def redis_lost(cells):
    """Every cell in which Redis does more operations a second than
    fennec-server in Docker, the same mode against the same mode."""
    compared = redis_compared(cells)
    lost = []
    for mode, wl, n, ours, theirs in compared:
        if theirs["ops_s"] > ours["ops_s"]:
            clients = "one client" if n == 1 else f"{n} clients"
            lost.append(f"<li>{mode} {wl}, {clients}: {kops(ours['ops_s'])} k against "
                        f"{kops(theirs['ops_s'])} k, p99 {ms(slowest_p99(ours))} ms against "
                        f"{ms(slowest_p99(theirs))} ms</li>")
    if not lost:
        return f"<p>None of the {len(compared)} cells measured both ways.</p>"
    return (f"<p>{len(lost)} of the {len(compared)} cells measured both ways:</p>\n<ul>\n"
            + "\n".join(lost) + "\n</ul>")


def redis_memory(cells):
    """What each server held after A, B, C, F and D, on disk and in memory
    (its container's anonymous and shared memory), mode by mode."""
    systems = (("server-docker", "fennec-server in Docker"), ("redis", "Redis"),
               ("pg", "PostgreSQL"), ("mongo", "MongoDB"))
    modes = [m for m in ("durable", "buffered", "snapshot")
             if any(k[1] == m and k[2] == "memory-ABCFD" for k in cells)]
    head = "".join(f'<th class="n">{m}, on disk</th><th class="n">{m}, in memory</th>' for m in modes)
    rows = []
    for system, name in systems:
        tds = []
        for m in modes:
            for what in ("size", "memory"):
                cell = cells.get((system, m, f"{what}-ABCFD", "1"))
                tds.append(f'<td class="n">{megabytes(cell["ops"])}</td>' if cell and "ops" in cell
                           else '<td class="n">&nbsp;</td>')
        if any("MB" in t for t in tds):
            rows.append(f"<tr><td>{name}</td>{''.join(tds)}</tr>")
    if not rows:
        return ""
    return (f'<div class="tbl">\n<table>\n<thead><tr><th>after A to F</th>{head}</tr></thead>\n'
            f'<tbody>\n' + "\n".join(rows) + "\n</tbody>\n</table>\n</div>")


def redis_grid(cells):
    """Redis's rows of the full grid, as the others' are written."""
    order = {"durable": 0, "buffered": 1, "snapshot": 2}
    keys = sorted((k for k in cells if k[0] == "redis" and k[2] in YCSB_WORKLOADS),
                  key=lambda k: (order.get(k[1], 3), k[2], int(k[3])))
    rows = []
    for k in keys:
        cell = cells[k]
        ops = "; ".join(f"{op.lower()} {ms(cell[f'{op}_p50'])} ms / {ms(cell[f'{op}_p99'])} ms"
                        for op in YCSB_OPS if f"{op}_p50" in cell and f"{op}_p99" in cell)
        rows.append(f'<tr><td>Redis</td><td>{k[1]}</td><td>{k[2]}</td><td class="n">{k[3]}</td>'
                    f'<td class="n">{kops(cell["ops_s"])} k</td><td>{ops}</td></tr>')
    return "\n".join(rows)


def ycsb_redis(body):
    """The page with Redis's part of the YCSB section written in where the
    results hold a Redis cell, and taken out where they hold none."""
    if "<!-- ycsb redis:" not in body:
        return body
    cells = ycsb_cells()
    if not any(k[0] == "redis" and k[2] in YCSB_WORKLOADS for k in cells):
        return REDIS_MARK.sub("", REDIS_SPAN.sub("", body))
    made = {"tables": redis_tables, "lost": redis_lost, "memory": redis_memory, "grid": redis_grid}
    body = REDIS_SPAN.sub(lambda m: m.group(1), body)
    return REDIS_MARK.sub(lambda m: made[m.group(1)](cells), body)


def glue_lines():
    """Lines in the `Fennec` class -- the wasm glue the docs put a number on."""
    src = open(os.path.join(REPO, "web", "fennec.js"), encoding="utf-8").read().splitlines()
    start = next(i for i, ln in enumerate(src) if ln.startswith("export class Fennec {"))
    end = next(i for i in range(start + 1, len(src)) if src[i] == "}")
    return end - start + 1


def workspace_version():
    """`version` under [workspace.package] in the root Cargo.toml."""
    body = open(os.path.join(REPO, "Cargo.toml"), encoding="utf-8").read()
    return re.search(r'^version = "([^"]+)"', body, re.MULTILINE).group(1)


# The two releases a page names beside the workspace's own. Constants, not git
# tags: the site job checks out no tags, and the network is no input of a
# build. `named_releases` holds them to the workspace's version.
#
# GitHub's Latest, which the install scripts and Homebrew give: never a
# candidate, so at one the release before it. A release's version pull request
# moves it.
LATEST = "0.2.0"
# The release whose app the download page links. A candidate's carries one too
# (1.0.0-rc.1's alone does not), but desktop.yml attaches it, a release's as a
# candidate's, once the release is published: moved with the version, the
# page's first button would be a 404 until then. So no version's pull request
# moves this; one of its own does once the files are there (RELEASING.md, step
# 5), and until then the page links the app of a release before it and says so.
# No build can tell that it was forgotten: tools/release-verify.sh says it.
APP_RELEASE = "0.2.0"


def is_candidate(version):
    return re.fullmatch(r"\d+\.\d+\.\d+", version) is None


def release_order(version):
    """A key that sorts versions as their releases come: a candidate before
    the release it is of, rc.2 before rc.10."""
    core, _, rc = version.partition("-rc.")
    return (*map(int, core.split(".")), not rc, int(rc or 0))


def named_releases():
    """`(LATEST, APP_RELEASE)`, held to the workspace's version: Latest is it
    at a full release and a full release before it at a candidate; the app's is
    it or a release before it, at a candidate none before Latest."""
    v = workspace_version()
    if not is_candidate(v):
        for name, release in (("LATEST", LATEST), ("APP_RELEASE", APP_RELEASE)):
            if release_order(release) > release_order(v):
                # A patch's, from release/X.Y: a page links the workspace's files, so main's version moves with these.
                raise SystemExit(f"site/build.py: {name} {release} is past the workspace's release {v}, whose files the pages "
                                 "would go on giving: main takes a patch's version (RELEASING.md, \"A security release\")")
            if release != v and name == "LATEST":
                raise SystemExit(f"site/build.py: the workspace is at release {v}: move {name} ({release}) to it")
    elif is_candidate(LATEST) or release_order(LATEST) >= release_order(v):
        raise SystemExit(f"site/build.py: LATEST {LATEST} is no full release before the candidate {v}")
    elif not release_order(LATEST) <= release_order(APP_RELEASE) <= release_order(v):
        raise SystemExit(f"site/build.py: APP_RELEASE {APP_RELEASE} is no release from {LATEST}, GitHub's Latest, "
                         f"to the candidate {v}")
    return LATEST, APP_RELEASE


BUDGETS = os.path.join(REPO, "tools", "size-budgets.json")


def binary_facts():
    """`(facts, units)` of the binaries a release ships, as CI's build job
    measured them (tools/size-budgets.json, which that job holds within 1%
    of what it builds): each in KB of 1024 bytes (`kb_bin_<name>`), and
    the image's figure, its one file `fennec-server`, in MB of 10^6 bytes
    (`mb_image`) -- not what `docker images` reports."""
    with open(BUDGETS, encoding="utf-8") as f:
        entries = json.load(f)["binaries"]
    facts = {f"kb_bin_{name}": e["measured"] / 1024 for name, e in entries.items()}
    if "fennec-server" in entries:
        facts["mb_image"] = entries["fennec-server"]["measured"] / 1e6
    return facts, {k: " MB" if k.startswith("mb") else " KB" for k in facts}


def app_facts():
    """`(facts, units)` of fennec studio's downloads, as desktop.yml's build
    jobs last made them: tools/size-budgets.json's `assets.desktop`, whose
    measurement each job holds its download under a tenth over
    (tools/size_check.py). In MB of 10^6 bytes, as the image's figure is,
    each by the system and processor its pattern names:
    `fennec-studio-*macos-arm64.dmg` is `mb_app_macos-arm64`."""
    with open(BUDGETS, encoding="utf-8") as f:
        entries = json.load(f)["assets"]["desktop"]
    facts = {"mb_app_" + pattern.partition("*")[2].partition(".")[0]: e["measured"] / 1e6
             for pattern, e in entries.items()}
    return facts, {k: " MB" for k in facts}


def compressed(path):
    """`(gzip, brotli)` bytes for a file that is served over HTTP.

    What a reader downloads is the compressed form, so that is the number the
    site quotes -- and a quoted number has to be checkable or it rots, which
    is the whole point of this file. gzip comes from the standard library.
    Brotli does not exist there, so it comes from the `brotli` CLI; when that
    is missing the caller is told, and the brotli claims are reported as
    unverified rather than quietly passed.
    """
    return compressed_bytes(open(path, "rb").read())


def compressed_bytes(raw):
    """[`compressed`] of bytes in hand."""
    gz = len(gziplib.compress(raw, 9, mtime=0))
    exe = shutil.which("brotli")
    if not exe:
        return gz, None
    out = subprocess.run(
        [exe, "-c", "-q", "11"], input=raw, stdout=subprocess.PIPE, check=True
    ).stdout
    return gz, len(out)


def app_bundle(entry):
    """An app that connects to a server, bundled and minified by esbuild
    through `entry` (`APP`): its bytes, or None without esbuild -- the
    claims on it are then reported unverified, as brotli's are."""
    if ESBUILD is None:
        return None
    run = subprocess.run(
        [ESBUILD, "--bundle", "--minify", "--format=esm", "--target=es2022", "--log-level=error"],
        input=APP.format(entry=f"./{entry}"), capture_output=True, text=True,
        # The text on stdin resolves its imports from here.
        cwd=os.path.join(REPO, "web"),
    )
    if run.returncode != 0:
        raise SystemExit(f"esbuild failed on the app through {entry}:\n{run.stderr}")
    return run.stdout.encode("utf-8")


STUDIO_CRATE = os.path.join(REPO, "crates", "fennec-http")
_STUDIO_SENT = {}


class Uncounted(SystemExit):
    """A tree whose first load this tree's build script does not count: its
    page names a file the script does not list, or one the tree does not
    hold where the script reads it; and this tree itself, lacking any file
    the script lists. It ends a build of the site as any refusal does; the
    size report (crates/fennec-wasm/size_report.py), counting a pull
    request's base by the head's script, catches it, says it and counts
    that side as absent."""


def studio_listed():
    """`({path: file}, sources)` of this tree's crates/fennec-http/build.rs:
    every file it embeds, by the path it is served at under `/_studio/` and
    from the repository's root (its `FILES`), and what it reads of its own
    crate as it runs, itself and each module it takes by `#[path]`.
    [`studio_sent`] holds the first to what the script then embeds."""
    with open(os.path.join(STUDIO_CRATE, "build.rs"), encoding="utf-8") as f:
        script = f.read()
    files = script[script.index("const FILES"):]
    listed = dict(re.findall(r'\(\s*"([^"]+)",\s*"([^"]+)",', files[:files.index("\n];")]))
    return listed, ["build.rs"] + re.findall(r'^#\[path = "([^"]+)"\]', script, re.M)


def studio_sent(repo=REPO):
    """`{path: bytes}`: what fennec-server sends a browser for each of
    fennec studio's files in the tree in `repo` -- the gzip
    crates/fennec-http/build.rs embeds, or the file where gzip does not
    shrink it -- made by that build script itself, compiled with the pinned
    rustc as `make wasm` takes it and run as cargo runs it (some 2 s, once
    a tree). None without a rustc: the figures on it are then reported
    unverified.

    The script is this tree's whatever tree is counted, the size report's
    base too, which may be from before there was one: it runs in a folder
    of this count's alone, laid out as a repository, its own sources this
    tree's and the files it lists copies of `repo`'s, so nothing is written
    into the tree counted and a count beside it takes nothing of it.

    A file it lists that another tree lacks is no entry of the answer: the
    base of a pull request adding a file to the studio is counted by what
    it has, an empty file standing in the folder for the script to read.
    [`studio_gz_bytes`] refuses a tree whose page names such a file before
    anything is built. This tree lacking one is [`Uncounted`]: no server is
    built from it."""
    repo = os.path.realpath(repo)
    if repo in _STUDIO_SENT:
        return _STUDIO_SENT[repo]
    listed, sources = studio_listed()
    lacks = sorted(name for name, file in listed.items() if not os.path.isfile(os.path.join(repo, file)))
    if lacks and repo == os.path.realpath(REPO):
        raise Uncounted(f"{repo} has no {', '.join(sorted(listed[name] for name in lacks))}, "
                        "which this tree's crates/fennec-http/build.rs lists")
    home = os.path.expanduser("~/.cargo/bin/rustc")
    rustc = home if os.path.exists(home) else shutil.which("rustc")
    sent = None
    if rustc:
        # A folder of this count's alone, gone with it however it ends: the
        # site's build, the size report and its test count in one checkout,
        # and with one folder for all, a count beginning took it from under
        # the one running.
        target = os.path.join(REPO, "target")
        os.makedirs(target, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix="site-studio-", dir=target) as work:
            exe = os.path.join(work, "build-script")
            script = os.path.join(STUDIO_CRATE, "build.rs")
            built = subprocess.run([rustc, "--edition", "2021", "-O", "-o", exe, script],
                                   cwd=REPO, capture_output=True, text=True)
            if built.returncode != 0:
                raise SystemExit(f"rustc failed on crates/fennec-http/build.rs:\n{built.stderr}")
            tree = os.path.join(work, "tree")
            crate = os.path.join(tree, "crates", "fennec-http")
            copies = [(os.path.join(STUDIO_CRATE, source), os.path.join(crate, source)) for source in sources]
            copies += [(None if name in lacks else os.path.join(repo, file), os.path.join(tree, file))
                       for name, file in listed.items()]
            for held, to in copies:
                os.makedirs(os.path.dirname(to), exist_ok=True)
                if held:
                    shutil.copyfile(held, to)
                else:
                    # The script reads every file it lists: an empty one where
                    # the tree has none, left out of the answer below.
                    open(to, "wb").close()
            out = os.path.join(work, "out")
            env = {**os.environ, "OUT_DIR": out, "CARGO_FEATURE_STUDIO": "1", "CARGO_MANIFEST_DIR": crate}
            ran = subprocess.run([exe], cwd=crate, env=env, capture_output=True, text=True)
            if ran.returncode != 0:
                raise SystemExit(f"crates/fennec-http/build.rs failed over {repo}:\n{ran.stderr}")
            files = os.path.join(out, "studio")
            sent = {name: os.path.getsize(os.path.join(files, name)) for name in os.listdir(files)}
        if set(sent) != set(listed):
            raise SystemExit("crates/fennec-http/build.rs embeds other files than site/build.py reads from its list: "
                             + ", ".join(sorted(set(sent) ^ set(listed))))
        for name in lacks:
            del sent[name]
    _STUDIO_SENT[repo] = sent
    return sent


def studio_gz_bytes(repo=REPO):
    """fennec studio's first load, in bytes: its page, and each stylesheet
    and module the page names (`client.js`, `builder.js` and `http.js` are
    web/'s, which the server serves beside the studio's own), each as
    fennec-server sends it to a browser ([`studio_sent`]); None without a
    rustc. `repo` is the tree counted: the size report counts a pull
    request's base by this one rule too, this tree's build script over that
    tree's files. A page naming a file the script does not list is
    [`Uncounted`], and so is one naming a file its tree does not hold where
    the script reads it, as the base of a pull request moving a module is;
    a file the tree lacks and its page does not name is no part of its
    first load, and the tree is counted without it ([`studio_sent`])."""
    with open(os.path.join(repo, "studio", "index.html"), encoding="utf-8") as f:
        page = f.read()
    names = re.findall(r'<link rel="(?:stylesheet|modulepreload)" href="([^"]+)"', page)
    listed = studio_listed()[0]
    unlisted = sorted(set(names) - set(listed))
    if unlisted:
        raise Uncounted(f"studio/index.html of {os.path.realpath(repo)} names {', '.join(unlisted)}, "
                        "which this tree's crates/fennec-http/build.rs does not list")
    lacks = sorted(file for file in map(listed.get, {"index.html", *names})
                   if not os.path.isfile(os.path.join(repo, file)))
    if lacks:
        raise Uncounted(f"{os.path.realpath(repo)} has no {', '.join(lacks)}, where this tree's "
                        "crates/fennec-http/build.rs reads what its page names")
    sent = studio_sent(repo)
    if sent is None:
        return None
    return sent["index.html"] + sum(sent[name] for name in names)


def studio_gz():
    """[`studio_gz_bytes`] in KB, None without a rustc."""
    total = studio_gz_bytes()
    return None if total is None else total / 1024


SYNC_SCENARIOS = os.path.join(REPO, "integrations", "sync-scenarios.json")


def sync_scenarios():
    """How many scenarios both sync runners are held to: the file's, every
    one of which `make sync-scenarios-check` asks both to have passed."""
    with open(SYNC_SCENARIOS, encoding="utf-8") as f:
        return len(json.load(f)["scenarios"])


FFI_SIZES = os.path.join(REPO, "integrations", "ffi-sizes.md")
WASM_SIZES = os.path.join(REPO, "crates", "fennec-wasm", "sizes.json")
# The features the design file counts as plugins, extras one kind of app needs.
EXTRAS = ("geo", "collate", "sparse", "analytics")


# The module's two ends as size_facts names them, by their entries in
# tools/size-budgets.json's `browser`: every feature, and none.
WASM_ENDS = (("full", "fennec.wasm"), ("none", "fennec-min.wasm"))


def size_facts():
    """`(facts, units)` of the sizes kept in files committed from a
    measurement: the native library's in MB (`ffi:<target>`, CI's own table,
    held to a fresh run by integrations/ffi_sizes_check.py) and the browser
    module's in KB (`sz:...`), which a page quotes to the digit it writes:
    its two ends what tools/size-budgets.json measured, held to the built
    modules by the test job, and what each feature adds and saves and its
    code by crate `make wasm-sizes JSON=1`'s, regenerated at each release
    (`sz:share:...` a part's share of the code, in percent)."""
    truth = {}
    if os.path.exists(FFI_SIZES):
        for target, nbytes in FFI_ROW.findall(open(FFI_SIZES, encoding="utf-8").read()):
            truth[f"ffi:{target}"] = int(nbytes) / 1e6
    with open(BUDGETS, encoding="utf-8") as f:
        browser = json.load(f).get("browser", {})
    if os.path.exists(WASM_SIZES) and all(name in browser for _, name in WASM_ENDS):
        rec = json.load(open(WASM_SIZES, encoding="utf-8"))
        for end, name in WASM_ENDS:
            for k in size_budgets.COMPRESSIONS:
                if k in browser[name]:
                    truth[f"sz:{end}:{k}"] = browser[name][k]["measured"] / 1024
        for f, row in rec["features"].items():
            for way in ("added", "saved"):
                for k, v in row[way].items():
                    truth[f"sz:{f}:{way}:{k}"] = v / 1024
        # The plugins of docs/design/browser-module.md's rule, what leaving
        # each out of the full module saves, and the core that is left.
        truth["sz:extras:brotli"] = sum(truth[f"sz:{f}:saved:brotli"] for f in EXTRAS if f"sz:{f}:saved:brotli" in truth)
        truth["sz:core:brotli"] = truth["sz:full:brotli"] - truth["sz:extras:brotli"]
        truth["sz:share:extras"] = 100 * truth["sz:extras:brotli"] / truth["sz:full:brotli"]
        code = rec["code"]
        truth["sz:code"] = code["code"] / 1024
        truth["sz:data"] = code["data"] / 1024
        for k, v in code["parts"].items():
            truth[f"sz:part:{k}"] = v / 1024
        # The page's groups: the sum of the parts that match, so a part the
        # report splits differently moves no figure by itself.
        parts = code["parts"]
        mine = {k: v for k, v in parts.items() if k.startswith("fennec")}
        std = {k: v for k, v in parts.items() if not k.startswith("fennec")}
        group = lambda d, pat: sum(v for k, v in d.items() if re.search(pat, k)) / 1024
        truth["sz:own"] = sum(mine.values()) / 1024
        truth["sz:std"] = sum(std.values()) / 1024
        truth["sz:own:engine"] = group(mine, r"^fennec_core::engine")
        truth["sz:own:ql"] = group(mine, r"^fennec_ql::(parser|lexer)$")
        truth["sz:own:vector"] = group(mine, r"^fennec_core::vector")
        truth["sz:own:sorted"] = group(mine, r"^fennec_core::sorted")
        truth["sz:own:rest"] = truth["sz:own"] - sum(truth[f"sz:own:{n}"] for n in ("engine", "ql", "vector", "sorted"))
        truth["sz:std:vec"] = group(std, r"^std: Vec, String, Box$")
        truth["sz:std:sort"] = group(std, r"^std: sort$")
        truth["sz:std:hashmap"] = group(std, r"^std: HashMap$")
        truth["sz:std:fmt"] = group(std, r"^std: core::fmt, the rest$")
        truth["sz:std:rest"] = truth["sz:std"] - sum(truth[f"sz:std:{n}"] for n in ("vec", "sort", "hashmap", "fmt"))
        # Each row's share of the code, which the table writes beside its KB:
        # computed from the same parts, so a share cannot stay behind the
        # figure it is a share of (three did, by 0.1 to 0.5 of a point).
        for k in [k for k in truth if k.startswith(("sz:own", "sz:std"))]:
            truth["sz:share:" + k[len("sz:"):]] = 100 * truth[k] / truth["sz:code"]
    unit = lambda k: " MB" if k.startswith("ffi:") else "%" if k.startswith("sz:share:") else " KB"
    return truth, {k: unit(k) for k in truth}


def browser_budgets(figures):
    """What a page downloads, held to tools/size-budgets.json's `browser`
    (tools/size_budgets.py judges): `figures` maps `(artifact, compression)`
    to the bytes `check_claims` measured, None where it could not (no
    `brotli`, no esbuild, a module not built), so nothing is measured
    twice. Under CI the table goes to the log and the job's summary, the
    figures a pull request writes when one moves past its room."""
    with open(BUDGETS, encoding="utf-8") as f:
        entries = json.load(f).get("browser", {})
    rows, problems = size_budgets.run_browser(entries, figures)
    if os.environ.get("CI"):
        text = size_budgets.table(rows, "figure")
        print("\n  what a page downloads, against tools/size-budgets.json:\n" + text)
        summary = os.environ.get("GITHUB_STEP_SUMMARY")
        if summary and __name__ == "__main__":
            with open(summary, "a", encoding="utf-8") as f:
                f.write("What a page downloads, against tools/size-budgets.json\n\n" + text + "\n")
    return problems


def rustc_version():
    """`rustc -V` of the release rust-toolchain.toml pins, taken as `make
    wasm` takes it (rustup's own first, as the Makefile prefers its cargo):
    under CI the compiler of the module the sizes are read from, said with
    them, since a toolchain moves sizes with no change of ours
    (docs/design/crates.md#toolchain)."""
    home = os.path.expanduser("~/.cargo/bin/rustc")
    try:
        return subprocess.run([home if os.path.exists(home) else "rustc", "-V"], cwd=REPO,
                              capture_output=True, text=True, check=True).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return "no rustc found"


def check_claims():
    """Compares every number in CLAIMS against the thing it describes."""
    web = lambda name: os.path.join(REPO, "web", name)
    wasm = web("fennec.wasm")
    if not os.path.exists(wasm):
        # The copy step above already said so. The bench's figures, the
        # binaries' and the studio's need no module, so they are still held
        # to their truth.
        bench, bench_unit = bench_facts()
        sizes, sizes_unit = size_facts()
        binaries, binaries_unit = binary_facts()
        downloads, downloads_unit = app_facts()
        truth = {**bench, **sizes, **binaries, **downloads, "kb_studio_gz": studio_gz(),
                 "scenarios": sync_scenarios()}
        # The ratios both of whose figures need no module.
        ratios = ratio_facts(truth)
        unit = {**bench_unit, **sizes_unit, **binaries_unit, **downloads_unit, "kb_studio_gz": " KB",
                "scenarios": " scenarios", **ratio_units(ratios)}
        return claims_against({**truth, **ratios}, unit,
                              lambda f: f.startswith(BENCH_FACTS + SIZE_FACTS) or f in binaries
                              or f.startswith("mb_app_")
                              or f in ("kb_studio_gz", "scenarios") or f in ratios)
    size = os.path.getsize(wasm)
    wasm_gz, wasm_br = compressed(wasm)
    # Every figure in bytes, by its artifact's name in tools/size-budgets.json
    # (`browser_budgets`), measured once here for the claims and the budgets.
    figures = {("fennec.wasm", "raw"): size, ("fennec.wasm", "gzip"): wasm_gz,
               ("fennec.wasm", "brotli"): wasm_br}
    # The client is fennec.js and the two modules it imports, as a page loads
    # them with no build step.
    client = b"".join(open(web(n), "rb").read() for n in CLIENT_MODULES if n != "client.js")
    client_gz, client_br = compressed_bytes(client)
    figures.update({("client", "raw"): len(client), ("client", "gzip"): client_gz,
                    ("client", "brotli"): client_br})
    kb = lambda n: None if n is None else n / 1024
    # The module built without the indexes or the schema check (`make
    # wasm-lite`) and the one with no feature at all (`make wasm-min`),
    # test builds no package ships, whose sizes the docs quote as build
    # options, where they were built: a claim on one missing says so.
    other = {}
    for key, name in (("lite", "fennec-lite.wasm"), ("min", "fennec-min.wasm")):
        if os.path.exists(web(name)):
            gz, br = compressed(web(name))
            raw = os.path.getsize(web(name))
            figures.update({(name, "raw"): raw, (name, "gzip"): gz, (name, "brotli"): br})
            other[f"kb_{key}"] = kb(raw)
            other[f"kb_{key}_gz"] = kb(gz)
            other[f"kb_{key}_br"] = kb(br)
    apps = {}
    for key, entry, name in (("kb_app", "fennec.js", "app"), ("kb_app_client", "client.js", "app-client")):
        bundle = app_bundle(entry)
        gz, br = (None, None) if bundle is None else compressed_bytes(bundle)
        figures.update({(name, "raw"): None if bundle is None else len(bundle),
                        (name, "gzip"): gz, (name, "brotli"): br})
        apps[key] = None if bundle is None else kb(len(bundle))
        apps[f"{key}_gz"] = kb(gz)
        apps[f"{key}_br"] = kb(br)
    studio = studio_gz_bytes()
    figures[("studio", "gzip")] = studio
    truth = {
        "bytes": size,
        "kb": kb(size),
        "kb_gz": kb(wasm_gz),
        "kb_br": kb(wasm_br),
        "kb_client": kb(len(client)),
        "kb_client_gz": kb(client_gz),
        "kb_client_br": kb(client_br),
        # What the browser actually pays: the module and the client together.
        "kb_br_all": kb(wasm_br + client_br) if wasm_br else None,
        **other,
        **apps,
        "glue": glue_lines(),
        # The tag the docs tell people to pull. It follows the workspace
        # version rather than the last release, so a version bump that
        # forgets the README is caught at the bump rather than after it
        # has shipped.
        "version": workspace_version(),
        "kb_studio_gz": kb(studio),
        "scenarios": sync_scenarios(),
    }
    bench, bench_unit = bench_facts()
    sizes, sizes_unit = size_facts()
    binaries, binaries_unit = binary_facts()
    downloads, downloads_unit = app_facts()
    unit = {"glue": " lines", "version": "", "bytes": " bytes", "scenarios": " scenarios"}
    # Every size fact is in KB; without a default the report of a drifted
    # size died on a KeyError instead of saying which file drifted.
    unit = {**{k: " KB" for k in truth}, **bench_unit, **sizes_unit, **binaries_unit, **downloads_unit, **unit}
    truth = {**truth, **bench, **sizes, **binaries, **downloads}
    ratios = ratio_facts(truth)
    return (claims_against({**truth, **ratios}, {**unit, **ratio_units(ratios)}, lambda f: True)
            + browser_budgets(figures))


# The flags of fennec-shard, which docs/sharding-reference lists in a table of
# their own: a flag added to its usage and not to the table fails the build
# (as a number that drifted does), since nothing else would say the page was
# behind the program.
SHARD_MAIN = os.path.join(REPO, "crates", "fennec-shard", "src", "main.rs")
SHARD_FLAGS_PAGE = os.path.join(ROOT, "content", "docs", "sharding-reference.html")


def check_router_flags():
    """The flags `fennec-shard --help` lists that the first column of the
    reference's table of them lacks, and the rows of it for a flag the
    usage no longer has."""
    usage = re.search(r'const USAGE: &str = "\\\n([\s\S]*?)\n";', open(SHARD_MAIN, encoding="utf-8").read())
    if usage is None:
        return [f"{os.path.relpath(SHARD_MAIN, REPO)}: no USAGE to hold sharding-reference.html's flags to"]
    flags = re.findall(r"^(?: {2}-\w, | {6})(--[a-z][a-z0-9-]*)", usage.group(1), re.M)
    if not flags:
        return ["fennec-shard's usage lists no flag: the pattern that reads it is out of date"]
    page = open(SHARD_FLAGS_PAGE, encoding="utf-8").read()
    # only its own section: the page has other tables
    page = re.search(r'<h2 id="router-flags">[\s\S]*?(?=<h2)', page)
    page = page.group(0) if page else ""
    listed = re.findall(r"<tr><td><code>(?:-\w, )?(--[a-z][a-z0-9-]*)", page)
    return ([f"docs/sharding-reference.html has no row for fennec-shard's {f}" for f in flags if f not in listed]
            + [f"docs/sharding-reference.html has a row for {f}, which fennec-shard's usage no longer has"
               for f in listed if f not in flags])


# What a fold's summary may not be: a bare word that says nothing of what is inside.
FOLD_BARE = {"details", "detail", "method", "methods", "method and details", "measured", "more", "notes"}
# A number in a summary as a page writes one: digits in groups of three and a
# decimal part, and not the end of a name (f32, int8, wasm32).
FOLD_NUMBER = re.compile(r"(?<![\w.,])\d+(?: \d{3})*(?:[.,]\d+)?(?!\w)")


def check_fold_labels():
    """The folds (`<details class="deep">`) whose summary does not say what is
    inside, one line for each, since a reader cannot tell what "Details" hides.
    A fold's first child is a plain `<summary>` of a few words: not a bare
    "Details", "Method" or "Measured", nor "Details: ..."; with no ";" or ":"
    (a phrase, not a list); and a number in it is one the fold itself holds,
    since no claim holds a label's figures to a measurement."""
    problems = []
    for dirpath, _, files in os.walk(os.path.join(ROOT, "content")):
        for name in sorted(files):
            if not name.endswith(".html"):
                continue
            path = os.path.join(dirpath, name)
            rel = os.path.relpath(path, ROOT)
            text = open(path, encoding="utf-8").read()
            for m in re.finditer(r"<details\b([^>]*)>", text):
                if not re.search(r"""\bclass\s*=\s*["'][^"']*\bdeep\b""", m.group(1)):
                    continue
                where = f"{rel}:{text.count(chr(10), 0, m.start()) + 1}"
                end, depth = m.end(), 1
                while depth:
                    tag = re.compile(r"<(/?)details\b").search(text, end)
                    if tag is None:
                        break
                    depth += -1 if tag.group(1) else 1
                    end = tag.end()
                summary = re.match(r"\s*<summary(\b[^>]*)>(.*?)</summary>", text[m.end():], re.S)
                if summary is None:
                    problems.append(f"{where}: a fold's first child is no <summary>, so it names nothing")
                    continue
                if summary.group(1).strip():
                    problems.append(f"{where}: the <summary> has attributes; a fold's label is its bare text")
                    continue
                if "<" in summary.group(2):
                    problems.append(f"{where}: the <summary> holds tags; its label is plain text")
                    continue
                label = re.sub(r"\s+", " ", html.unescape(summary.group(2))).strip()
                said = label.lower().rstrip(" .")
                if not label:
                    problems.append(f"{where}: the <summary> is empty, so the fold names nothing")
                elif said in FOLD_BARE or re.match(r"(?:method and )?details?\s*[:\-–—]", said):
                    problems.append(f"{where}: {label!r} does not say what is inside; name it, as in "
                                    f"'How the lock is taken'")
                elif ";" in label or ":" in label:
                    problems.append(f"{where}: {label!r} has a ';' or ':'; write a phrase, not a list")
                else:
                    body = text[m.end() + summary.end():end]  # what the fold holds, not its label
                    held = re.sub(r"\s+", " ", html.unescape(re.sub(r"<[^>]+>", " ", body)))
                    for number in FOLD_NUMBER.findall(label):
                        if not re.search(r"(?<![\w.,])" + re.escape(number) + r"(?!\w|[.,]\d)", held):
                            problems.append(f"{where}: {label!r} has {number}, which the fold never says; "
                                            f"a figure in a label is one the fold holds")
    return problems


# The names benchmarks-ycsb.html#ycsb's full grid gives each system.
YCSB_NAMES = {"fennec": "fennecdb", "sqlite": "SQLite", "server": "fennec-server",
              "server-docker": "fennec-server in Docker", "pg": "PostgreSQL", "mongo": "MongoDB",
              "redis": "Redis"}


def ycsb_grid_claims(truth):
    """A claim for each cell of benchmarks-ycsb.html#ycsb's full grid: its row
    names the cell, so every one is held to the results, not a few."""
    out = []
    for fact in truth:
        if not fact.startswith("ycsb:"):
            continue
        _, system, mode, wl, threads = fact.split(":")
        out.append((BENCH_YCSB,
                    rf'<tr><td>{re.escape(YCSB_NAMES[system])}</td><td>{mode}</td><td>{wl}</td>'
                    rf'<td class="n">{threads}</td><td class="n">([\d.]+) k</td>', fact, 0))
    return out


FIGURE_CLAIMS = [(rel, pattern, res_fact(family, cell, metric, scale), 0)
                 for rel, pattern, family, cell, metric, scale in figures.FIGURES]
YCSB_PAGE_CLAIMS = [(rel, pattern, fact, 0) for rel, pattern, fact in figures.YCSB]
# What the pages load, on the pages that set it beside another engine's.
SIZE_PAGE_CLAIMS = [
    (BENCH_PAGE, r'<code>fennec.wasm</code></td><td class="n"><b>(\d+) KB</b></td>', "kb_br", 0),
    (BENCH_PAGE, r'<code>fennec.wasm</code></td><td class="n"><b>\d+ KB</b></td><td class="n">(\d+) KB', "kb_gz", 0),
    (BENCH_PAGE, r'and its modules</td><td class="n">(\d+) KB</td>', "kb_client_br", 0),
    (BENCH_PAGE, r'and its modules</td><td class="n">\d+ KB</td><td class="n">(\d+) KB', "kb_client_gz", 0),
    (BENCH_PAGE, r'<code>@fennecdb/web/client</code></td><td class="n">(\d+) KB</td>', "kb_app_client_br", 0),
    ("README.md", r"(\d+) KB brotli in its bundle", "kb_app_client_br", 0),
    ("site/content/docs/vs-sqlite.html", r'<td>(\d+) KB \(<a href="#size">below</a>\)</td>\s*<td>341', "kb_br", 0),
    ("site/content/docs/vs-sqlite.html", r'<code>fennec.wasm</code> [^<]*</td><td class="n"><b>(\d+) KB</b>', "kb_br", 0),
    ("site/content/docs/vs-sqlite.html", r'<code>fennec.wasm</code> [^<]*</td><td class="n"><b>\d+ KB</b></td><td class="n"><b>(\d+) KB</b>', "kb_gz", 0),
    ("site/content/docs/vs-pglite.html", r'<td>(\d+) KB \(<a href="#size">below</a>\)</td>\s*<td>3 740', "kb_br", 0),
    ("site/content/docs/vs-pglite.html", r'<code>fennec.wasm</code> [^<]*</td><td class="n"><b>(\d+) KB</b>', "kb_br", 0),
    ("site/content/docs/vs-pglite.html", r'<code>fennec.wasm</code> [^<]*</td><td class="n"><b>\d+ KB</b></td><td class="n"><b>(\d+) KB</b>', "kb_gz", 0),
]


# The rows of benchmarks-size.html's table of the features, each by a snippet
# of its first cell; `make wasm-sizes JSON=1` writes the figures.
FEATURE_ROWS = {
    "vector": "<code>vector</code>, the HNSW graph",
    "text": "<code>text</code>, <code>match</code> with <code>fuzzy</code> and <code>prefix</code>",
    "sparse": "<code>sparse</code>, <code>@inverted</code>",
    "sorted": "<code>sorted</code>, <code>@sorted</code>, and <code>composite</code> with it",
    "composite": "<code>composite</code>, an index over several fields, beside <code>sorted</code>",
    "geo": "<code>geo</code>, points, and <code>@geo</code> where <code>sorted</code> is",
    "nocase": "<code>nocase</code>",
    "collate": "<code>collate</code>, ICU's order",
    "facets": "<code>facets</code>",
    "highlight": "<code>highlight</code>, beside <code>text</code>",
    "analytics": "<code>analytics</code>",
    "schema": "the schema check, <code>SCHEMA=0</code> without",
}
PARTS_ROWS = [
    ("<b>fennecdb's own</b>", "sz:own"), ("the engine, <code>fennec_core::engine</code>", "sz:own:engine"),
    ("FennecQL's parser and lexer", "sz:own:ql"), ("the vector index", "sz:own:vector"),
    ("<code>@sorted</code>", "sz:own:sorted"), ("<b>the standard library's</b>", "sz:std"),
    ("<code>Vec</code>, <code>String</code>, <code>Box</code>", "sz:std:vec"), ("the sort", "sz:std:sort"),
    ("<code>HashMap</code>", "sz:std:hashmap"), ("<code>core::fmt</code>", "sz:std:fmt"),
]
# "the rest" of each group, by the first cell of the row above it.
REST_ROWS = [("<code>@sorted</code>", "sz:own:rest"), ("<code>core::fmt</code>", "sz:std:rest")]
DESIGN = "docs/design/browser-module.md"


def size_claims(truth):
    """Claims on the browser module's sizes, held with no drift to its two
    ends' measurements in tools/size-budgets.json and to crates/fennec-wasm/
    sizes.json's features and code: its feature table, the table of its code
    by crate, and the prose that quotes either end or a feature."""
    if "sz:full:raw" not in truth:
        return []
    out = [
        (BENCH_SIZE, r"With every feature the module is ([\d.]+) KB brotli", "sz:full:brotli", 0),
        (BENCH_SIZE, r"with none,\s+([\d.]+) KB, \d+% less", "sz:none:brotli", 0),
        (BENCH_SIZE, r"every feature \(([\d.]+) KB on disk\)", "sz:full:raw", 0),
        (BENCH_SIZE, r"with none \(([\d.]+) KB\)", "sz:none:raw", 0),
        (BENCH_SIZE, r"<th>Code, [\d.]+ KB of the ([\d.]+)</th>", "sz:full:raw", 0),
        (BENCH_SIZE, r"<th>Code, ([\d.]+) KB of the", "sz:code", 0),
        (BENCH_SIZE, r"The data section is another ([\d.]+) KB", "sz:data", 0),
        (DESIGN, r"module with none \(([\d.]+) KB, [\d.]+ brotli, against", "sz:none:raw", 0),
        (DESIGN, r"module with none \([\d.]+ KB, ([\d.]+) brotli, against", "sz:none:brotli", 0),
        (DESIGN, r"brotli, against ([\d.]+) and [\d.]+ with\s+every one", "sz:full:raw", 0),
        (DESIGN, r"brotli, against [\d.]+ and ([\d.]+) with\s+every one", "sz:full:brotli", 0),
        (DESIGN, r"smallest module is\s+(\d+) KB brotli", "sz:none:brotli", 0),
        (DESIGN, r"the schema check ([\d.]+) and [\d.]+\.", "sz:schema:added:brotli", 0),
        # The sentence that weighs the plugins against the core: it stood at
        # 223, 21 and 9% of 244 while the lines above it said 292.0.
        (DESIGN, r"the core is about (\d+) KB brotli", "sz:core:brotli", 0),
        (DESIGN, r"and the extras about (\d+) together", "sz:extras:brotli", 0),
        (DESIGN, r"together \(`geo`\s+([\d.]+),", "sz:geo:saved:brotli", 0),
        (DESIGN, r"together \(`geo`\s+[\d.]+, `collate` ([\d.]+),", "sz:collate:saved:brotli", 0),
        (DESIGN, r"`collate` [\d.]+, `sparse` ([\d.]+),", "sz:sparse:saved:brotli", 0),
        (DESIGN, r"`bucket` and the sketches ([\d.]+)\)", "sz:analytics:saved:brotli", 0),
        (DESIGN, r"sketches [\d.]+\), (\d+)% of\s+the full module's", "sz:share:extras", 0),
        (DESIGN, r"% of\s+the full module's (\d+):", "sz:full:brotli", 0),
        (DESIGN, r"the schema check [\d.]+ and ([\d.]+)\.", "sz:schema:saved:brotli", 0),
        ("docs/design/js-client.md", r"the schema\s+check, ([\d.]+) KB brotli\)", "sz:full:brotli", 0),
        ("web/README.md", r"`FEATURES=none SCHEMA=0` for none \(([\d.]+) KB\s+brotli against", "sz:none:brotli", 0),
        ("web/README.md", r"`FEATURES=none SCHEMA=0` for none \([\d.]+ KB\s+brotli against ([\d.]+)\)", "sz:full:brotli", 0),
        ("web/README.md", r"`SCHEMA=0` alone leaves the schema check out \(([\d.]+) KB\s+brotli\)", "sz:schema:saved:brotli", 0),
    ]
    for f, row in FEATURE_ROWS.items():
        cell = r'</td><td class="n">'
        head = re.escape(f"<tr><td>{row}") + cell
        out += [
            (BENCH_SIZE, head + r"([\d.]+)</td>", f"sz:{f}:added:brotli", 0),
            (BENCH_SIZE, head + r"[\d.]+" + cell + r"([\d.]+)</td>", f"sz:{f}:saved:brotli", 0),
            (BENCH_SIZE, head + r"[\d.]+" + cell + r"[\d.]+" + cell + r"([\d.]+)</td>", f"sz:{f}:saved:raw", 0),
        ]
        if f != "schema":
            out += [
                (DESIGN, rf"`{f}`\s+([\d.]+)\s+and\s+[\d.]+", f"sz:{f}:added:brotli", 0),
                (DESIGN, rf"`{f}`\s+[\d.]+\s+and\s+([\d.]+)", f"sz:{f}:saved:brotli", 0),
            ]
    # The table of the code by crate: each row's KB and its share of the
    # code. The two rows of "the rest" are told apart by the row above each.
    kb = r'<td class="n">(?:<b>)?([\d.]+)'
    share = r'<td class="n">(?:<b>)?[\d.]+(?:</b>)?</td><td class="n">(?:<b>)?([\d.]+)%'
    rows = [(re.escape(f"<tr><td>{label}</td>"), fact) for label, fact in PARTS_ROWS]
    rows += [(re.escape(f"<tr><td>{above}</td>") + r"[^\n]*</tr>\s*<tr><td>the rest</td>", fact)
             for above, fact in REST_ROWS]
    for head, fact in rows:
        out.append((BENCH_SIZE, head + kb, fact, 0))
        out.append((BENCH_SIZE, head + share, "sz:share:" + fact[len("sz:"):], 0))
    return out


RATIO_CLAIMS = [(rel, pattern, ratio_fact(kind, over, under), 0)
                for rel, pattern, kind, over, under in figures.RATIOS]


def all_claims(truth):
    """Every claim there is, `(file, pattern, fact, tol)`: the lists above and
    the ones made from what `truth` holds (the full YCSB grid, the sizes)."""
    return (CLAIMS + SIZE_PAGE_CLAIMS + YCSB_PAGE_CLAIMS + FIGURE_CLAIMS + RATIO_CLAIMS
            + ycsb_grid_claims(truth) + size_claims(truth))


def claims_against(truth, unit, wanted):
    """The CLAIMS whose fact `wanted` takes, each held to `truth`."""
    problems = []
    for rel, pattern, fact, tol in all_claims(truth):
        if not wanted(fact):
            continue
        path = os.path.join(REPO, rel)
        if not os.path.exists(path):
            continue  # AGENTS.md is optional
        # As built: Redis's YCSB rows are written into the page then, and
        # the release's number into every `{{version}}`.
        body = filled(ycsb_redis(open(path, encoding="utf-8").read()))
        found = list(re.finditer(pattern, body, re.MULTILINE))
        if not found:
            problems.append(f"{rel}: nothing matched /{pattern}/ -- reworded?")
            continue
        if truth.get(fact) is None:
            why = (
                "fennec studio's first load and no `rustc` builds crates/fennec-http/build.rs"
                if fact == "kb_studio_gz"
                else "an app's bundle and `esbuild` is not on PATH" if fact.startswith("kb_app")
                else "a module `make wasm-min` did not build" if fact.startswith("kb_min") and fact not in truth
                else "a module `make wasm-lite` did not build" if fact not in truth
                else "a brotli size and `brotli` is not installed"
            )
            why = ("a size integrations/ffi-sizes.md, crates/fennec-wasm/sizes.json or "
                   "tools/size-budgets.json's browser figures do not hold"
                   if fact.startswith(SIZE_FACTS) else why)
            why = ("a binary tools/size-budgets.json does not hold"
                   if fact.startswith(("kb_bin_", "mb_image")) else why)
            why = ("a download of the app tools/size-budgets.json's `assets.desktop` does not hold"
                   if fact.startswith("mb_app_") else why)
            why = ("a YCSB cell crates/fennec-bench/results/ycsb.tsv does not hold"
                   if fact.startswith(("ycsb:", "ycsbwas:", "ycsbms:", "redis:")) else
                   f"a ratio ({fact[len('ratio:'):]}) one of whose figures this build does not hold"
                   if fact.startswith("ratio:") else
                   "a figure crates/fennec-bench/results/requests.tsv does not hold"
                   if fact.startswith("rt:") else
                   f"a result ({fact[4:].rpartition('|')[0]}) crates/fennec-bench/results/ does not hold"
                   if fact.startswith("res:") else why)
            problems.append(f"{rel}: /{pattern}/ claims {why}, so it went unchecked")
            continue
        for m in found:
            # `written` is what the page says, as it says it, and a drift
            # reports it so; `want` is the truth as the page would write it.
            written, want = m.group(1), truth[fact]
            if fact == "version":
                drifted = written != want
            elif fact.startswith(("ycsb:", "ycsbwas:")):
                # Thousands a second, to the last digit written.
                places = len(written.partition(".")[2])
                room = 0.5 * 10 ** -places + tol + 1e-9
                drifted = abs(float(written) - want / 1000) > room
                want = f"{want / 1000:.{places}f}"
            elif fact.startswith(("ycsbms:", "rt:")):
                # Milliseconds, to the last digit written.
                places = len(written.partition(".")[2])
                room = 0.5 * 10 ** -places + tol + 1e-9
                drifted = abs(float(written) - want / 1000) > room
                want = f"{want / 1000:.{places}f}"
            elif fact.startswith("res:"):
                # Whatever the pages quote beside YCSB: the page's unit is
                # the metric's over the scale, read to the last digit
                # written (a thousands separator is no digit).
                scale = float(fact.rpartition("|")[2])
                text = re.sub(r"[\s\u00a0\u202f,]", "", written)
                places = len(text.partition(".")[2])
                room = 0.5 * 10 ** -places + tol + 1e-9
                drifted = abs(float(text) - want / scale) > room
                want = f"{want / scale:.{places}f}"
                written = text
            elif fact.startswith("ratio:"):
                # A ratio of two held figures, to the last digit written.
                places = len(written.partition(".")[2])
                drifted = abs(float(written) - want) > 0.5 * 10 ** -places + tol + 1e-9
                want = f"{want:.{places}f}"
            elif fact.startswith("redis:"):
                # A count of cells; a page says `none` for zero.
                said = 0 if written == "none" else int(written)
                drifted = said != int(want)
                want = "none" if int(want) == 0 else str(int(want))
            elif fact.startswith("sz:"):
                # No drift: the page's figure is the committed measurement
                # rounded to the digits it writes.
                places = len(written.partition(".")[2])
                want = f"{want:.{places}f}"
                drifted = written != want
            elif fact.startswith("ffi:"):
                drifted = size_drifted(written, want, tol)
                want = f"{want:.2f}"
            elif fact.startswith("kb"):
                drifted = size_drifted(written, want, tol)
                want = f"{want:.1f}"
            elif fact.startswith("mb"):
                drifted = size_drifted(written, want, tol)
                want = f"{want:.2f}"
            else:
                drifted = abs(int(written) - want) > tol
            if drifted:
                line = body.count("\n", 0, m.start()) + 1
                if fact.endswith("_lost") or fact.endswith(":lost"):
                    problems.append(f"{rel}:{line}: says Redis is ahead in {written} of the cells, "
                                    f"it is ahead in {want}")
                else:
                    problems.append(f"{rel}:{line}: says {written}{unit[fact]}, it is {want}{unit[fact]}")
    return problems


# ---- the sweep: a measured figure no claim names
#
# A claim holds the figure it names and nothing else, so the checks above
# cannot report a figure written into a page with no claim beside it: every
# claim passed while 23 measured figures stood on the pages below under
# none, one a ratio the module's growth had taken from 21 to 13. The sweep
# reads those pages as built, takes for a measured figure whatever is
# written like one (`figures_in`), and fails the build on each that neither
# a claim's group covers nor `figures.NOT_MEASURED` names with the reason it
# is no measurement: a version, a limit, a setting of a run. Out of its
# reach, and named so in site/README.md: a figure spelled in words ("a
# tenth of a millisecond"), outside a numeric cell a count with no unit
# ("135 500 words"), what stands in code (`--sync 250 ms`, a flag's value)
# and a number a script computes rather than writes.
SWEPT = ("README.md", "site/content/index.html", BENCH)
SWEPT_DOCS = "vs-"
# A scene the home page draws is on the page with no trace in its source:
# the hero's log line said 0.022 ms under no claim beside the page's own
# cell of the same round trip, which was held. The two scripts that draw
# the scenes are read for what they write (`_MASK_JS`).
SWEPT_SCRIPTS = ("site/hero.js", "site/motion.js")


def swept_pages():
    """The files whose every measured figure is under a claim: README.md, the
    home page, the benchmarks overview, each comparison page and the scripts
    that draw the home page's scenes."""
    docs = os.path.join(ROOT, "content", "docs")
    return list(SWEPT) + sorted(f"site/content/docs/{n}" for n in os.listdir(docs)
                                if n.startswith(SWEPT_DOCS) and n.endswith(".html")) + list(SWEPT_SCRIPTS)


# A number as the pages write one: its thousands apart by one space (plain,
# no-break or thin) or by a comma, a decimal part.
_NUMBER = r"\d{1,3}(?:[ \u00a0\u2009\u202f]\d{3})+(?:\.\d+)?|\d{1,3}(?:,\d{3})+(?:\.\d+)?|\d+(?:\.\d+)?"
# Not the tail of a name, a path, a parameter or another number: x86_64,
# /64, $1, k1=1.2, x86-64. A sign may stand before it.
_BEFORE = r"(?<![\w.,/#$@=])(?<!\w[-\u2212])"
# A unit says what a number is whatever stands before it (p50=0.16 ms), and
# so does a numeric cell, where one more of a run stands behind a slash
# (252/487/516).
_BEFORE_UNIT = r"(?<![\w.,/#$@])(?<!\w[-\u2212])"
_BEFORE_IN_CELL = r"(?:(?<![\w.,/#$@])|(?<=\d/))(?<!\w[-\u2212])"
_MANY = r"(?:(?:k|thousand|million|billion)\s)?"
_UNIT = (
    # time and size, alone or over something (400 MB/s, 3 ms/op), a rate
    # and a ratio's word
    r"\s?(?:(?:ns|µs|μs|us|ms|msec|secs?|mins?|hrs?|(?:nano|micro|milli)?seconds?|minutes?|hours?|days?"
    r"|bytes?|[kKMGT]i?[Bb])(?:/[A-Za-zµμ]+)?"
    rf"|{_MANY}[a-z]*/(?:s|sec|second|ms|min|minute|h|hour)|[KMG]bit(?:/s)?"
    rf"|{_MANY}(?:[a-z]+\s)?(?:a|per)\s(?:second|sec|minute|hour)"
    r"|times|-fold|percent|orders?\sof\smagnitude)(?![\w/])"
    # one letter, apart from its number or not: 0.3 s, 545 k and 545k, 3s
    # but not the 1990s
    r"|\s?(?:h|k|K|M)(?![\w/])|\s[sB](?![\w/])|(?<!(?<![\d.])[12]\d\d0)s(?![\w/])"
    r"|\s?%"
    # 3× and 5.25x, not 100 000 × 128
    r"|\s?[×xX](?!\w|\s?\d)")
# Figures that share a unit: 63.5–79 ms, 5 to 6 times, 252 → 516/s.
_JOIN = r"(?:\s?[–-]\s?|\s?→\s?|\s?/\s?|,\s|\s(?:to|and|or)\s)"
_FIGURE = re.compile(rf"{_BEFORE_UNIT}((?:{_NUMBER})(?:{_JOIN}(?:{_NUMBER}))*)({_UNIT})")
_DECIMAL = re.compile(rf"{_BEFORE}(\d+\.\d+)(?!\w|\.\d)")
_AGAINST = re.compile(rf"\b(?:against|rather\sthan|versus)\s+(?:[\w.-]+(?:'s|’s|&rsquo;s)\s+)?"
                      rf"({_NUMBER})(?!\w|\.\d)")
_ANY = re.compile(rf"{_BEFORE_IN_CELL}({_NUMBER})(?!\w|\.\d)")
_CELL = re.compile(r'<td class="n">[\s\S]*?</td>|<dd><b>[\s\S]*?</b>')
# What is not prose: comments, code, drawings and the tags themselves; in
# Markdown code, a link's address and a bare one. A tag begins with a
# letter, so `<1 ms ... >500/s` hides nothing between its two signs.
_MASK_HTML = re.compile(r"<!--[\s\S]*?-->|<(pre|script|style|svg|code)\b[\s\S]*?</\1>|<[A-Za-z/!?][^>]*>")
_MASK_MD = re.compile(r"<!--[\s\S]*?-->|```[\s\S]*?```|`[^`\n]*`|\]\([^)\s]*\)|<[A-Za-z/!][^>]*>|https?://\S+")
# In a script, its comments: what a scene draws is a string among its code,
# and a string is taken whole before a `//` inside it (an address) can read
# as a comment.
_MASK_JS = re.compile(r"/\*[\s\S]*?\*/|//[^\n]*|'(?:\\.|[^'\\\n])*'|\"(?:\\.|[^\"\\\n])*\"|`(?:\\.|[^`\\])*`")
_INLINE = re.compile(r"</?(?:b|i|em|strong|u|mark|sub|sup)>")
# A date, and a version or an address of three parts or more.
_NOT_NUMBERS = re.compile(r"\b\d{4}-\d{2}-\d{2}\b|\b\d+(?:\.\d+){2,}")


def _prose(body, mask, joined):
    """`(text, index)`: `body` with what is not prose (`mask`) cut down to one
    NUL, and where each character of the text is in `body`. A page's leading
    comment, its title and description, is prose, and so is a script's
    string; `joined` takes the tags of bold and the like out whole, so
    `<b>292</b> KB` reads as one figure, and a date or a version is blanked."""
    text, index, at = [], [], 0

    def keep(a, b):
        text.append(body[a:b])
        index.extend(range(a, b))

    for m in mask.finditer(body):
        keep(at, m.start())
        if (m.start() == 0 and mask is _MASK_HTML and m.group(0).startswith("<!--")
                or mask is _MASK_JS and not m.group(0).startswith("/")):
            keep(m.start(), m.end())
        elif not (joined and _INLINE.fullmatch(m.group(0))):
            text.append("\x00")
            index.append(m.start())
        at = m.end()
    keep(at, len(body))
    return _NOT_NUMBERS.sub(lambda d: "\x00" * len(d.group(0)), "".join(text)), index


def figures_in(body, markdown=False, script=False):
    """What `body` writes like a measured figure, as `(start, end, said)`,
    its number's span in `body`:

    - a number with a unit of time, size or rate, or a ratio's (`%`, `×`,
      `times`), each number of a run that shares one;
    - a number with a decimal point and no unit, a score (nDCG 0.636);
    - a bare number a figure is set against ("516 a second ... against
      SQLite's 258");
    - every number in a numeric cell (`<td class="n">`, and the home page's
      `<dd><b>`), a count among them.

    Code, comments and tags are not read, nor is a date or a version of
    three parts. Of a `script` only the first kind is taken, outside its
    comments: its other numbers are its code's, an opacity or a coordinate."""
    found = {}
    mask = _MASK_JS if script else _MASK_MD if markdown else _MASK_HTML
    for joined in (True, False):
        text, index = _prose(body, mask, joined)

        def add(a, b, said):
            found.setdefault((index[a], index[b - 1] + 1), said)

        for m in _FIGURE.finditer(text):
            for n in re.finditer(_NUMBER, m.group(1)):
                add(m.start(1) + n.start(), m.start(1) + n.end(), f"{n.group(0)} {m.group(2).strip()}")
        if script:
            continue
        for m in _DECIMAL.finditer(text):
            add(m.start(1), m.end(1), m.group(1))
        for m in _AGAINST.finditer(text):
            add(m.start(1), m.end(1), f"{m.group(1)} (set against a figure)")
        if not joined and not markdown:
            cells = [c.span() for c in _CELL.finditer(body)]
            for m in _ANY.finditer(text):
                if any(a <= index[m.start(1)] < b for a, b in cells):
                    add(m.start(1), m.end(1), f"{m.group(1)} (in a numeric cell)")
    return sorted((a, b, said) for (a, b), said in found.items())


def sweep(rel, body, held, allowed, tally=None):
    """The figures of `body` (`figures_in`) that no span of `held` covers and
    no entry of `allowed` names, one line each, and the entries of `allowed`
    -- `(pattern, why)`, the pattern's group or its whole match what it
    excuses -- that match nothing, excuse no figure or give no reason: an
    entry outlives neither the sentence nor the claim that takes its figure.
    A `tally`, where one is given, takes how many figures were read and, of
    them, how many a claim held, an entry excused and nothing did."""
    over = lambda a, b, spans: any(a < e and b > s for s, e in spans)
    read = figures_in(body, rel.endswith(".md"), rel.endswith(".js"))
    unheld = [f for f in read if not over(f[0], f[1], held)]
    problems, excused = [], []
    for pattern, why in allowed:
        spans = [m.span(1 if m.re.groups else 0) for m in re.finditer(pattern, body, re.MULTILINE)]
        if not why.strip():
            problems.append(f"{rel}: NOT_MEASURED's /{pattern}/ does not say why it is no measurement")
        if not spans:
            problems.append(f"{rel}: nothing matched NOT_MEASURED's /{pattern}/ -- reworded? "
                            f"update the entry or take it out")
        elif not any(over(a, b, spans) for a, b, _ in unheld):
            problems.append(f"{rel}: NOT_MEASURED's /{pattern}/ excuses no figure: what it matches is "
                            f"under a claim, or nothing the sweep takes for a figure")
        excused += spans
    left = [f for f in unheld if not over(f[0], f[1], excused)]
    if tally is not None:
        for name, n in (("figures", len(read)), ("claimed", len(read) - len(unheld)),
                        ("excused", len(unheld) - len(left)), ("unheld", len(left))):
            tally[name] = tally.get(name, 0) + n
    for a, b, said in left:
        # What stands around it, without the tags, one cut at either end too.
        around = re.sub(r"^[^<>]*>|<[^<>]*$", "", body[max(0, a - 40):b + 40]) if rel.endswith(".html") \
            else body[max(0, a - 40):b + 40]
        around = re.sub(r"\s+", " ", re.sub(r"<[^>]*>", " ", around)).strip()
        problems.append(f"{rel}:{body.count(chr(10), 0, a) + 1}: {said} is under no claim (…{around}…): "
                        f"hold it to a results row (site/figures.py) or, if it is no measurement, "
                        f"name it in figures.NOT_MEASURED and say why")
    return problems


def sweep_report():
    """`(problems, line)`: every measured figure of the swept pages that no
    claim holds (`sweep`), each page read as built, as the claims read it,
    and the line a build prints of the sweep whatever it found. A passing
    build said nothing of it, so its log could not tell a sweep that found
    nothing from one that never ran, or that had lost a page."""
    claims = all_claims({**bench_facts()[0], **size_facts()[0]})
    problems, tally, pages = [], {}, swept_pages()
    for rel in pages:
        with open(os.path.join(REPO, rel), encoding="utf-8") as f:
            body = filled(ycsb_redis(f.read()))
        held = [m.span(1) for crel, pattern, _, _ in claims if crel == rel
                for m in re.finditer(pattern, body, re.MULTILINE)]
        problems += sweep(rel, body, held, [(pattern, why) for page, pattern, why in figures.NOT_MEASURED
                                            if page == rel], tally)
    listed = {page for page, _, _ in figures.NOT_MEASURED}
    problems += [f"{page}: figures.NOT_MEASURED names a page the sweep does not read"
                 for page in sorted(listed - set(pages))]
    line = (f"figures swept: {tally['unheld']} unheld of {tally['figures']} "
            f"({tally['claimed']} under a claim, {tally['excused']} named no measurement) in "
            + ", ".join(os.path.basename(rel) for rel in pages))
    return problems, line


def unheld_figures():
    """The sweep's problems (`sweep_report`)."""
    return sweep_report()[0]


# ------------------------------------------------------------------ llms.txt
#
# Most new databases are now created by coding agents, and no model has seen
# FennecQL: left alone, an agent writes SQL at it. /llms.txt is the short brief
# an agent reads first (https://llmstxt.org), /llms-full.txt the whole
# reference as one text file. Both are rendered from the pages on every build,
# so they cannot drift from the docs the way a hand-kept copy would.

SITE = "https://fennecdb.com"

LLMS_BRIEF = """\
# fennecdb

> Minimal embedded document database: one file, live queries an app's
> screens follow, a replica on the device that syncs with a server, a server
> over HTTP with a file per tenant, and search built in -- BM25 over text,
> with typos, highlights and facets, and HNSW vectors for meaning. It runs in
> the browser as WebAssembly, in an app, and as a server. Its query language
> is FennecQL, which is not SQL but reads SQL's everyday spellings.

Writing FennecQL -- the reference below spells it out in full:

- It is not SQL, but it reads SQL's everyday spellings as the statements
  they mean: `CREATE TABLE` and `CREATE INDEX`, `INSERT INTO t (a, b)
  VALUES (1, 'x')`, `UPDATE t SET a = 1 WHERE ...`, `IN (1, 2)`,
  `BETWEEN`, `LIKE` and `ILIKE`, `ON CONFLICT DO NOTHING` and `DO UPDATE
  SET`, `DISTINCT`, `EXISTS`, single quotes and `||`
  (https://fennecdb.com/docs/sql). A text goes in single quotes and a name
  without quotes, `UPDATE t SET status = 'paid' WHERE name = 'Ada'`: a
  double-quoted word is text here, never a column, and is refused where SQL
  reads a column, `SET status = "paid"`. Every row has an
  `id` (an int the database makes; no `rowid`, no `_id`). A JOIN on a
  key is read as `lookup`, which FennecQL writes `get orders lookup users on
  id = user_id` -- each order with its user nested; the clauses after
  `lookup` are the looked-up collection's -- and a filter by another
  collection's rows is an uncorrelated
  `in (get <collection> select <field> where ...)`, or `not in (...)` for
  the rows it does not name. There is no interactive
  transaction: a `/batch` of statements (in the page, a `run` of several)
  lands whole or not at all, and `require <n>` after a write makes its count
  a condition that puts the whole batch back.
- The aggregates -- `count(*)`, `count(f)` (the rows where `f` is not
  null), `count(distinct f)`, `sum`, `avg`, `min`, `max`, `first(f by k)`,
  `last(f by k)` -- go in the select list, over every match or per
  `group <key>`, and `having` keeps groups. Distinct values are a group:
  `select city group city`.
- Text: `like 'a%'` and `ilike` take SQL's `%` and `_`; `~` is a
  case-insensitive *contains* (`email ~ '@example.org'`), never a regular
  expression, and `match` ranks words over an `@text` field.
- Square brackets are list literals and nothing else: `tags: ["a", "b"]`,
  `tags [text]`. Nothing here marks an optional part with them; a clause you
  do not need is simply left out.
- A string in single quotes writes a quote as `''` and a backslash as `\\\\`, and
  has no other escape; one in double quotes, in FennecQL's own order and in a
  document, is written as in JSON. Parameters are `$1`, `$2`, ...; a vector
  parameter is a list of numbers. A timestamp is written as text,
  `'2026-09-01T10:00:00Z'`, or `'2026-01-01'` in a comparison.
- Types: `bool int float text bytes timestamp`, lists such as `[text]`,
  `json` (any JSON value; a path such as `meta.source` reads into it),
  `geo` (a point, `[lon, lat]`), `vector<N>`, `vector<N, f16>` and
  `sparse<N>`. A typed field holds no object; a `json` field does. There is
  no decimal -- money is an `int` of cents -- and no UUID type (use
  `text @hash`).
- Indexes: `@hash` for equality, `@unique` for a value only one row may hold,
  `@sorted` for ranges and for `order` with a `limit`, `@ttl(30m)` for rows
  that expire, `@text` for `match`, `@hnsw(cosine)` (or `l2`, `dot`) for
  `near`. Only an `and` chain uses an index: `=` and `in [...]` on a `@hash`
  field or on `id`, `<`, `<=`, `>`, `>=` and `=` on a `@sorted` field;
  everything else scans. `explain get ...` runs a query and returns the path
  it took.
- Text is ordered by its bytes; `order title collate tr` orders one query's
  text as Turkish does (ICU's `tr`: `ç` after `c`, `ı` before `i`). A field
  declared `name text collate tr` compares by it wherever its text is ordered
  -- `order`, `<` and `>` in `where`, `min`, `max`, its `@sorted` index --
  while `=` compares bytes.
- A text field declared `nocase` (`email text nocase @unique`) compares by
  its case fold everywhere -- `=`, `in`, its indexes, `order`, `group`,
  `facet` -- and keeps what was written: `Alice@x.com` is `alice@X.COM`.
- `match` ranks by BM25 and `near` by distance; each decides the order, so
  neither combines with `order`, and the two together need `fuse`, which
  ranks by both. `match ... fuzzy` finds a word typed wrong and
  `match ... prefix` one half typed. Each returns at most 10 000 rows
  (`limit + offset`) and adds a `_score` column.
- After `lookup`, every clause belongs to the child collection and `limit`
  counts children per parent. `on <field>` names the child's field that
  holds the parent's `id` (`get orders lookup items on order_id`); `on <its
  field> = <this one's>` runs the other way (`get items lookup orders on
  id = order_id` attaches each item's order). `required` goes right after
  `on <field>` and keeps only the parents with a matching child -- SQL's
  `exists`; `count` goes before `lookup`.

Every statement, by example:

```fennecql
create collection articles (title text @hash, views int, tags [text], published timestamp @sorted, body text @text, embed vector<4> @hnsw(cosine))
put articles {title: "Rust", views: 10, tags: ["lang"], published: "2026-09-01T10:00:00Z", body: "Ownership and borrowing", embed: [0.1, 0.2, 0.3, 0.4]}
put articles [{title: "Zig", views: 3}, {title: "Go", views: 7}]
get articles select title, views where views < 100 and tags has "lang" order views desc limit 5 offset 5
get articles select title order title collate tr, views desc limit 20
get articles where title in ["Rust", "Go"] count
get articles select title, sum(views), max(published) where tags has "lang" group title order sum(views) desc limit 5
get articles order published desc limit 20 lookup comments on article_id where score >= 4 order published desc limit 3
get articles count lookup comments on article_id required where score = 5
get comments where score >= 4 lookup articles on id = article_id select title
insert into articles (title, views) values ('Nim', 4), ('Odin', 2)
get articles where title like 'R%' and views between 1 and 100 and title not in ["Zig"]
get articles select title, highlight(body) match body "borowing" fuzzy facet tags limit 10
get articles select title where published >= "2026-01-01" near embed $1 limit 3
get articles match body "borrowing" near embed $1 fuse limit 10
get articles match body "borrowing" rerank embed $1 candidates 200 limit 10
explain get articles where views < 100 order published desc limit 5
set articles {views: views + 1} where title = "Rust" require 1
del articles where views > 100000
create index on articles (views) @hash
drop collection articles
```

From JavaScript, `db.from('articles').where('views', '<', 100).order('published', 'desc')
.limit(10).rows()` builds the same FennecQL with every value a parameter, and
`db.live(query, draw)` runs it again after every write to what it reads.
"""


def page_text(body):
    """A docs page as plain Markdown-ish text: headings, code, tables, lists."""
    # A code block may be written with entities or with a raw `<`; both are
    # escaped here and unescaped only by the last pass, or `<name>` and
    # `vector<384>` would read as tags to the pass that strips them.
    def code(m):
        # Any attributes: a block with a label (`data-label`) is code too.
        lang = (re.search(r'data-lang="([^"]*)"', m.group(1)) or [None, ""])[1]
        src = html.escape(html.unescape(m.group(2)), quote=False)
        return f"\n```{lang}\n{src.strip()}\n```\n"

    def row(m):
        cells = re.findall(r"<t[hd][^>]*>([\s\S]*?)</t[hd]>", m.group(1))
        return "| " + " | ".join(re.sub(r"\s+", " ", c).strip() for c in cells) + " |\n"

    def link(m):
        href, text = m.group(1), m.group(2)
        if not re.match(r"https?:|mailto:|#", href):
            # Relative to a docs page, as the browser reads it: `../playground.html`
            # and `/docs/http` both land on their page.
            href = re.sub(r"\.html(?=#|$)", "", urllib.parse.urljoin(f"{SITE}/docs/", href))
        return f"[{text}]({href})"

    # A page's own script (a split page follows a moved fragment) is not
    # text to read.
    t = re.sub(r"<script[\s\S]*?</script>", "", body)
    t = re.sub(r"<!--[\s\S]*?-->", "", t)
    t = re.sub(r"<pre([^>]*)>([\s\S]*?)</pre>", code, t)
    t = re.sub(r"<tr[^>]*>([\s\S]*?)</tr>", row, t)
    t = re.sub(r"<h1[^>]*>([\s\S]*?)</h1>", r"\n# \1\n", t)
    t = re.sub(r"<h2[^>]*>([\s\S]*?)</h2>", r"\n## \1\n", t)
    t = re.sub(r"<h3[^>]*>([\s\S]*?)</h3>", r"\n### \1\n", t)
    t = re.sub(r"<li[^>]*>", "\n- ", t)
    t = re.sub(r"<code>([\s\S]*?)</code>", r"`\1`", t)
    t = re.sub(r"<b>([\s\S]*?)</b>", r"**\1**", t)
    t = re.sub(r'<a [^>]*?href="([^"]*)"[^>]*>([\s\S]*?)</a>', link, t)
    t = re.sub(r"</?(p|div|ul|ol|table|thead|tbody|br)[^>]*>", "\n", t)
    t = html.unescape(re.sub(r"<[^>]+>", "", t))
    t = re.sub(r"[ \t]+\n", "\n", t)
    return re.sub(r"\n{3,}", "\n\n", t).strip() + "\n"


def llms_texts():
    """(`llms.txt`, `llms-full.txt`) from the docs pages, in navigation order."""
    index = [LLMS_BRIEF, "\n## Docs\n\n"]
    full = [LLMS_BRIEF]
    for _, items in NAV:
        for key, label in items:
            meta, body = read_page(os.path.join(ROOT, "content", key + ".html"))
            url = f"{SITE}/{key}".replace("/docs/index", "/docs/")
            index.append(f"- [{label}]({url}): {meta.get('description', '')}\n")
            full.append(f"\n\n---\n\nSource: {url}\n\n{page_text(body)}")
    index.append(f"\n## Optional\n\n- [Every page above as one text file]({SITE}/llms-full.txt)\n")
    return "".join(index), "".join(full)


# ------------------------------------------------------------------ search
#
# The site's search is fennecdb itself, in the visitor's browser: every page cut
# into its sections, written into a database by the module the site ships,
# and its image served beside the pages. Nothing is asked of a server and
# nothing is loaded until the search is opened. The documents are built here
# from the pages as rendered, so a section's anchor is the id its heading got.

# The pages that are not docs, and the group each is found under. 404 is not
# content.
SEARCH_PAGES = {"index": "Home", "playground": "Playground", "download": "Download"}
# What a section's text does not hold: drawings, scripts, and what the page
# hides from a screen reader too.
SEARCH_SKIP = {"svg", "script", "style", "canvas", "template", "noscript", "button"}
SEARCH_VOID = {"br", "img", "input", "meta", "link", "hr", "wbr", "source", "col", "area"}
SEARCH_BLOCK = {"p", "li", "div", "pre", "tr", "td", "th", "table", "ul", "ol", "dl",
                "dt", "dd", "details", "summary", "figure", "figcaption", "section",
                "blockquote", "h1", "h2", "h3", "h4", "aside", "nav", "header", "footer",
                "main", "article", "br"}


class Sections(html.parser.HTMLParser):
    """A rendered page's text, a section for each h2 and h3: `(id, heading,
    text)`, the first under the page's h1 and no id."""

    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.sections = [[None, "", []]]
        self.skip = None  # (tag, depth) of the element being passed over
        self.heading = None  # the text of the heading being read

    def handle_starttag(self, tag, attrs):
        if self.skip:
            if tag == self.skip[0]:
                self.skip[1] += 1
            return
        attrs = dict(attrs)
        if tag in SEARCH_SKIP or attrs.get("aria-hidden") == "true":
            if tag not in SEARCH_VOID:
                self.skip = [tag, 1]
            return
        if tag in ("h2", "h3"):
            self.sections.append([attrs.get("id"), "", []])
        if tag in ("h1", "h2", "h3"):
            self.heading = []
        elif tag in SEARCH_BLOCK:
            self.sections[-1][2].append(" ")

    def handle_startendtag(self, tag, attrs):
        if not self.skip and tag in SEARCH_BLOCK:
            self.sections[-1][2].append(" ")

    def handle_endtag(self, tag):
        if self.skip:
            if tag == self.skip[0]:
                self.skip[1] -= 1
                if self.skip[1] == 0:
                    self.skip = None
            return
        if tag in ("h1", "h2", "h3") and self.heading is not None:
            text = squash("".join(self.heading))
            if tag == "h1" and len(self.sections) == 1:
                self.sections[0][1] = text
            elif tag != "h1":
                self.sections[-1][1] = text
            self.heading = None
        elif tag in SEARCH_BLOCK:
            self.sections[-1][2].append(" ")

    def handle_data(self, data):
        if self.skip:
            return
        if self.heading is not None:
            self.heading.append(data)
        else:
            self.sections[-1][2].append(data)


def squash(text):
    return re.sub(r"\s+", " ", text).strip()


def search_documents(rendered):
    """`rendered` is `[(key, meta, body)]`, each body as the page shows it;
    the documents of the search index, a section each."""
    groups = {key: group for group, items in NAV for key, _ in items}
    docs = []
    for key, meta, body in rendered:
        group = groups.get(key) or SEARCH_PAGES.get(key)
        if group is None:
            continue
        kind = ("benchmark" if is_benchmark(key)
                else "compare" if key == "docs/compare" or key.startswith("docs/vs-")
                else "doc")
        title = re.sub(r"\s+—\s+fennecdb$", "", meta.get("title", "")).strip()
        if key == "index":
            title = "fennecdb"
        # The URL as the pages link it (`clean_links`): no `.html`, and an
        # index is its directory.
        url = key[: -len("index")] if key.endswith("index") else key
        parser = Sections()
        parser.feed(body)
        parser.close()
        for anchor, heading, text in parser.sections:
            text = squash("".join(text))
            heading = heading or title
            if not text and anchor is None:
                continue
            docs.append({
                "title": title,
                "heading": heading,
                "url": url + (f"#{anchor}" if anchor else ""),
                "body": text,
                "section": group,
                "kind": kind,
            })
    return docs


def search_index(docs, wasm, dest, dest_vectors):
    """Writes the documents into a database through the module the site
    ships, twice: its image with their words to `dest`, and with their
    vectors as well to `dest_vectors`; returns the number of documents.
    Fails the build on an index missing or empty, and on a known query that
    does not find its page first (`search.test.mjs`)."""
    if not os.path.exists(wasm):
        raise SystemExit("  the search index needs web/fennec.wasm: run `make wasm`")
    node = shutil.which("node")
    if node is None:
        raise SystemExit("  the search index is written by node, which is not on PATH")
    # The sections' vectors, for the search by meaning: from the committed
    # cache, and the sections it lacks from Workers AI where the build has
    # the credentials. A section without one is found by its words alone,
    # and the build goes on (search-embed.mjs).
    vectors = dest + ".vectors.json"
    embed = subprocess.run([node, os.path.join(ROOT, "search-embed.mjs"), vectors],
                           input=json.dumps(docs), capture_output=True, text=True)
    if embed.returncode != 0:
        raise SystemExit(f"  embedding the sections failed:\n{embed.stderr}")
    said = json.loads(embed.stderr.strip().splitlines()[-1])
    print(f"  search: {said['cached']} vectors from the cache, {said['embedded']} embedded, "
          f"{said['stale']} kept from a section's text before, {said['lacking']} sections without one"
          + (f" ({said['why']})" if said["lacking"] or said["stale"] else ""))
    run = subprocess.run([node, os.path.join(ROOT, "search-index.mjs"), wasm, dest, dest_vectors, vectors],
                         input=json.dumps(docs), capture_output=True, text=True)
    os.remove(vectors)
    if run.returncode != 0:
        raise SystemExit(f"  writing the search index failed:\n{run.stderr}")
    for path in (dest, dest_vectors):
        if not os.path.exists(path) or os.path.getsize(path) == 0:
            raise SystemExit(f"  the search index {path} is missing or empty")
    held = [int(n) for n in run.stdout.split()] or [0]
    if any(n != len(docs) for n in held) or not docs:
        raise SystemExit(f"  the search index holds {held} documents of {len(docs)}")
    test = subprocess.run([node, "--test", "--test-reporter=spec",
                           os.path.join(ROOT, "search.test.mjs"), os.path.join(ROOT, "worker.test.mjs")],
                          capture_output=True, text=True,
                          env={**os.environ, "FENNEC_SEARCH_INDEX": dest,
                               "FENNEC_SEARCH_VECTORS": dest_vectors, "FENNEC_WASM": wasm})
    if test.returncode != 0:
        raise SystemExit(f"  the search does not find what it should:\n{test.stdout}{test.stderr}")
    return held[0]


# The fennec, written out of `fennec.js` by `node site/fennec.js`. Inlined,
# so the header draws it with the first paint rather than after a request.
def _mark(name, cls):
    body = open(os.path.join(ROOT, name), encoding="utf-8").read().strip()
    return body.replace("<svg ", f'<svg class="{cls}" ', 1)


MARK = _mark("mark-detail.svg", "mark")
MARK_DETAIL = _mark("mark-detail.svg", "mark mark-detail")

# The band under the header on every page but the home page: the home hero's
# four ridges, in its colours and its ridge light, cut to the dunes alone
# (the viewBox starts where the farthest ridge does). The nearest ridge ends
# in #150F26, the colour the band's floor (`.scarp::after`) starts from and
# fades out of, as the home hero's floor does and the footer fades in --
# two navy ridges ending on a hard edge read as another site. Each ridge is
# the home hero's two groups (`.ridge` > `.ridge-in`), so the band rises in
# and moves on scroll by the hero's own keyframes and `site.js`'s parallax.
SCARP = (
    '<div class="scarp" aria-hidden="true">'
    '<svg viewBox="0 60 1440 360" preserveAspectRatio="none" focusable="false">'
    '<defs>'
    '<linearGradient id="sc4" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#5E2F57"/><stop offset="1" stop-color="#37192F"/></linearGradient>'
    '<linearGradient id="sc3" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#8B3C48"/><stop offset="1" stop-color="#4E2130"/></linearGradient>'
    '<linearGradient id="sc2" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#B0522C"/><stop offset=".55" stop-color="#7C3626"/><stop offset="1" stop-color="#48201F"/></linearGradient>'
    '<linearGradient id="sc1" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#2B1742"/><stop offset="1" stop-color="#150F26"/></linearGradient>'
    '<radialGradient id="sckiss" cx=".64" cy="0" r=".55"><stop offset="0" stop-color="#FFCE73" stop-opacity=".75"/><stop offset="1" stop-color="#FFCE73" stop-opacity="0"/></radialGradient>'
    '</defs>'
    '<g class="ridge r4"><g class="ridge-in"><path d="M0 170 C 160 120 320 195 480 150 C 640 105 800 180 980 140 C 1140 105 1300 165 1440 130 L1440 420 L0 420 Z" fill="url(#sc4)"/></g></g>'
    '<g class="ridge r3"><g class="ridge-in"><path d="M0 235 C 180 195 300 265 470 225 C 660 180 790 255 960 215 C 1150 170 1290 240 1440 205 L1440 420 L0 420 Z" fill="url(#sc3)"/></g></g>'
    '<g class="ridge r2"><g class="ridge-in">'
    '<path d="M0 300 C 150 265 340 330 520 292 C 700 254 830 320 1010 285 C 1190 250 1310 305 1440 275 L1440 420 L0 420 Z" fill="url(#sc2)"/>'
    '<path d="M0 300 C 150 265 340 330 520 292 C 700 254 830 320 1010 285 C 1190 250 1310 305 1440 275" fill="none" stroke="url(#sckiss)" stroke-width="3" vector-effect="non-scaling-stroke"/>'
    '</g></g>'
    '<g class="ridge r1"><g class="ridge-in">'
    '<path d="M0 368 C 200 340 330 392 540 362 C 760 330 880 386 1080 356 C 1260 330 1350 372 1440 350 L1440 420 L0 420 Z" fill="url(#sc1)"/>'
    '<path d="M0 368 C 200 340 330 392 540 362 C 760 330 880 386 1080 356 C 1260 330 1350 372 1440 350" fill="none" stroke="url(#sckiss)" stroke-width="2" vector-effect="non-scaling-stroke"/>'
    '</g></g>'
    '</svg></div>')

# Put back where the reader left the sidebar on the page before, before the
# first paint: a sidebar link loads a page, and a sidebar starting at its top
# again had the link just followed out of sight in a long nav. Where nothing
# was kept, or what was kept leaves the current page out of view (a link from
# the page body, a narrower window), the current page is centred in it --
# by the sidebar's own scrollTop, so the page itself never moves.
SIDE_RESTORE = (
    "<script>(function(){var s=document.getElementById('side'),h=s.querySelector('a.here'),k=null;"
    "try{k=sessionStorage.getItem('fennec-side')}catch(e){}"
    "if(k!==null)s.scrollTop=+k;"
    # What of the sidebar shows: at the top of a page it starts below the
    # dunes, so its foot is under the fold until the page is scrolled.
    "var v=Math.min(s.clientHeight,innerHeight-s.getBoundingClientRect().top);"
    "if(h&&v>0&&(h.offsetTop<s.scrollTop||h.offsetTop+h.offsetHeight>s.scrollTop+v))"
    "s.scrollTop=h.offsetTop-(v-h.offsetHeight)/2})()</script>")


def install_script():
    """dist/install.sh: the installer `curl -fsSL https://fennecdb.com/install.sh
    | sh` fetches, as the repository has it. It is a file of its own and not
    a page, so nothing here rewrites it; what is held is the property that
    makes piping it to a shell safe -- everything outside a function is
    `set -eu`, a comment or an assignment, and the one thing that runs is
    `main "$@"` on the last line, so a download cut short stops before
    anything runs."""
    src = os.path.join(ROOT, "install.sh")
    text = open(src, encoding="utf-8").read()
    lines = text.splitlines()
    if not lines or lines[0] != "#!/bin/sh":
        raise SystemExit("  site/install.sh must start with #!/bin/sh")
    if [l for l in lines if l.strip()][-1] != 'main "$@"':
        raise SystemExit("  site/install.sh must end by calling main")
    if text.count('main "$@"') != 1 or re.search(r"\beval\b", text):
        raise SystemExit("  site/install.sh calls main once and evals nothing")
    # A function runs from its `name() {` at the margin to the `}` at the
    # margin (a heredoc in one has its text at the margin and no `}`). Outside
    # one, a command before main would run on a download cut short at it.
    inside = False
    for n, line in enumerate(lines, 1):
        if inside:
            inside = line != "}"
        elif not line.strip() or line.startswith("#") or line == "set -eu" or line == 'main "$@"':
            continue
        elif re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*\(\) \{", line):
            inside = True
        elif not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*=[^ ;&|<>()$`\\\"']*", line):
            raise SystemExit(
                f"  site/install.sh:{n}: outside a function, only set -eu, comments and "
                f"plain assignments come before main: {line!r}"
            )
    if inside:
        raise SystemExit("  site/install.sh ends inside a function")
    shutil.copy(src, os.path.join(OUT, "install.sh"))


def install_ps1():
    """dist/install.ps1: the Windows installer `irm https://fennecdb.com/install.ps1
    | iex` runs, as the repository has it. `iex` runs a text in the caller's
    session, so what makes that safe -- outside its functions only the one
    last call, `Install-Fennec @args`, so a download cut short defines some
    functions at most and runs nothing, and no expression invoked anywhere in
    it -- is held by PowerShell's own parser, tools/install-ps1-check.ps1 (a
    line-by-line reading of the text was let through by a quote inside a
    string and by a `}; command` on a function's last line). Run in the
    caller's session it defines its fennec-named functions there and
    assigns no variable. What this holds itself is exact: the text is
    ASCII, which Windows PowerShell 5.1 reads a file with no byte order mark
    as (docs/design/windows.md, decision 6); _headers below serves it as
    text/plain."""
    src = os.path.join(ROOT, "install.ps1")
    raw = open(src, "rb").read()
    if any(b > 0x7E or (b < 0x20 and b not in (0x0A, 0x0D)) for b in raw):
        raise SystemExit("  site/install.ps1 must be printable ASCII")
    check = os.path.join(ROOT, "..", "tools", "install-ps1-check.ps1")
    pwsh = shutil.which("pwsh")
    if pwsh:
        done = subprocess.run(
            [pwsh, "-NoProfile", "-NonInteractive", "-File", check, src],
            capture_output=True, text=True)
        if done.returncode != 0:
            raise SystemExit("  tools/install-ps1-check.ps1 refuses site/install.ps1:\n"
                             + (done.stdout + done.stderr).rstrip())
    elif os.environ.get("CI"):
        # pwsh is on the runners that build the site (ubuntu-latest); without
        # it the file would ship unparsed.
        raise SystemExit("  pwsh not found: site/install.ps1 cannot be checked (CI)")
    else:
        print("  (pwsh not found: site/install.ps1 not checked with "
              "tools/install-ps1-check.ps1 here; CI parses it)")
    shutil.copy(src, os.path.join(OUT, "install.ps1"))


def build():
    # The results first: every page's figures are read from their lines.
    unlabelled = unlabelled_machines()
    if unlabelled:
        print("\n  a results line names its machine by a label MACHINES lists, never a host's name:")
        for p in unlabelled[:20]:
            print(f"    {p}")
        if len(unlabelled) > 20:
            print(f"    and {len(unlabelled) - 20} lines more")
        raise SystemExit("\n  refusing to build: label the machines above, or list a new one in MACHINES")
    if os.path.isdir(OUT):
        shutil.rmtree(OUT)
    os.makedirs(os.path.join(OUT, "docs"), exist_ok=True)

    template = open(os.path.join(ROOT, "template.html"), encoding="utf-8").read()

    # Content-hashed asset names. Without them a deploy serves new HTML beside
    # whatever CSS and JS the visitor already had cached — not merely stale but
    # broken, since the two no longer agree. Hashed names make a deploy atomic
    # and let the files be cached forever.
    assets = {}

    def emit(name, body):
        stem, ext = os.path.splitext(name)
        if ext in (".js", ".css"):
            body = minify(body, ext)
        digest = hashlib.sha256(body.encode("utf-8")).hexdigest()[:10]
        out_name = f"{stem}.{digest}{ext}"
        open(os.path.join(OUT, out_name), "w", encoding="utf-8").write(body)
        assets[name] = out_name
        return out_name

    # The engine ships twice. The stable names are what the docs tell people
    # to import, so they have to keep resolving; the hashed copies are what
    # the site itself loads, and those can be cached forever. Only the hashed
    # pair is minified -- whoever follows a link from the docs gets readable
    # source. They are kept out of `assets`, which names what a page's own
    # tags load (`hashed_names`): no page loads the engine itself, the
    # search's and the playground's scripts do, by these names.
    #
    # fennec.js imports builder.js and http.js, and client.js the two of
    # them: each module's hashed copy imports the others' hashed copies,
    # so the imported are made first.
    engine = {}
    for name in CLIENT_MODULES + ("fennec.wasm",):
        src = os.path.join(REPO, "web", name)
        if not os.path.exists(src):
            print(f"  note: web/{name} missing -- run `make wasm` for the playground")
            continue
        shutil.copy(src, os.path.join(OUT, name))
        if name.endswith(".js"):
            body = open(src, encoding="utf-8").read()
            for dep, hashed_dep in engine.items():
                body = body.replace(f"from './{dep}'", f"from './{hashed_dep}'")
            blob = minify(body, ".js").encode("utf-8")
        else:
            blob = open(src, "rb").read()
        stem, ext = os.path.splitext(name)
        hashed = f"{stem}.{hashlib.sha256(blob).hexdigest()[:10]}{ext}"
        open(os.path.join(OUT, hashed), "wb").write(blob)
        engine[name] = hashed

    # The collation data the module is handed as a page needs it: beside the
    # stable module under `collate/`, and for the site's own under a name
    # that changes with the data -- a chunk of other tables is refused, and
    # a cached one would be handed over until the cache let it go.
    chunks = os.path.join(REPO, "web", "collate")
    if os.path.isdir(chunks):
        names = sorted(n for n in os.listdir(chunks) if n.endswith(".bin"))
        digest = hashlib.sha256()
        for n in names:
            digest.update(n.encode("utf-8"))
            digest.update(open(os.path.join(chunks, n), "rb").read())
        engine["collate/"] = f"collate.{digest.hexdigest()[:10]}/"
        for d in ("collate/", engine["collate/"]):
            os.makedirs(os.path.join(OUT, d), exist_ok=True)
            for n in names:
                shutil.copy(os.path.join(chunks, n), os.path.join(OUT, d, n))

    # The mark's table, then the scenes that import it, then the page
    # script that imports them: each named by its hash, inside out.
    mark_js = emit("fennec.js", open(os.path.join(ROOT, "fennec.js"), encoding="utf-8").read())
    motion = open(os.path.join(ROOT, "motion.js"), encoding="utf-8").read()
    motion_js = emit("motion.js", motion.replace("'./fennec.js'", f"'./{mark_js}'"))

    pages = []
    for dirpath, _, files in os.walk(os.path.join(ROOT, "content")):
        for name in sorted(files):
            if name.endswith(".html"):
                pages.append(os.path.join(dirpath, name))

    # The search: its index first, since the script that opens it names the
    # image by its hash. The pages are rendered for it as they are below, so
    # each section's anchor is the id its heading is given there.
    rendered = []
    for path in sorted(pages):
        key = os.path.relpath(path, os.path.join(ROOT, "content"))[:-5].replace(os.sep, "/")
        meta, body = read_page(path)
        rendered.append((key, meta, headings(render_code_blocks(body))[0]))
    docs = search_documents(rendered)
    index_path = os.path.join(OUT, "search.fennec")
    vectors_path = os.path.join(OUT, "search-vectors.fennec")
    held = search_index(docs, os.path.join(REPO, "web", "fennec.wasm"), index_path, vectors_path)
    # Shipped gzipped, and opened in the page with DecompressionStream: a
    # file of no type the edge knows is served as it lies, and as it lies the
    # image is three times what it is gzipped.
    for key, path in (("search.fennec", index_path), ("search-vectors.fennec", vectors_path)):
        image = open(path, "rb").read()
        os.remove(path)
        packed = gziplib.compress(image, 9, mtime=0)
        stem = key[: -len(".fennec")]
        name = f"{stem}.{hashlib.sha256(image).hexdigest()[:10]}.fennec.gz"
        open(os.path.join(OUT, name), "wb").write(packed)
        engine[key] = name
        _, br = compressed_bytes(image)
        print(f"  {stem}: {held} sections, an image of {len(image) / 1024:.1f} KB, "
              f"{len(packed) / 1024:.1f} KB gzipped as served"
              + (f" ({br / 1024:.1f} KB brotli)" if br else ""))
    # The search's modules, each named by its hash and each importing the
    # others by theirs, inside out.
    def module(name, imports):
        body = open(os.path.join(ROOT, name), encoding="utf-8").read()
        for plain, hashed in imports.items():
            body = body.replace(f"'{plain}'", f"'./{hashed}'")
        return emit(name, body)
    search_vectors = module("search-vectors.js", {})
    search_query = module("search-query.js", {"./search-vectors.js": search_vectors})
    search_meaning = module("search-meaning.js", {"./search-vectors.js": search_vectors})
    search_css = emit("search.css", open(os.path.join(ROOT, "search.css"), encoding="utf-8").read())
    search_js = module("search.js", {
        "./search-query.js": search_query, "./search-meaning.js": search_meaning,
        "./search-vectors.js": search_vectors,
        "./search.css": search_css, "./search.fennec": engine["search.fennec"],
        "./search-vectors.fennec": engine["search-vectors.fennec"],
        "./fennec.js": engine.get("fennec.js", "fennec.js"),
        "./fennec.wasm": engine.get("fennec.wasm", "fennec.wasm"),
    })

    script = open(os.path.join(ROOT, "site.js"), encoding="utf-8").read()
    script = script.replace("'./motion.js'", f"'./{motion_js}'")
    hero_js = emit("hero.js", open(os.path.join(ROOT, "hero.js"), encoding="utf-8").read())
    script = script.replace("'./hero.js'", f"'./{hero_js}'")
    script = script.replace("'./search.js'", f"'./{search_js}'")
    emit("site.js", script)

    shutil.copy(os.path.join(ROOT, "mark.svg"), os.path.join(OUT, "favicon.svg"))

    # The web fonts, named by their hash like the rest: styles.css names
    # them and the template preloads one, so both are rewritten to the
    # hashed names, and _headers caches them for good.
    os.makedirs(os.path.join(OUT, "fonts"), exist_ok=True)
    styles = open(os.path.join(ROOT, "styles.css"), encoding="utf-8").read()
    for name in sorted(os.listdir(os.path.join(ROOT, "fonts"))):
        if not name.endswith(".woff2"):
            continue
        blob = open(os.path.join(ROOT, "fonts", name), "rb").read()
        hashed = f"fonts/{name[:-6]}.{hashlib.sha256(blob).hexdigest()[:10]}.woff2"
        open(os.path.join(OUT, hashed), "wb").write(blob)
        assets[f"fonts/{name}"] = hashed
        styles = styles.replace(f"url(fonts/{name})", f"url({hashed})")
    emit("styles.css", styles)

    studio = build_studio(engine, assets)

    # Screenshots the docs show (images/), named by their hash as the fonts
    # are: a page names `images/<name>`, rewritten below to the hashed name.
    images = os.path.join(ROOT, "images")
    if os.path.isdir(images):
        os.makedirs(os.path.join(OUT, "images"), exist_ok=True)
        for name in sorted(os.listdir(images)):
            stem, ext = os.path.splitext(name)
            if ext not in (".webp", ".png", ".svg"):
                continue
            blob = open(os.path.join(images, name), "rb").read()
            hashed = f"images/{stem}.{hashlib.sha256(blob).hexdigest()[:10]}{ext}"
            open(os.path.join(OUT, hashed), "wb").write(blob)
            assets[f"images/{name}"] = hashed

    for path in sorted(pages):
        rel = os.path.relpath(path, os.path.join(ROOT, "content"))
        key = rel[:-5].replace(os.sep, "/")
        depth = key.count("/")
        # The 404 page answers at any address, docs/nope's too, where a name
        # relative to the root finds nothing: it was served unstyled there.
        base = "/" if key == "404" else "../" * depth or "./"
        meta, body = read_page(path)
        body = render_code_blocks(body)
        body, toc = headings(body)

        is_docs = key.startswith("docs/")
        page = template
        page = page.replace("{{lang_class}}", "docs" if is_docs else "home")
        page = page.replace("{{title}}", html.escape(meta.get("title", "fennecdb")))
        page = page.replace("{{description}}", html.escape(meta.get("description", "")))
        page = page.replace("{{base}}", base)
        page = page.replace("{{repo}}", REPO_URL)
        # One header link is current: Benchmarks for its pages, Compare for the
        # comparison pages, Docs for the rest of the docs, Download and
        # Playground for their own.
        here = ' aria-current="page"'
        compare = key == "docs/compare" or key.startswith("docs/vs-")
        page = page.replace("{{nav_bench}}", here if is_benchmark(key) else "")
        page = page.replace("{{nav_compare}}", here if compare else "")
        page = page.replace("{{nav_docs}}", here if is_docs and not is_benchmark(key)
                            and not compare else "")
        page = page.replace("{{nav_download}}", here if key == "download" else "")
        page = page.replace("{{nav_playground}}", here if key == "playground" else "")
        if is_docs:
            # The dune field carries over the top of every docs page, so the
            # reference does not read as a different site from the front door.
            shell = (f'{SCARP}<div class="shell">'
                     f'<aside class="side" id="side" aria-label="Documentation">'
                     f'<div class="side-inner">{nav_html(key, base)}</div></aside>{SIDE_RESTORE}'
                     f'<main class="doc" id="content"><article>{body}'
                     f'{prev_next(key, base)}</article></main>'
                     f'{toc_html(toc)}</div>')
        else:
            shell = f'<main id="content">{body}</main>'
        page = page.replace("{{content}}", shell)
        page = page.replace("{{scarp}}", SCARP)
        page = page.replace("{{mark}}", MARK).replace("{{mark_detail}}", MARK_DETAIL)

        page = hashed_names(page, assets)
        page = clean_links(page)

        dest = os.path.join(OUT, key + ".html")
        os.makedirs(os.path.dirname(dest), exist_ok=True)
        open(dest, "w", encoding="utf-8").write(page)

    # Cloudflare reads this from the asset directory; it is not served itself.
    # Hashed assets can be cached forever because a change gives a new name --
    # that now includes the engine the playground loads.
    # The stable `fennec.js` / `fennec.wasm` names exist for the docs links, and
    # those revalidate: a stale engine would silently be the wrong one.
    rules = ["/*",
             "  X-Content-Type-Options: nosniff",
             "  Referrer-Policy: strict-origin-when-cross-origin",
             "  X-Frame-Options: DENY",
             ""]
    # The playground frames the studio's page, which every other page's
    # DENY would refuse: framed by the site alone.
    rules += ["/studio/*",
              "  ! X-Frame-Options",
              "  Content-Security-Policy: frame-ancestors 'self'",
              ""]
    for hashed in sorted(list(assets.values()) + list(engine.values()) + studio):
        if hashed.endswith("/"):
            hashed += "*"
        rules += [f"/{hashed}", "  Cache-Control: public, max-age=31536000, immutable", ""]
    for stable in CLIENT_MODULES + ("fennec.wasm", "collate/*"):
        rules += [f"/{stable}", "  Cache-Control: public, max-age=3600, must-revalidate", ""]
    # The installers, served as plain text: a browser shows them, which is
    # how someone reads one before `curl | sh` or `irm | iex`, where a .sh or
    # a .ps1 would be saved, and `irm` reads the text as text. Five minutes,
    # so a fix reaches the next install and not a day's.
    for script in ("/install.sh", "/install.ps1"):
        rules += [script,
                  "  Content-Type: text/plain; charset=utf-8",
                  "  Cache-Control: public, max-age=300, must-revalidate",
                  ""]
    open(os.path.join(OUT, "_headers"), "w", encoding="utf-8").write("\n".join(rules))

    # Every module a script imports by name is a file of the build: a name
    # left unhashed is a 404 that only the page that loads it would show --
    # the search's dialog, once, failed to open over one.
    for name in os.listdir(OUT):
        if not name.endswith(".js"):
            continue
        body = open(os.path.join(OUT, name), encoding="utf-8").read()
        for dep in re.findall(r"""(?:from\s*|import\s*\(\s*)["'](\./[^"']+)["']""", body):
            if not os.path.exists(os.path.join(OUT, dep[2:])):
                raise SystemExit(f"  {name} imports {dep}, which the build did not write")

    install_script()
    install_ps1()

    brief, full = llms_texts()
    open(os.path.join(OUT, "llms.txt"), "w", encoding="utf-8").write(brief)
    open(os.path.join(OUT, "llms-full.txt"), "w", encoding="utf-8").write(full)

    # And every file a page's own tags load, now that all of them are written.
    for dirpath, _, names in os.walk(OUT):
        for name in names:
            if name.endswith(".html"):
                page = os.path.join(dirpath, name)
                for gone in missing_files(OUT, page):
                    raise SystemExit(f"  {os.path.relpath(page, OUT)} loads {gone}, which the build did not write")

    print(f"built {len(pages)} pages -> {os.path.relpath(OUT, REPO)}")
    print(f"  sizes held against web/fennec.wasm; the toolchain here: {rustc_version()}")

    labels = check_fold_labels()
    if labels:
        print("\n  a fold's summary has to say what is inside it (site/README.md, Conventions):")
        for p in labels:
            print(f"    {p}")
        raise SystemExit("\n  refusing to build: name the folds above")

    unheld, swept = sweep_report()
    print(f"  {swept}")
    problems = check_claims() + check_router_flags() + unheld
    if problems:
        print("\n  the docs or tools/size-budgets.json disagree with what was just built:")
        for p in problems:
            print(f"    {p}")
        if os.environ.get("CI"):
            raise SystemExit("\n  refusing to ship stale numbers (CI)")
        print("  (a warning here, an error under CI)")


STUDIO_HIGHLIGHT = os.path.join(REPO, "studio", "highlight.js")
# The Grafana data source's query editor colours FennecQL by the same rules
# (integrations/grafana): its Monaco tokenizer reads `tokens` from a copy.
GRAFANA_HIGHLIGHT = os.path.join(REPO, "integrations", "grafana", "src", "fennecql", "highlight.js")

# ------------------------------------------------------------------ the studio
#
# The playground is fennec studio -- the files fennec-server embeds with
# `--studio`, not a copy of them -- over a database in the page. Its page is
# `dist/studio/`, which the playground frames between the site's header and
# footer: the studio's stylesheet and the site's name the same classes and
# tokens (`.top`, `.side`, `.btn`, `--sun`), and a frame keeps each to its
# own. Every module is copied, minified and named by its hash, as the site's
# are, each import rewritten to the name it got, so the page can be cached
# for good and a deploy never pairs a new module with an old one. The
# playground's own modules come from site/: its boot and its data.
STUDIO = os.path.join(REPO, "studio")
STUDIO_SITE = ("playground.js", "playground-data.js")
# A name a module, a stylesheet or the page writes in quotes: `'./grid.js'`,
# `import('./editor.js')`, `new URL('./worker.js', ...)`, `'views.css'`.
STUDIO_REF = re.compile(r"""(['"])(?:\./)?([\w-]+\.(?:js|css))\1""")


def build_studio(engine, assets):
    """dist/studio/: the studio's page in local mode and every module and
    stylesheet it reaches, each named by its hash. Returns the hashed paths
    (`studio/<name>`), which `_headers` caches for good."""
    out = os.path.join(OUT, "studio")
    os.makedirs(out, exist_ok=True)
    sources = {n: os.path.join(STUDIO, n) for n in os.listdir(STUDIO) if n.endswith((".js", ".css"))}
    sources.update({n: os.path.join(ROOT, n) for n in STUDIO_SITE})
    # The web client and the module are the site's own hashed copies, a
    # directory up; a font and the mark too.
    up = {n: f"../{engine[n]}" for n in CLIENT_MODULES + ("fennec.wasm", "collate/") if n in engine}
    for weight in ("400", "500"):
        up[f"plex-mono-{weight}.woff2"] = f"../{assets[f'fonts/plex-mono-{weight}-latin.woff2']}"
    named = {}

    def hashed(name, through=()):
        if name in named:
            return named[name]
        if name in through:
            raise SystemExit(f"  the studio's modules import each other in a circle: {' -> '.join(through + (name,))}")
        body = open(sources[name], encoding="utf-8").read()

        def ref(m):
            q, n = m.group(1), m.group(2)
            if n in sources and n != name:
                return f"{q}./{hashed(n, through + (name,))}{q}"
            if n in up:
                return f"{q}{up[n]}{q}"
            return m.group(0)

        body = STUDIO_REF.sub(ref, body)
        for plain in ("../fennec.wasm", "../collate/"):
            target = plain[3:]
            if f"'{plain}'" in body:
                if target not in up:
                    raise SystemExit(f"  studio/{name} names {plain}, which the build has not got: make wasm")
                body = body.replace(f"'{plain}'", f"'{up[target]}'")
        for font, target in up.items():
            if font.endswith(".woff2"):
                body = body.replace(f"url({font})", f"url({target})")
        stem, ext = os.path.splitext(name)
        blob = minify(body, ext).encode("utf-8")
        named[name] = f"{stem}.{hashlib.sha256(blob).hexdigest()[:10]}{ext}"
        open(os.path.join(out, named[name]), "wb").write(blob)
        return named[name]

    entry = hashed("playground.js")
    # Every module app.js may fetch later, and the views' stylesheet, made
    # whether or not the entry reached them: an unused one is a few bytes.
    for n in sorted(sources):
        hashed(n)

    page = open(os.path.join(STUDIO, "index.html"), encoding="utf-8").read()

    def must(old, new):
        nonlocal page
        if old not in page:
            raise SystemExit(f"  studio/index.html lost `{old}`: the playground's page is made from it")
        page = page.replace(old, new)

    must('<script type="module" src="app.js"></script>',
         "\n".join(f'<link rel="modulepreload" href="{n}">' for n in ("local.js", "playground-data.js"))
         + f'\n<link rel="preload" href="{up["fennec.wasm"]}" as="fetch" crossorigin>'
         + '\n<script type="module" src="playground.js"></script>')
    must('<div id="app" class="booting">', '<div id="app" class="booting" data-mode="local">')
    must('<title>fennec studio</title>',
         '<title>fennec studio, in this tab</title>\n<meta name="robots" content="noindex">\n'
         '<meta name="description" content="fennec studio over a fennecdb database in this tab: the playground.">')
    must('href="mark.svg"', 'href="../favicon.svg"')
    must('<link rel="stylesheet" href="app.css">', '<link rel="stylesheet" href="app.css">\n<link rel="stylesheet" href="local.css">')

    def attr(m):
        n = m.group(2)
        if n in sources:
            return f'{m.group(1)}{hashed(n)}"'
        return f'{m.group(1)}{up.get(n, n)}"'

    page = re.sub(r'((?:href|src)=")([\w.-]+)"', attr, page)
    open(os.path.join(out, "index.html"), "w", encoding="utf-8").write(page)
    total = sum(os.path.getsize(os.path.join(out, f)) for f in named.values())
    print(f"  studio: {len(named)} modules and stylesheets, {total / 1024:.1f} KB, entry {entry}")
    return [f"studio/{n}" for n in named.values()]


def studio_highlight():
    """fennec studio's copy of the editor's highlighter, the rules written in
    as for the site: the server embeds the studio's files as they are in the
    repository, with no Python at `cargo build`, so the generated file is
    kept there, and `site/test_highlight.py` refuses one that is not what
    this writes (`make studio-highlight`)."""
    for path in (STUDIO_HIGHLIGHT, GRAFANA_HIGHLIGHT):
        open(path, "w", encoding="utf-8").write(highlight_js())
        print(f"wrote {os.path.relpath(path, REPO)}")


if __name__ == "__main__":
    if "--studio-highlight" in sys.argv:
        studio_highlight()
        sys.exit(0)
    build()
    if "--serve" in sys.argv:
        import http.server, socketserver, functools
        port = 8788
        for i, a in enumerate(sys.argv):
            if a == "--port" and i + 1 < len(sys.argv):
                port = int(sys.argv[i + 1])
        class Handler(http.server.SimpleHTTPRequestHandler):
            """Resolve `/docs/fennecql` to `docs/fennecql.html`, the way the
            Cloudflare asset router does, so preview and production agree."""

            def translate_path(self, path):
                full = super().translate_path(path)
                if not os.path.exists(full) and not path.endswith("/"):
                    if os.path.exists(full + ".html"):
                        return full + ".html"
                return full

        handler = functools.partial(Handler, directory=OUT)
        socketserver.TCPServer.allow_reuse_address = True
        with socketserver.TCPServer(("", port), handler) as httpd:
            print(f"serving http://localhost:{port}")
            httpd.serve_forever()
