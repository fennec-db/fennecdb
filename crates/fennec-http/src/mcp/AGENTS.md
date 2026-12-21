# AGENTS.md

fennec-http's MCP server -- an agent's tools, each a statement -- for code in `crates/fennec-http/src/mcp/`; the rest of fennec-http's rules are in [its AGENTS.md](../../AGENTS.md), the rules every change meets in the root's [AGENTS.md](../../../../AGENTS.md). It is written from CLAUDE.md by `make agents-md`: edit that one.

## Invariants

### The HTTP server

**[An agent's MCP tool is a statement, held to the token as `/query`
is.](../../../../docs/design/http.md#mcp)** A model's filter goes in parsed, never as
text, and a read past `--mcp-max-rows` or `--mcp-max-bytes` is refused,
never cut. The origin is asked before the token, and with no token only a
`Host` naming localhost or an address is answered; `write` never changes a
schema or compacts. A named statement the token may call is a `call_<name>`
tool, its answer held to the bounds before a write's block lands
(`mcp::land`), its `outputSchema` admitting every answer the server writes
and its refusal (`type_schema`'s `Way::Out`), since a client fails the whole
call past it. A write run read-only for its tenant's freeze or lapsed
lease, or its bucket home's lease or lag, is the tool's 503 to come back
(`tools::come_back`); one its client marked `Fennec-Read` or a read-only
server ran keeps its 403, as `/query`'s does. A request carrying
`Idempotency-Key` is refused before anything runs: no tool's write keeps
one, and a router sends a keyed POST again.
