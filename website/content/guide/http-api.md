---
title: HTTP API
seo: "Database for Cloudflare Workers and Vercel | KalkiDB"
description: "A MongoDB-compatible HTTP API: send MongoDB's queries from Cloudflare Workers, Vercel Functions or AWS Amplify."
group: Tools
order: 26
---

KalkiDB, a MongoDB-compatible database, has an HTTP API built in, so Cloudflare Workers, Vercel Functions and AWS Amplify can send it MongoDB's queries as web requests with JSON. It is for serverless functions that can't keep a connection to a database open, and for anything else that sends web requests. Each program has a key, and each key opens only the collections that you choose. A program that can reach the database's port is better off with [a driver](connect.md).

The package `@kalkidb/http` is tested in Node.js, Deno, Bun and Cloudflare's runtime. It has not been tried on Vercel or AWS Amplify themselves: there your code runs on Node.js, and the package needs only `fetch`.

## Turn on the HTTP API and make a key

1. Start the server with `--auth` and `--http`. The usual port is 3000 above the database's:

   ```bash
   kalkidb --dbpath ./data --auth --http 30017
   ```

2. Open the dashboard at <http://localhost:28017>. The first time, [make the first user](dashboard.md#sign-in-and-make-the-first-user). Then open **API keys** and press **New key**. Or make one in the shell:

   ```js title="shell auth"
   db.adminCommand({
     manageApiKeys: "create",
     label: "shop worker",
     access: [{ db: "shop", level: "read" }, { db: "shop", coll: "orders", level: "write" }],
   }).key
   ```

3. Copy the key. It is shown once.

## Make your first request with curl

On the server's machine:

```bash
export KEY='paste the key here'
curl http://localhost:30017/v1/command -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
  -d '{"insert": "orders", "documents": [{"item": "tea", "amount": 2}], "$db": "shop"}'
curl http://localhost:30017/v1/command -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
  -d '{"find": "orders", "limit": 5, "$db": "shop"}'
```

The first answer has `"n": 1` and `"ok": 1`, the second the order in `cursor.firstBatch`.

## Give your functions an address

A function in a cloud can't reach `localhost`. The server has to have a public name with HTTPS, here `db.example.com`. Two ways:

- **Cloudflare Tunnel**, with no open port on your server. In Cloudflare's dashboard, create a tunnel under **Networking**, **Tunnels**, run the command that it shows on your server, and add a route of the kind **Published application** from `db.example.com` to `http://localhost:30017`. Bot Fight Mode and Browser Integrity Check of the domain can block programs.
- **A web server with a certificate** in front. With Caddy this is all:

  ```text
  db.example.com {
    reverse_proxy localhost:30017
  }
  ```

  With nginx, add `client_max_body_size 24m;`.

Point either one only at the port of `--http`, never at the dashboard (28017) or MCP (29017). Check it from another machine:

```bash
curl https://db.example.com/v1/health
```

The tests ran with Cloudflare's Worker runtime on one machine, not yet through a real tunnel.

## Install the JavaScript package

`@kalkidb/http` has the methods of MongoDB's driver. It isn't on npm yet. In a copy of KalkiDB's repository, make a file of it, then install that file in your project:

```bash
cd packages/http && npm install && npm pack
mkdir -p ~/my-app/vendor && cp kalkidb-http-*.tgz ~/my-app/vendor/
cd ~/my-app && npm install ./vendor/kalkidb-http-*.tgz
```

Commit the folder `vendor`, so that the build at your host finds the file. The package needs Node.js 20.19 or later.

## Use MongoDB queries from Cloudflare Workers

`wrangler.jsonc` holds the address:

```jsonc
{
  "name": "shop",
  "main": "src/index.js",
  "compatibility_date": "2026-12-01",
  "vars": { "KALKIDB_URL": "https://db.example.com" }
}
```

`src/index.js`:

```js title="worker"
import { connect } from "@kalkidb/http";

export default {
  async fetch(request, env) {
    const orders = connect(env.KALKIDB_URL, env.KALKIDB_KEY).db("shop").collection("orders");
    if (request.method === "POST") {
      // take only the fields you expect: the body comes from outside
      const { item, amount } = await request.json();
      if (typeof item !== "string" || !Number.isInteger(amount)) return new Response("item and amount are needed", { status: 400 });
      const { insertedId } = await orders.insertOne({ item, amount });
      return Response.json({ id: insertedId }, { status: 201 });
    }
    return Response.json(await orders.find().sort({ _id: -1 }).limit(20).toArray());
  },
};
```

The key is a secret of the Worker, not a variable in a file:

```bash
npx wrangler secret put KALKIDB_KEY
npx wrangler deploy
```

For local runs with `npx wrangler dev`, put `KALKIDB_KEY=…` into `.dev.vars`, and keep that file out of git.

## Use the database from Vercel Functions

With the Next.js App Router, save this as `app/api/orders/route.js`:

```js title="vercel"
import { connect } from "@kalkidb/http";

const database = () => connect(process.env.KALKIDB_URL, process.env.KALKIDB_KEY).db("shop");

export async function GET() {
  return Response.json(await database().collection("orders").find().sort({ _id: -1 }).limit(20).toArray());
}

export async function POST(request) {
  const { item, amount } = await request.json();
  if (typeof item !== "string" || !Number.isInteger(amount)) return new Response("item and amount are needed", { status: 400 });
  const { insertedId } = await database().collection("orders").insertOne({ item, amount });
  return Response.json({ id: insertedId }, { status: 201 });
}
```

Put `KALKIDB_URL` and `KALKIDB_KEY` into the project's **Environment Variables**, or add them in a terminal with `vercel env add KALKIDB_KEY`. Don't begin their names with `NEXT_PUBLIC_`: that sends them to the browser. Anyone who can call your route can use what it does, so let only your own users call the `POST`.

## Use it as an AWS Amplify database (Lambda function)

This is for Amplify Gen 2. A function is three small files. `amplify/functions/orders/resource.ts`:

```ts
import { defineFunction, secret } from "@aws-amplify/backend";

export const orders = defineFunction({
  name: "orders",
  runtime: 22,
  timeoutSeconds: 30,
  environment: { KALKIDB_URL: "https://db.example.com", KALKIDB_KEY: secret("KALKIDB_KEY") },
});
```

`amplify/functions/orders/handler.ts`:

```ts title="amplify"
import { connect } from "@kalkidb/http";

export const handler = async () => {
  const orders = connect(process.env.KALKIDB_URL!, process.env.KALKIDB_KEY!).db("shop").collection("orders");
  const newest = await orders.find().sort({ _id: -1 }).limit(20).toArray();
  return { statusCode: 200, body: JSON.stringify(newest) };
};
```

Add `orders` to `defineBackend` in `amplify/backend.ts`:

```ts
import { defineBackend } from "@aws-amplify/backend";
import { orders } from "./functions/orders/resource";

defineBackend({ orders });
```

Set the secret with `npx ampx sandbox secret set KALKIDB_KEY`, and for a deployed branch in the Amplify console under **Secrets**. Then call the function in the way your app calls functions, for example through a function URL.

## Do many operations in one request

Each command is a request of its own, and the way there and back takes most of the time. `batch` sends up to 100 at once. With `transaction`, all are done or none, which needs a [replica set](transactions.md#turn-them-on), if only of one member:

```js
const client = connect(env.KALKIDB_URL, env.KALKIDB_KEY);
const [order] = await client.batch((c) => [
  c.db("shop").collection("orders").insertOne({ item: "tea", amount: 1 }),
  c.db("shop").collection("stock").updateOne({ item: "tea" }, { $inc: { left: -1 } }),
], { transaction: true });
```

The key needs `write` on both collections. Don't `await` inside the function. When no answer comes, the package sends safe writes again if the server is a replica set; otherwise the error has `uncertain: true`, and you look before you repeat it.

## Call it from any language

`POST /v1/command` takes any [command](features.md) that the key allows, with the database in `$db`, and gives its reply. The JSON is extended JSON, as on the [command line](command-line.md#send-and-read-json).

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

When a result doesn't fit into one answer, `cursor.id` isn't 0. Then send `{"getMore": <id>, "collection": "orders", "$db": "shop"}` until it is. `POST /v1/batch` runs a list of commands:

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

A key may send 6,000 commands a minute and 32 at a time, and a command may take 30 seconds, unless you say otherwise. A key can end on a day, and can be limited to some addresses. Behind a tunnel or web server, start the server with `--httpProxy 127.0.0.1`, so that it believes the proxy where a request comes from.

```js title="shell auth"
const key = db.adminCommand({ manageApiKeys: "create", label: "report", access: [{ db: "shop", level: "read" }], limits: { seconds: 10, minute: 600, once: 4 } })
db.adminCommand({ manageApiKeys: "list" })
db.adminCommand({ manageApiKeys: "renew", id: key.id })      // a new key; the old one ends at once
db.adminCommand({ manageApiKeys: "stop", id: key.id })
db.adminCommand({ manageApiKeys: "delete", id: key.id })
```

## What is refused

- **Requests from web pages.** A browser can't use a key: everyone could read it. Let your page ask your function, and the function the database.
- **For every key:** deleting a database, users, settings, other databases than the ones it names, and change streams.
- **More than 24 MB** in one request.

| Status | Meaning |
| --- | --- |
| 200 | the command ran. Look at `ok` and `writeErrors` |
| 400, 413, 415 | it is wrong, too large, or neither JSON nor BSON |
| 401 | there is no such key, or it ended or was stopped |
| 403 | the key may not do this, or the request comes from a web page |
| 429 | the key has used up its limit. `Retry-After` says when to try again |
| 503 | the server is busy. Nothing was done, so try again |

`GET /v1/health` needs no key and says that the server is on. Not there yet: change streams, sharded clusters and OAuth.

## Move from the Atlas Data API

MongoDB ended that service in September 2025. Its requests work here: replace `https://data.mongodb-api.com` by your own address, and the API key by one of yours.

**Next:** [connect an AI agent](ai-agents.md), or [secure the server](security.md).
