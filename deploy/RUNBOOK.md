# Running fennecdb across regions

The operator's runbook for a self-hosted, multi-region fennecdb: what runs
where, the order it comes up in, and what to do when something breaks. The
design behind each step is in [Sharding design](https://fennecdb.com/docs/sharding-design);
this page is the procedures, and the files beside it are the kit:

| File | What it is |
| --- | --- |
| `systemd/fennec-node.service` | a tenant node, `fennec-server --dir --lease --sync always` |
| `systemd/fennec-router.service`, `fennec-router-standby.service` | a region's router (`fennec-shard --region`) and its standby |
| `systemd/fennec-global.service`, `fennec-global-standby.service` | the global router and its standby |
| `systemd/fennec-archive@.service` | a node's archive, `fennec archive --tenants` straight into a bucket, one instance a node, a standby beside it on another machine |
| `systemd/cloudflared.service`, `cloudflared/config.yml` | the tunnel the global entry Worker reaches a router through |
| `systemd/fennecdb.sysusers` | a user for each role: `fennec-node`, `fennec-router`, `fennec-archive` |
| `env/*.env` | the environment files the units read: addresses, flags and tokens |
| `alerts/fennecdb.rules.yml`, `alerts/grafana.yml` | alert rules, for Prometheus and for Grafana |
| `drill/drill.py` | `make drill`: the failovers below, in Docker, timed |
| `drill/chaos.py`, `drill/oracle.py` | `make chaos`: a region broken by a schedule each seed draws, its history held to an oracle |
| `test/units.py` | `make deploy-check`: these units under a real systemd |
| `test/ingress.py` | `make deploy-check`: the tunnel's rules, asked of cloudflared's own matcher |

Nothing here deploys anything: the kit is files to install and procedures
to follow, held to the binaries by `make deploy-check` and `make drill`.

## The shape of a deployment

```
                    clients
                       |  https://db.example.com/t/<tenant>/...
              global entry Worker (integrations/cloudflare/entry)
                 |                               |
      Cloudflare Tunnel (cloudflared)    Cloudflare Tunnel
                 |                               |
   region eu ----+-----------------    region us +------------------
   router-1 (zone fra)  router-2 (ams)  router-1 (iad)  router-2 (pdx)
   fennec-router        -standby        fennec-router   -standby
        |  leases, places, fails over        |
   node eu-a (fra)   node eu-b (ams)     node us-a (iad)  node us-b (pdx)
   archiver of each node, on another machine, writing the bucket

   global router (one region) and its standby (another): every tenant's
   name and home region; each region's routers
```

- **A region** is two datacenters or more (zones). Its router keeps the
  region's own directory -- its nodes, its tenants, their leases -- so it
  leases its nodes and fails them over cut off from every other region.
  Its standby, in another zone, follows that directory.
- **A node** holds a file per tenant. With `--replicas` each tenant has a
  replica on a node of another zone of its region, which a failover
  promotes; every node holds primaries and replicas both.
- **The global router** holds what every region must agree on: tenant
  names and their home region. It leases nothing. Its standby is in
  another region.
- **The entry Worker** gives every tenant one URL, learns each tenant's
  home from the routers' answers and sends its requests there, and names
  the client to the routers (`Fennec-Client`, under the entry token).
- **Archivers** keep every write of every tenant of a node, with the time it
  was made, in a bucket, from a machine apart from the node's; a second
  archiver of the node on another machine waits as a standby.

### The network

No part of fennecdb should face the internet. Nodes, routers and archivers
talk over a private network: a VPC within a region, and between regions
WireGuard or the provider's encrypted peering -- relays, the global
directory, read replicas and moves cross it. The units here start every
part on plain HTTP, as that network needs. A node and a router can also
serve HTTPS (`--tls-cert`, `--tls-key`), and each dials an `https://` URL
over TLS -- the router's nodes, a region's routers, `--global`, a standby's
`--replica-of`, an archiver's primary -- held to Mozilla's roots, or to a
private CA's file given as `--tls-ca`; that is for a link the private
network is not trusted to carry, and the way in is not changed by it. The
only public way in is Cloudflare's edge, through the tunnels. A tunnel's
hostname is public -- anyone may ask it, not the entry Worker alone -- so
two things stand in front of each router:

- **The tunnel's rules** (`cloudflared/config.yml`) say which paths: a
  tenant's alone. The router's own `/_shard/`, `/_replication`,
  `/_metrics` and `/_studio/` answer 404 at the edge whatever token a
  request carries, and so does a tenant's replication stream,
  `/t/<t>/_replication`: the router forwards it to the node, and the nodes'
  one replication token opens it -- every row of every tenant. cloudflared
  matches a rule against the path decoded, so `/t/acme/%5Freplication` and
  `/t/acme%2F_replication` meet that rule as the plain spelling does;
  `test/ingress.py` (in `make deploy-check`) asks cloudflared's own matcher
  for 28 paths, the tenant's and every refused one.
- **Cloudflare Access** says who. On each tunnel's hostname, a
  self-hosted Access application whose one policy admits a service token
  (action *Service Auth*), and the token handed to the entry Worker:
  ```sh
  cd integrations/cloudflare
  npx wrangler secret put ACCESS_CLIENT_ID --config entry/wrangler.jsonc       # the token's Client ID
  npx wrangler secret put ACCESS_CLIENT_SECRET --config entry/wrangler.jsonc   # and its secret
  ```
  The Worker sends both with every request to a router
  (`CF-Access-Client-Id`, `CF-Access-Client-Secret`, a client's own copies
  dropped), and the routers drop every `Cf-Access-*` header -- the token,
  and the JWT Access adds for it (`Cf-Access-Jwt-Assertion`) -- before a
  request reaches a node. A request that is not the entry's then never
  reaches a router at all; the tunnel's rules and the routers' tokens hold
  either way. The Worker refuses to start with a service token and a
  router named by `http://`, which would carry the secret in clear.

  **Turn on strict service token authentication** (Zero Trust, Access
  controls, Access settings, "Manage service tokens"; through the API,
  `"strict_service_token_auth": true` on the organization; on by default
  for organizations made since 2026-10-05). Without it, Access answers a
  request its service token admitted with a `CF_Authorization` cookie for
  the hostname -- a session that reaches the router past Access with no
  token at all. The entry drops every `Set-Cookie` of a router's answer
  (no router or node sets one), so its clients never see the cookie either
  way; strict authentication keeps Access from making it.

Each node and router listens on its private address (`FENNEC_LISTEN`), with
a token: a router or a node refuses an address past loopback without one.

## Tokens

Every token is made with `openssl rand -hex 32` -- a node and a router
listening past loopback refuse at the start a token shorter than 32 bytes,
the env files' `change-me` examples among them -- and lives in an
environment file, `/etc/fennecdb/*.env`, mode 0600, owned by root. systemd
reads it as root before the process starts, so no service's user can read
the file, and no token is on a command line (`ps` shows every process's
arguments to every user). A process's environment, `/proc/<pid>/environ`,
is readable by its own user's processes: each role is a user of its own
(`fennec-node`, `fennec-router`, `fennec-archive`), so a node cannot read a
router's tokens, nor the archiver's bucket keys, where two roles share a
machine. `make deploy-check` holds all of it, each user against every other
role's processes. The archive's key and the tunnel's credentials are files
handed to their service alone with `LoadCredential=`; the bucket's key pair
is `env/archive-s3.env`'s, 0600 as every token's file (fennec reads
`AWS_*` from the environment alone, never a flag).

| Token | Variable | Held by | Reaches |
| --- | --- | --- | --- |
| data | `FENNEC_HTTP_TOKEN` (node) | the tenants' clients | every tenant of every node, read and write; prefer JWTs (`--jwt-keys`, bound to a tenant) for anything a user holds |
| node admin, one a node | `FENNEC_ADMIN_TOKEN` (node) | the region's router, in its directory | `/_admin/` of that node: create, delete, freeze, move, export a tenant |
| node replication, one for all | `FENNEC_REPLICATION_TOKEN` (node, archiver) | nodes, archivers | every tenant's replication stream: every row |
| routers | `FENNEC_SHARD_TOKEN` (every router) | operators, the app that creates tenants, the scraper | `/_shard/`: place, move, delete every tenant; and the HMAC a router marks a relayed client with |
| directory replication | `FENNEC_SHARD_REPLICATION_TOKEN` (every router) | routers | the directories' streams, which carry every node's admin token |
| entry | `FENNEC_SHARD_ENTRY_TOKEN` (every router), `ENTRY_TOKEN` (Worker) | the entry Worker | believing the client address the entry names |

The entry token is the only one a third party's machine (Cloudflare's)
holds, so a router refuses to start where it equals `--token`, the
directory replication token or a node's admin token. Keep it apart from
the nodes' tokens too, which the router never sees.

There is no token that reads `/_metrics` alone: a node's takes its data or
its admin token, a router's its `--token`. Run the scraper on the private
network, keep its token in its own secret store (Prometheus's
`credentials_file`, the Datadog Agent's secrets), and scrape nodes with the
data token rather than the admin token.

## Installing a machine

On every machine (Debian 12 or later, Ubuntu 22.04 or later -- systemd 248
or later for `LoadCredential=`'s `%d`):

```sh
install -m 0755 fennec-server fennec-shard fennec /usr/local/bin/   # fennec-server and fennec from a release; fennec-shard built from its tag (no release publishes it yet)
install -m 0644 systemd/fennecdb.sysusers /etc/sysusers.d/fennecdb.conf && systemd-sysusers
install -m 0644 systemd/*.service /etc/systemd/system/
install -d -m 0755 /etc/fennecdb
install -D -m 0644 RUNBOOK.md /usr/local/share/doc/fennecdb/RUNBOOK.md
systemctl daemon-reload
```

Then the environment file of each role the machine has, copied from
`env/`, every example value replaced, mode 0600 (`install -m 0600`). The
data go under `/var/lib/fennecdb/`, which a disk of its own mounted there
keeps apart from the system's.

Each unit runs as its role's user with nothing writable but its own state
and log directories, no capability, a system call filter, a private `/tmp`
and other users' processes hidden (`systemd-analyze security` puts each at
1.2). `/proc/meminfo` stays readable: a node compacts a file before it
outgrows the page cache, and reads the cache's room there.

Every connection is a thread and a descriptor, and a node's
`--max-connections` (4 000 in `fennec-node.service`) is shared by clients'
requests, their subscriptions and held writes, the followers of the
tenants it holds replicas of -- one each, for as long as they follow --
and its archivers. A node holding the replicas of 1 000 tenants holds
1 000 of its connections for them alone; size it as 1 000 tenants of
replicas, the clients' peak and a quarter more, and raise `LimitNOFILE`
and `TasksMax` with it (65 536 and 16 384 leave room for 4 000). A
connection refused past the ceiling holds its descriptor while its
request is read off, 2 s at most and 512 a process at most (a quarter of
`LimitNOFILE` where that is fewer): count 512 more descriptors, a node's
and a router's alike. Each tenant a node has open holds three on Linux: its
file, its sync log and its `<tenant>.fennec.lock` (on macOS, which keeps no
sync log, 500 open tenants held 1 006 descriptors, 506 before the lock) --
four where the node has a `--replication-token`, the times of its
writes beside the file (`<tenant>.fennec.times`) -- so the tenants
`--idle-close` lets stay open count too.
`FennecConnectionsNearCeiling` fires at four fifths. A router's ceiling (its
default, 1 000) is its clients' and the regions' relays.
`FennecNoThreadForConnection` fires once a process could make no thread for
a connection and refused it 503 (`reason="no_thread"`): it reached
`TasksMax` (or its cgroup's `pids.max`) before `--max-connections`, so its
other threads -- a router's lease grants and failovers, a node's
followers -- may be refused too. Raise `TasksMax`, or lower
`--max-connections` well below it; `systemctl status` shows the unit's
tasks against its limit. Prometheus's scrape is a connection too, refused
the same way while the limit holds: `up` goes to 0, so the target-down
alerts (`FennecNodeDown`, `FennecPrimaryRouterDown`, ...) are the other sign
of it, and the count shows once a scrape gets its thread.
`FennecMemoryNearLimit` fires once a process's cgroup -- a unit's
`MemoryMax=`, a container's `--memory` -- has been charged more than nine
tenths of its limit for five minutes, its page cache left out
(`fennec_cgroup_memory_bytes` against `fennec_cgroup_memory_limit_bytes`):
the OOM killer is near, and ends the process with no sync and no
checkpoint. A node's `--max-memory` holds only its tenants' footprint,
which is less: lower it below what the limit leaves, or raise the limit.
The kit's units set no `MemoryMax=`, so the rule fires where one is added
or the process runs in a container.

`TimeoutStopSec` leaves a node 120 s to sync every open tenant and
checkpoint their graphs on SIGTERM; a kill past it loses no write under
`--sync always`, only the checkpoint. Never `systemctl reload` a fennecdb
unit: the servers take SIGHUP for a shutdown.

### Logs

The servers write their log to the journal and refusals, schema changes
and admin changes to an audit log, `/var/log/fennecdb/<role>/audit.log`
(`node`, `router`, `global`), 0600 whatever the units' `UMask`, as
fennecdb makes every file -- it names clients' addresses and every tenant
changed. A log shipper reads it through an ACL. A directory's default ACL
reaches no file fennecdb makes, whose mode masks the ACL's group class to
nothing; the file keeps the ACL it is given, so give it once, after the
first start made it:

```sh
setfacl -m u:<shipper>:rx /var/log/fennecdb/node
setfacl -m u:<shipper>:r /var/log/fennecdb/node/audit.log
```

The server opens the file once and appends; it does not reopen it, and
SIGHUP shuts it down. So logrotate copies and truncates:

```
/var/log/fennecdb/*/audit.log {
    daily
    rotate 14
    compress
    missingok
    copytruncate
}
```

A line written between the copy and the truncate is lost from the
rotated file; the journal keeps the servers' own log.

### The routers' upstream timeout

`FENNEC_UPSTREAM_TIMEOUT` (`router.env`, `global.env`: 10 s, fennec-shard's
own default 60) is how long a router waits on a node -- or the global
router on a region's router -- for each read of an answer: the connect,
the answer's head, and every read after it but a stream's, which reads
with none. Past it the client is answered 502, the request perhaps run.

- **What it buys.** A request out to a machine that is gone waits out the
  timeout, its client unanswered, unless the client gives up first -- but
  for what a failover ends. When a router fails a node over, by hand or on
  its lease, what it had out to the node for each tenant it moved is
  answered then, not at the timeout -- and what a router following its
  directory had out, a standby or a region's router forwarding by its copy
  of the global directory, as soon as that copy shows the failover: a
  read, a keyed write and a request the node cannot have run go to the
  tenant's new primary, any other write is a 502 saying it may have run,
  and a subscription ends for its client to open again
  (`sharding-design.html#in-flight`). With `make drill`'s lease of
  2 s the killed node's writers write again just after its failover, where
  they waited for the timeout's 4 s before. What is left to the timeout is
  what no failover ends: a node gone whose tenants have no copy, or whose
  copy will not be promoted (A node lost); a relay -- the global router's to a
  region's, a region's router's to another's -- to a router whose machine
  is gone, which tries the next router of that region only past it; and
  what a standby router, or a region's router, had out to a node failed
  over while it was cut off from the router it follows, which it ends only
  once the failover reaches its copy of the directory. At fennec-shard's
  60 s each of those holds its client a minute.
- **What it costs.** An answer slower than the timeout to begin is a 502
  while the node goes on with it: a `create index` over a large
  collection, a `compact` of a large tenant, a large batch or a heavy
  aggregate. A write so cut may have run, which an `Idempotency-Key` makes
  safe to send again; run such statements against the node on the private
  network, or raise the timeout for them. A new replica's follow slower
  than it -- a node's rename of `.follows` took 13 s under load -- leaves
  its tenant `unreplicated` for a moment: the router tries again by itself
  and adopts the copy (Tenants without a replica). A move copies a tenant's image
  through the region's router under the same bound, read by read: a
  tenant whose export or install takes longer fails the move, which puts
  it back as it was.
- **What it leaves alone.** A request carrying `Fennec-Wait` -- a held
  claim, or a read waiting for a write with `Fennec-After` -- is allowed the
  timeout plus its wait (30 s at most), so a claim held 25 s is answered
  within 35. A `Fennec-After` read with no `Fennec-Wait` waits 5 s, inside
  it. A `/_changes` page's `wait` is a query parameter the router does not
  read: keep it under the timeout through a router. Streams -- a
  subscription, a replication stream -- read with no timeout once their
  head is in.

It need not follow the lease any more, which a failover no longer waits
on: keep it no shorter than the slowest statement your clients send
through the routers, and no longer than you would have a client wait on a
machine no failover covers. The kit's 10 s does both for most.

## Bring-up

In this order, each step checked before the next. `$ROOT` is the routers'
token; `g1` the global router's private address.

1. **The global router**, `fennec-global` with `global.env`, then its
   standby, `fennec-global-standby` in another region, `FENNEC_PRIMARY`
   naming it.
2. **Each region's router**, `fennec-router` with `router.env` --
   `FENNEC_REGION`, `FENNEC_GLOBAL` the global router then its standby --
   and its standby, `fennec-router-standby`, on a machine of another zone.
3. **Record each region** on the global router, its router first:
   ```sh
   curl -X PUT http://g1:8090/_shard/regions/eu -H "Authorization: Bearer $ROOT" \
        -d '{"routers":["http://10.1.0.21:8090","http://10.1.1.21:8090"]}'
   curl http://10.1.0.21:8090/_shard/regions -H "Authorization: Bearer $ROOT"   # the region's router has heard
   ```
4. **The nodes**, `fennec-node` with `node.env`, at least two a region in
   two zones, then each recorded with its region and zone (through any
   router; the region's takes it):
   ```sh
   curl -X PUT http://g1:8090/_shard/nodes/eu-a -H "Authorization: Bearer $ROOT" \
        -d '{"addr":"10.1.0.11:8081","token":"<eu-a FENNEC_ADMIN_TOKEN>","region":"eu","zone":"fra"}'
   ```
   The router checks the node with the token before it records it, and
   leases it from then on. A node that serves HTTPS is recorded at
   `"addr":"https://10.1.0.11:8081"`, a name or address its certificate
   holds, and only once every router and node runs a release that dials
   HTTPS (Upgrading with no downtime).
5. **The tunnels**: `cloudflared` on each router's machine, its hostname
   routed to that router alone (`cloudflared/config.yml`). Each tunnel is
   made on an operator's machine -- `cloudflared tunnel login` leaves the
   account's certificate, which makes and deletes every tunnel, there --
   and only its credentials file is copied to the router
   (`systemd/cloudflared.service` has the lines). Then an Access
   application on each hostname (The network).
6. **The entry Worker**: each region's routers in `REGIONS`
   (`integrations/cloudflare/entry/wrangler.jsonc`), the one keeping its
   directory first, then
   ```sh
   cd integrations/cloudflare
   npx wrangler secret put ENTRY_TOKEN --config entry/wrangler.jsonc   # every router's FENNEC_SHARD_ENTRY_TOKEN
   npx wrangler deploy --config entry/wrangler.jsonc
   ```
7. **The archivers**, `fennec-archive@<node>` for each node on a machine
   apart from it, and its standby on a second (Archives and restores,
   below).
8. **Monitoring**: Prometheus or Grafana with `alerts/`, scraping every
   node and router (`alerts/fennecdb.rules.yml` has the scrape config; its
   job names are the rules').

A first tenant, made through the global router and written through the
entry:

```sh
curl -X PUT http://g1:8090/_shard/tenants/acme -H "Authorization: Bearer $ROOT" \
     -d '{"region":"eu","schema":"create collection notes (title text)"}'
# {"tenant":"acme","node":"eu-a","region":"eu","replica_on":"eu-b",...}
curl -X POST https://db.example.com/t/acme/notes -H "Authorization: Bearer $DATA" -d '{"title":"hello"}'
```

## Adding a node

Start it with `node.env` (its own admin token) and record it with its
region and zone, as in bring-up. A node serving HTTPS is recorded at an
`https://` address only after every router (each region's, each standby)
and every node was upgraded to a release that dials one: see Upgrading with
no downtime. New tenants and new replicas go to it by the rules: a replica to a node of another zone first, then the fewest. A
region of a single zone gives each tenant a replica in its own zone where
nothing else is free, logs it, and counts it in
`fennec_router_same_zone_copies` (alert `FennecSameZoneCopies`): a
datacenter lost takes both. A node added in another zone does not move
those copies; moving such a tenant (`POST /_shard/tenants/<t>/move`)
places its replica again by the zone rule.

A node is taken out with `DELETE /_shard/nodes/<n>` once it holds no
tenant, replica or read replica: move them off first.

## Adding a region

1. Its nodes, two zones at least, and its router and standby
   (`router.env` with the new `FENNEC_REGION`), as in bring-up steps 2 to 5.
2. Record the region on the global router (`PUT /_shard/regions/<r>`),
   then its nodes.
3. Add it to the entry's `REGIONS` with the continents whose clients a new
   tenant is guessed there for, and deploy the Worker again.

## Placing and moving a tenant

```sh
# in a region, on its node with the fewest bytes, with its schema and quota
curl -X PUT http://g1:8090/_shard/tenants/acme -H "Authorization: Bearer $ROOT" \
     -d '{"region":"eu","schema":"create collection notes (title text)","quota":{"bytes":1073741824}}'
# to another node of its region, or to another region (its image copied over)
curl -X POST http://g1:8090/_shard/tenants/acme/move -H "Authorization: Bearer $ROOT" -d '{"to":"eu-b"}'
curl -X POST http://g1:8090/_shard/tenants/acme/move -H "Authorization: Bearer $ROOT" -d '{"region":"us"}'
```

A tenant made naming no region goes to the global router's
`--default-region` (`FENNEC_GLOBAL_FLAGS`). Writes during a move are answered
503 with `Retry-After`; reads go on. A move across regions, a create and a
delete need every region they touch and are refused, changing nothing,
while one is out of reach. A move across regions a global router stopped in
the middle of is its successor's to finish
([below](#a-move-across-regions-not-finished)).

### A move left in its middle

`FennecTenantsMoving`: for fifteen minutes a tenant has been marked moving
(`fennec_router_tenants_moving`). It is served from where it was, its writes
answered 503 while its node holds it frozen. A router that stopped in the
middle of a move, or whose source was cut off as the move failed -- a move
across regions that failed at its export too -- undoes the
move itself once the nodes answer: it looks at its start, each second for a
minute after that or after such a failure, every ten seconds otherwise and
at each repair, has the source take writes again and the target take
back the image, and logs `tenant ... is undone: it takes writes there`. So
the alert means a node that has not answered since, or a move it will not
undo. A repair says which, under `failed`:

```sh
curl -X POST http://10.1.0.21:8090/_shard/replicas -H "Authorization: Bearer $ROOT"
# {"replicated":[],"left":[],"failed":[{"tenant":"acme","why":"its move is not undone: `eu-a` does not answer"}]}
```

1. **A node does not answer**: bring it back ([A node lost](#a-node-lost)).
   Failed over meanwhile, the tenant goes on where its replica was, and the
   node's file is made its replica again: in a pair, as the pair is recorded
   with the node as the standby.
2. **Its target does not answer**: a router promoted from a standby asks the
   target before it opens the source, as the router before it may have
   finished the move. A target gone for good: `DELETE /_shard/nodes/<n>` once
   nothing is placed on it, and the next look undoes the move.

   Until then the source stays as the router found it. Frozen, it refuses the
   tenant's writes. Taking them, it goes on: the move's freeze never reached
   it, or the move had been undone. A node of 0.2.0 or 1.0.0-rc.1 that started
   again before the router looked goes on too, and there the target may hold
   writes of the tenant's as well: once it answers, a repair names the move as
   in 3.
3. **`its move to ... may have been done by the router this one took over
   from`**: the two copies differ, and `why` names both. `eu-a` is the
   source, `eu-b` the target, `$NODE_ADMIN` each node's admin token.

   The source stays frozen until this is settled. Its node keeps the freeze
   beside the file (`acme.frozen`) over its restarts, its log saying so at each
   (``tenant `acme` is frozen still, by the move ...``). A node of 0.2.0 or
   1.0.0-rc.1 keeps it in memory: restart none before this is settled, for its
   upgrade or otherwise. One restarted takes the tenant's writes again until
   the router's next look freezes it, ten seconds after its last or later,
   where that one waits for another move's node, and the router's log says
   (``tenant `acme` took writes on `eu-a`, the source of a move not undone:
   frozen again``).

   A failover of `eu-a` ends it whatever its release, by hand or, under
   `--auto-failover`, where its node is down past the lease: the tenant's
   replica takes its writes, without those the target alone holds, and the
   target's file is kept as one left, for an operator (`it may hold writes no
   other copy does`, [Files left on nodes](#files-left-on-nodes)). Settle this
   before `eu-a` is stopped for that long.

   So where `eu-a` ran 0.2.0 or 1.0.0-rc.1 at any moment since the move began,
   or its log says the freeze is `in this process's memory alone` (its disk
   would not keep it), first ask whether it is frozen, and since when it runs:

   ```sh
   curl http://eu-a:8080/_admin/open -H "Authorization: Bearer $NODE_ADMIN"
   # [{"name":"acme","memory":90112,"frozen":true}, ...]
   curl -s http://eu-a:8080/_metrics -H "Authorization: Bearer $NODE_ADMIN" | grep '^fennec_start_time_seconds'
   # fennec_start_time_seconds 1798173470
   ```

   Not frozen, or started after the move began, each copy may hold rows the
   other lacks. Take both images (`GET .../acme/file`, as below) before
   anything is deleted, and put back by hand the rows only the copy you delete
   holds.

   Otherwise one copy alone can have gone on, and the one a change ahead is
   the tenant's. Where that is the target's, it took writes for the tenant
   before the routers changed over: put it in the source's place. Where `why` says the two copies cannot be compared, one of the nodes is
   still of 0.2.0, which has no digest: the higher `seq` of the two nodes'
   `/t/acme/_replication/status` (with the replication token) is the change
   ahead. A node's delete takes the tenant's quota and its hook secrets with
   the file, and an image carries neither, so each is read first:

   ```sh
   umask 077   # the hook secrets go through a file
   curl -f -o acme.image http://eu-b:8080/_admin/tenants/acme/file -H "Authorization: Bearer $NODE_ADMIN"
   curl -f -o acme.hooks http://eu-b:8080/_admin/tenants/acme/hook-secrets -H "Authorization: Bearer $NODE_ADMIN"
   curl -f -o acme.quota http://eu-b:8080/_admin/tenants/acme/quota -H "Authorization: Bearer $NODE_ADMIN"
   # none of the three failed: go on
   curl -X DELETE http://eu-a:8080/_admin/tenants/acme -H "Authorization: Bearer $NODE_ADMIN"
   curl -T acme.image http://eu-a:8080/_admin/tenants/acme/file -H "Authorization: Bearer $NODE_ADMIN"
   curl -T acme.hooks http://eu-a:8080/_admin/tenants/acme/hook-secrets -H "Authorization: Bearer $NODE_ADMIN"
   curl -X DELETE http://eu-b:8080/_admin/tenants/acme -H "Authorization: Bearer $NODE_ADMIN"
   curl -X POST http://10.1.0.21:8090/_shard/replicas -H "Authorization: Bearer $ROOT"
   ```

   The repair finds the target holding nothing of it, and the tenant takes
   writes on the source. Then set its quota again, the `set` that
   `acme.quota` shows (`{}`: it had none of its own); until the tenant takes
   writes this is refused, 409:

   ```sh
   curl -X PUT http://10.1.0.21:8090/_shard/tenants/acme/quota -H "Authorization: Bearer $ROOT" -d '{"bytes":1073741824}'
   rm acme.hooks
   ```

   Keep `acme.image` until then. Where the source's copy is the one to keep,
   delete the target's alone, then repair. Thawing the source by hand instead
   settles nothing: while the target holds its copy the move stays marked, and
   the router has a node of 0.2.0 or 1.0.0-rc.1 freeze the source again at its
   next look, any other after its next start.
4. **`its source ... holds no file of it, and ... the move's image`**: the
   target's file is the only copy, and the router deletes it on no account.
   Either the source lost its disk, or the router's own file was put back
   from a copy taken in the middle of the move, which was done after it: the
   target is then the tenant's primary. A volume the source started without
   is mounted and its node started again, then a repair. Otherwise the steps
   of 3, the source's `DELETE` answering 404.
5. **`... holds it frozen, and not by this move`**: frozen by hand, or by a
   router of 0.2.0 that moved the tenant while it ran over this directory.
   The router leaves it, as a move across regions freezes its source so.
   Ask the global router, where there is one, that the tenant is at home here
   (`GET /_shard/tenants/acme`), then thaw it, and the next look undoes the
   move:

   ```sh
   curl -X POST http://eu-a:8080/_admin/tenants/acme/thaw -H "Authorization: Bearer $NODE_ADMIN"
   ```

   A router promoted since may find a write there before it looks, and names
   the move as in 3: the source's copy is then the one to keep.
6. **A router of 0.2.0** left it so: `GET /_shard/tenants/acme` says
   `"state":"moving"`, a repair names no such move, and the log says it at
   the router's start alone (`moving it again clears the state`), not as a
   standby is promoted over that directory. Its record names no target, and
   a standby may not have heard that the move was done, so before anything
   else ask, as in 3, whether the source is frozen still -- that router's
   freeze names no move, and ends with any node's process -- and read the
   tenant's `seq` on every node of the region but its `replica`. A node
   whose `seq` is above the source's, or any that has the tenant where the
   source answers 404, holds its primary: do the steps of 3 with that node
   as the target, the source's `DELETE` answering 404 where it holds
   nothing, then move the tenant again. With none, move it again; where that
   is refused, 409, as its target holds a file of it, remove that file first
   ([Files left on nodes](#files-left-on-nodes)). Moved before any of this,
   the source is thawed and serves the tenant without the writes that node
   took.

Every write to a tenant answers 503 (`the tenant is being moved`) where the
router says `active` and a repair names nothing: its node holds a freeze that
no router knows the move of. Thaw it as in 5, or move it again. It comes
about three ways:

- a router promoted behind even the mark of a move the one before it began.
  The node keeps that freeze, and its log names the move at each start;
- a node rolled back to 0.2.0 or 1.0.0-rc.1 and upgraded again, whose
  freeze's move ended meanwhile (Upgrading with no downtime);
- a node of 0.2.0, which takes a freeze that reaches it late, after its move
  was given up. That one is its memory's, and its restart, its upgrade's among
  them, ends it as well.

A node of 0.2.0 takes a thaw as any. One of its files frozen as its tenant
was failed over is a replica again only once the node has restarted (`is
frozen: a move is under way`). A later node's follows frozen, by the identity
the router recorded for it. Where a pair recorded answers a tenant
`unreplicated` and the router's log gives those words of a later node, the
router has none recorded: a hand put the file there. The tenant is served
elsewhere by then, so thaw the file as in 5 and record the pair again.

## A move across regions not finished

`FennecTenantsUnhomed`: for ten minutes the global router has counted
tenants (`fennec_router_tenants_unhomed`) it homes in a region whose router
does not place them, or whose move across regions it could not finish.
Every request for one is answered 503 as one moving, and a move or a
delete of it is refused 409 until its move is finished.

A move across regions is noted in the global directory before its source
is frozen, and the note goes in the block that flips the tenant's home. A
global router stopped in between -- killed, restarted, its disk gone at the
flip -- leaves the note, and the global router finishes the move at its
start and at each repair: forward where the note says the region the
tenant goes to took its image and that region holds it (the region it
leaves asked to let it go, then the flip), back otherwise (its copy there
deleted, the source thawed where it was). The region it leaves letting it
go is the one step not undone, a release whose answer was lost among them
(the move answered 503 saying it stays noted): from there it goes
forward. A repair (`POST /_shard/replicas`, as in
[Tenants without a replica](#tenants-without-a-replica)) names each move it
could not finish under `failed`, with why:

1. A region's router out of reach: [A router lost](#a-router-lost). The
   repair after it answers again -- one comes on its own in a while --
   finishes the move.
2. The global directory refusing the flip (its disk): the global router's
   log says why; once it takes writes again, the next repair flips it.
3. A tenant counted with no move noted -- a region's directory restored
   from an older copy, a tenant deleted there by hand -- is an operator's:
   restore its file in that region, or delete the name on the global router
   and make the tenant again.

## Quotas

The node's flags (`FENNEC_NODE_FLAGS`) are every tenant's defaults; a
tenant's own set goes through its region's router (`10.1.0.21`, eu's, here),
which keeps it in its directory and sends it wherever the tenant goes -- its
replica, a move's target, a promoted copy:

```sh
curl -X PUT http://10.1.0.21:8090/_shard/tenants/acme/quota -H "Authorization: Bearer $ROOT" \
     -d '{"bytes":1073741824,"rows":0,"writes":100}'
curl http://10.1.0.21:8090/_shard/tenants/acme/quota -H "Authorization: Bearer $ROOT"   # set, held to, used
```

`bytes` and `rows` past the quota are 507, the write put back whole;
`streams`, `held`, `requests`, `writes` and `write_bytes` are 429 with
`Retry-After`. Deletes and compacts always land, so a tenant deletes its
way back under. Unset, `streams` and `held` are each a quarter of
`--max-connections`, so no one tenant's subscriptions and held claims take
the node's connections. `fennec_quota_refused_total{quota}` counts the
refusals (alert `FennecQuotaRefusals`, informational: a tenant on its plan's
limit is working as sold); `GET /_admin/quotas` on a node, or
`/_shard/tenants?quota` on the region's router, names the tenants.

## A node lost

With `--auto-failover` the region's router fails a node over by itself. A
node stops writing as its lease lapses by its own clock; the router, a
tenth of a lease later, promotes each of its tenants on its replica in the
region's other zone and routes it there. The node runs its lease from the
last grant whose answer the router had, not from when it reads a grant: a
grant it reads late -- held on its way, or left unread by a node stopped or
slow -- gives it no write, and a node cut off stops writing two thirds of a
lease after its last renewal at the most.

What a failover keeps: under `--sync always` a write is answered once it is
on the primary's disk and written into its replica's stream -- handed to
the primary's kernel, not yet on the replica's. That survives the primary's
process dying, whose kernel still sends what its socket holds, and the
replica's machine dying, since the primary holds the write. It does not
survive the primary's machine dying in the moment between the answer and
the bytes leaving it: a write answered then is on a disk no one can read
until the machine is back, and the promoted replica never had it. And a
stream that has missed a write for a second is not waited for until it
catches up (`SENT_WAIT`): while a replica is behind, writes are answered
with no copy beside them, and a primary lost then loses them. A replica
reconnecting or one whose copy failed is not waited for at all. The router
asks no position of the copy it promotes: one not connected, or behind, as
its node is lost is promoted where it stands, and whoever sits on a
plain-HTTP hop between the two nodes can hold it there by cutting its
stream. Watch for it before it matters (A copy not following); after a
failover the router's line for each tenant (`failover of <node>: <tenant>
promoted on <to>, its copy connected to its primary, 0 writes behind it as
it last said, last heard from it 812 ms before`) says what the copy knew,
and `fennec_router_promotions_total{copy="not_connected"}` counts the ones
promoted not connected -- every copy of a node whose process was killed
among them, its stream ended with it: read `last_contact_ms` against when
the node stopped answering. A copy of a machine lost or cut off stays
connected until 10 s of silence, so the line ends `what it was not sent is
lost` wherever the copy was last heard from more than 4 s before. A copy
taking an image is counted as sent each write from the image's flush on:
promoted before it applied the image, it loses the writes answered
meanwhile, `connected` false. Writes the old primary took that were never sent are dropped
when it comes back as a replica (A node back).

Seen in `make drill` (lease 2 s, the routers' upstream timeout 4 s, three
tenants a region, the node cut off the network and then killed, as a
machine lost) -- three runs on one laptop, which are observations, not
bounds: another machine's runs fall outside them. The router failed the
node over 1.92, 2.56 and 1.90 s after the kill -- a lease and a tenth
after its last renewal, then the promotions; its own tenants' writers
wrote again as it did, the request each had in flight to the dead node
answered by the failover (a 502, the drill's writes carrying no key) and
the next sent to the new primary -- 2.52 and 1.93 s after the kill in two
later runs whose failovers came at 2.53 and 1.93, where they waited for
the upstream timeout before, 3.94 and 3.95 s in two runs beside them (The
routers' upstream timeout); the tenants whose replica it
held, whose primaries went on writing, went at most 17, 18 and 17 ms
between two answered writes, and every other tenant 16, 18 and 17; none
of 41 577 acknowledged writes was lost. The second kind waits up
to a second (`SENT_WAIT`) where its replica's stream stops taking bytes:
with the node killed alone rather than cut off, one such tenant went 639 ms
without an answered write. A node slow to answer, or to be found -- one
recorded by a name its resolver is slow to refuse once the machine is gone
-- holds up its own renewal and its own failover alone: each grant goes out
on a thread of its own, a name is looked up within a third of the lease,
and a replica being promoted stops reconnecting to the dead node at once.
With the default lease of 5 s, count about 6 s to the failover.

Lowering `--auto-failover`: the directory records the longest lease a
router leasing from it may have granted. A router started with a shorter one
-- restarted, or a standby promoted -- counts a node by that record until the
node has run a lease from one of its grants, so a node cut off across the
change, still holding the longer lease, is failed over only once that lease
has run out. The record comes down to the new lease once the router has led
for the old one and a tenth. Two cases it does not cover:

- The first start after upgrading from a router without the record finds
  none, and counts by its own lease. Upgrade with the lease as it is; lower
  it at a later restart.
- The record is each directory's own. A node moved from one directory's
  leasing to another's -- from the global router's to a region's own -- is
  counted by the second's, which knows nothing of the first's lease. Move it
  with the second's lease no shorter than the first's, or with the node
  stopped for the first's lease and a tenth.

What to do:

1. `FennecNodeFailedOver` and `FennecAutoFailover` fire. Check the router's
   log (`failover of <node>: 200 {...}`) and `GET /_shard/tenants?region=<r>`:
   every tenant placed on a live node. `FennecAutoFailoverIncomplete` means
   tenants are still placed on the failed-over node, unwritable until it
   answers again or they are failed over. The router's log names why each:
   - its replica's node did not answer -- fix that node, then `POST
     /_shard/nodes/<n>/failover` on the region's router;
   - another operation held it (a move, a quota being set) -- it is failed
     over once that ends, onto the copy it had then;
   - its replica's node refused the copy, 409: a copy of another lineage
     (one that never took its primary's image, or a file put in its place
     by hand), or one lacking the history of the tenant's last failover
     that has heard nothing from its primary since it was told to follow
     it (an old primary's copy a repair pointed at the new primary). The
     tenant waits for its node, where its rows are: bring the node back.
2. The failed-over tenants now have no replica (`FennecTenantsWithoutReplica`)
   until a node takes one: bring the node back, or give them replicas
   elsewhere with `POST /_shard/replicas` on the region's router. No tenant
   is given a replica while its primary does not answer; the router looks
   again over the next four minutes, and that call asks at once.

**Force.** `{"force": true}` on `POST /_shard/nodes/<n>/failover` (or on
the copy's node, `POST /_admin/tenants/<t>/promote`) promotes whatever the
copy holds, past the node's refusal; the router writes `failover_forced`
and the node `promote_forced` into their audit logs, the node naming the
refusal it went past. Reach for it only when the node is gone for good --
its disk lost, no archive newer than the copy -- and the copy is the best
there is: whatever the copy never took from the primary is lost, and a
copy of another lineage is another file. Or when a file of another
lineage was put in the primary's place on purpose (a tenant made again,
another file restored there) and no read replica's look has taught the
router its lineage yet. Never while the node may come back with its rows:
once a copy is forced, the node back follows it as any old primary does,
and whatever it held that the copy lacked is gone (A node back). Where an
archive holds more than the copy, restore from it instead (Archives and
restores).

**By hand.** Without leases, or to fail a node over before its lease
lapses because you know it is gone: `POST /_shard/nodes/<n>/failover` on
the region's router. Never on a node that may still be running and
reachable by clients without leases: that makes two primaries.

## A copy not following

`FennecTenantCopiesDisconnected`, `FennecTenantCopiesBehind` and
`FennecTenantCopiesLagging` read a node's `fennec_copies_disconnected`,
`fennec_copies_behind` and `fennec_copies_lag_seconds`: the copies
it holds that a failover may promote -- its pair's standby copies, the
tenants' replicas of their own, never a read replica -- not connected to
their primary now or with no follower running (its database failed, or
nothing follows for it: the node keeps such a copy open, and after a
restart counts one nothing follows for once something opens it, a request
or the promotion), the most
writes one trails its primary's disk by, as its primary says every 2 s,
and the longest one trails it in time -- how old, by its primary's clock,
the writes it holds were as it last read its stream. Writes its primary
has written into the connection that the copy has not read yet, waiting
in the sockets between the two, count in the last and in no count of
writes: a copy reading slower than its primary writes reads 0 behind
while it is seconds behind.
A failover promotes such a copy where it stands, and every write its
primary answered after it stopped being sent is lost with the primary,
`--sync always` or not. With its primary's node lost, every copy of it
disconnects too: `FennecNodeDown` and the failover come first.

`FennecReplicaBehind` and `FennecReplicaLagging` say the same of a
standby router or a file's replica, from its own
`fennec_replica_behind` and `fennec_replica_lag_seconds`: its status is
`GET /_replication/status` on it, read as in step 1, and a promotion of
it loses what it has not read. One not connected at all is
`FennecReplicaDisconnected` (A router lost).

1. Find the tenants: `GET /t/<tenant>/_replication/status` on the copy's
   node, with the replication token, for each tenant it holds (`GET
   /_admin/tenants`): `connected`, `behind`, `lag_ms`, `last_contact_ms`
   and the `error` its follower last met. A copy connected, 0 behind and
   seconds of `lag_ms` reads slower than its primary writes: its disk, its
   machine or the link between the two machines is the slower one -- a
   link's bandwidth under the primary's write rate holds the writes in the
   sockets as a slow disk does. The node's log says the same as it
   happens (`replication: ...; connecting again`).
2. A primary's node that does not answer the copy's node -- a firewall, a
   route, a name -- is fixed there; a copy refused by its primary (401, its
   replication token) is given the right token. A plain-HTTP hop between
   the nodes that someone else can reach lets them cut the stream at will:
   run the nodes' listeners with `--tls-cert` and `--tls-key`, or keep the
   hop on a network no one else is on.
3. A copy whose `error` names a failure of its own -- its disk, a panic --
   takes nothing more until its node opens it again: `POST
   /_admin/tenants/<t>/follow` closes and opens it, or restart the node.
4. Until it follows, a failover of its primary's node loses what it was not
   sent: keep that node up, or move the tenant (Placing and moving a
   tenant) to a node whose copy follows.

## A node back

Start it (`systemctl start fennec-node`). It comes back with no lease, its
old tenants' files still primaries' files. As it takes its first lease the
router runs a repair: each tenant it lost follows its new primary from
this node -- this node becomes its replica -- and the writes it took that
were never sent are gone, the trade any failover makes. Three `make drill`
runs saw the repair 0.51, 0.51 and 0.50 s after the start (1.07 in a
reviewer's run), the copies caught up 25 to 39 ms later.

Check: `GET /_shard/tenants/<t>` names the node as `replica`;
`FennecNodeFailedOver` and `FennecTenantsWithoutReplica` clear. A node whose
disk was lost stays down until it has been failed over -- a lease -- and
then starts empty: the repair places replicas there from images. Started
sooner, it would hold the leases of tenants it no longer has.

## Tenants without a replica

`FennecTenantsWithoutReplica`: for 15 minutes the region's router has
counted tenants with no copy a failover could promote -- no replica of
their own, no standby on their node
(`fennec_router_tenants_unreplicated{region}`). Such a tenant whose primary
dies stays on it, writing nothing, until the node is back. Find them with
`GET /_shard/tenants?region=<r>` on the region's router -- the entries with
no `"replica"` whose node has no standby in `GET /_shard/nodes` (a paired
node's tenants have their copy on the standby) -- and the router's log,
which says why each has none:

- **A node failed over** (`FennecNodeFailedOver`). Its own tenants were
  promoted on their replicas, and the replicas it held were taken off
  their records: none of them has a copy until a repair places one -- the
  router's own as a node answers again (A node back), or `POST
  /_shard/replicas`. As the node answers again, the tenants it lost follow
  their new primaries from it, and the replica copies it held are their
  tenants' again, from the files it has: killed or cut off, while a repair
  was attaching the copy too, it keeps each file's identity, and the router
  names it. A copy whose tenant was given another elsewhere meanwhile is
  taken off the node by that repair, holding nothing its primary does not --
  once the replica elsewhere holds the primary's history: until then it stays,
  the log saying `stays until the next repair` and why, and a `POST
  /_shard/replicas` after the replica caught up takes it. One of 0.2.0 on the
  primary's node keeps it too, until that node is upgraded;
  one from before a failover or a move of the tenant stays on the node,
  unlisted, and is that tenant's copy again when a repair next needs one
  there. Its tenant deleted, either goes with it.
  One is refused, and listed (Files left on nodes), where the file is not
  the one the router left -- put there by hand, restored -- where its node
  ran a version from before this as it was killed, or where the kill fell in
  one of the moments that leave a file no identity (Known gaps). A node gone
  for good: `POST /_shard/replicas` gives them copies on the nodes left.
- **A replica that did not take**: `tenant `t` has no replica yet: `eu-b`
  answered 503 ...; a repair tries again`, or `did not answer`. The router
  tries again by itself 2, 4, 8 s ... later, up to a minute apart, eight
  times, about four minutes; a copy whose follow landed after the router
  stopped waiting is adopted, not made twice. Past that it logs `repair: 8
  repairs in a row left a tenant without its replica ...`. Look at the node
  it names -- its load, its disk (a slow rename of `.follows` outlasts the
  10 s `FENNEC_UPSTREAM_TIMEOUT`), its connections -- then `POST
  /_shard/replicas`.
- **No other node in the region**: `there is no other node in region `eu`
  to keep it`. Add one (Adding a node), then `POST /_shard/replicas`.
- **Its primary did not answer the repair's look**: as A node lost.

```sh
curl -X POST http://10.1.0.21:8090/_shard/replicas -H "Authorization: Bearer $ROOT"
# {"replicated":[{"tenant":"acme","replica":"eu-b"}],"left":[],"failed":[]}
```

A repair answers what it did, and why it did not, tenant by tenant; a
tenant left without its replica makes it 502, as a move it could not undo or
finish does. It also has each node take
back the files the router left on it that it can tell are those, and lists
the ones that stay in `left` (Files left on nodes).

## Files left on nodes

`FennecFilesLeftOnNodes`: for half an hour the router keeping the directory
has counted files it may have left on nodes, placed by nothing
(`fennec_router_files_left`). Each is a tenant's file the router made, or
meant to take off, and did not: a create taken back (its schema, quota or
placement refused) whose `DELETE` the node did not take, a create whose
`PUT` went unanswered, a move undone whose target kept the copy, the image
of a move its router stopped in, a move's
source that would not go, a copy a failed try at a replica made or found, a
deleted tenant's file on a node that did not answer, a
deleted or detached tenant's copy that stayed, a copy a repair found that
the router neither placed nor noted, or an old primary on a node silent as
its tenant was given its replica elsewhere. An old primary on a node that
answers is made the tenant's replica again, but only where its node finds
it still carrying the identity the router recorded as it placed it. A create of
the name on that node is answered 409 while the file is there.

Each file on a node carries an identity, 16 hex digits the node mints as a
create or an install makes the file and replaces when a follow changes it
(`"instance"` in the answers of the create `PUT /_admin/tenants/<t>`, the
install `PUT .../file`, `follow`, `promote` and `freeze`; kept in
`<t>.instance` beside the file, bound to the file and to whether its
`<t>.follows` is there). A promotion removes `.follows` and the identity
goes with it, and mints another, which the router records. The node's own
rewrites of the file -- a `compact`, a replica taking its primary's image --
keep it, whenever the node is killed. A file put in place while the node did
not hold it -- a restore, a hand, an older binary making it again -- carries
none, and so does a standby's copy made with its node. The router notes
the identity its call learned with each
file, or the one it proposed (`Fennec-Instance`) where the call went
unanswered. A repair (`POST /_shard/replicas`) has each node take back the
files noted with an identity that they still carry
(`POST /_admin/tenants/<t>/reclaim`): the node judges, once the requests
holding the file have let go, and removes it only if the file is the one
the router left. A file taken back is forgotten, and
`fennec_router_files_left` falls. This takes back, with no one looking, a
create taken back whose `DELETE` failed, a create whose `PUT` went
unanswered, a move undone whose target kept the copy, a move's source that
would not go, a deleted tenant's replica or older file, and a copy a failed
replica attach made. No repair is
scheduled for a note alone: it happens at the next repair's look, whether
you ask for one, a failover runs one or a replica is tried again.

What stays after a repair is yours. List it, with why, from a repair:

```sh
curl -X POST http://10.1.0.21:8090/_shard/replicas -H "Authorization: Bearer $ROOT"
# {"replicated":[],"left":[{"tenant":"acme","node":"eu-b","why":"a deleted tenant's file that stayed: `eu-b` did not answer; `eu-b` did not answer this repair's look"}],"failed":[]}
```

A file noted with no identity to take it back by stays: a deleted tenant's
standby copy that stayed, a detached replica that stayed, an old
primary on a node that was silent at the look, and anything on a node from
before identities. So does a file its node was asked to take back and did
not. Read the end of its `why`:

- `its node holds another file there now: ...` -- the node answered 409: the
  file there carries another identity, or none (`it carries no identity`).
  It is not the one the router left -- the tenant was moved back onto the
  node, made there again, made to follow or promoted since, or a file was
  put there by hand or restored -- and the router will not take it. The
  entry is noted again with no identity. Look at the file as below.
- `not taken back: ... answered 404` -- the node does not know the call: it
  is from before identities, and never has a file taken back. Upgrade it
  (Upgrading with no downtime): a file made after that is taken back, while
  one already there carries no identity, so remove it by hand as below.
- `not taken back: another operation holds the tenant` -- a create, a move
  or an attach of the tenant was running, or another repair was taking
  that file back (the router runs one of its own 2 s after a replica's
  attach fails); the next repair tries again, or finds the file gone.
- `did not answer this repair's look` -- the node was silent; below.
- `it may hold writes no other copy does` -- a tenant failed over off the
  source of a move that the router before this one may have finished: the
  file may have been the tenant's primary, and what it acknowledged then is
  on no other node. Read it as below, and put the rows it alone holds back
  into the tenant before you remove it.

A move whose target already holds a file of the tenant (the install
answered 409) takes it back only if it is one this router noted with an
identity. Any other fails the move 409 -- the tenant stays on its source --
and notes `a file found there by a move, which the router did not note`; a
replica's attach meeting one notes `... by an attach of its replica ...`
and the replica goes elsewhere. It is looked at as below, and the move is
run again once it is gone.

**Remove `<t>.instance`, and `<t>.frozen` where a move left one, when you
replace a tenant's file by hand.** The identity is bound to the file's inode
and birth time (on Windows its volume too; on Linux and macOS never its device
number, which a restart may change -- a volume attached again, disks probed in
another order); where the node reads no birth time -- every Linux release
binary, and file systems keeping none -- or the node that wrote the sidecar
read none, to its inode alone, and a file copied into place after an `rm`, or
one of another file system a link is pointed at, may be given the inode of the
one it replaced -- and with the sidecar kept, its identity, which a router's
reclaim or follow would then act on, or its freeze, which refuses the tenant's
writes. Every way the node removes or replaces a file, and `fennec restore`
and `fennec backup --force`, remove both; a hand, the shell's `save` and a
binary from before identities do not.

**Look at the file before removing it.** A row names where the router may
have left a file, not that the file there now is the one it left: the
tenant may have been moved back onto that node since, or made there again,
or a file put there by hand, and a router that took such files back by
what they held lost tenants that way -- a standby promoted behind its
primary deleted a tenant moved back onto the node, and a tenant made again
on nodes with no replication token went as a file of no write. The
identity is what tells them apart for the files it covers; for the rest,
for each entry:

1. Ask the router where the tenant is: `GET /_shard/tenants/<t>`. Its
   node, its node's standby, its `replica` or a read replica on the node
   named is the tenant's own copy -- leave it; the next repair forgets the
   entry. Ask the global router too where regions keep their own
   directories.
2. Ask the node what the file is: `GET /_admin/tenants/<t>/lineage` with
   the node's admin token (its `lineage`, against the same call's answer
   on the tenant's own node, and `ready`), and read it through `/t/<t>/`
   on the node. A file holding rows anyone wants is kept, or moved where
   it belongs.
3. Keep a copy before removing it: `GET /_admin/tenants/<t>/file` writes
   the tenant's image, which `PUT /_admin/tenants/<t>/file` puts back.
4. Remove it on the node: `DELETE /_admin/tenants/<t>` with the node's
   admin token.
5. Run a repair (`POST /_shard/replicas`): its look finds the file gone and
   forgets the entry, and `fennec_router_files_left` falls.

An entry whose node does not answer says so (`did not answer this repair's
look`) and stays until a repair finds the node; a node removed from the
directory takes its entries with it.

## A lease late

`FennecLeaseRenewalLate`: in the last five minutes a node went more than
three fifths of a lease without one, a renewal missed, and was not failed
over. The node or the network between it and its router is slow or
dropping packets; if it lasts a lease, the node is failed over, and
`FennecNodeFailedOver` says so instead -- the rule passes over a node failed
over in the last ten minutes, and the minute before a failover marks one.
Look at the node's load and disk, and at the path between the two.

## A router lost

The standby keeps forwarding from its copy of the directory, so data
requests go on -- the entry and the other routers pass over a router they
cannot reach. But only the primary leases the region's nodes: unrenewed,
they stop writing as their leases lapse, and the region's tenants answer
503 until the standby is promoted. Promotion is an operator's decision,
never the routers': a standby that promoted itself whenever it could not
reach the primary would make two primaries in a partition.

1. Make sure the old router is gone, and stays gone: where its machine is
   reachable, `systemctl mask --now fennec-router` there, so a reboot or a
   `systemctl start` cannot bring it back as a primary; where it is not,
   power it off from the provider's console and mask the unit the first
   time it boots. A promoted router fences it at every node it reaches --
   grants of a lower term are refused -- but not at a node only the old one
   still reaches.
2. Promote the standby and switch its unit at once (`make deploy-check`
   runs exactly these lines):
   ```sh
   curl -X POST http://<standby>:8090/_replication/promote \
        -H "Authorization: Bearer $FENNEC_SHARD_REPLICATION_TOKEN"
   systemctl enable fennec-router && systemctl disable fennec-router-standby
   systemctl start fennec-router    # stops the standby's unit; same file, opened as the primary's
   ```
   The promoted router grants every node its lease and writes resume. Left
   under the standby's unit, a restart -- a crash, a reboot -- would have the
   promoted file follow the dead router again.
3. Put it first in the region's record on the global router:
   `PUT /_shard/regions/<r> {"routers":["http://<new>:8090","http://<old>:8090"]}`.
   And take the old router out of Prometheus's targets, or silence it,
   until it rejoins: down and last seen a primary, it is
   `FennecPrimaryRouterDown` (critical) for an hour, and then
   `FennecRouterDown`, critical, for as long as it is scraped.
4. When the old machine returns, it rejoins as the new one's standby:
   `FENNEC_PRIMARY` pointed at the new router, `fennec-router-standby`
   enabled, `fennec-router` left masked. Started as a primary, it would lease
   at its old term -- refused by every node the new one has reached -- and
   take `/_shard/` changes into a directory nobody else reads.

Seen in `make drill` (lease 2 s), three runs: the region's writes stopped
1.02, 0.83 and 1.00 s after its router was killed, as the leases lapsed --
each node's lease runs from the grant before the last one it read, where
running it from its last grant they stopped 1.61 to 1.67 s after; once the
standby was promoted -- an operator's minute in production, 1.9 to 2.1 s in
the drill -- writes resumed 0.47, 0.48 and 0.44 s after the promotion, and
the switch of units, a restart of the only router the region then had,
left gaps of 0.49, 0.43 and 0.47 s between two answered writes.

**The global router.** Tenants go on working: every region keeps its own
directory. Creates, deletes and moves across regions are refused (503)
until its standby is promoted the same way (`fennec-global`). Then put the
new one first in every region router's `FENNEC_GLOBAL` and restart each,
standby first: a region's router follows the global directory from the
first router named, and a restart within the lease leaves its nodes'
leases standing.

## Upgrading with no downtime

Upgrade one machine at a time, standbys before primaries, and watch the
alerts between steps:

1. **`fennec` (archivers, operators' machines)**: restart each archiver; it
   reconnects to its node and goes on in the same archive.
2. **Routers**: each region's standby, then promote it (A router lost) --
   or restart the primary in place, which loses no acknowledged write,
   since the nodes' leases outlast it, but answers the requests in flight
   through it as the connection ends: the entry sends a read or a keyed
   write on to the standby, and answers any other write 502, which may have
   run (send writes with an `Idempotency-Key` and they are retried safely).
   Not across this upgrade, though: a key a 0.2.0 node kept is not looked
   up once its node runs the new release (a key is its caller's now, kept
   another way), so a keyed write first sent to a 0.2.0 node and sent
   again after that node's upgrade in step 3 runs twice. Let the clients'
   retries of writes made before a node's upgrade end before it.
   Then the global standby and the global router the same way. No release
   publishes `fennec-shard` yet: upgrading a router means building it from
   the release's tag (`cargo build --release --locked -p fennec-shard`, or
   the `kit` image `deploy/Dockerfile` builds). Routers first holds a node
   that asks no data token too: such a node refuses (403) what a 0.2.0
   router forwards it, a router on loopback included -- that router's one
   mark is the one a router listening past loopback sends -- unless the
   node runs `--insecure`; and a new router listening past loopback asks a
   0.2.0 node's `/_whoami` and forwards nothing to one asking no token.
   The kit's nodes take a data token, and meet neither.
3. **Nodes**, one at a time, a zone at a time, and in a node pair the
   standby's node first: replace the binary and `systemctl restart
   fennec-node`. A restart shorter than the lease costs its tenants their
   writes for the restart -- the router answers each "the request was not
   sent" (503, `Fennec-Unsent`), safe to send again; one longer -- a
   shutdown checkpointing large graphs -- has them failed over to their
   replicas (the kit's routers run `--auto-failover`; a router started
   without it never fails a node over), and the node comes back as a
   replica of each (A node back). Either way no acknowledged write is
   lost if the standby held what its primary did. Before the next node,
   wait until it does: the standby's own
   `/t/<tenant>/_replication/status` (with the replication token) says
   `"connected": true`, `"behind": 0` and `lag_ms` under 1000 -- for a
   file's replica, `fennec_replica_connected` 1, `fennec_replica_behind` 0
   and `fennec_replica_lag_seconds` under 1. `behind` counts the writes on
   the primary's disk, as the stream last said, that the standby has not
   applied; `lag_ms` is how old the writes it holds were as it last read
   the stream, writes still in the sockets between the two included,
   which `behind` cannot count. The primary's own status, its stream's
   `sent` equal to `durable`, says only that every write is in the
   connection, not that the standby has read it: alone it is not enough.
   Not `FennecTenantsWithoutReplica`: it fires
   only for a tenant with no copy at all, after 15 minutes, never for a
   standby that is behind after its restart. And restart no node of 0.2.0 or
   1.0.0-rc.1 with a move left in its middle: `fennec_router_tenants_moving`
   is 0 on the region's router first, `fennec_router_tenants_unhomed` on the
   global one ([A move left in its middle](#a-move-left-in-its-middle)). Such
   a node keeps a move's freeze in memory, and restarted takes writes on a
   source whose move's target may hold the tenant's; one of this release keeps
   it beside the file.
4. **The entry Worker** last: it reads only the routers' answers.

Every reader -- an archiver, a router, a node, the `fennec` that restores
-- runs the new release before any primary does, and one a release back
works beside the new one or stops in words, never reading wrong
(RELEASING.md). A node holding both primaries and replicas -- its own
tenants and another node's standbys -- cannot be upgraded before every
primary: in such a fleet nothing uses a feature that moves the format
until every node runs the release. Upgrading from 0.2.0, drop no field
(`alter collection ... drop field`) until every node runs 1.x: a 0.2.0
node's compact -- its `--auto-compact` too -- takes a dropped field's place
out of its documents and tells no copy, so a 1.x standby of a 0.2.0
primary takes an image at the next write, and a 0.2.0 standby of a 1.x
primary reads every later write of that collection a field late -- and,
from the primary's next `alter` of it, its older rows a field early
instead -- which a failover onto it makes the tenant's. Where a drop cannot wait, run the
0.2.0 nodes with `--auto-compact off`, and no `compact` on their tenants,
until they are upgraded (docs/design/compatibility.md, *A 0.2.0 node and
a compact*).
`compat.yml` drives steps 2 and 3 with
the last release's `fennec-server` and `fennec` and its router -- built
from the release's tag with its `Cargo.lock` by the tree's toolchain, a
debug build, since no release publishes one -- and with 0.2.0's, weekly
and on every release tag: a router restarted, then a standby's node, then
its primary's, under durable writes, waiting on the condition above before
each node, every acknowledged write read back from both nodes and none the
router said it did not send landed. A file 0.2.0 wrote holding a value
1.x does not read whole is RELEASING.md's *The first 1.x release's notes*.

**Named statements move the format by their first use, not their
install.** A `create statement` writes record kind 13, which every binary
from before refuses: so upgrade in the order above -- archivers, then
routers, then every node, each replica and standby and each node a move, a
restore or a failover may put a tenant on -- and only then let any primary
define one (`create statement`, a declared schema's apply, a tenant
created with one). What the order holds is that last step: every binary
reading a tenant's file, the archivers and the nodes, is upgraded before
the first definition; a router reads only a schema's text, and refuses one
declaring a statement, so its usual place costs nothing. An older replica
that meets the record refuses it and connects again for ever, taking no
write past it (`could not apply a write: corrupt: record kind 13 is not a
write; connecting again` in its log); an older archiver keeps the stream
but takes no image of its own (`no image taken: ... unknown record kind
13` in its log), and its `fennec verify` and `fennec restore` fail; an
older node refuses to open a file holding one and fails a move's install
onto it, the tenant staying on its source; an older router refuses a
tenant's schema declaring one (400, nothing placed). Upgrade the one that
stopped and it goes on from where it stood: nothing was misread or lost
(RELEASING.md; `make upgrade-check` drives each).

**A statement bound to writes moves the format again.** `create statement
... after` -- a ledger line, a counter kept with the write that made it --
writes kind 13's op 3, which every binary from before the release that runs
them refuses: the same order, every archiver, router and node upgraded
before any primary defines a binding (by `create statement ... after`, a
declared schema's apply or a tenant created with one). An older replica
stops following at the record and connects again (`could not apply a
write: corrupt: a statement record this version does not read; connecting
again` in its log); an older archiver takes no image of its own (`no image
taken: corrupt: a statement record this version does not read`) and its
`fennec restore` fails; an older server refuses to open a file holding one,
and a move onto an older node fails at its install, the tenant staying on
its source. Upgrade the one that stopped and it goes on: nothing was
misread or lost.

**A statement run by the clock moves the format again.** `create statement
... every` or `... at` -- a purge at 03:00, a hold lapsed once its time is
up -- writes kind 13's op 4, and each run's mark op 5, which every binary
from before the release that runs them refuses: the same order, every
archiver, router and node upgraded before any primary defines one (by
`create statement ... every`, `... at` or a declared schema's apply; a
tenant node takes none in that release). An older replica stops following
at the record and connects again (`could not apply a write: corrupt: a
statement record this version does not read; connecting again` in its
log); an older archiver takes no image of its own and its `fennec restore`
fails; an older server refuses to open a file holding one. Upgrade the one
that stopped and it goes on: nothing was misread or lost, and the slots
that came meanwhile run once, the latest, on the primary that writes the
file.

**A webhook consumer moves the format again.** `create statement ... on
hook <h>` -- a statement taking Stripe's or GitHub's events at
`/_hooks/<h>` -- writes kind 13's op 6, which every binary from before the
release that takes events refuses: the same order, every archiver, router
and node upgraded before any primary defines one (a tenant node takes none
in that release). An older replica stops following at the record and
connects again (`could not apply a write: corrupt: a statement record this
version does not read; connecting again` in its log); an older archiver
takes no image of its own and its `fennec restore` fails; an older server
refuses to open a file holding one. Upgrade the one that stopped and it
goes on: nothing was misread or lost. An event the primary answered 503
meanwhile -- an older replica connected and behind holding none of it --
was taken and kept by its key, and its sender's retry is answered from
that key.

**Record checksums move a file at its first write.** From the release
whose records carry a checksum, every record a node writes -- each write,
and every record of a checkpoint or a compact -- ends in a claim and its
CRC32C, its kind's high bit set, which every binary from before refuses: a
file an upgraded node wrote to opens on no node from before. Replication
is not stopped by it: an upgraded node sends a follower that does not say
it reads checksums -- a replica on a node from before, an archiver from
before -- each record and image as a node from before wrote it, so the
usual order holds (archivers, routers, then nodes, a node at a time) and
replicas keep following through it. An upgraded archiver writes each
record a node from before sends it with a checksum of its own, so its
images and restores read every write through the window. What does not wait: a move, a restore
or a failover that puts a tenant's file from an upgraded node onto a node
from before. A move fails at its install (`the image does not load: ...
unknown record kind ...`), the tenant staying on its source with all it
held; a failover onto an older replica promotes a node whose file is its
own and opens. So upgrade every node of a region within one window, and
move no tenant between nodes of two versions meanwhile. An open after a
power cut that cut a torn tail logs it (`cut N bytes at X (M records) off
its file's end, a torn tail: no whole record after it says a sync covered
it`): bytes written after the last completed sync, as far as the file's
records say; one refused names the damaged record and the
whole one after it that says the file was synced past it -- restore that
tenant from its archive or a replica, and keep the file for a look.

**A sealed archive's next file is bound to what it is, which older readers
refuse.** From the release that binds a sealed file to what it is, an
archiver restarted on it seals its next image and segment, and `fennec
backup --key-file` its backup, as version 3 (`FENECSL\x03`: its own key,
its frames chained, its head naming its role, archive, tenant and first
change), and a `fennec restore` or `fennec verify` from 0.2.0 or earlier
refuses such a file (`not a sealed file`, `<image>: not sealed, where the
archive is`, and its `verify` of a backup, read as a database: `corrupt:
invalid fennecdb signature`, which names no damage). The files sealed before still open in the new release, and a
segment an older archiver began is closed: before the next write the
archiver seals an image of the archive's end as version 3 -- read from the
archive as the hourly image is, once a line; a node's archiver seals each
tenant's as it starts, on the thread beside its stream, and a tenant
written before its turn at that write -- and the write begins a version 3
segment after it. That image is a one-time lag of the archiver's: about
9 s a GB of database (2.1 to 2.4 s for a 267 MB image on an 8-core arm64
Mac), which `fennec archive` of one database spends on its stream before
it takes the primary's next write. Its primary meanwhile fills the stream's socket and
then waits for it at most `SENT_WAIT` (1 s), once, on one durable write,
marks the stream lagging and answers the writes after without it until it
catches up; a send held up past `SILENCE` (10 s) ends the stream, which the
archiver makes again and goes on from its end. A node's archiver
assembles beside its stream, so its stream lags only for a tenant written
before the pass reaches it, by that tenant's assembly. An archive whose
end does not restore stops `fennec archive` (a node's archiver passes over
that tenant) naming why and the ways out: put right what `fennec verify`
refuses in it, or begin a new line and keep the old one for restores to
earlier moments -- `fennec archive` into a new directory, or, for a node's
tenant, with the archiver stopped, its directory moved aside as
`<root>/<tenant>.<any name>` beside it, and the archiver begins the new
line with the node's image. So `fennec` is upgraded on every machine that
restores or verifies -- an operator's, the weekly restore's -- or backs up
into an archive (`fennec backup <primary> <archive-dir>`: 0.2.0's seals its
image as version 1 beside the archive's version 3 files, which `verify` and
a restore then refuse by name, below), with step 1, before
any archiver is restarted on the new release. The older files still open
under their key, bound to nothing a restore holds them to, and whoever
holds two of them can build a third from their frames: to be rid of that,
make a new key (`fennec key`), point every archiver and backup at it, and
begin a new archive under it, keeping the old key to read the older one
(Archives and restores; the site's replication page, *How archives and
backups are sealed*). A file sealed before the upgrade that `verify` or a
restore refuses as standing at or past the archive's first file of
version 3 (`<file>: an image of change N, sealed before version 3, at or
past its image of change N taken at <ms>, the first file this archive
holds of version 3: no archiver puts it there, so it is not this
archive's`) was put there by no archiver: move it out of the archive's
directory, and the archive is read without it.

**A tenant's `github` hook set with `key delivery` is kept, its events
refused.** From the release that refuses `key delivery`, a set a node kept
from 0.2.0 still reads -- every secret kept, the tenant's other hooks
armed -- and the node logs each such hook as it starts (its line says the
hook "was set with `key delivery`"); that hook's verified events are
answered 409 naming `key body` until it is set again (`PUT
/_shard/tenants/<t>/hooks/<h>` with its secret and `"key":"body"`, or no
`key`). Then redeliver from GitHub's delivery log what was refused
meanwhile. Its listings say `"armed":false` for each statement taking it
until then. A single server started with `--hooks` reads no kept set: a
hooks file line `<name> github <secret file> key delivery` stops it at the
start on the new release (exit 2, ``<hooks file>: hooks file line N: `key
delivery` is refused: ...``). Take `key delivery` out of that line, or make
it `key body`, before restarting the server on the release; its events are
keyed by their body from then on, so one taken before under its delivery id
is taken once more if GitHub redelivers it.

What a mix of versions tolerates is said release by release in the
changelog; the docs hold these today: nothing records an `https://` node
address until every router (each region's, each standby) and every node is
upgraded to the release that dials HTTPS. A router from before it cannot
resolve such an address: it sends that node nothing, never plain text,
relays nothing to it and grants it no lease, so the node's lease lapses and,
with a standby, it is failed over; a node from before it refuses to follow an
`https://` primary. A router from before regions reads
the directory as it always did, forwarding every tenant where it is and,
promoted, placing without regard to regions; one from before regional
directories answers 404 for a tenant of a region keeping its own -- so
upgrade every router before turning either on. A node from before lease
terms takes grants without checking the term, and a region's router then
does not fail it over on its own; a node or router from before lineages
protects less and breaks nothing; and a node or router from before
numbered lease grants leases as before, so a grant read late can still
give a node a lease past its failover until both sides are upgraded (the
router logs each such node once). A router from before `failed_from`
(the node a failover took a tenant off, which a router following the
directory ends what it had out to that node by) leaves it as it was in the
placements it writes, so a standby from before it promoted in the middle
of an upgrade over a directory a newer router wrote can have the routers
following it end a move's requests as a failover's, a 502 for a write that
may have landed: upgrade the standbys first, as step 2 does, and promote
none older than the router it replaces. A router from before the files
left on nodes were noted notes none and reports none; the entries a newer
one noted wait in the directory for the next that reads them. A node from
before identities answers 404 to a take-back and never has a file taken
from it, and a file it made carries no identity: upgrade the nodes before
relying on a repair to take files back, and remove by hand a file an old
node holds, or one made before its upgrade (Files left on nodes). Files go
one way: a binary refuses record kinds newer than it, so once an upgraded
node has written a tenant, that node cannot go back to the older binary --
and an older node may not follow a newer primary's replication stream where
the stream's version moved. A node that did go back to 0.2.0 or 1.0.0-rc.1,
nothing it cannot read written yet, passes over the freezes its directory
keeps (`<t>.frozen`) and takes those tenants' writes: no move may be left as it
goes back, and with none left, remove `*.frozen` there with the node stopped,
before it is upgraded again. Kept, one holds a tenant that the older node did
not write frozen, its move long ended, until `POST
/_admin/tenants/<t>/thaw`. Upgrade every node
of a region within one window, and roll forward, not back. fennecdb is in
alpha: read the release notes before each upgrade.

## Archives and restores

Each node is archived by `fennec-archive@<node>` on another machine, straight
into a bucket: the node's root at `s3://$FENNEC_ARCHIVE_BUCKET/<node>`, a line
a tenant, one connection to the node for all its tenants, an hourly image of
each, a week kept (`--image-every 1h --keep 7d`), sealed with the key in
`/etc/fennecdb/archive.key` (`fennec key` writes one; keep a copy apart from
the bucket -- without it nothing restores). A replica's copy is archived as a
primary is, its writes the primary's and numbered alike, so every tenant is
in two roots: its primary's node's and its replica's. A write is in the
bucket about a second after its node's stream sent it (`--archive-every
1s`, the default; under load the stream may be behind its node, Known gaps),
and the archiver's journal says every 10 s the writes it took and the age of
the oldest not yet in the bucket.

The bucket, its store and its key pair are `/etc/fennecdb/archive-s3.env`,
0600 and root's (`env/archive-s3.env`): `FENNEC_ARCHIVE_BUCKET` the bucket
and the region's prefix, `AWS_ENDPOINT_URL_S3` the store (R2's account
endpoint; left out for AWS, with `AWS_REGION`), `AWS_ACCESS_KEY_ID` and
`AWS_SECRET_ACCESS_KEY` a key that may put, get, list and delete in that
bucket alone. The store must honour `If-None-Match: *`: the archiver probes
it at its start and refuses one that does not. Every write is a new object,
never one written over, and `--keep` deletes what no restore within the week
needs: the bucket needs no lifecycle rule of its own.

**One archiver holds a node's root at a time.** Install the same unit and
files on a second machine and enable it: it waits as a standby, asking
nothing and not connecting to the node, and takes the root 33 s after the
holder went silent, or at once after the holder stopped. Both name the node
by the same address (`FENNEC_NODE_URL`, the same host and port): **a root
follows one node**, and an archiver given another address than the one the
root's last holder followed archives nothing, says both addresses in its
journal and exits 2, which stops the unit rather than restarting it
(`RestartPreventExitStatus=2`): another node's tenants would take the place
of those the root holds, their lines ended or noted gone. When the node itself
answers at a new address -- a new machine given its disk, a new name or IP
-- stop the node's archiver on every machine first, the one holding the
root last: one left running follows the old address, and a standby takes
the root the moment its holder stops, not refused, since its address is
the root's. Then give each machine the new address, start one of them with
`FENNEC_ARCHIVE_FLAGS=--node-moved` and keep the flag until that start's
journal says `holding generation`: only then is the root the new
address's. `told it moved` is said before it takes the root: a takeover
failing after it, the flag cleared, restarts into the refusal. Then clear
the flag and start the others, each its standby (`make deploy-check` runs
these lines):

```sh
# 1. On every machine archiving eu-a, last the one where this prints
#    `holding generation` (the others print `waiting as a standby`):
journalctl -u fennec-archive@eu-a -o cat | grep -E 'holding generation|waiting as a standby' | tail -1
systemctl stop fennec-archive@eu-a
sed -i 's|^FENNEC_NODE_URL=.*|FENNEC_NODE_URL=http://10.1.0.12:8081|' /etc/fennecdb/archive-eu-a.env
# 2. On one of them, the flag until this start holds the root (should the
#    unit stop instead, its journal says why):
sed -i 's|^FENNEC_ARCHIVE_FLAGS=.*|FENNEC_ARCHIVE_FLAGS=--node-moved|' /etc/fennecdb/archive-eu-a.env
systemctl reset-failed fennec-archive@eu-a; systemctl start fennec-archive@eu-a
until journalctl -o cat _SYSTEMD_INVOCATION_ID=$(systemctl show -p InvocationID --value fennec-archive@eu-a) | grep 'holding generation'; do sleep 5; done
sed -i 's|^FENNEC_ARCHIVE_FLAGS=.*|FENNEC_ARCHIVE_FLAGS=|' /etc/fennecdb/archive-eu-a.env
# 3. On the others:
systemctl reset-failed fennec-archive@eu-a; systemctl start fennec-archive@eu-a
```

Never give it because a unit refused: a refusal with no move behind it is
an archiver pointed at the wrong node, or the same node by another name --
give it the address the others use.

**Disk and memory.** Images the node sends on the stream (a tenant's first,
or one whose copy no longer leads from its line) wait for their puts in the
unit's state directory, `/var/lib/fennecdb/archive/<node>` (`TMPDIR`): those
waiting are held to 4 GiB, so give that disk 4 GiB and the largest tenant's
image. Nothing else is kept on the machine; the writes waiting for a put
are held to 256 MiB of memory.

**A stop** puts every write taken, then ends each tenant's line, then the
root, so the next holder reads one manifest and takes it at once. The unit
gives it `TimeoutStopSec=30s`; a node with many busy tenants on a store far
away may need longer -- each put is a round trip, 32 at a time -- so raise it
where a stop's journal ends without `generation <g> of the root ended`: a
stop cut short leaves the next holder to wait 33 s and read each line's end
(12 requests a tenant).

**What it costs.** The root's lease is about 34 requests a minute whatever
the tenant count: an idle tenant costs nothing. A tenant written every
second costs what one database's archive does, a PUT a second: about $13 a
month on S3 at `--archive-every 1s`, $1.34 at `10s` (set it in the unit's
`ExecStart=` by a drop-in); 1 001 tenants written all month cost about
$2 100–4 200 on S3 and $1 260 on R2, the 32 puts out at once setting the
rate. https://fennecdb.com/docs/replication#node-archive-bucket has the
table and the lag it buys.

**A store with no S3 API** (Azure Blob, Google Cloud Storage's own API)
takes a directory archive and a sync tool instead: a drop-in giving
`ExecStart=` a directory (`fennec archive --tenants ${FENNEC_NODE_URL}
/var/lib/fennecdb/archive/%i ...`), and `rclone copy
--local-no-check-updated` of that directory, never `sync`, every few
minutes, as root or a user in the archiver's group given read of it.
`--local-no-check-updated`, since a segment grows while its tenant writes
and rclone otherwise refuses it; `copy`, so a lost directory takes nothing
from the bucket. The kit no longer ships that timer.

```sh
# what a node's root can restore, from any machine with the key and the bucket's env
set -a; . /etc/fennecdb/archive-s3.env; set +a
FENNEC_KEY_FILE=/etc/fennecdb/archive.key fennec verify --tenants "s3://$FENNEC_ARCHIVE_BUCKET/eu-a"
# every tenant as it stood at a moment, a file each
FENNEC_KEY_FILE=/etc/fennecdb/archive.key fennec restore --tenants "s3://$FENNEC_ARCHIVE_BUCKET/eu-a" /restore/out --to 2026-10-18T09:14:59Z
fennec /restore/out/acme.fennec -c 'get notes select count() as c'
# one tenant alone: its line is a line
FENNEC_KEY_FILE=/etc/fennecdb/archive.key fennec restore "s3://$FENNEC_ARCHIVE_BUCKET/eu-a/acme" /restore/acme.fennec
```

**A tenant's data back from before a bad write**: restore its node's
archive to the moment before, open the tenant's file (`fennec <file>`, or
`fennec-server --file <file> --http 127.0.0.1:0` to read it over HTTP), and
write back what was lost through the router. **A node lost with its
replicas** (both machines holding its tenants gone, no failover possible):
on a new machine given the node's address, restore the node's archive into
`FENNEC_DIR` before `fennec-node` first starts (`fennec restore --tenants
<archive> <dir>`, to the archive's end); what the archive had not received
is lost, and each copy that does not lead from a restored primary is sent
an image. On a Windows node, run `fennec restore`, `unseal` or `backup
--force` over the node's directory as the node's account: each puts away a
tenant's `<t>.hooks` before it replaces the file, an ACL granting that
account alone, and another account is refused it -- and the command with it
-- unless it holds Full Control of the directory (Modify does not delete a
file the folder's rules do not reach), where on Linux the directory's write
permission is enough.

**A tenant's hook secrets set aside**: a node that does not take a
tenant's `<t>.hooks` as the tenant's -- cut short or changed by hand,
written by a later release and met after a downgrade, naming another file
than the tenant's or none (the file replaced or removed by hand), or its
tenant's file not looked at (a directory the node may not search, an I/O
error) -- as it starts, as the tenant opens or before a hook of it is
changed, renames it `<t>.hooks.unread` (`.unread.2` and on, never over
one) and logs ``tenant `<t>`'s hook secrets ...: set aside as <path>, which
nothing reads``; the tenant's hooks are answered 401 until set again. A
line saying the secrets ``were not bound to its file's next image`` comes
before that: the disk took no write as the node put a compacted file, or a
primary's image, in the tenant's place. Make room and leave the node running
until it logs they ``are bound to its file again``; killed before, it sets
them aside as it starts.
The file holds the secrets, mode 0600 (on Windows an ACL granting the node's
account alone). Nothing reads or removes it: it stays through a delete and a
re-creation of the tenant, and on the source node of a move, which does not
carry it. Its secrets go back only onto the file they were written for:
the node cannot tell a tenant's own file, restored or copied by hand, from
another owner's file of the name -- the tenant deleted and its name
created again for someone else -- and set again onto that one, the first
owner's sender's events are taken into the second owner's database. A
line saying the set names another file than the tenant's, or none, says
``set them again from it only if the file there is the tenant's own``.
Read the secrets from it and set the hooks again through the router (`PUT
/_shard/tenants/<t>/hooks/<h>`) only if the file now at `<t>.fennec` is
the tenant's own and the tenant was not deleted after the set was set
aside; then remove it by hand, unused otherwise. `ls
"$FENNEC_DIR"/*.hooks.unread*` finds every one.

**The weekly restore**, from the bucket and on a machine of no role, as a
disaster would have it:

1. `fennec verify --tenants s3://$FENNEC_ARCHIVE_BUCKET/eu-a` with the key
   kept apart from the bucket -- which proves that copy of the key too.
2. Pick a tenant and a moment an hour back; ask the live tenant, through
   the router, for something written before it and nothing after -- the
   rows of a collection whose `created` field is older, a count by
   `bucket(created, 1h)` -- and note it.
3. `fennec restore --tenants s3://$FENNEC_ARCHIVE_BUCKET/eu-a /restore/out
   --to <moment>` and ask the restored file the same (`fennec
   /restore/out/<t>.fennec -c '...'`): the same answer, and the restore
   took as long as a real one would.
4. Remove `/restore`: it holds a tenant's rows.

**Verifying a file on a schedule.** `fennec verify <file>` holds every
record of a database file to its checksum, the image's and those the file's
sync log vouches for, which an open reads unchecked. It reads the file once
and writes nothing, so run it against a file the primary is not serving: a
nightly `fennec backup` (one read of the primary), or a copy of a replica's
file made while that replica is stopped. A file a server is writing shows
its last record cut short, which is no damage. A timer on the machine that
holds the backups:

```ini
# /etc/systemd/system/fennec-verify.service
[Service]
Type=oneshot
ExecStart=/bin/sh -c 'f=/var/backups/fennec/$(date +%%F).fennec && fennec backup http://eu-a.internal:8080 "$f" --token "$FENNEC_REPLICATION_TOKEN" && fennec verify "$f" && find /var/backups/fennec -name "*.fennec" -mtime +14 -delete'
EnvironmentFile=/etc/fennecdb/verify.env
# /etc/systemd/system/fennec-verify.timer
[Timer]
OnCalendar=*-*-* 03:30:00
Persistent=true
[Install]
WantedBy=timers.target
```

A dated name per night, no `--force`: a backup never replaces an earlier file, so a damaged one stays for diagnosis beside the last that verified, and only a run that verified prunes (`%%` is systemd's spelling of `%`; in cron write `\%`). The same in cron: `30 3 * * * f=/var/backups/fennec/$(date +\%F).fennec && fennec backup http://eu-a.internal:8080 "$f" --token "$TOKEN" && fennec verify "$f" || mail -s 'fennec backup or verify failed' ops`.
`systemctl enable --now fennec-verify.timer`; a failed run shows in `systemctl
--failed` and its journal says which record.

What the exit code says: **0**, every record is whole (`3 records, each whole
by its checksum or carrying none`); **1**, the file is damaged or there is
nothing to restore from (`corrupt: the record at 135 fails its checksum`, or
`no image: a restore has nothing to start from`); **2**, refused before
anything ran, a flag or an argument it does not read. A 1 from the unit
may come from `fennec backup` (the primary unreachable, a refused token) as
well as from `fennec verify`; its journal says which, and only `corrupt:` or
`no image:` is damage. On damage, take another backup first. If that verifies, the
damage was in the first copy (its disk, or its transfer) and the primary is
whole; if it fails too, the primary's file is damaged, so verify the replica's
file, restore the newest archive that verifies (`fennec verify` on the
archive, then `fennec restore`, above), and keep the damaged file for
diagnosis.

`make drill` runs the same restore against writes it recorded, in Docker.
`FennecArchiverDisconnected` fires when no archiver follows a node; nothing
exports how far an archive is behind its node (Known gaps) but its journal,
so verify the restore, not the process.

## Read replicas

A tenant can keep a read copy in another region
(`PUT /_shard/tenants/<t>/read-replicas/<region>`), which that region's
router answers marked reads from. `FennecReadReplicasGivenUp`: a copy lost
and made again three times is made again no more -- place it again
(`DELETE` and `PUT` the read replica) once the cause is fixed.
`FennecCopiesRefused` counts copies that found their primary to be another
tenant of the same name and deleted themselves: expected after a tenant is
deleted and made again.

## Rotating tokens

Each process takes one value of each token at a time, so a rotation is a
short window in which the old and the new disagree; each procedure keeps
it short and says what it costs.

- **Entry token**: start every router with the new
  `FENNEC_SHARD_ENTRY_TOKEN` (a restart each, standbys first), then put it
  in the Worker (`npx wrangler secret put ENTRY_TOKEN`). In between every
  request is served, its client counted by Cloudflare's address instead
  of its own (`bad_mark` in `fennec_router_entry_clients_total`;
  `FennecEntryMarkRefused` may fire for those minutes).
- **Routers' token** (`FENNEC_SHARD_TOKEN`): every router, then the
  scraper's and the app's copies. Data requests do not carry it; while
  routers disagree, a relayed client is counted by the relaying router's
  address.
- **Directory replication token**: every router in quick succession.
  While they disagree, standbys and the regions' copies of the global
  directory stop following -- forwarding goes on from what they hold, and
  `FennecReplicaDisconnected` fires if it lasts two minutes.
- **A node's admin token**: restart the node with the new
  `FENNEC_ADMIN_TOKEN`, then at once record it on the region's router
  (`PUT /_shard/nodes/<n> {"addr": ..., "token": ...}`, which checks it
  against the node). Until then the router's lease renewals are refused: finish within
  the lease, or the node is failed over (and repaired as it is renewed).
- **Nodes' replication token**: every node in quick succession, then the
  archivers. While nodes disagree their replicas stop following; a write
  is then answered without its replica (a stream that misses a second is
  not waited for), so a node lost in that window can lose writes. Do it
  when nothing else is happening.
- **Data token**: one value a node, so its clients see 401 between the
  node's restart and their own update. Issue users JWTs instead
  (`--jwt-keys`): the keys file is read again as it changes, so a new key
  is added, tokens move to it, and the old key is removed with no restart.
- **Archive key**: a new key is a new archive (`fennec key` refuses to
  write over one). Point the archiver at a new directory with the new key,
  and keep the old key as long as the old archive is kept.
- **Tunnel credentials, the bucket's keys** (`archive-s3.env`): replace the
  file and restart the unit; both are read at the start.
- **The Access service token** expires -- a year from its making, by
  default -- and an expired one is a total outage that no router metric
  shows: Access answers the entry itself, an answer with no router's mark,
  so the entry takes every router for dead, answers writes 502 and then
  every region 503, and every tenant is unreachable through it. Turn on
  the dashboard's "Expiring Access Service Token" notification, which
  warns a week before, and check the expiry at every review. Before it:
  **Refresh** the token (a year more, the same ID and secret, nothing to
  change). To change its secret: **rotate** it with a grace period (an hour
  to 30 days, the old secret accepted meanwhile), then put the new secret
  in the Worker within the grace (`npx wrangler secret put
  ACCESS_CLIENT_SECRET`). To replace it: make a second token, add it to
  the Service Auth policy of every router's Access application, put both
  of its values in the Worker (`ACCESS_CLIENT_ID`, `ACCESS_CLIENT_SECRET`),
  and only then take the old one out of the policies and delete it.

## Errors and refusals

- **Every region answering 503 through the entry** while every router
  answers its own address: Access refuses the entry -- its service token
  expired or deleted, or a policy changed -- or a tunnel is down. Ask a
  router's hostname with the token (`curl -H "CF-Access-Client-Id: ..."
  -H "CF-Access-Client-Secret: ..." https://router-1.eu.example.com/t/x/`):
  an answer without `Fennec-Shard: 1` is Access's or Cloudflare's, not the
  router's (Rotating tokens).
- `FennecRouter5xx`: more than 1% of tenants' requests answered 5xx. 502 is
  a node the router could not reach (`FennecNodeUnreachable` names it), 503
  a tenant frozen for a move or a lease lapsed, 504 a replica behind the
  read's position. Look at which, and at the node. A router's own 503s
  as it takes a connection -- past `--max-connections`, at its thread limit
  -- are not among them: they never reach `fennec_router_requests_total`,
  and are counted in `fennec_router_connections_refused_total` alone
  (`FennecNoThreadForConnection`).
- `FennecNodeUnreachable`: the router cannot reach a node. Before a lease
  lapses its tenants answer 502; past it the node is failed over.
- `FennecStatementErrors`: more than 5% of a node's statements end in an
  error -- clients' mistakes and the server's alike; the slow log and the
  node's log say which. A tenant whose disk refused a write takes no more
  writes until its node restarts: that is in the log as `Io`.
- `FennecStorageFailed` (a single-file server): the disk refused a write;
  writes stop until the process is restarted on a working disk.
- `FennecDiskFilling`: at the last hour's pace the volume holding a
  server's data (`fennec_disk_free_bytes`: the file's, or `--dir`'s) is
  full within four hours. Give it room before it is: a write the disk
  refuses stops every write. A compact gives back the dead records
  (`fennec_reclaimable_bytes`), and needs the live data, its indexes and
  an eighth more free beside the file to run -- `compact <collection>`
  every other collection whole.
- `FennecCompactionsRefused`: a server's compaction on its own refused at
  look after look for 20 minutes. Its log says why, once: `no room to
  compact` names the room the new file needs and the room the volume has
  -- free that much, or move the data to a larger volume; the next look,
  5 s later, runs it -- and anything else is a damaged file or a disk
  refusing writes.
- `FennecRouterRefusals`, `FennecNodeRefusals`: more than one refused token a
  second -- a client with a stale token, or someone guessing. The audit log
  (`/var/log/fennecdb/<role>/audit.log`) names the address; each refusal
  waits, longer for each one more from the same address (an IPv6 one's
  /64).

## The entry token

- `FennecEntryMarkRefused` with `bad_mark`: the router and the Worker hold
  different entry tokens -- a rotation half done, or a client sending a
  `Fennec-Client` of its own. With `stale`: the router's clock is more than
  a minute off Cloudflare's; fix its NTP.
- `FennecEntryMarkAbsent`: tenants' requests that name no client -- the
  Worker's `ENTRY_TOKEN` unset, or a client reaching the router past the
  entry. Only meaningful on routers the entry alone reaches.

## Alerts

`alerts/fennecdb.rules.yml` for Prometheus, `alerts/grafana.yml` the same
rules for Grafana's alerting; `make deploy-check` runs promtool's check and
tests -- each rule firing and each held back -- and
`crates/fennec-shard/tests/datadog.rs` holds every metric and label value
they read to a real scrape, the jobs they name to the scrape config, and
the two files to each other. A process that is down exports nothing, so
the target-down rules read Prometheus's own `up` by job: keep the job
names of the rules' scrape config (`fennecdb-node`, `fennecdb-router`,
`fennecdb-global`).

| Alert | Severity | Means | Do |
| --- | --- | --- | --- |
| `FennecNodeDown` | critical | Prometheus cannot scrape a node | A node lost |
| `FennecPrimaryRouterDown` | critical | a router that kept its directory does not answer: its region's writes stop as their leases lapse | A router lost |
| `FennecStandbyRouterDown` | warning | a standby router, a region's or the global one's, does not answer: nothing to promote | A router lost, step 4 |
| `FennecRouterDown` | critical | a router never seen up in the hour does not answer | A router lost |
| `FennecScrapeMissing` | warning | a job has no target at all: every rule over it is blind | Alerts |
| `FennecConnectionsNearCeiling` | warning | a process at four fifths of its `--max-connections` | Installing a machine |
| `FennecNoThreadForConnection` | critical | a process at its thread limit refused a connection 503 | Installing a machine |
| `FennecMemoryNearLimit` | warning | a process's cgroup charged past nine tenths of its memory limit, its page cache left out: the OOM killer is near | Installing a machine |
| `FennecNodeFailedOver` | critical | a node was failed over and has not answered since | A node lost |
| `FennecAutoFailoverIncomplete` | critical | a node failed over still has tenants placed on it: they take no writes | A node lost, step 1 |
| `FennecAutoFailover` | warning | a node was failed over | A node lost |
| `FennecLeaseRenewalLate` | warning | a renewal to a node was late in the last five minutes (threshold for a 5 s lease); not a node failed over in the last ten | A lease late |
| `FennecTenantsWithoutReplica` | warning | tenants with no copy to fail over to: a node failed over, a replica that did not take in four minutes, no other node | Tenants without a replica |
| `FennecFilesLeftOnNodes` | warning | files the router may have left on nodes, placed by nothing, for half an hour: files left that a repair could not take back | Files left on nodes |
| `FennecSameZoneCopies` | warning | copies in their primary's zone | Adding a node |
| `FennecReadReplicasGivenUp` | warning | read replicas no longer made again | Read replicas |
| `FennecTenantsMoving` | warning | a move left in its middle is not undone: a node of it does not answer, or an operator is to judge it | A move left in its middle |
| `FennecTenantsUnhomed` | critical | tenants homed in a region that does not place them, or whose move across regions is not finished: every request for them answered 503 | A move across regions not finished |
| `FennecNodeUnreachable` | warning | a router cannot reach a node | Errors and refusals |
| `FennecRouter5xx` | warning | tenants' requests failing | Errors and refusals |
| `FennecEntryMarkRefused` | warning | the entry's client marks not believed | The entry token |
| `FennecEntryMarkAbsent` | info | requests naming no client | The entry token |
| `FennecRouterRefusals`, `FennecNodeRefusals` | warning | tokens refused | Errors and refusals |
| `FennecReplicaDisconnected`, `FennecReplicaSilent` | warning | a standby router (or a file's replica) not following | A router lost |
| `FennecReplicaBehind`, `FennecReplicaLagging` | warning | a standby router (or a file's replica) behind its primary in writes or in time | A copy not following |
| `FennecDirectoryUnreplicated` | warning | a region router's directory has no standby following | A router lost, step 4 |
| `FennecQuotaRefusals` | info | a tenant at its quota | Quotas |
| `FennecStatementErrors` | warning | statements failing | Errors and refusals |
| `FennecStorageFailed` | critical | a single-file server's disk refused a write | Errors and refusals |
| `FennecDiskFilling` | warning | the data's volume full within four hours at its pace | Errors and refusals |
| `FennecCompactionsRefused` | warning | compactions on its own refused for 20 minutes, the volume without room for the new file among the reasons | Errors and refusals |
| `FennecArchiverDisconnected` | warning | no archiver follows a node | Archives and restores |
| `FennecCopiesRefused` | info | a copy of a tenant made again deleted itself | Read replicas |
| `FennecTenantCopiesDisconnected`, `FennecTenantCopiesBehind`, `FennecTenantCopiesLagging` | warning | a copy a failover may promote not connected to its primary, or behind it in writes or in time: promoted now, it loses what it was not sent or has not read | A copy not following |

## The drill

The image `make drill` and `make deploy-check` build holds the binaries of
the tree they are run in, however old its files: `tools/image-cargo.sh`
compiles in a copy it keeps by content and holds every binary to the
sources it was given, failing the build otherwise. A branch's image once
held main's `fennec-shard`, and a drill on it tested what the branch had
not changed.

`make drill` builds the binaries into an image and runs two regions in
Docker -- a router keeping each region's directory and its standby, two
nodes in two zones each, an archiver a node, the global router and its
standby -- with every token in the processes' environments, as the units
hand them over. Writers put rows through the routers and record every one
answered; then the global routers are cut off the network, a node is
cut off the network and killed (`docker kill`), as a machine lost, and
brought back, a region's router is killed and
its standby promoted and switched as above, and a tenant is restored from
its archive to a moment marked earlier. Every acknowledged write is read
back from each tenant's primary and its replica; the summary prints the
times and `lost`, which must be 0. No port is fixed and everything it
made is removed; `DRILL_KEEP=1` leaves it for a look.

`make chaos` breaks a region at random instead: a router and its standby,
three nodes, clients writing and reading registers and appending rows,
while a schedule drawn from each seed kills and pauses nodes, delays,
drops and cuts the links between a router and a node and between two
nodes (tc netem), kills a node again while it catches up, fails a move's
source over and jumps a node's clock -- one fault at a time, every
replica's rows checked against its primary's after each. At the end every
answered write must be found, every read must have found a value a write
could have left, and no tenant may have been written by two primaries at
once -- but for a write a failover lost while its replica was behind, the
window *A node lost* names, which the run counts and names rather than
fails. Each fault must land, drawn again where it did not, and every kind
lands once. `make chaos SEEDS=5 SEED0=40 CHAOS_MINUTES=10` runs seeds 40
to 44 for ten minutes each; a failed seed names itself, and the same seed
draws the same schedule again; `CHAOS_KEEP=1` leaves a failed seed's
containers for a look and stops there. Every container, the driver's too,
is held to `--cpus` and `--memory`, at the kit's lease of 5 s
(`CHAOS_LEASE`). Its nodes run a test build of fennec-server
(`test-clock`), never one a release ships: `release.yml` refuses a
binary or an image whose `--version` says it.

## Known gaps

- **A node's virtual machine paused by its host.** A node measures its
  lease on its machine's boot clock (`CLOCK_BOOTTIME` on Linux,
  `mach_continuous_time` on macOS), which counts a suspend its own kernel
  makes: a machine's suspend or hibernation, a guest that suspends itself,
  EC2's hibernation. Woken past its lease, the node holds none, and a write
  it was answering as it slept is answered 500 rather than as a success.
  Where the hypervisor keeps the guest's clock running across a pause, the
  lease counts the pause as well: Xen's `xl pause`, Firecracker's pause on x86,
  QEMU/KVM's `stop` and `cont` with `-cpu ...,+invtsc` (the guest on the
  `tsc` clocksource) or, on arm64, `kvm-no-adjvtime=on` -- read from their
  sources, not tried. What it does not cover is a pause the guest's kernel
  never sees, which leaves every clock in the guest where it stopped, the
  boot clock too:
  - QEMU/KVM's defaults, x86 and arm64: `virsh suspend` and `resume` (QEMU's
    `stop` and `cont`); and with any of its settings, `virsh save` and
    `restore`, a snapshot loaded, a live migration's blackout;
  - Hyper-V's saved state, and Azure's freezes for maintenance, up to 30 s;
  - VMware's suspend and resume;
  - Firecracker's snapshot restore without `clock_realtime`;
  - a container checkpointed and restored (CRIU: `podman container
    checkpoint`, Kubernetes' checkpoint API): a time namespace keeps the
    monotonic and boot clocks going on from where they were across a
    restore, made so a program sees no jump -- whether CRIU sets the
    offsets for that by default is not verified here, so take it that it
    does;
  - anything a hypervisor does not document, an EC2 live update or
    migration and GCE's blackouts over 5 s among them.

  The node wakes with the lease it had left and writes its tenants beside
  the new primaries the router promoted meanwhile until the lease runs out
  or it reads the router's first grant after the failover, which names none
  of them -- whichever comes first -- and so does a request the router was
  still waiting on when it resumed. No signal inside the guest tells a
  pause soundly, and every one there is comes after the guest runs again:
  KVM's flag for a guest QEMU stopped (`PVCLOCK_GUEST_STOPPED`) is the
  soft-lockup watchdog's, cleared within seconds and in no interface
  userspace has; the TSC against the monotonic clock tells a stop and a
  continue under one VMM's settings and not a migration; and the wall clock
  is set right by an agent once the guest runs -- if one is set up to -- or
  slewed by NTP, never seen to jump. So:
  - Stop the node before its machine is paused, saved, snapshotted or
    migrated (`systemctl stop fennec-node`; its tenants fail over a lease
    and a tenth later), and start it after.
  - Where the cloud says ahead, do the same when it does: Azure's Scheduled
    Events `Freeze` (at least 15 minutes ahead, `NotBefore` kept; none
    where hardware fails, and at times only 30 s), GCE's `maintenance-event`
    metadata (60 s ahead, for a VM that migrates on maintenance and has
    read the key since the last event). EC2 announces no live migration.
    Azure tells every VM of an availability set of each event: a watcher
    stops its node only where the event's `Resources` names its own VM, or
    every node of the set stands down for one VM's maintenance.
  - Where a pause cannot be ruled out, keep `--auto-failover` short: the
    overlap is the lease the node had left at the most.

- **An answer sent after the lease lapsed.** A write is checked against the
  lease as it lands and again as its answer is ready; one whose lease
  lapsed in between is answered 500 with `"outcome": "unknown"`, and
  `seq` and `history` in its body: it is in the node's file, and its
  tenant may or may not have been failed over without it. Sent with an
  `Idempotency-Key`, the client sends it again with the key -- refused
  while the lease has lapsed, then replayed by a node still holding the
  write or made once by a new primary. Sent with none, a read-back means
  something only a lease and a tenth (`--auto-failover` x 1.1) after the
  answer: until the tenant settles the node still answers reads with the
  write in them -- one sent with `Fennec-After` too, its history holding
  the write -- and routers send reads there, while the copy promoted may
  lack it. After that, and not before, a read through the router, or one
  with `Fennec-After` and `Fennec-History` set to the body's `seq` and
  `history`, decides it -- 200 it survived, 504 it was lost. A batch's
  `seq` is its last landed statement's: a 200 says every statement that
  landed survived, and a 504 not which earlier ones did, which are read
  back. A process stopped after the second check sends a success whenever
  it runs again.

- **An old primary's file, once a repair placed its tenant's copy
  elsewhere while its node was down.** It is noted with no identity: the
  router never takes it back or follows over it, and its node is no place
  for that tenant's replica (Tenants without a replica, Files left on
  nodes) until an operator, who alone can say whether the writes it took
  and never sent are wanted, removes it (`DELETE /_admin/tenants/<t>` on
  the node, where the directory places neither the tenant nor its replica)
  and asks for a repair again. `make chaos` does that as an operator would.
  So does a move's detached copy whose `DELETE` failed. Noting both under
  the identity the router recorded is proposed (docs/design/tenants.md, *A
  detached copy taken back by its identity*).
- **A node killed in the moment a file has no identity.** An old primary's
  file, and a new copy's, has none between two renames as it is first made
  to follow, a millisecond or less; a move's target, from its file's rename
  until its directory is synced. The file is listed as left on its node,
  `carries no identity` in its why, and is an interrupted copy, not a file
  of another's: where the directory places neither the tenant nor its
  replica there, remove it (`DELETE /_admin/tenants/<t>` on the node) and
  ask for a repair. A copy that followed once is at no point without one. A
  power loss, not a kill, may take an identity written in the seconds before
  it, which no fsync covers: listed and removed the same way.
- **An extra copy in a region its tenant is moved out of.** A copy a
  failed-over node still holds as its tenant is moved to a region keeping its
  own directory, or out of one, is taken back by no repair of the region
  left: the move takes off the source, the replica and the standby's copy. A
  repair before the move, the node answering, takes a copy off; otherwise look
  for the name in each node's `GET /_admin/tenants` after it, and `DELETE
  /_admin/tenants/<t>` where the directory does not place it. A router
  of 0.2.0 left such a copy, and an old primary's file, as it deleted a
  tenant too.
- **No scrape-only token.** `/_metrics` takes a node's data or admin token,
  a router's `--token`.
- **No per-tenant replica lag** on a node's `/_metrics`
  (`/t/<t>/_replication/status` on the primary's node has each), and **no
  archive lag**: `fennec archive` exports nothing, and the node's
  `fennec_node_streams` says only whether an archiver is connected.
- **Requests out to a dead machine no failover covers** wait at the router
  for its upstream timeout (10 s in the kit, The routers' upstream timeout)
  where the machine's address swallows packets, unless the client gives up
  first: a node whose tenants were not failed over, a router a relay goes
  to, and anything a standby router forwards -- a failover ends what the
  router that made it had out to the node, and no other router's. Clients
  should bound their requests and retry with an `Idempotency-Key`, which
  is also what has a write the failover answered 502 sent again safely.
