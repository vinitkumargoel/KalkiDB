---
title: HTTP API
seo: "HTTP API for a MongoDB-compatible database | KalkiDB"
description: "Send MongoDB's queries as HTTPS requests from Cloudflare Workers, Vercel, AWS Amplify or any language. The HTTP API is part of the database."
group: Tools
order: 26
---

KalkiDB, a MongoDB-compatible database, answers HTTP requests itself: a program sends one of MongoDB's commands as JSON and gets the reply as JSON. It is for serverless functions, which often can't keep a database connection open, and for anything else that sends web requests. Each program has a key, and each key opens only the collections that you choose.

A program that runs near the server and can reach its database port is better off with [a driver](connect.md), which keeps its connections.

This page turns the API on, gives it an address and lists its rules. Each platform then has a page of its own:

| Your code runs on | Guide | What has been tried |
| --- | --- | --- |
| Cloudflare Workers | [Cloudflare Workers](cloudflare-workers.md) | tested in Cloudflare's own runtime on one machine, not through a real tunnel |
| Vercel | [Vercel and Next.js](vercel.md) | the guide's code ran in Next.js on our machine, not on Vercel |
| AWS Amplify, AWS Lambda | [AWS Amplify](aws-amplify.md) | the guide's code ran in Node.js on our machine, not on AWS |
| Node.js, Deno, Bun | [the JavaScript package](#install-the-javascript-package) | tested in all three |
| anything else | [any language](#call-it-from-any-language) | needs only a web request |

## Turn on the HTTP API

Start the server with `--auth`, which makes everyone sign in, and `--http`. The usual port is 3000 above the database's:

```bash
kalkidb --dbpath ./data --auth --http 30017
```

A port alone listens on this machine only, which is right for a first try and for a [tunnel](#give-the-database-an-https-address).

## Make a key

In the dashboard at <http://localhost:28017>, open **API keys** and press **New key**. The first time, [make the first user](dashboard.md#sign-in-and-make-the-first-user). Choose the collections, and for each whether the key may read, write or manage. Copy the key: it is shown once.

Or make it in the shell:

```js title="shell auth"
db.adminCommand({
  manageApiKeys: "create",
  label: "shop functions",
  access: [{ db: "shop", level: "read" }, { db: "shop", coll: "orders", level: "write" }],
}).key
```

This key reads everything in `shop` and writes only to `orders`.

> [!WARNING]
> Whoever has the key can do what it may do. Keep it in your platform's secrets, never in the code or in a page that a browser loads.

## Make your first request with curl

On the server's machine:

```bash
export KALKIDB_KEY='paste the key here'
curl http://localhost:30017/v1/command -H "Authorization: Bearer $KALKIDB_KEY" -H "Content-Type: application/json" \
  -d '{"insert": "orders", "documents": [{"item": "tea", "amount": 2}], "$db": "shop"}'
curl http://localhost:30017/v1/command -H "Authorization: Bearer $KALKIDB_KEY" -H "Content-Type: application/json" \
  -d '{"find": "orders", "limit": 5, "$db": "shop"}'
```

The first answer has `"n": 1` and `"ok": 1`. The second has the order in `cursor.firstBatch`.

## Give the database an HTTPS address

A function in a cloud can't reach your `localhost`. It needs a name with HTTPS, here `db.example.com`. There are two ways, and with both, only the port of `--http` is passed on. Never pass on the dashboard (28017) or MCP (29017).

### With a Cloudflare Tunnel

No port of your server is open, and Cloudflare looks after the certificate. The domain has to use Cloudflare. It works for functions on every platform, not only for Workers.

1. In Cloudflare's dashboard, open **Networking**, **Tunnels** and press **Create Tunnel**.
2. Run the commands that it shows on your server.
3. In the tunnel, under **Routes**, press **Add route** and choose **Published application**. The hostname is `db` of your domain, and the service URL is `http://localhost:30017`.

Two settings of the domain can keep programs out: **Bot Fight Mode** and **Browser Integrity Check**. Turn them off for this name if requests are refused.

### With a web server

With Caddy, which gets the certificate by itself, this is the whole file:

```text
db.example.com {
  reverse_proxy localhost:30017
}
```

With nginx, also set `client_max_body_size 24m;`, because it refuses larger requests than 1 MB otherwise.

### Check the address

From another machine:

```bash
curl https://db.example.com/v1/health
```

This needs no key. It says that the server is on, and whether a write that arrives twice is done once.

## Install the JavaScript package

`@kalkidb/http` has the methods of MongoDB's driver, with types for TypeScript. It isn't on npm yet. In a copy of KalkiDB's repository, make a file of it, then install that file in your project:

```bash
cd packages/http && npm install && npm pack
mkdir -p ~/my-app/vendor && cp kalkidb-http-*.tgz ~/my-app/vendor/
cd ~/my-app && npm install ./vendor/kalkidb-http-*.tgz
```

Commit the folder `vendor`, so that the build at your host finds the file. In Node.js it needs version 20.19 or later.

```js title="app.js"
import { connect } from "@kalkidb/http";

const db = connect("https://db.example.com", process.env.KALKIDB_KEY).db("shop");
await db.collection("orders").insertOne({ item: "tea", amount: 2 });
const orders = await db.collection("orders").find({ amount: { $gt: 1 } }).limit(20).toArray();
```

`connect` opens nothing, so call it in each request or once for all. There is nothing to close.

## Do many operations in one request

Each command is a request of its own, and the way there and back takes most of the time. `batch` sends up to 100 commands at once. With `transaction`, all are done or none, which needs a [replica set](transactions.md#turn-them-on), if only of one member:

```js
const client = connect("https://db.example.com", process.env.KALKIDB_KEY);
const [order] = await client.batch((c) => [
  c.db("shop").collection("orders").insertOne({ item: "tea", amount: 1 }),
  c.db("shop").collection("stock").updateOne({ item: "tea" }, { $inc: { left: -1 } }),
], { transaction: true });
```

The key needs `write` on both collections. Don't `await` inside the function.

## When no answer comes

A connection can break after the database has done its work. What the package does then:

| Operation | On a replica set | On a single server |
| --- | --- | --- |
| reads | sent again | sent again |
| writes that change one document each | sent again, and done once | an error |
| other writes, and transactions | an error | an error |

It tries twice more. The error is a `NetworkError`. If its `uncertain` is `true`, the write may have been done, so look before you repeat it. An error from the database itself is a `MongoServerError` with MongoDB's `code`, such as 11000 for a value that is there already.

## Call it from any language

`POST /v1/command` takes any [command](features.md) that the key allows, with the database in `$db`. The JSON is extended JSON, as on the [command line](command-line.md#send-and-read-json).

```python tab="Python"
import os, requests

def run(command):
    r = requests.post("https://db.example.com/v1/command", json=command,
                      headers={"Authorization": "Bearer " + os.environ["KALKIDB_KEY"]}, timeout=60).json()
    if not r["ok"] or r.get("writeErrors"):
        raise RuntimeError(r)
    return r

orders = run({"find": "orders", "filter": {"item": "tea"}, "$db": "shop"})["cursor"]["firstBatch"]
```

```go tab="Go"
body, _ := json.Marshal(map[string]any{"find": "orders", "filter": map[string]any{"item": "tea"}, "$db": "shop"})
req, _ := http.NewRequest("POST", "https://db.example.com/v1/command", bytes.NewReader(body))
req.Header.Set("Authorization", "Bearer "+os.Getenv("KALKIDB_KEY"))
req.Header.Set("Content-Type", "application/json")
res, err := http.DefaultClient.Do(req)
```

```php tab="PHP"
$c = curl_init("https://db.example.com/v1/command");
curl_setopt_array($c, [
  CURLOPT_RETURNTRANSFER => true,
  CURLOPT_HTTPHEADER => ["Content-Type: application/json", "Authorization: Bearer " . getenv("KALKIDB_KEY")],
  // (object)[] because an empty [] becomes a list
  CURLOPT_POSTFIELDS => json_encode(["find" => "orders", "filter" => (object)[], "\$db" => "shop"]),
]);
$orders = json_decode(curl_exec($c), true)["cursor"]["firstBatch"];
```

- **A long result** comes in parts. While `cursor.id` in the answer isn't 0, send `{"getMore": <id>, "collection": "orders", "$db": "shop"}`.
- **A write can be "ok" and still have `writeErrors`,** as with MongoDB. Look at both.

`POST /v1/batch` runs a list of commands. The answer has the reply of each in `results`:

```json title="batch"
{ "$db": "shop", "transaction": true, "commands": [
  { "insert": "orders", "documents": [{ "item": "tea" }] },
  { "update": "stock", "updates": [{ "q": { "item": "tea" }, "u": { "$inc": { "left": -1 } } }] }
] }
```

## What a key may do

| Level | Allows |
| --- | --- |
| `read` | `find` `aggregate` `count` `distinct` `listCollections` `listIndexes` `explain` |
| `write` | also `insert` `update` `delete` `findAndModify` `bulkWrite`, transactions, and `create` for a plain collection |
| `manage` | also `collMod` `drop` `renameCollection` `createIndexes` `dropIndexes`, and capped collections |

No key may delete a database, change users or settings, or open databases that it doesn't name.

A key can also end on a day, have other limits, and work only from some addresses:

```js title="shell auth"
const key = db.adminCommand({ manageApiKeys: "create", label: "report", access: [{ db: "shop", level: "read" }], limits: { seconds: 10, minute: 600, once: 4 } })
db.adminCommand({ manageApiKeys: "list" })
db.adminCommand({ manageApiKeys: "renew", id: key.id })      // a new key; the old one ends at once
db.adminCommand({ manageApiKeys: "stop", id: key.id })
db.adminCommand({ manageApiKeys: "delete", id: key.id })
```

If you limit addresses behind a tunnel or web server, start the server with `--httpProxy 127.0.0.1`, so that it believes the proxy where a request comes from. Functions share their platform's addresses with other customers, so this keeps few out there.

## Limits

| What | Limit |
| --- | --- |
| time for a command | 30 seconds, up to 120 for a key that says so |
| commands of a key | 6,000 a minute and 32 at a time, unless you say otherwise |
| one request | 24 MB, and 100 commands in a batch |
| requests from web pages | refused: everyone could read the key |
| not there yet | change streams, [sharded clusters](sharding.md) and OAuth |

## Status codes

| Status | Meaning |
| --- | --- |
| 200 | the command ran. Look at `ok` and `writeErrors` |
| 400, 413, 415 | it is wrong, too large, or neither JSON nor BSON |
| 401 | there is no such key, or it ended |
| 403 | the key was stopped, may not do this or not from this address, or the request comes from a web page |
| 429 | the key has used up its limit. `Retry-After` says when to try again |
| 503 | the server is busy. Nothing was done, so try again |

## Move from the Atlas Data API

MongoDB ended that service on 30 September 2025. Programs that were written for it can go on: replace `https://data.mongodb-api.com` by your own address, and the API key by one of yours. All nine actions work, from `findOne` to `aggregate`. This was made from MongoDB's published description, because the service itself is gone.

**Next:** [Cloudflare Workers](cloudflare-workers.md), [Vercel and Next.js](vercel.md) or [AWS Amplify](aws-amplify.md).
