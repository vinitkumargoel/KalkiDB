---
title: AWS Amplify and Lambda
seo: "MongoDB-compatible database for AWS Amplify | KalkiDB"
description: "Read and write a MongoDB-compatible database over HTTPS from an AWS Amplify app, an Amplify Gen 2 function or any AWS Lambda function."
group: Tools
order: 29
---

An app on AWS Amplify can query KalkiDB with the methods of MongoDB's driver. The package `@kalkidb/http` sends each query as an HTTPS request, so a function needs no database connection and no place in your server's network.

> [!NOTE]
> The code on this page ran in Next.js 16 and Node.js 22 on our own machine, against a real KalkiDB server. It has not been tried on AWS itself. There it runs on Node.js too, and the package needs only `fetch`. The commands for AWS are those of its documentation in December 2026.

There are two generations of Amplify today. Choose yours:

| You have | Your code runs in | Go to |
| --- | --- | --- |
| the new AWS Amplify, with a file `amplify.jsonc` and `aws amplifygen3` | the server code of your app | [an app on AWS Amplify](#use-it-in-an-app-on-aws-amplify) |
| Amplify Gen 2, with a folder `amplify/` and `npx ampx` | functions made with `defineFunction` | [an Amplify Gen 2 function](#use-it-in-an-amplify-gen-2-function) |
| neither | AWS Lambda | [a Lambda function](#use-it-in-any-aws-lambda-function) |

## Before you start

You need three things from the page [HTTP API](http-api.md):

1. The server [started with `--auth --http 30017`](http-api.md#turn-on-the-http-api), and [a key](http-api.md#make-a-key) that may read `orders` in `shop`.
2. [An HTTPS address](http-api.md#give-the-database-an-https-address) for it, here `https://db.example.com`.
3. [The JavaScript package](http-api.md#install-the-javascript-package) in your project. It isn't on npm yet, so commit the folder `vendor` for the build.

## Use it in an app on AWS Amplify

Store the address as a variable and the key as a secret. The key comes in through a pipe, so that it doesn't stand in the command. `read` waits for you to paste it:

```bash
aws amplifygen3 var set KALKIDB_URL https://db.example.com
read -rs KALKIDB_KEY
printf %s "$KALKIDB_KEY" | aws amplifygen3 var set KALKIDB_KEY --secret
```

This is for the environment `preview`. Add `--env production` for the other one. Your server code finds both in `process.env`. With Next.js:

```js title="app/api/orders/route.js"
import { connect } from "@kalkidb/http";

export async function GET() {
  const orders = connect(process.env.KALKIDB_URL, process.env.KALKIDB_KEY).db("shop").collection("orders");
  return Response.json(await orders.find().sort({ _id: -1 }).limit(20).toArray());
}
```

New values count from the next deployment:

```bash
aws amplifygen3 deploy
```

> [!WARNING]
> Don't begin these names with `NEXT_PUBLIC_`, `VITE_` or `PUBLIC_`: that sends them to every browser.

Adding orders and showing them in a page works as in the guide for [Next.js](vercel.md#use-the-database-in-a-route-handler).

## Use it in an Amplify Gen 2 function

A function is two small files and a line in `amplify/backend.ts`:

```ts title="amplify/functions/orders/resource.ts"
import { defineFunction, secret } from "@aws-amplify/backend";

export const orders = defineFunction({
  name: "orders",
  runtime: 22,
  timeoutSeconds: 30,
  environment: { KALKIDB_URL: "https://db.example.com", KALKIDB_KEY: secret("KALKIDB_KEY") },
});
```

```ts title="amplify/functions/orders/handler.ts"
import { env } from "$amplify/env/orders";
import { connect } from "@kalkidb/http";

export const handler = async () => {
  const orders = connect(env.KALKIDB_URL, env.KALKIDB_KEY).db("shop").collection("orders");
  const newest = await orders.find().sort({ _id: -1 }).limit(20).toArray();
  return { statusCode: 200, body: JSON.stringify(newest) };
};
```

```ts title="amplify/backend.ts"
import { defineBackend } from "@aws-amplify/backend";
import { orders } from "./functions/orders/resource";

defineBackend({ orders });
```

`runtime` matters: the package needs Node.js 20.19 or later, and Amplify takes an older one if you name none. Without `timeoutSeconds`, a function has 3 seconds.

Set the secret for your sandbox. For a deployed branch, it is in the Amplify console under **Hosting**, **Secrets**, **Manage secrets**:

```bash
npx ampx sandbox secret set KALKIDB_KEY
```

Then call the function in the way your app calls functions, such as a custom query of Amplify Data that only signed-in users may ask.

## Use it in any AWS Lambda function

Choose Node.js 22 or later, set `KALKIDB_URL` and `KALKIDB_KEY` as environment variables, and upload the function together with its `node_modules`:

```js title="index.mjs"
import { connect } from "@kalkidb/http";

export const handler = async () => {
  const orders = connect(process.env.KALKIDB_URL, process.env.KALKIDB_KEY).db("shop").collection("orders");
  const newest = await orders.find().sort({ _id: -1 }).limit(20).toArray();
  return { statusCode: 200, headers: { "Content-Type": "application/json" }, body: JSON.stringify(newest) };
};
```

A function URL without sign-in lets anyone call it. Whoever may see the function's settings in AWS can read its variables, so keep the key in AWS Secrets Manager if that is too many people.

## Make it faster

- **Run the function near the database.** The way between the two takes most of the time, so choose the AWS region that is nearest to your server.
- **Send several operations in one request** with [`batch`](http-api.md#do-many-operations-in-one-request).

## When it doesn't work

| What you see | Why |
| --- | --- |
| `the first argument is the address…` | `KALKIDB_URL` is not set in this environment, or was set after the deployment |
| `the second argument is a key…` | the same for `KALKIDB_KEY` |
| the function ends after 3 seconds | that is the usual limit of a Lambda function. Raise its timeout |
| a `NetworkError` | the function doesn't reach the address. Try `/v1/health` from outside your network. A function inside a VPC needs a way to the internet |
| a `MongoServerError` with code 13 | the key may not do this. Change its collections on the dashboard's page **API keys** |

**Next:** [all limits and status codes](http-api.md#limits), or [connect an AI agent](ai-agents.md) to the same data.
