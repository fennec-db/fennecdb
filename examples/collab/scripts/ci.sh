#!/bin/sh
# Rookery end to end, as CI runs it: lint, then the board, security,
# operations, load and browser tests. Each test file starts a cluster of its
# own (two or three tenant nodes and fennec-shard over a new directory,
# every process on a port the system picks) and the app in its process.
#
#   FENNEC_SERVER, FENNEC_SHARD   the binaries (this repository's target/release, then target/debug)
#   CHROME_PATH                   Chrome itself, for test/browser.test.ts; without it those are skipped
set -eu
cd "$(dirname "$0")/.."
npm run -s lint
npm test
