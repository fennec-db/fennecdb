#!/bin/sh
# The Notes examples against this repository's own build (`make
# examples-test`): each example's `smoke` -- create, search, filter, a live
# update where the platform has one, a reopen where the engine is local --
# run on the packages built here rather than the published ones. A server
# example gets a fennec-server of its own over a new file. Every server, here
# and in the examples' own scripts, listens on a port the system picks and
# says which, so two runs -- or a run beside any other suite -- never meet
# on one.
#
#   examples/run-tests.sh                  every example whose toolchain is here
#   examples/run-tests.sh python go rust   those alone
#
# Under CI a missing toolchain fails the run rather than skip it.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
cargo=${CARGO:-cargo}
[ -x "$HOME/.cargo/bin/cargo" ] && cargo="$HOME/.cargo/bin/cargo"

dir=$(mktemp -d)
url=
token=examples-test
server=
trap 'stop; rm -rf "$dir"' EXIT INT TERM

# On :0, the url read off the server's `listening on: http://<address>` line.
serve() {
    rm -f "$dir/server.log"
    "$root/target/debug/fennec-server" --file "$dir/$1.fennec" --http 127.0.0.1:0 \
        --http-token "$token" --cdc 2>"$dir/server.log" &
    server=$!
    i=0
    until grep -q "listening on: http://.* " "$dir/server.log" 2>/dev/null; do
        i=$((i + 1))
        [ $i -gt 100 ] && { cat "$dir/server.log"; exit 1; }
        sleep 0.1
    done
    url=$(sed -n 's/.*listening on: \(http:[^ ]*\) .*/\1/p' "$dir/server.log" | head -1)
}

stop() {
    [ -n "$server" ] || return 0
    kill "$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
    server=
}

missing() {
    echo "$1 not found -- $2 skipped"
    [ -z "${CI:-}" ]
}

has() { command -v "$1" >/dev/null 2>&1; }

# An example copied out of the tree, so that what a run installs or writes
# stays out of it: node_modules, a go.mod's replace, a build directory.
copy() {
    rm -rf "$dir/$1"
    mkdir -p "$dir/$1"
    (cd "$here/$1" && tar cf - --exclude node_modules --exclude dist --exclude target \
        --exclude bin --exclude obj --exclude .build --exclude build --exclude .next \
        --exclude data --exclude .lighthouseci .) | (cd "$dir/$1" && tar xf -)
    echo "$dir/$1"
}

# @fennecdb/web and @fennecdb/react as npm would publish them, packed here.
packed() {
    [ -f "$dir/packs/done" ] && return 0
    # To stderr: what an npm example prints on stdout is its directory.
    [ -f "$root/web/fennec.wasm" ] || (cd "$root" && make -s wasm) >&2
    mkdir -p "$dir/packs"
    (cd "$root/web" && npm pack -q --pack-destination "$dir/packs" >/dev/null)
    (cd "$root/integrations/react" && npm pack -q --pack-destination "$dir/packs" >/dev/null)
    touch "$dir/packs/done"
}

# An npm example on the packed packages: its dependencies pointed at them.
npm_example() {
    packed
    w=$(copy "$1")
    (cd "$w" &&
        npm pkg set "dependencies.@fennecdb/web=file:$(ls "$dir"/packs/fennecdb-web-*.tgz)" &&
        if grep -q '"@fennecdb/react"' package.json; then
            npm pkg set "dependencies.@fennecdb/react=file:$(ls "$dir"/packs/fennecdb-react-*.tgz)"
        fi &&
        npm install -q --no-audit --no-fund --loglevel=error) >&2
    echo "$w"
}

run_node_server() {
    has node || { missing node "node-server"; return; }
    w=$(npm_example node-server)
    serve node-server
    (cd "$w" && FENNEC_URL="$url" FENNEC_TOKEN="$token" npm run -s smoke)
    stop
}

run_web_local() {
    has node || { missing node "web-local"; return; }
    w=$(npm_example web-local)
    (cd "$w" && npm run -s smoke && npm run -s build)
}

run_react() {
    has node || { missing node "react"; return; }
    w=$(npm_example react)
    serve react
    (cd "$w" && FENNEC_URL="$url" FENNEC_TOKEN="$token" npm run -s smoke && npm run -s build)
    stop
    # The one line switched to the synced replica: the components still type-check.
    sed -i.bak -e 's#^export const db = await local#// &#' -e 's#^// \(export const db = await synced\)#\1#' "$w/src/db.ts"
    grep -q '^export const db = await synced' "$w/src/db.ts"
    (cd "$w" && npx tsc --noEmit)
}

# The shop (examples/shop/scripts/ci.sh): a server and a Next.js site of its
# own, the catalog seeded, lint and its correctness, security and SEO tests;
# SHOP_LIGHTHOUSE=1 adds Lighthouse CI, SHOP_LOAD=1 the timings and load test.
run_shop() {
    has node || { missing node "shop"; return; }
    w=$(npm_example shop)
    (cd "$w" && FENNEC_SERVER="${SHOP_FENNEC_SERVER:-$root/target/debug/fennec-server}" sh scripts/ci.sh)
}

# The ledger (examples/ledger/scripts/ci.sh): a tenant node of its own over a
# new directory, lint, and its invariant, security, sink and crash tests;
# LEDGER_BENCH=1 adds the measurements.
run_ledger() {
    has node || { missing node "ledger"; return; }
    w=$(npm_example ledger)
    [ -x "${LEDGER_FENNEC_CLI:-$root/target/debug/fennec}" ] || "$cargo" build -q -p fennec-cli --manifest-path "$root/Cargo.toml"
    (cd "$w" && FENNEC_SERVER="${LEDGER_FENNEC_SERVER:-$root/target/debug/fennec-server}" \
        FENNEC_CLI="${LEDGER_FENNEC_CLI:-$root/target/debug/fennec}" sh scripts/ci.sh)
}

# Trellis (examples/saas/scripts/ci.sh): lint, and its auth, token, role,
# realtime, search and operations tests, each file over a cluster of its
# own -- three tenant nodes and fennec-shard; SAAS_BENCH=1 adds the
# measurements.
run_saas() {
    has node || { missing node "saas"; return; }
    w=$(npm_example saas)
    [ -x "${SAAS_FENNEC_SHARD:-$root/target/debug/fennec-shard}" ] || "$cargo" build -q -p fennec-shard --manifest-path "$root/Cargo.toml"
    (cd "$w" && FENNEC_SERVER="${SAAS_FENNEC_SERVER:-$root/target/debug/fennec-server}" \
        FENNEC_SHARD="${SAAS_FENNEC_SHARD:-$root/target/debug/fennec-shard}" sh scripts/ci.sh)
}

# Wickfen (examples/wickfen/scripts/ci.sh): lint, and its rules, bell,
# replica, security and matchmaking tests, each file over a cluster of its
# own -- tenant nodes and fennec-shard -- and the browser module in Node.
run_wickfen() {
    has node || { missing node "wickfen"; return; }
    w=$(npm_example wickfen)
    [ -x "${WICKFEN_FENNEC_SHARD:-$root/target/debug/fennec-shard}" ] || "$cargo" build -q -p fennec-shard --manifest-path "$root/Cargo.toml"
    (cd "$w" && FENNEC_SERVER="${WICKFEN_FENNEC_SERVER:-$root/target/debug/fennec-server}" \
        FENNEC_SHARD="${WICKFEN_FENNEC_SHARD:-$root/target/debug/fennec-shard}" sh scripts/ci.sh)
}

# Kestrel (examples/analytics/scripts/ci.sh): a tenant node and the app of
# its own, 40 days of history folded, lint and its correctness, security,
# SEO and latency tests; ANALYTICS_LIGHTHOUSE=1 adds Lighthouse CI,
# ANALYTICS_BENCH=1 the measurements.
run_analytics() {
    has node || { missing node "analytics"; return; }
    w=$(npm_example analytics)
    (cd "$w" && FENNEC_SERVER="${ANALYTICS_FENNEC_SERVER:-$root/target/debug/fennec-server}" sh scripts/ci.sh)
}

# Plover (examples/dispatch/scripts/ci.sh): lint; its claims, lease, quota
# and security tests, each file over a cluster of its own -- two tenant
# nodes and fennec-shard; the site built and started over another, and its
# pages tested; DISPATCH_BENCH=1 adds the measurements.
run_dispatch() {
    has node || { missing node "dispatch"; return; }
    w=$(npm_example dispatch)
    [ -x "${DISPATCH_FENNEC_SHARD:-$root/target/debug/fennec-shard}" ] || "$cargo" build -q -p fennec-shard --manifest-path "$root/Cargo.toml"
    (cd "$w" && FENNEC_SERVER="${DISPATCH_FENNEC_SERVER:-$root/target/debug/fennec-server}" \
        FENNEC_SHARD="${DISPATCH_FENNEC_SHARD:-$root/target/debug/fennec-shard}" sh scripts/ci.sh)
}

# Rookery (examples/collab/scripts/ci.sh): lint, and its board, security,
# operations and load tests, each file over a cluster of its own -- two
# tenant nodes and fennec-shard -- and browser replicas run in Node on this
# checkout's fennec.wasm; CHROME_PATH adds its tests in Chrome.
run_collab() {
    has node || { missing node "collab"; return; }
    w=$(npm_example collab)
    [ -x "${COLLAB_FENNEC_SHARD:-$root/target/debug/fennec-shard}" ] || "$cargo" build -q -p fennec-shard --manifest-path "$root/Cargo.toml"
    (cd "$w" && FENNEC_SERVER="${COLLAB_FENNEC_SERVER:-$root/target/debug/fennec-server}" \
        FENNEC_SHARD="${COLLAB_FENNEC_SHARD:-$root/target/debug/fennec-shard}" sh scripts/ci.sh)
}

# The recipes (examples/recipes/ci.sh): auth.sh, the files demo against an
# S3-compatible store in Docker and the functions demo, each against this
# checkout's server and web/, and their outputs held to golden/*.txt and the
# docs pages that paste them. RECIPES_UPDATE=1 writes the golden again.
run_recipes() {
    has node || { missing node "recipes"; return; }
    w=$(npm_example recipes)
    (cd "$w" && FENNEC_SERVER="${RECIPES_FENNEC_SERVER:-$root/target/debug/fennec-server}" \
        RECIPES_GOLDEN="$root/examples/recipes/golden" RECIPES_PAGES="$root/site/content/docs" \
        RECIPES_CLOUDFLARE="$root/integrations/cloudflare" sh ci.sh)
}

run_python() {
    has python3 || { missing python3 "python"; return; }
    serve python
    (cd "$here/python" && PYTHONPATH="$root/integrations/python" FENNEC_URL="$url" FENNEC_TOKEN="$token" \
        python3 notes.py smoke)
    stop
}

run_go() {
    has go || { missing go "go"; return; }
    w=$(copy go)
    (cd "$w" && go mod edit -replace "github.com/fennec-db/fennecdb/integrations/go=$root/integrations/go" && go vet ./...)
    serve go
    (cd "$w" && FENNEC_URL="$url" FENNEC_TOKEN="$token" go run . smoke)
    stop
}

run_dotnet() {
    has dotnet || { missing dotnet "dotnet"; return; }
    w=$(copy dotnet)
    (cd "$w" && dotnet build -v q -nologo -p:FennecLocal="$root" >/dev/null)
    serve dotnet
    (cd "$w" && FENNEC_URL="$url" FENNEC_TOKEN="$token" dotnet run --no-build -p:FennecLocal="$root" -- smoke)
    stop
}

run_rust() {
    # The tag's crates become this checkout's: a [patch] of a git source
    # still fetches the tag, which a release names before it is pushed.
    w=$(copy rust)
    sed -E "s#^(fennec-[a-z]+) = \{ git = \"[^\"]+\", tag = \"[^\"]+\"#\1 = { path = \"$root/crates/\1\"#" \
        "$here/rust/Cargo.toml" >"$w/Cargo.toml"
    (cd "$w" && "$cargo" run -q --target-dir "$root/target/examples" -- smoke)
}

run_swift() {
    [ "$(uname)" = Darwin ] && has swift || { missing swift "swift"; return; }
    [ -d "$root/integrations/swift/build/FennecFFI.xcframework" ] || "$root/integrations/swift/build-xcframework.sh" --macos
    (cd "$here/swift" && FENNEC_LOCAL=1 swift build -q && FENNEC_LOCAL=1 swift run -q notes-cli smoke)
}

run_kotlin_android() {
    "$here/kotlin-android/run-smoke.sh"
}

# Flutter's own script: flutter test where Flutter is, the notes' logic
# under plain Dart where only Dart is.
run_flutter() {
    (cd "$here/flutter" && ./run-tests.sh)
}

all="node-server web-local react shop ledger saas wickfen analytics dispatch collab recipes python go dotnet rust swift kotlin-android flutter"
"$cargo" build -q -p fennec-server --manifest-path "$root/Cargo.toml"
for e in ${*:-$all}; do
    echo "== $e"
    case $e in
        node-server) run_node_server ;;
        web-local) run_web_local ;;
        react) run_react ;;
        shop) run_shop ;;
        ledger) run_ledger ;;
        saas) run_saas ;;
        wickfen) run_wickfen ;;
        analytics) run_analytics ;;
        dispatch) run_dispatch ;;
        collab) run_collab ;;
        recipes) run_recipes ;;
        python) run_python ;;
        go) run_go ;;
        dotnet) run_dotnet ;;
        rust) run_rust ;;
        swift) run_swift ;;
        kotlin-android) run_kotlin_android ;;
        flutter) run_flutter ;;
        *) echo "no example $e" >&2; exit 1 ;;
    esac
done
