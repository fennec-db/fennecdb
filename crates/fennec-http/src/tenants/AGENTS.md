# AGENTS.md

fennec-http's node syncs -- each tenant synced on a thread of its own, and the syncs ended before a shutdown's locks -- for code in `crates/fennec-http/src/tenants/`, which binds `tenants.rs`'s syncs (`sync_now`, `sync_dirty`), a release's loan (`release`), the shutdown's order of slots (`shutdown_with`) and the marks it leaves (`held::beside`, `kept_to_exit`) too; the tenant registry's rules, a freeze kept beside its file (`frozen.rs`) among them, are [fennec-shard's](../../../fennec-shard/AGENTS.md), the rest of fennec-http's in [its AGENTS.md](../../AGENTS.md), the rules every change meets in the root's [AGENTS.md](../../../../AGENTS.md). It is written from CLAUDE.md by `make agents-md`: edit that one.

## Invariants

### Durability

**[A node syncs each tenant on a thread of its own.](../../../../docs/design/durability.md#a-nodes-syncs)**
Under `--sync <ms>` a clock hands every dirty tenant to the node's sync
threads each interval and waits for none (`Tenants::sync_every`,
`sync_each`), each sync a file's syncer's -- the flush under the tenant's
write lock, the fsync after it, no stream waited for (`sync_now`) -- so a
tenant's window is a file's whatever the others' syncs or locks take.
Never sync them in turn on one thread, nor look at one under a lock a
writer may hold (`try_read`); one still syncing is passed over, a slot a
request held as the tick looked is looked at again within the interval,
never waited for (`look_again`), and a holder that waits under a slot -- a
release, up to 5 s, for a request still running -- lends its tenant to the
syncs meanwhile (`Tenants::lend`, `look_at`), dropping the loan before it
last counts the tenant's holders: no wait under a slot keeps a tenant's
acknowledged writes from the next tick. A sync's panic stops the node
through its one shutdown. The pass in turn (`sync_dirty`), looking again
and taking a loan as a tick does, its waits counted and not its syncs, is
for a caller that must see the writes down first: Windows' shutdown.
Nothing waits on a lock the shutdown keeps: it ends the syncs first
(`Syncs::close`, one under way waited for), keeps every slot free as it
looks before it waits for a busy one, syncing a tenant lent meanwhile
(`held_at_the_end`), and marks each database before its lock, which the
threads beside the queries pass over (`held::beside`); a tenant dropped
after it syncs nothing (`kept_to_exit`), its registry's drop saying so
once.
