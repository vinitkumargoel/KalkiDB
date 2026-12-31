---
title: HTTP API
description: Use the database from Cloudflare Workers and from any language that can send a web request.
group: Tools
order: 26
---

For programs that can't keep a connection to a database. Each program has a key, and each key opens only the collections that you choose. A program that can reach the database's port is better off with [a driver](connect.md).

## Turn it on

1. Start the server with `--auth` and `--http`. The usual port is 3000 above the database's:

   ```bash
   kalkidb --auth --http 30017
   ```

2. In the dashboard, open **API keys** and press **New key**. Or make one in the shell:

   ```js title="shell auth"
   db.adminCommand({
     manageApiKeys: "create",
     label: "shop worker",
     access: [{ db: "shop", level: "read" }, { db: "shop", coll: "orders", level: "write" }],
   }).key
   ```

3. Try it:

   ```bash
   curl http://localhost:30017/v1/command -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
     -d '{"find": "orders", "limit": 5, "$db": "shop"}'
   ```

## Send a command

`POST /v1/command` takes any [command](features.md) that the key allows, with the database in `$db`, and gives its reply. The JSON is extended JSON, as on the [command line](command-line.md#json).

```python
import os, requests

def run(command):
    r = requests.post("https://db.example.com/v1/command", json=command,
                      headers={"Authorization": "Bearer " + os.environ["KALKIDB_KEY"]}, timeout=60).json()
    if not r["ok"] or r.get("writeErrors"):
        raise RuntimeError(r)
    return r

orders = run({"find": "orders", "filter": {"item": "tea"}, "$db": "shop"})["cursor"]["firstBatch"]
```

When a result doesn't fit into one answer, `cursor.id` isn't 0. Then send `{"getMore": <id>, "collection": "orders", "$db": "shop"}` until it is.

## Several at once

`POST /v1/batch` runs up to 100 commands. With `transaction`, all are done or none, which needs a [replica set](transactions.md#turn-them-on):

```json
{ "$db": "shop", "transaction": true, "commands": [
  { "insert": "orders", "documents": [{ "item": "tea" }] },
  { "update": "stock", "updates": [{ "q": { "item": "tea" }, "u": { "$inc": { "left": -1 } } }] }
] }
```

## The JavaScript package

`@kalkidb/http` has the methods of MongoDB's driver and works in Cloudflare Workers, Node.js, Deno and Bun:

```js
import { connect } from "@kalkidb/http";

const orders = connect("https://db.example.com", env.KALKIDB_KEY).db("shop").collection("orders");
await orders.insertOne({ item: "tea", amount: 2 });
const newest = await orders.find().sort({ _id: -1 }).limit(20).toArray();
```

It isn't on npm yet: run `npm install && npm pack` in `packages/http` of the repository, and install the file that this makes.

## Levels

| Level | Allows |
| --- | --- |
| `read` | `find` `aggregate` `count` `distinct` `listCollections` `listIndexes` `explain` |
| `write` | also `insert` `update` `delete` `findAndModify` `bulkWrite`, transactions, and `create` for a plain collection |
| `manage` | also `collMod` `drop` `renameCollection` `createIndexes` `dropIndexes`, and capped collections |

A key may send 6,000 commands a minute and 32 at a time, and a command may take 30 seconds, unless you say otherwise. A key can end on a day, and can be limited to some addresses.

```js title="shell auth"
const key = db.adminCommand({ manageApiKeys: "create", label: "report", access: [{ db: "shop", level: "read" }], limits: { seconds: 10, minute: 600, once: 4 } })
db.adminCommand({ manageApiKeys: "list" })
db.adminCommand({ manageApiKeys: "renew", id: key.id })      // a new key; the old one ends at once
db.adminCommand({ manageApiKeys: "stop", id: key.id })
db.adminCommand({ manageApiKeys: "delete", id: key.id })
```

> [!WARNING]
> Never put a key into a page that a browser loads. Let the browser ask your own program, and that one the database. The server refuses requests from web pages.

## On a domain

`--http` listens on its own machine only, so put something with a certificate in front of it. With Caddy this is all:

```text
db.example.com {
  reverse_proxy localhost:30017
}
```

With nginx, add `client_max_body_size 24m;`. With a Cloudflare Tunnel, no port of your server is open: give the tunnel the service `http://localhost:30017`, and never the port of the dashboard. If keys are limited to addresses, start the server with `--httpProxy 127.0.0.1`, so that it believes the proxy where a request comes from.

## Status codes

| Status | Meaning |
| --- | --- |
| 200 | the command ran. Look at `ok` and `writeErrors` |
| 400, 413, 415 | it is wrong, larger than 24 MB, or neither JSON nor BSON |
| 401 | there is no such key, or it ended or was stopped |
| 403 | the key may not do this, or the request comes from a web page |
| 429 | the key has used up its limit. `Retry-After` says when to try again |
| 503 | the server is busy. Nothing was done, so try again |

`GET /v1/health` needs no key and says that the server is on.

## Programs for the Atlas Data API

MongoDB ended that service in September 2025. Its requests work here: replace `https://data.mongodb-api.com` by your own address, and the API key by one of yours.

## Not there yet

Change streams, sharded clusters and OAuth.
