---
title: Cloudflare Workers
seo: "MongoDB-compatible database for Cloudflare Workers | KalkiDB"
description: "Read and write a MongoDB-compatible database from a Cloudflare Worker over HTTPS, with a key that opens only the collections you choose."
group: Tools
order: 27
---

A Cloudflare Worker can query KalkiDB with the methods of MongoDB's driver. The package `@kalkidb/http` sends each query as an HTTPS request, so there is no connection to open, keep or close.

> [!NOTE]
> The Worker on this page ran in Cloudflare's own runtime, `workerd`, on our machine, against a real KalkiDB server. It has not been tried through a real tunnel yet.

## Before you start

You need three things from the page [HTTP API](http-api.md):

1. The server [started with `--auth --http 30017`](http-api.md#turn-on-the-http-api), and [a key](http-api.md#make-a-key) that may write to `orders` in `shop`.
2. [An HTTPS address](http-api.md#give-the-database-an-https-address) for it, here `https://db.example.com`. A Cloudflare Tunnel needs no open port.
3. [The JavaScript package](http-api.md#install-the-javascript-package) in your project. It isn't on npm yet.

## Write the Worker

`GET` lists the newest orders and `POST` adds one:

```jsonc title="wrangler.jsonc"
{
  "name": "shop",
  "main": "src/index.js",
  "compatibility_date": "2026-12-01",
  "vars": { "KALKIDB_URL": "https://db.example.com" }
}
```

```js title="src/index.js"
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

> [!WARNING]
> Anyone who knows a Worker's address can call it. Before you go live, let only your own users add orders.

## Try it on your machine

Put the key into the file `.dev.vars`, and keep that file out of git. `KALKIDB_URL` there takes the place of the one in `wrangler.jsonc`, so a local server will do:

```text title=".dev.vars"
KALKIDB_URL=http://localhost:30017
KALKIDB_KEY=paste the key here
```

```bash
npx wrangler dev
curl http://localhost:8787 -d '{"item": "tea", "amount": 2}'     # in a second terminal
curl http://localhost:8787
```

## Deploy it

The key is a secret of the Worker, not a variable in a file. Wrangler asks for it:

```bash
npx wrangler deploy
npx wrangler secret put KALKIDB_KEY
```

## Make it faster

- **Send several operations in one request** with [`batch`](http-api.md#do-many-operations-in-one-request). Each command is a request otherwise, and Cloudflare allows 50 for each call of a Worker on the Free plan and 10,000 on the paid one.
- **Run the Worker near the database.** The way between the two takes most of the time. If your server is in a cloud, name its region in `wrangler.jsonc`:

  ```jsonc
  "placement": { "region": "aws:us-east-1" }
  ```

## Put a second lock in front

With Cloudflare Access, strangers don't even reach the server. Under **Zero Trust**, make a **Service Token** and an application for the hostname, with a policy whose action is **Service Auth**. Then send both parts of the token with each request:

```js
connect(env.KALKIDB_URL, env.KALKIDB_KEY, {
  headers: { "CF-Access-Client-Id": env.ACCESS_ID, "CF-Access-Client-Secret": env.ACCESS_SECRET },
});
```

## When it doesn't work

| What you see | Why |
| --- | --- |
| `the second argument is a key…` | `KALKIDB_KEY` is not set. Run `npx wrangler secret put KALKIDB_KEY` |
| a `NetworkError` with status 403 | something before the database refuses it: Bot Fight Mode, Browser Integrity Check or Access |
| a `NetworkError` with status 502 or 530 | the tunnel is up but doesn't reach the server, or it is down |
| a `MongoServerError` with code 13 | the key may not do this. Change its collections on the dashboard's page **API keys** |

**Next:** [all limits and status codes](http-api.md#limits), or [connect an AI agent](ai-agents.md) to the same data.
