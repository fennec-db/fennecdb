# The fennecdb website

Dusk in the dune field. The fennec is a desert fox -- small, tough, and all
ears -- so the site is a night sky over lit dunes, and the fox at its top
hears every write. Everything that moves is the real engine running, a real
measurement being drawn, or what the database does, drawn plainly.

The generator (`build.py`) is standard library only, in keeping with the repo's
zero-dependency rule; it exists so that page chrome lives in one place instead
of being copied into fifteen files and drifting.

JS and CSS go through `esbuild` when it is on `PATH`, and ship as written when
it is not — the generator keeps no dependency of its own, it just uses the tool
if it finds it. Worth having: the four assets are 38 KB gzipped as written and
23 KB minified. `.github/workflows/site.yml` installs a pinned version, so the
deploy is always the minified one.

```bash
make site          # -> site/dist
make site-serve    # build, then http://localhost:8788
make site-deploy   # build, then wrangler deploy
```

All three depend on `make wasm`: the playground runs the real engine, so
`build.py` copies `web/fennec.js` and `web/fennec.wasm` into the output.

The playground is fennec studio -- the `studio/` folder fennec-server embeds
with `--studio`, not a copy of it -- over a database in the page.
`build.py` writes its page to `dist/studio/` from `studio/index.html`, every
module and stylesheet minified and named by its hash with each import
rewritten, and the playground page frames it between the site's header and
footer: the two stylesheets name the same classes and tokens (`.top`,
`.btn`, `--sun`), and a frame keeps each to its own. `_headers` lets the
site alone frame `/studio/*`, where every other page is `DENY`.

Placeholders are written into a page as it is read (`filled`): `{{version}}`
is the release's number, from the workspace's `Cargo.toml` -- the one place
`make version` writes -- so an install line, an image's tag or a sample's
banner moves with a release instead of being found and edited; `{{latest}}`
is GitHub's Latest, which the scripts, Homebrew and the package managers
give: the same number, but at a release candidate the release before it
(`LATEST` in `build.py`), so what a script prints, and the files it takes,
are shown as they are; `{{app_version}}` is the release whose app the
download page links (`APP_RELEASE`: the same number too, but at a candidate
until its app is attached a release before it), its card's install lines
naming that release where it is not Latest (`{{app_pin}}`; `{{app_pin_ps}}`,
which `{{app_unpin_ps}}` takes back at the line's end); and `{{app_note}}`,
`{{install_note}}`, `{{app_sums}}` and `{{latest_sums}}` say which command
and which file give which;
`{{docs_map}}` is every page of `NAV` by group, for the docs index;
`{{language_tabs}}` is the first example of each HTTP language's tab on
`languages.html` as the tabs of the HTTP endpoint page, so the two cannot say
different things (`make languages-test` holds that page's statements to the
programs it runs, and runs the HTTP page's curl tab as written:
`integrations/languages/docs_check.py`). The Quickstart's fourth step is not
taken from there: each of its programs is a whole file a reader pastes
(`integrations/languages/quickstart/`), shown as the file is, and
`languages-test` runs every one against a server holding the notes of the
Quickstart's steps 2 and 3 and holds what it prints to the block under the
tabs, the same three lines in every language;
`{{moved_script}}` is the script of a page that was split ("Splitting a docs
page", below); and `{{builder "case" ...}}`, on the line above a
`<pre data-lang="fennecql">`, makes the block the first tab of a box whose
other tabs are the same statements written with each SDK's builder
(`builder_tabs.py`). Each name is a case of
`integrations/builder-golden.json`, one for each statement of the block in
order, and the build fails unless the case makes its statement -- its
text, each parameter written in as FennecQL writes the value, or a `$n`
where the page has one. A tab's code is rendered from the case's chain, and
`python3 site/builder_tabs.py --check` (CI's integrations job) runs every
JavaScript and Python tab as the page shows it and holds what it sent to
the case; the Go, .NET, Swift, Kotlin and Dart tabs are tests of those
SDKs (`make docs-builder` writes them: `integrations/go/docs_builder_test.go`
and the like), which their own jobs run, and the check fails while they are
behind the pages. A new example takes a case ending at an endpoint (`rows`,
`count`, `update` ...) in `web/golden.mjs` (`make builder-golden`), the
placeholder, then `make docs-builder`. A placeholder alone on its line, over
no FennecQL block, writes the FennecQL tab from its cases -- each statement with
its parameters written in, broken before its clauses where it is long -- as
Your language's tour of the builder does, its prose having no statement of
its own; a parameter text FennecQL cannot write in (a C0 control but `\n`,
`\t`, `\r` and `\0`, U+0085, U+2028, U+2029) fails the build. FennecQL's tab keeps no language
(`data-keep="false"`), so a box opens on the reader's language where one was
chosen; JavaScript's tab is "JavaScript" in every box of languages, Your
language's and the Quickstart's too, or one would not open on the other's
choice. Each code block's label is the import its names come from, and the
statements the tabs send are written once, under the panels (`styles.css`
hides them under FennecQL's tab). All are filled before the claims are checked and before the search and `llms.txt` read
the page, and a version in prose that is a fact about the past (a comparison
checked against a competitor's page on a day, a benchmark's build) stays as
written. The Quickstart, Quickstart: in the browser, Install and The shell
install or run that release, so their steps use only what the release has
(`fuzzy` and `limit $1` were `main`'s when 0.1.10 was released and failed
against it), and the outputs they show -- the install script's, a score, the
server's banner, Vite's -- were taken from that release by running the pages'
commands. Only the Quickstart's curl steps and its programs are checked in CI
(`languages-test`: `docs_check.py` runs the curl steps against the checkout's
server and compares each answer, and `run-tests.sh` runs the programs), so a
statement or an answer that moved fails there; after a release, run the other
pages' commands again and compare.

Every code block gets a copy button (`site.js`): over its corner, taking no
room, in the label bar where a block has one and shown on hover otherwise; a
block with prompt lines (`$ `, `fennec> `) copies those commands alone, with no
prompt and none of the answers beneath. A set of tabs that are not languages
names its own `data-tabs` and `data-key` (the Quickstart's macOS and Linux
and Docker).

Every figure with a unit that README.md, the home page, benchmarks.html and
the `vs-*` pages quote as a measurement is held the same way, to the median of
a `(family, cell, metric)` in `crates/fennec-bench/results/<family>.tsv` (YCSB's
cells as `ycsb:` claims, the rest as `figures.py`'s `FIGURES`). A figure with
no recorded run behind it is held to a `hand` row, marked hand-measured with the
commit that first wrote it, until a night measures it; the detail pages
(`benchmarks-vector`, `-requests`, `-text`) carry a dated "measured at" note
(`{{measured: <families>}}`) instead of a claim for each figure.

A claim holds the figure it names and nothing else, so the build also sweeps
those pages for a measured figure under no claim (`sweep_report`): a number
with a unit of time, size or rate or a ratio's (`%`, `×`, `times`) however
the unit is written (`400 MB/s`, `3 ms/op`, `40 milliseconds`, `3s`, `545k`,
`1,234 ms`, `p50=0.16 ms`), a score with a decimal point, a number set
against a figure, and every number of a numeric cell or of a home page stat.
The home page's scenes are swept in the scripts that draw them (`hero.js`,
`motion.js`), for a number with a unit outside their comments. Each is under
a claim's group or named in `figures.py`'s `NOT_MEASURED` with the reason it
is no measurement (a version, a limit, a setting of the run beside it); an
entry that matches nothing, or whose figure a claim has taken, fails like a
stale claim. A ratio a page draws from two held figures is a `RATIOS` entry,
computed from them, and what a YCSB cell did on a day whose runs were since
replaced a `ycsbwas:` claim, the median of that day's runs. A build that
passes says what the sweep read, the line CI's log keeps of it: `figures
swept: 0 unheld of <n> (<n> under a claim, <n> named no measurement) in
README.md, index.html, ...`.

Out of the sweep's reach: a figure spelled in words ("a tenth of a
millisecond"); a count with no unit outside a numeric cell, which a Markdown
table has none of; what stands in code (`<code>`, `<pre>`, backticks), where
a number with a unit is a flag's value or an example's; and a number a script
computes rather than writes. Write the figure as a number in prose, or leave
the claim out of the page.

Because it has the module in hand, `build.py` also checks the numbers the prose
puts on it. The module's size is written into eight files and had drifted by
13 KB across all of them before this existed; `CLAIMS` at the top of the
generator lists every place, with the pattern that finds it. A mismatch is a
warning locally — a rebuild moving the module by forty bytes should not stop
you working — and an error when `CI` is set, which is the build that would ship
the wrong number. A size passes while it is within one unit of its last digit or
1%, whichever is wider, since the merge queue tests main plus the pull request
and two that each grow the module a little would otherwise push a figure past
its rounding together. Reword one of those sentences and the check says it
could not find its pattern: update the entry, do not delete it.

## Deployment

Cloudflare Workers: every request but `/api/*` is answered from `site/dist`
by the static-asset router without running any code (`run_worker_first`
names `/api/*` alone), and `/api/embed` is `site/worker.js`, the search's
embedding endpoint ("Search by meaning", below). Same shape as `apps/site`
in the backlex repo, including its two hard-won rules:

- **Routes are not declared in `wrangler.jsonc`.** A deploy token with Workers
  Scripts permissions but without *Zone › Workers Routes* uploads the worker and
  the assets fine and then fails reconciling the route (Authentication error
  10000). The routes for `fennecdb.com` are stable, so they stay
  dashboard-managed and CI deploys cleanly. To move them into the config, grant
  the token *Zone › Workers Routes › Edit* on the zone.
- **The apex needs its own proxied A/AAAA record.** A `*.fennecdb.com` wildcard
  does not cover `fennecdb.com`.

`.github/workflows/site.yml` builds the wasm and deploys on a push to `main`
that touches `site/`, `wrangler.jsonc` or the crates the module is built from.
It needs two secrets: `CLOUDFLARE_API_TOKEN` (the *Edit Cloudflare Workers*
template) and `CLOUDFLARE_ACCOUNT_ID`. They are the repository's today,
which any branch's workflow could read, and are to move into a `site`
environment that lets only `main` deploy. The owner creates that
environment first (RELEASING.md, *GitHub*, has the commands); then a pull
request has the deploy job name it again and drops the job from
`REPOSITORY_SECRETS` in `tools/workflow_check.py`, and the secrets move.
Naming it before it exists would make GitHub create it at the next deploy,
with no rules. Neither secret is committed — no `account_id` lives in the
config, so `wrangler` resolves it from the login session locally and from
the environment in CI.

Locally, `wrangler login` once, then `make site-deploy`.

`site/dist/_headers` is written by `build.py` on every build: security headers
for everything, five minutes of caching and `text/plain` for `/install.sh` and
`/install.ps1` (the installers, `curl -fsSL https://fennecdb.com/install.sh | sh`
and `irm https://fennecdb.com/install.ps1 | iex`: each reaches the next install
when a change merges, and a browser shows it rather than saving it),
and a year of immutable caching for every content-hashed asset.
That now includes the engine — the site loads `fennec.<hash>.js` and
`fennec.<hash>.wasm`, so a returning visitor pays no revalidation round trip for
the two largest files on the page.

Both also ship under their plain names, because `./fennec.js` is what the docs
tell people to import and those links have to keep resolving. Only the plain
pair revalidates: a stale module under a stable name would silently be the
wrong engine. A page's text is never rewritten, only the files its tags load
(`hashed_names`): the site's own `fennec.js`, which draws the mark, took a
hashed name of its own, and while every place of a page was rewritten each
`./fennec.js` of a docs sample named the drawing instead of the client. A
page whose tag loads a file the build did not write is refused by name
(`missing_files`). The 404 page names its files from the root (`/styles.css`),
as it answers at any address: with `./` it was served unstyled below the root.

## Layout

```
site/
  build.py        the generator
  moved.json      where each section of a page that was split went
  check_links.py  every internal link and anchor in dist, and moved.json
  template.html   the page shell; {{placeholders}} are filled per page
  styles.css      the whole design system
  site.js         the sky, the scenes, the language sessions, docs navigation
  fennec.js       the mark: one table of points and edges
  motion.js       each section's scenes, drawn from their time alone
  mark.svg        the mark, written by `node site/fennec.js`: the favicon
  mark-detail.svg the same with its running light: header and footer
  playground.js   the playground's boot: fennec studio over a database in the page
  playground-data.js  what that database is seeded with, and the editor's examples
  highlight.js    the studio editor's colours; build.py writes its rules in
  test_highlight.py holds highlight.js to build.py's highlighter (needs node)
  search.js       the search dialog, loaded when it is opened
  search-query.js what the search asks the database, shared with its test
  search.css      the dialog's styles, loaded with it
  search-index.mjs  writes the search index through the module (build.py runs it)
  search.test.mjs   known queries and the page each must find first
  search-vectors.js the embedding model and what of a section it reads
  search-meaning.js asks the endpoint for a query's vector, never waiting on it
  search-embed.mjs  the sections' vectors: the cache, and Workers AI for the rest
  search-embeddings.json  the cache, committed: a vector per section, by hash
  search-fixture.json     the tests' queries' vectors, so CI needs no network
  search-mock.mjs   dist and a stand-in endpoint, to try it with no account
  install.sh      the installer, copied to dist/install.sh and served as
                  text/plain at https://fennecdb.com/install.sh
  test_install.sh it against a release of its own served from localhost
  install.ps1     the Windows installer, copied to dist/install.ps1 and served
                  as text/plain at https://fennecdb.com/install.ps1
  test_install.ps1  it on Windows, against a zip CI built, served from localhost
  worker.js       /api/embed, the only code that runs on the edge
  worker.test.mjs its limits and refusals, its bindings faked
  fonts/          Bricolage Grotesque and IBM Plex Mono, Google Fonts' latin
                  and latin-ext subsets, and their licence (OFL)
  content/
    index.html    the home page
    404.html      served by not_found_handling
    docs/*.html   one fragment per docs page
  dist/           generated output, gitignored
```

## Search

The search is fennecdb, in the reader's tab. `build.py` cuts every docs page,
the home page and the playground into sections at their `<h2>` and `<h3>`,
each a document -- `title`, `heading`, `url` with the heading's anchor,
`body` as plain text with its code, `section` (the sidebar's group) and
`kind` (doc, compare or benchmark) -- and hands them to
`search-index.mjs`, which writes them into a database through
`web/fennec.wasm` and its image into `dist` as `search.<hash>.fennec.gz`.
Both texts are `@text(prefix=12)`: besides each word the index holds its
first 3 to 12 letters, and a query is cut the same way, so a word half typed
finds the words it begins (`compac` and `compaction` share `compa`) and an
inflected word its stem (`replikasyon` and `replication` share `repli`).

**What a prefix scores.** Each prefix is a term of its own, with its own idf.
A section holding the word itself matches the word and every prefix of it; a
section holding only a longer word that begins like it matches the prefixes
the two share and no more. So a match by prefix alone is worth less than the
whole word's with no weight to say so, and the longer the prefix they share
the more terms and the rarer ones it adds: `tel` alone is in 31 sections and
`ver` in 55. Over 624 single words of the docs, asked alone, the best hit holds
the word itself for 97% and a word of its stem (`attacks` finding `attack`)
for the other 3%. What a prefix cannot do is say nothing: see "The words vote
beside the meaning only when they found a word", below.

The page loads nothing of it until the search is opened -- the button,
`/`, or Cmd/Ctrl+K. Then `search.js` fetches the module, the engine and the
image, decompresses the image with `DecompressionStream` and hands it to
`load`; every keystroke is a `match` over the text and another over the
heading, whose score counts three times (FennecQL has no weight for a field),
`snippet()` and `highlight()` for what is shown, and `facet section` for the
chips. A snippet and a heading go into the page as text, and only the spans
the engine names are wrapped in `<mark>`.

The image is gzipped by the build because a `.fennec` is a type the edge does
not know, and serves as it lies: 1.1 MB, against 367 KB gzipped (283 KB with
brotli; the build prints all three).

The build fails if the index cannot be written, is empty, or holds fewer
documents than it was handed, and runs `search.test.mjs` over the image:
"compact" must find `docs/server#compaction` first, "facet" the facets
section, and so on. Change a heading those queries rely on and the test
says so. Words half typed, mistyped or written as the docs write them
(`replic`, `compacton`, `Idempotency-Key`) must find their page within three;
the Turkish questions, which hold no word of the docs, are ranked by their
meaning alone, so their bounds are the vectors' and move with no change of
prose.

## Search by meaning

A question of three words or more is also asked of its meaning. Once the
reader pauses (250 ms), the page sends the query to `POST /api/embed` on
the site's own origin, `worker.js` turns it into bge-m3's vector through
Workers AI, and the page runs the same query again as
`match body $1 near embed $2 fuse` over a second image: the same sections
with their vectors (`search-vectors.<hash>.fennec.gz`), which it downloads
only the first time a vector comes back. The words' list is on screen
meanwhile and stays whenever the meaning does not come: no endpoint, a
refusal, 800 ms gone by, no network. One or two words are looked up by the
words alone, which find a section named for them first.

**The words vote beside the meaning only when they found a word.** `fuse`
adds `1 / (60 + rank)` from each list and cannot tell a list that found
something from one that found chance. A question with no word of the docs in
it -- Turkish against English pages -- has only prefixes to match
(`telefonda` reaches `tell`, `veri` `version`, `durdurmak` `durable`), and
that list voted as much as the meaning: the page it should find stood 3rd,
4th, 5th and 6th as docs gained or lost a `tell`, and a page the meaning
puts 7th stood 2nd by a `durable`. So `search-query.js` asks first
(`holdsWord`): among the 5 best hits of the words' list, does one mark a word
of the question, of 3 letters or more, that is the same word or shares its
first 5 letters? (`highlight(body)` marks the whole word a prefix hit
begins.) If so, the lists are fused as before. If not, `near` ranks alone:
every hit is by meaning, shown with the opening of its text and nothing
marked, and the footer says "by meaning". Five letters are a stem
(`replikasyon`, `replica`); three or four are chance; a word of two (`ne`,
Turkish, and a stray token in the docs' code) is no evidence. A script written
without spaces is indexed in grams, so no span of it is the question's word,
and it is not judged. The verdict is asked of every section, not of the group
a chip chose. The probe reads the best hits one at a time and stops at the
first that holds a word, usually the first: 0.1 to 0.5 ms more than the fuse
alone, and 0.4 to 1.5 ms less where the words do not vote, since nothing is
fused. It is asked once per question, after the pause, and not per
keystroke; one or two words, and every query without a vector, take the path
they always took.

Measured over the 14 questions the fixture holds: 12 hold a word of the docs
and rank as before; of the two Turkish ones, mobile goes 4th to 1st and
compaction 2nd to 7th, where its meaning puts it. Over seven edits of the
docs' prose (a `tell` more or less, a section longer) mobile stood 1st to 6th
before and 1st every time after. Down-weighting the words was measured and
refused: at a fifth of a vote mobile stands 1st or 2nd and compaction 2nd, at
0.3 mobile 2nd to 5th, and a weight fitted to two questions only trades one's
luck for the other's. So was a longer `prefix_min`, which costs the typist:
with 4, `stud` and `mobi` no longer find the studio and the mobile page;
with 5, `compa`, `highl`, `colla`, `grafa`, `vecto`, `looku` and `tenan` do
not.

The test holds the verdict, not the list of chance. For the two Turkish
questions it asks that the words do not vote, and that a docs change cannot
move the page: it adds `tell`, `verify` and `durable` to the answer's own
sections until the words alone find the page, and the question is still
ranked by its meaning, hit for hit. It once asserted that the list of chance
*misses* the page, which fails, with nothing wrong in the search, as soon as
an edit of docs/mobile or docs/server gives that list a `verify`. A word of
the docs misspelled (`replicaton`, `compacton`) still counts: the index
meets it by the letters they share, its mark shares most of the word, and
the words vote beside the meaning.

The sections' vectors are kept in `search-embeddings.json`, committed, by a
hash of the model and the text embedded: a build embeds only the sections
new or changed since, through Workers AI when it has the credentials
(`CLOUDFLARE_ACCOUNT_ID` and `CLOUDFLARE_AI_TOKEN` or `CLOUDFLARE_API_TOKEN`).
A section changed where nothing can embed it keeps the vector its URL had,
and a new section goes without one, found by its words; the build
goes on and says how many of each, and the test holds no share of them,
since that share is how long ago the cache was committed, not what the
code does. Committed rather than kept as a CI cache, so a
pull request's CI, which has no secrets, and a laptop build the same image
as the deploy, and a change to a section shows as a change to one line.
The deploy keeps the cache it leaves as an artifact (`search-embeddings`,
`.github/workflows/site.yml`), failed or not, for that commit: until it
is made, CI tests the committed vectors and the deploy the fresh ones,
and a ranking can pass one and fail the other -- after #231 docs/mobile
was 3rd for a Turkish question in CI and 4th in the deploy.
The tests' queries' vectors are in `search-fixture.json`, so CI asks no
model. Both were first made with bge-m3 run locally (the ONNX export,
q8); `rm site/search-embeddings.json && python3 site/build.py` and
`node site/search-embed.mjs --fixture`, with the credentials, make them
again through Workers AI.

`node site/search-mock.mjs` serves `dist` with a stand-in endpoint that
answers the fixture's queries (`--off` as the Worker answers before it is
turned on, `--slow 2000` past the page's timeout).

The endpoint, `worker.js`, takes `{"q"}` alone and gives a vector alone:
only bge-m3 can be called, the query is at most 200 characters, cased and
spaced one way before it is cached, and only this site's pages are answered
(Origin, Referer and Sec-Fetch-Site; no CORS). A query is answered from the
Worker's cache, then a per-address limit (30 a minute), then the day's
budget (`DAILY_NEURONS`, counted on a Durable Object, 429 past it until
midnight UTC), then the AI Gateway's cache and rate limit, and only then
the model. Turnstile is left out: the most a day can cost is the budget,
5 000 neurons, about 5 cents, and a challenge would be a third party's
script on every page that searches.

It is off (`SEMANTIC` in `wrangler.jsonc`) until the owner has made what
it needs, all once:

1. **Workers AI.** Dashboard, *AI* > *Workers AI*: open it once and accept
   the terms if asked. Nothing to create; the Worker's `ai` binding uses it.
2. **The AI Gateway.** Dashboard, *AI* > *AI Gateway* > *Create Gateway*,
   named `fenecdb-site` (the `AI_GATEWAY` var). In its settings: *Cache
   responses* on, TTL 30 days (the most it takes is a month); *Rate
   limiting* on, 120 requests per 60 seconds, *sliding* window; logs as
   wanted. Or through the API: `POST
   /accounts/<account>/ai-gateway/gateways` with `{"id": "fenecdb-site",
   "cache_ttl": 2592000, "collect_logs": true, "rate_limiting_interval":
   60, "rate_limiting_limit": 120, "rate_limiting_technique": "sliding"}`.
3. **No new route.** The Worker is the site's own: `fennecdb.com/*` already
   reaches it, and `run_worker_first` sends it `/api/*` alone. Check under
   *Workers & Pages* > `fenecdb-site` > *Domains & Routes* that the route
   is `fennecdb.com/*` and not a narrower one.
4. **Tokens.** The deploy needs nothing new for the bindings it adds (a
   Durable Object, a rate limit, Workers AI); if a deploy fails on the
   `ai` binding, give `CLOUDFLARE_API_TOKEN` *Account* > *Workers AI* >
   *Read*. For the deploy to embed sections changed since the cache was
   committed, either give the deploy token that permission or make a
   token with it alone and store it as `CLOUDFLARE_AI_TOKEN`, a secret of
   the `site` environment once the owner has made it (until then the
   repository's, as the deploy's two are: *Deployment* above).
5. **Spend.** The Worker holds the day to `DAILY_NEURONS` (5 000, half
   the free allocation of 10 000 a day). Workers AI has no spend cap of
   its own; a usage notification for it under *Notifications*, where the
   account's plan offers one, says if anything else spends.
6. **Turn it on.** `"SEMANTIC": "on"` in `wrangler.jsonc`, merged and
   deployed. Then `curl -s -X POST https://fennecdb.com/api/embed -H
   'origin: https://fennecdb.com' -H 'content-type: application/json'
   -d '{"q":"keep data on a phone"}' | head -c 80` answers
   `{"vector":[...`, and once more is a cache hit.
7. **Once, best before step 6**: make the cache and the fixture again
   through Workers AI (above), so every section has a vector and the
   sections' vectors and a query's come from the very same model run. Of
   the 408 sections on 2026-10-14, 191 hold the local run's vectors and
   217 the deploy's Workers AI ones (the artifact, committed); the
   fixture is the local run's.

## Adding a docs page

1. Write `content/docs/<name>.html`, starting with the metadata comment:

   ```html
   <!--
   title: Thing — fennecdb
   description: One sentence, used for the meta description and link previews.
   -->

   <h1>Thing</h1>
   <p class="kicker">One or two sentences under the title.</p>
   ```

2. Add it to `NAV` in `build.py`, under the group it belongs to (the groups
   follow what a reader is doing, as the comment above `NAV` says). That list
   drives the sidebar order and the previous/next links at the foot of a page,
   and the docs index's map of every page.

Every `<h2>` and `<h3>` gets an id and a table-of-contents entry automatically;
write your own `id="..."` when another page already links to it.

## Splitting a docs page

A fragment never reaches the server, so a section that moves to another page
cannot be redirected there by a rule. `docs/fennecql` was one page of 23 000
words and is now a tour and eight reference pages, and `docs/sharding` one of
22 000 and is now a tutorial and seven pages (guides, a reference, the
design); `docs/benchmarks` was one of 16 000 and is an overview and five pages
by family (YCSB, concurrency and requests, text search, vector search, sizes
and memory), and `docs/http` one of 9 000 and is the way in, a reference and
a page of security and scoped access; `moved.json` names, for each page that was split and each fragment it had, the
page and fragment that hold the section now. The page puts
`{{moved_script}}` at its top, which `build.py` fills with one small script
and that page's map: it sends a reader whose address has such a fragment there
with `location.replace`, on load and on `hashchange`. `check_links.py` fails
a target that was not built, a fragment that is still an id of the page it
left (the script would send a reader away from a section that is there), and
a page `moved.json` names that carries no script. Split a page the same way:
every heading keeps its `id`, the old page keeps the script, and `moved.json`
gets a line for each id that left. Links in the repository's own files are
pointed at the new pages (`git grep` for the old fragments), not left to the
map: the map is for the addresses outside it.

## Conventions

- Code goes in `<pre data-lang="fennecql|js|rust|bash|json|http|text">`, with an
  optional `data-label="filename"`. Write `<` and `>` raw; the generator
  escapes and highlights. `data-bare` highlights in place without the panel —
  that is how the typed headline on the home page is set.
- Tables: wrap in `<div class="tbl">` and mark numeric cells `class="n"` so
  they align right and never wrap across two lines.
- `<div class="note">` for something worth knowing, `<div class="note trap">`
  for something that will bite. Both are cheap, so neither should be common.
- Add `class="rise"` to reveal a block on scroll. Anything inside `.strata`
  reveals itself.
- Every number needs its method nearby. The repo is careful about this and the
  site has to be too, or it stops being trustworthy.
- What a page keeps for whoever wants it (a measurement, an internal, an edge
  case) goes in `<details class="deep"><summary>…</summary>`, and the summary
  says what is inside, in a few words: "How the lock is taken", "Why there is
  no buffer pool", "Method, and where the load time goes". A fold that is a
  method starts "Method, and ...". A label is a phrase, with no `;` or `:`, and
  no filler ("in detail", "in full"); a figure in one is a figure the fold
  holds. The build (`check_fold_labels`) refuses a bare "Details", "Method" or
  "Measured", "Details: ...", a summary with attributes or tags, a `;` or `:`,
  and a number the fold never says, since a reader cannot tell what such a line
  hides and no claim holds a label's figures to a measurement.

## The mark

The logo is a fennec's head drawn as a graph -- points joined by edges, as an
index over vectors is -- in amber lines, with no fill, no dots at the joints
and no name beside it. As the page opens a teal light runs out from the tip
of the right ear through every edge, wave by wave, the way a search spreads
through a graph, and is gone in under a second; hovering the mark runs it
again. Each edge is a `pathLength="1"` path with a CSS `stroke-dashoffset`
animation and its own delay (`FLOW` in `fennec.js`), so it costs no script,
and it is hidden under reduced motion.

`fennec.js` is the one table it is drawn from: `node site/fennec.js` writes
`mark-detail.svg` (with the light; the header and the footer inline it) and
`mark.svg` (thicker lines, no light: the favicon), and `motion.js` draws the
same lines, and runs the same light once, on its canvases.

## The hero

The product at work. The right column of the home hero is a canvas
(`hero.js`) of three windows going through one 14 s story: the page searches
its own copy of a menu and sends no request; the phone goes offline, still
searches and adds a row that waits in its queue; back online the row is sent
once, fennec-server's terminal logs it, and the page's list takes it in, its
Desserts count rolling to 2. Behind the dunes is a second canvas of stars
that answer the story -- a brightness wave runs through them from the window
where each event happens -- and the pointer: stars near it brighten and move
aside, the windows lean a little by depth, and a click sends a wave. Nothing
in the hero is a line drawn between things, and nothing overlaps the copy.

`hero.js` draws neither the dunes nor the sand: those are the scene under it
(`.scene`, `site.js`'s sand and parallax), so the stars sit behind them and
the windows in front. It is one loop for both canvases, asleep while the hero
is off screen or the tab is hidden (the `skyAwake` the sand uses), and the
windows' frames and their 50 px shadows, the dearest thing on the canvas,
are painted once into sprites. Under reduced motion it draws one frame, the
story's end. Under 940 px the windows' stage stands under the copy, scaled
to the width of the page. The canvas is `role="img"` and its label tells the
story. It replaced the fennec's ears and rings (an SVG and CSS), and before
them a WebGL cloud of documents gathering into an HNSW index, which said
"vector database" before a word was read.

## The header, and the dunes under it

Under 860 px the header is the mark and one Menu button. It opens a panel
under the header with every header link and, on a docs page, the docs' nav,
which `site.js` moves in from the sidebar (the same links, never shown
twice). While it is open the page behind is `inert` and does not scroll;
Escape, a link followed or a wider window shuts it. Without script the
links wrap under the mark instead.

A link in the sidebar loads a page, so the sidebar's scroll is kept in
`sessionStorage` as the page goes and put back by an inline script right
after the sidebar, before the first paint (`SIDE_RESTORE` in `build.py`);
when nothing was kept, or the current page would be out of sight, the
sidebar centres it by its own scroll, never the page's. The table of
contents scrolls on its own the same way.

Every page but the home page opens on `SCARP` (`build.py`): the home
hero's four ridges in its colours, then a floor that fades from the
nearest ridge into the page, as the home hero's does and the footer fades
out of it, so nothing ends on an edge. Its ridges are the hero's own groups
(`.ridge` > `.ridge-in`), so they rise in by the hero's keyframes at load
and move by the hero's parallax on scroll -- one loop in `site.js` for
every dune field, a transform each frame, no layout read, and nothing
written while a field is off screen. Its nearest ridge only rises: it is
the ground the floor fades out of, and faded in the floor's top showed as
an edge. Under reduced motion the band stands still.

## Moving pictures

Each of the home page's six sections tells its story as a scene, not as
code: a canvas between its heading and its detail, the measured numbers in
the text beside it. A write redrawing the three screens that read it while a
fourth is not run (`state`); a write made offline, sent once and drawn on
another screen (`flow`); sixteen writers through one lock into one file, an
fsync covering several writes, readers going on beside them (`writers`);
requests straight to the server and its mapped file, the cache crossed out
(`traffic`); tenants moved and failed over onto their copies (`scale`); and a
search box answering on a phone with no network from three spellings of
one word (`find`); a debit refused by its statement's own condition and an
order and its ledger line landing in one block (`rules`); and a commit in
PostgreSQL reaching the screens that follow it (`follow`). What moves is the mark's own light, the teal with its glow,
so the scenes and the logo read as one.

`motion.js` draws any moment of a scene from the scene's time alone, so a
section plays its scene while in view and the tab is shown, and stops
otherwise. A story (state, sync, tenants, find, rules, follow) plays once, holds its last
frame still moving where it moves, and fades into its start; a stream
(writers, traffic, security) opens and then runs on for good, each event
drawn from its own number (`hash`), so it never starts again. The stars run
on the figure's own clock: on the scene's they jumped at every start. Under
reduced motion each shows the one frame that says everything it does
(`still`). A scene has two stages, 1280 wide and 480 wide (`stage`): a phone
draws the narrow one, the same story laid out taller, since the wide stage
scaled to a phone turned its words to specks. A scene whose wires run in the
gaps between wide boxes (`find`, `rules`, `follow`) says `wide` and has no
narrow layout: a phone gets the wide stage scaled down, with every wire still
in its gap. It loads as the first scene
comes near. Every number in it is one the docs measure; the tasks, the
documents and their places are only examples.

## The download page

`content/download.html`, served at `/download`: the tabs are the language
tabs (`data-detect` picks macOS, Linux or Windows from the user agent,
macOS where it says nothing; without script all four systems show), and
every version in it is a placeholder, `{{version}}`, the app's
`{{app_version}}` or the scene's `{{latest}}`, so the page is right for the
release or the candidate the build was made from, with its own app or an
earlier release's, and says no date (`tools/test_version.py` reads it at
each). The scene `install` is the
install script run: its terminal lines are `install.sh`'s `say` lines for a
first install on an Apple silicon Mac, the release is the figure's
`data-version`, and the checksum is a bar the width of 64 hex digits, never
digits that would be no file's sum. On a phone its boxes stand in a column
and the terminal wraps at its width. Change a `say` line of `install.sh`
and change the scene's lines with it. Its `356 KB` is held to the module and the image's `9 MB` to what CI's build
job measures of its one file (`CLAIMS`), as the Install page's two are.

## The language sessions

The home page's "Your language, and the SQL you know" plays one small session in each language:
the setup shows at once, the statements are typed, then the rows land; it
goes through the languages on its own, each fading into the next, and a
click on a mark picks one and stays there. Each session is the docs' own
example (`docs/languages.html`, `integrations/languages`) and the rows are
the answer the docs show: change one there, then here. SQL's is the
fennec shell's own output, as `docs/shell.html` shows it, the statements after
`fennec> ` typed as `$ ` lines are and the refusal in amber; rerun it when the
shell's words change. The frameworks and
the imports play when picked. Without script the list in
`content/index.html` is the section.

## Motion, and what it costs

`prefers-reduced-motion` is honoured throughout: the sky canvases stop, the
hero's windows and stars are drawn still, the mark's light is hidden, the
headline appears whole, each scene shows its still frame, a session shows
whole, and nothing translates.

Two things were measured and fixed, and are worth not reintroducing:

- **A full-viewport `mix-blend-mode` overlay froze the renderer.** Blending a
  fixed layer over two animating canvases forces a whole-page CPU composite
  every frame. The grain is painted into the page background instead.
- **`filter: blur()` on a large animated element re-rasterises it every frame.**
  The horizon glow is a soft radial gradient with no filter.

Both canvases stop entirely once the hero scrolls out of view, and while the tab
is hidden.

## The fonts

Bricolage Grotesque and IBM Plex Mono are served from `fonts/`, Google
Fonts' own latin and latin-ext subsets, named by their hash like the rest
and cached for good; the page preloads Bricolage's latin file, which every
page sets text in. Through Google Fonts the page waited on a render-blocking
stylesheet from a second origin and fetched the files from a third.

Until a font lands, its text is set in a local font sized to take the room
it will (`styles.css`): Arial per weight for Bricolage, Menlo or Courier New
for Plex, each with the web font's width over the site's own text and its
ascent and descent, so the swap moves nothing. Widths that read the font --
`ch` -- are written in em instead, the ch they were in Bricolage, since no
fallback has both Bricolage's width and its wide "0". A character the web
fonts lack is set by the system's font throughout, so it never swaps.

Measured in headless Chrome, 20 loads a page and width, cache off: the
quickstart's CLS at 1280 px was 0.0106 on every load, the docs index's and
the server page's 0.0021, FennecQL's 0.0037 and the home page's 0.0054, all
of it the fonts, and the old playground's 0.0084, 0.0034 of it. It is 0 on
those pages. The playground is now the studio in a frame of a fixed size,
which moves nothing around it as it loads. With the fonts
held back 600 ms the swap moves nothing but one text run of FennecQL's page
at 390 px (0.0004), where a line breaks at another word.

## Lighthouse

`site/lighthouse/` runs Lighthouse CI over `site/dist` (home, docs index,
`docs/fennecql`, playground, download): `make site`, then `npm ci && node run.mjs`
there (`CHROME_PATH` when Chrome is not where Lighthouse looks). It serves
the build itself on port 0, with the edge's compression and `_headers`.
`lighthouserc.cjs` holds the budgets; CI runs it as `site-lighthouse.yml`
for pull requests touching the site. Measured, every page scores 100 in all
four categories. Accessibility, best practices and SEO are held at 100,
the same on every run; performance and the timings, measured on a shared
runner, a little under. A floor is raised, never lowered to pass.

The runner is judged by its own speed first (`speed.mjs`): Lighthouse's
`benchmarkIndex` is measured before the audit, and where it is under
`REFERENCE_INDEX`, that of GitHub's slowest ordinary runner,
`cpuSlowdownMultiplier` (4) is scaled down by it. The index stands for a
page's work only roughly, so a scaled run holds the timings less firmly:
the multiplier it prints says which kind of run it was. On a runner more
than twice as slow as that one no timing is judged, too much of it being
the runner's own at any multiplier: the job says so in a warning in the
pull request's checks and judges the rest (accessibility, best practices,
SEO, bytes, CLS).

`REFERENCE_INDEX` was read on sixteen `ubuntu-latest` runners, the image and
the Chrome they ran on written beside it. It is part of the timed budgets:
raising it loosens all of them, so it is raised only together with tighter
ones, in the same pull request, and stays where GitHub's runners get faster,
a faster one being judged at 4 as it is.

Each page also has a byte budget: `total-byte-weight` and the script and
stylesheet transfer sizes, 10% above what Lighthouse measured, as the
local server sends them (brotli, the edge's encoding), so the same on every
run, except that on a very slow runner a page can end before its last
requests and read low. A page that grows past one fails the audit by name;
measure it again and raise the budget in the same pull request, saying why
the page grew.
