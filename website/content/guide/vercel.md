---
title: Vercel and Next.js
seo: "MongoDB-compatible database for Vercel and Next.js | KalkiDB"
description: "Read and write a MongoDB-compatible database from Next.js on Vercel over HTTPS: route handlers, server components and environment variables."
group: Tools
order: 28
---

A Next.js app on Vercel can query KalkiDB with the methods of MongoDB's driver. The package `@kalkidb/http` sends each query as an HTTPS request, so functions that start and stop leave no database connections behind.

> [!NOTE]
> The code on this page ran in Next.js 16 on our own machine, against a real KalkiDB server. It has not been tried on Vercel itself. There it runs on Node.js too, and the package needs only `fetch`.

## Before you start

You need three things from the page [HTTP API](http-api.md):

1. The server [started with `--auth --http 30017`](http-api.md#turn-on-the-http-api), and [a key](http-api.md#make-a-key) that may write to `orders` in `shop`.
2. [An HTTPS address](http-api.md#give-the-database-an-https-address) for it, here `https://db.example.com`.
3. [The JavaScript package](http-api.md#install-the-javascript-package) in your project. It isn't on npm yet, so commit the folder `vendor` for Vercel's build.

## Set the address and the key

```bash
vercel env add KALKIDB_URL
vercel env add KALKIDB_KEY
```

The command asks for the value and for which environments it is. You can also add both in the project's settings, under **Environment Variables**. New values count from the next deployment.

For `next dev`, put them into `.env.local`, and keep that file out of git. A local server will do there:

```text title=".env.local"
KALKIDB_URL=http://localhost:30017
KALKIDB_KEY=paste the key here
```

> [!WARNING]
> Don't begin these names with `NEXT_PUBLIC_`: that sends them to every browser.

## Use the database in a route handler

```js title="lib/database.js"
import { connect } from "@kalkidb/http";

export const database = () => connect(process.env.KALKIDB_URL, process.env.KALKIDB_KEY).db("shop");
```

```js title="app/api/orders/route.js"
import { database } from "../../../lib/database";

export async function GET() {
  return Response.json(await database().collection("orders").find().sort({ _id: -1 }).limit(20).toArray());
}

export async function POST(request) {
  // take only the fields you expect: the body comes from outside
  const { item, amount } = await request.json();
  if (typeof item !== "string" || !Number.isInteger(amount)) return new Response("item and amount are needed", { status: 400 });
  const { insertedId } = await database().collection("orders").insertOne({ item, amount });
  return Response.json({ id: insertedId }, { status: 201 });
}
```

Anyone who can call the route can use what it does, so let only your own users call `POST`.

Try it with `npx next dev`:

```bash
curl http://localhost:3000/api/orders -d '{"item": "tea", "amount": 2}'
curl http://localhost:3000/api/orders
```

## Show data in a server component

A server component can ask the database directly. `connection()` makes Next.js do that for each visit. Without it, the build would keep the orders of that moment in the page:

```jsx title="app/orders/page.jsx"
import { connection } from "next/server";
import { database } from "../../lib/database";

export default async function Orders() {
  await connection();
  const orders = await database().collection("orders").find().sort({ _id: -1 }).limit(20).toArray();
  return <ul>{orders.map((order) => <li key={String(order._id)}>{order.item}: {order.amount}</li>)}</ul>;
}
```

In components for the browser (`"use client"`), call your route instead. The database refuses requests from web pages, because everyone could read the key.

## Make it faster

- **Run the function near the database.** The way between the two takes most of the time. Vercel uses the region `iad1`, Washington, unless you choose another one:

  ```json title="vercel.json"
  { "regions": ["fra1"] }
  ```

- **Send several operations in one request** with [`batch`](http-api.md#do-many-operations-in-one-request).

## When it doesn't work

| What you see | Why |
| --- | --- |
| `the first argument is the address…` | `KALKIDB_URL` is not set for this environment, or was set after the deployment |
| `the second argument is a key…` | the same for `KALKIDB_KEY` |
| a `NetworkError` | the function doesn't reach the address. Try `/v1/health` from outside your network |
| a `MongoServerError` with code 13 | the key may not do this. Change its collections on the dashboard's page **API keys** |

**Next:** [all limits and status codes](http-api.md#limits), or [connect an AI agent](ai-agents.md) to the same data.
