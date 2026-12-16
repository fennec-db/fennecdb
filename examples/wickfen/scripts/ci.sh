#!/bin/sh
# Wickfen end to end, as CI runs it: lint, then the tests -- the rules
# against a model, the bell, browser replicas in Node, the role matrix,
# and matchmaking. Each test file starts a cluster of its own (tenant
# nodes and fennec-shard over a new directory, every process on a port
# the system picks).
#
#   FENNEC_SERVER, FENNEC_SHARD   the binaries (this repository's target/release, then target/debug)
set -eu
cd "$(dirname "$0")/.."
npm run -s lint
npm test
