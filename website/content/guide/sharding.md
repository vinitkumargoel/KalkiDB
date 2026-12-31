---
title: Sharding
description: Spread a collection over several replica sets when one machine is no longer enough.
group: Run it
order: 44
---

> [!WARNING]
> Sharding is the newest part of KalkiDB's database. It passes tests that kill servers while data moves, but nobody has used it for real yet. Use a single server or a replica set where you can.

A cluster has three parts, all of them the same program:

| Part | Started with | Does |
| --- | --- | --- |
| Shards | `--shardsvr --replSet <name>` | keep the data |
| Config servers | `--configsvr --replSet <name>` | know what is where |
| Routers | `--configdb <set>/<host>` | take the commands of clients. They keep no data |

Shards and config servers are ordinary [replica sets](replica-sets.md).

## Try it on one machine

```bash title="run cluster"
kalkidb --configsvr --replSet config --port 27019 --dbpath /data/config &
kalkidb --shardsvr --replSet a --port 27018 --dbpath /data/a &
kalkidb --shardsvr --replSet b --port 27020 --dbpath /data/b &

kalkidb shell --port 27019 --eval 'rs.initiate({ _id: "config", configsvr: true, members: [{ _id: 0, host: "localhost:27019" }] })'
kalkidb shell --port 27018 --eval 'rs.initiate({ _id: "a", members: [{ _id: 0, host: "localhost:27018" }] })'
kalkidb shell --port 27020 --eval 'rs.initiate({ _id: "b", members: [{ _id: 0, host: "localhost:27020" }] })'

kalkidb --configdb config/localhost:27019 --port 27017 &
```

Then, at the router:

```js title="cluster"
sh.addShard("a/localhost:27018")
sh.addShard("b/localhost:27020")
sh.shardCollection("shop.orders", { customer: "hashed" })
db.adminCommand({ listShards: 1 }).shards
db.getSiblingDB("shop").orders.getShardDistribution()
```

Clients connect to the router as to any server. Start several, and name all of them in the address.

## Choose the shard key

It decides on which shard a document lies, so it decides how well this works.

- Many different values, and none that most documents share.
- Your common queries should have it in their filter. Then one shard answers; otherwise all are asked.
- A key that only grows, such as a time, sends all new documents to one shard. `"hashed"` prevents that.

`reshardCollection` changes the key later, by copying the collection:

```js
db.adminCommand({ reshardCollection: "shop.orders", key: { region: 1, customer: 1 } })
```

## Look after it

- **The balancer** moves data by itself, so that shards stay equally full. `sh.stopBalancer()` and `sh.startBalancer()` stop and start it.
- **Zones** keep ranges of the key on certain shards, for example customers of a country in that country: `sh.addShardToZone` and `sh.updateZoneKeyRange`.
- **To take a shard out,** run `db.adminCommand({ removeShard: "b" })`, and again until it says `completed`.
- **Back up** each shard and the config servers with [`--backupTo`](backups.md#a-cluster).
- **Let applications reach the routers only,** never the shards.

## What doesn't work in a cluster

AI agents, the HTTP API, file storage, and sharded time series. A cluster can't contain MongoDB servers.
