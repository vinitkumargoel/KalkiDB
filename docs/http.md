# Over HTTP, from Cloudflare Workers and elsewhere

Programs that can't keep a connection to a database, such as a Cloudflare Worker, can use KalkiDB with ordinary web requests, through your own domain. Each program has a
key, and each key opens only the collections you choose.

```js
import { connect } from "@kalkidb/http";

const orders = connect("https://db.example.com", env.KALKIDB_KEY).db("shop").collection("orders");
await orders.insertOne({ item: "tea", amount: 2 });
const newest = await orders.find().sort({ _id: -1 }).limit(20).toArray();
```

A program on a server that can reach the database's port is better off with MongoDB's own driver, which keeps its connections.

## Start it

1. Start the server with `--auth` and `--http`. By convention the port is 3000 above the database's:

   ```bash
   kalkidb --auth --http 30017
   ```

   This listens on the same machine only, which is all that a tunnel needs.
2. Open the dashboard's page **API keys** and press **New key**. Choose which collections it may use, and whether it may read, write, or also create and drop collections and indexes.
3. Copy the key, which the page shows once, and try it:

   ```bash
   curl http://localhost:30017/v1/command -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
     -d '{"find": "orders", "limit": 5, "$db": "shop"}'
   ```

Start the server as a [replica set](docker.md#transactions-and-change-streams), if only of one member, when you want **safe retries**: when an answer gets lost on the way, the
package then sends the write again, and the server does it once. Without that, you get an error that says that the write may or may not have been done. Transactions need it too.

## A domain through a Cloudflare Tunnel

The program `cloudflared` runs beside the database and connects to Cloudflare from the inside. No port of your server is open, and Cloudflare looks after the
certificate. You need a domain that uses Cloudflare. The names of the menus are those of December 2026.

1. In Cloudflare's dashboard, open **Networking › Tunnels** and press **Create Tunnel**. Name it.
2. Run the command that it shows on your server, or [use Compose](#with-docker-compose).
3. In the tunnel, under **Routes**, press **Add route** and choose **Published application**. The hostname is, for example, `db` of your domain, and the service URL is
   `http://localhost:30017`.
4. Try it from another machine:

   ```bash
   curl https://db.example.com/v1/health
   ```

**Give the tunnel the port of `--http` only**, never the dashboard's (28017) or the one for AI agents (29017).

Three settings of the domain can stop programs before they reach the database:

- **Bot Fight Mode** (Security) takes programs for bots. On the Free plan it can only be turned off for the whole domain. If you need it, use another domain for the database.
- **Browser Integrity Check** refuses some programs. Turn it off for this hostname with a configuration rule.
- **Caching** needs nothing: Cloudflare doesn't keep answers to these requests.

Cloudflare gives up on a command after about two minutes, and takes requests of up to 100 MB on its Free and Pro plans. The server's own limits are lower.

### With Docker Compose

Put [compose.yaml](../docker/compose.yaml) and [compose.cloudflare.yaml](../docker/compose.cloudflare.yaml) into one directory, with the password file that [docker.md](docker.md#start-it) describes.
The image `0.1.1` has no `--http` yet, so build one from this repository first: `docker build -t kalkidb:local .`

Copy the tunnel's token, the long text after `--token` in the command that Cloudflare shows, into the file `cloudflare-token`. Then:

```bash
sudo chown 65532 cloudflare-token && sudo chmod 400 cloudflare-token
docker compose -f compose.yaml -f compose.cloudflare.yaml up -d --wait
```

Here the service URL of the route is `http://kalkidb:30017`, because `cloudflared` is in a container of its own.

### A second lock

With Cloudflare Access, strangers don't even reach the server:

1. In **Zero Trust › Access controls › Service credentials › Service Tokens**, press **Create Service Token**. Copy both of its parts.
2. Add a self-hosted application for the hostname, with a policy whose action is **Service Auth** and which includes that token. With another action, Cloudflare asks for a
   sign-in in a browser.
3. Send both parts with each request:

   ```js
   connect(url, key, { headers: { "CF-Access-Client-Id": env.ACCESS_ID, "CF-Access-Client-Secret": env.ACCESS_SECRET } })
   ```

## In a Cloudflare Worker

[packages/http/example](../packages/http/example) is a whole Worker, which lists and adds orders. The package isn't on npm yet, so the example takes it from this repository:

```bash
cd packages/http && npm install
cd example && npm install       # then write your address into wrangler.jsonc
npx wrangler secret put KALKIDB_KEY
npx wrangler deploy
```

- **The key is a secret.** Whoever has it can do what it may do. Never put it into the code or into a page that a browser loads: let the browser ask your Worker, and the Worker
  the database. The server refuses requests from web pages for this reason.
- **Each command is one request**, and a Worker may send 50 for each of its own on the Free plan and 10,000 on the paid one. So prefer one `insertMany` to many `insertOne`.
  A long result takes a request for each part of it.
- **The way to the database takes most of the time.** `/time` in the example measures it. Cloudflare can run a Worker [near your server](https://developers.cloudflare.com/workers/configuration/placement/),
  which helps when it sends several commands one after another.

[The package's own page](../packages/http/README.md) has the rest.

## Without Cloudflare

Any web server that passes requests on will do. It needs a certificate, and must take the port of `--http` as its target. With Caddy, this is all:

```
db.example.com {
  reverse_proxy localhost:30017
}
```

## From any language

`POST /v1/command` takes a command of [MongoDB's](https://www.mongodb.com/docs/manual/reference/command/), with the database in `$db`, and gives its reply.

| | |
| --- | --- |
| `Authorization` | `Bearer` and the key |
| `Content-Type` | `application/json` for [Extended JSON](https://www.mongodb.com/docs/manual/reference/mongodb-extended-json/), or `application/bson` |
| `Accept` | the same two, if the answer shall be in the other one |

The answer has `"ok": 1`, or `"ok": 0` with `errmsg` and `code`. As with MongoDB, a write can be "ok" and still have `writeErrors`. Plain JSON numbers are fine; other types look like
`{"$oid": "..."}` and `{"$date": "..."}`. For more results than fit into one answer, send `{"getMore": <cursor.id>, "collection": "orders", "$db": "shop"}`, until the `id` is 0.

| Status | Meaning |
| --- | --- |
| 200 | the command ran; look at `writeErrors` |
| 400, 413, 415 | it is wrong, too large (24 MB), or neither JSON nor BSON |
| 401 | there is no such key, or it ended or was stopped |
| 403 | the key may not do this, or the request comes from a web page |
| 429 | the key has used up its limit. `Retry-After` says when to try again |
| 503 | the server is busy. Nothing was done; try again |

`GET /v1/health` needs no key. It says that the server is on, and whether writes that are sent twice are done once.

## What a key may do

| It may | Commands |
| --- | --- |
| Read | `find`, `aggregate`, `count`, `distinct`, `listCollections`, `listIndexes`, `explain` |
| Read and write | also `insert`, `update`, `delete`, `findAndModify`, `bulkWrite`, transactions, and `create` for a plain collection |
| Manage collections | also `collMod`, `drop`, `createIndexes`, `dropIndexes` |

Everything else is refused for every key: users, settings, other databases, change streams. A role in the database limits each key as well.

- **Limits:** a command may take 30 seconds, and a key may send 6,000 commands a minute and 32 at a time, unless you say otherwise. The page changes these at any time.
- **End:** a key can end on a day. **Stop** closes it at once and can be undone, and a **new key** in its place ends the old one.
- **Addresses:** a key can be limited to some addresses. Behind a tunnel or web server, all requests come from that one, so name it with `--httpProxy 127.0.0.1`: then the server
  believes its header `X-Forwarded-For`, and nobody else's. Workers share Cloudflare's addresses with everyone's Workers, so for them this limit keeps few out.
- The server stores a fingerprint of each key, never the key. It has 256 random bits, so there is nothing to guess.

## Not yet

Change streams, sharded clusters (`--shardsvr`, `--configsvr`, `--configdb`), several commands in one request, and OAuth. The door has been tested with Cloudflare's Worker runtime on one machine, but
not yet through a real tunnel.
