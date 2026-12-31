---
title: Sharding
description: "Set up a sharded cluster: spread a collection over several replica sets with shards, config servers and a router."
seo: "Set up a sharded database cluster | KalkiDB"
---

> [!WARNING]
> Sharding is the newest part of KalkiDB's database. It passes tests that kill servers while data moves, but nobody has used it for real yet. Use a single server or a replica set where you can.

Sharding splits one collection over several servers, so that each holds a part. A cluster has three parts, all of them the same program:

| Part | Started with | Does |
| --- | --- | --- |
| Shards | `--shardsvr --replSet <name>` | keep the data |
| Config servers | `--configsvr --replSet <name>` | know what is where |
| Routers | `--configdb <set>/<host>` | take the commands of clients. They keep no data |

Shards and config servers are ordinary [replica sets](replica-sets.md).

## Set up a sharded cluster on one machine

This starts four servers: the config server, two shards of one member each, and the router. They listen on this machine only.

```bash title="run cluster"
kalkidb --configsvr --replSet config --port 27019 --dbpath cluster/config &
kalkidb --shardsvr --replSet a --port 27018 --dbpath cluster/a &
kalkidb --shardsvr --replSet b --port 27020 --dbpath cluster/b &
sleep 2     # until all three listen

kalkidb shell --port 27019 --eval 'rs.initiate({ _id: "config", configsvr: true, members: [{ _id: 0, host: "localhost:27019" }] })'
kalkidb shell --port 27018 --eval 'rs.initiate({ _id: "a", members: [{ _id: 0, host: "localhost:27018" }] })'
kalkidb shell --port 27020 --eval 'rs.initiate({ _id: "b", members: [{ _id: 0, host: "localhost:27020" }] })'

kalkidb --configdb config/localhost:27019 --port 27017 &
```

Each `rs.initiate` answers `ok: 1`. If one can't connect yet, wait a second and run it again. Then open a shell at the router (`kalkidb shell --port 27017`):

```js title="cluster"
sh.addShard("a/localhost:27018")
sh.addShard("b/localhost:27020")
sh.shardCollection("shop.orders", { customer: "hashed" })
db.adminCommand({ listShards: 1 }).shards
db.getSiblingDB("shop").orders.getShardDistribution()
```

`listShards` shows `a` and `b`, and `getShardDistribution` how much each holds. When you are done, `kill %1 %2 %3 %4` in the first terminal stops the four. Clients connect to the router as to any server. Start several, and name all of them in the address.

## Sign-in and TLS

Give every server, routers included, the same `--keyFile`, which turns on `--auth`. Users and roles live on the config servers, and you make them through a router. Use TLS between machines, with `--tlsClusterFile`.

A shard's own first user has to be made before `sh.addShard`: once it belongs to a cluster, the exception for the same machine is over.

## How commands run

| Command | What happens |
| --- | --- |
| a filter on the shard key | goes to the shards that can have matches |
| anything else | goes to all shards, and the router merges the answers |
| a write of one document without the key | finds it first, then changes it where it is |
| a change of the shard key | moves the document in a transaction |
| transactions over several shards | commit on all or none. `snapshot` reads see one moment everywhere |
| change streams | give the events of all shards in the order of their times |

## Choose the shard key

The shard key is the field, or fields, of a document that the cluster sorts documents by.

It decides on which shard a document lies, so it decides how well this works.

- Many different values, and none that most documents share.
- Your common queries should have it in their filter. Then one shard answers; otherwise all are asked.
- A key that only grows, such as a time, sends all new documents to one shard. `"hashed"` prevents that.

`reshardCollection` changes the key later, by copying the collection:

```js
db.adminCommand({ reshardCollection: "shop.orders", key: { region: 1, customer: 1 } })
```

## Balance, back up and remove shards

- **The balancer** moves data by itself, so that shards stay equally full. `sh.stopBalancer()` and `sh.startBalancer()` stop and start it.
- **Commands you may need:** `split`, `mergeChunks`, `moveChunk`, `moveRange`, `movePrimary`, `moveCollection`, `unshardCollection`, `refineCollectionShardKey`, `analyzeShardKey` and `checkMetadataConsistency`.
- **Zones** keep ranges of the key on certain shards, for example customers of a country in that country: `sh.addShardToZone` and `sh.updateZoneKeyRange`.
- **To take a shard out,** run `db.adminCommand({ removeShard: "b" })`, and again until it says `completed`.
- **Back up** each shard and the config servers with [`--backupTo`](backups.md#a-cluster).
- **Let applications reach the routers only,** never the shards.

## What doesn't work in a cluster

- [AI agents over MCP](ai-agents.md), the [HTTP API](http-api.md) and [S3 file storage](files.md): a cluster's servers refuse `--mcp`, `--http` and `--s3`.
- Sharded time series, `configureQueryAnalyzer`, and `defragmentCollection`.
- `replSetGetStatus`, `fsync`, `createBackup`, `compact` and `profile` at a router: send them to a shard.
- A cluster can't contain MongoDB servers.
