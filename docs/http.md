# Over HTTP, from Cloudflare Workers and elsewhere

Programs that can't keep a connection to a database, such as a Cloudflare Worker, can use KalkiDB with ordinary web requests, through your own domain. Each program has a
key, and each key opens only the collections you choose.

```js
import { connect } from "@kalkidb/http";

const orders = connect("https://db.example.com", env.KALKIDB_KEY).db("shop").collection("orders");
await orders.insertOne({ item: "tea", amount: 2 });
const newest = await orders.find().sort({ _id: -1 }).limit(20).toArray();
```

It is meant for any program that can send a web request, in any language: [examples in Python, Go and PHP](#from-any-language) are below. A program on a server that can reach the database's port is better off with MongoDB's own driver, which keeps its connections.

## Start it

1. Start the server with `--auth` and `--http`. By convention the port is 3000 above the database's:

   ```bash
   kalkidb --auth --http 30017
   ```

   This listens on the same machine only, which is all that a tunnel needs. For other machines, write `--http 0.0.0.0:30017`, and use a certificate: with
   `--tlsMode requireTLS --tlsCertificateKeyFile server.pem --tlsCAFile ca.pem --tlsAllowConnectionsWithoutCertificates`, this port takes `https` as well as the database's own.
2. Open the dashboard's page **API keys** and press **New key**. Choose which collections it may use, and whether it may read, write, or also create and drop collections and indexes.
3. Copy the key, which the page shows once, and try it:

   ```bash
   curl http://localhost:30017/v1/command -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
     -d '{"find": "orders", "limit": 5, "$db": "shop"}'
   ```

Without the dashboard, for example in a script, any of MongoDB's drivers or `mongosh` can [make keys](#keys-from-a-script) too.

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

**Give the tunnel the port of `--http` only,** unless you need more: [tunnels.md](tunnels.md) says what belongs before the dashboard, AI agents and the other services. Make the [first user](tunnels.md#make-the-first-user-before-the-tunnel) before the tunnel runs.

Three settings of the domain can stop programs before they reach the database:

- **Bot Fight Mode** (Security) takes programs for bots. On the Free plan it can only be turned off for the whole domain. If you need it, use another domain for the database.
- **Browser Integrity Check** refuses some programs. Turn it off for this hostname with a configuration rule.
- **Caching** needs nothing: Cloudflare doesn't keep answers to these requests.

Cloudflare gives up on a command after about two minutes, and takes requests of up to 100 MB on its Free and Pro plans. The server's own limits are lower.

### With Docker Compose

Put [compose.yaml](../docker/compose.yaml) and [compose.cloudflare.yaml](../docker/compose.cloudflare.yaml) into one directory, with the password file that [docker.md](docker.md#start-it) describes. The image has to be newer than 0.1.71, which does not know all options in them and does not start.

Copy the tunnel's token, the long text after `--token` in the command that Cloudflare shows, into the file `cloudflare-token`. Then:

```bash
sudo chown 65532 cloudflare-token && sudo chmod 400 cloudflare-token
docker compose -f compose.yaml -f compose.cloudflare.yaml up -d --wait
```

Here the service URL of the route is `http://kalkidb:30017`, because `cloudflared` is in a container of its own. The [other services](tunnels.md#cloudflare-tunnel) are open to the tunnel's network too, and nobody outside reaches one that has no route.

### A second lock

With Cloudflare Access, strangers don't even reach the server:

1. In **Zero Trust › Access controls › Service credentials › Service Tokens**, press **Create Service Token**. Copy both of its parts.
2. Add a self-hosted application for the hostname, with a policy whose action is **Service Auth** and which includes that token. With another action, Cloudflare asks for a
   sign-in in a browser.
3. Send both parts with each request:

   ```js
   connect(url, key, { headers: { "CF-Access-Client-Id": env.ACCESS_ID, "CF-Access-Client-Secret": env.ACCESS_SECRET } })
   ```

## The JavaScript package

It works in Cloudflare Workers, Node.js, Deno and Bun. It isn't on npm yet, so make a file of it in this repository, and install that in your own project:

```bash
cd packages/http && npm install && npm pack        # makes kalkidb-http-<version>.tgz
cd ~/my-project && npm install ~/KalkiDB/packages/http/kalkidb-http-*.tgz
```

Copy the file into your project if others build it too. [The package's own page](../packages/http/README.md) tells its options and errors.

### In a Cloudflare Worker

[packages/http/example](../packages/http/example) is a whole Worker, which lists and adds orders:

```bash
cd packages/http && npm install
cd example && npm install       # then write your address into wrangler.jsonc
npx wrangler secret put KALKIDB_KEY
npx wrangler deploy
```

- **The key is a secret.** Whoever has it can do what it may do. Never put it into the code or into a page that a browser loads: let the browser ask your Worker, and the Worker
  the database. The server refuses requests from web pages for this reason.
- **Several operations can go in one request**, which saves the way there and back for each. With `transaction: true`, either all of them are done or none, for which the server has
  to be a [replica set](docker.md#transactions-and-change-streams):

  ```js
  const client = connect("https://db.example.com", env.KALKIDB_KEY);
  const [order] = await client.batch((c) => [
    c.db("shop").collection("orders").insertOne({ item: "tea" }),
    c.db("shop").collection("stock").updateOne({ item: "tea" }, { $inc: { left: -1 } }),
  ], { transaction: true });
  ```
- **Otherwise each command is one request**, and a Worker may send 50 for each of its own on the Free plan and 10,000 on the paid one. So also prefer one `insertMany` to many `insertOne`.
  A long result takes a request for each part of it.
- **The way to the database takes most of the time.** `/time` in the example measures it. Cloudflare can run a Worker [near your server](https://developers.cloudflare.com/workers/configuration/placement/),
  which helps when it sends several commands one after another.

### Without a public address

With [Workers VPC](https://developers.cloudflare.com/workers-vpc/), your Workers reach the database through the tunnel, and nobody else has an address to try. In December 2026 it was in beta and
free, so it may change. The tunnel needs no route for it. With the tunnel's id, which its page shows:

```bash
npx wrangler vpc service create kalkidb --type http --tunnel-id <id> --hostname localhost --http-port 30017
```

With Compose, the hostname is `kalkidb`. Put the id that this prints into `wrangler.jsonc`:

```jsonc
"vpc_services": [{ "binding": "DATABASE", "service_id": "<id>", "remote": true }]
```

Then send the requests through it. The address only has to look like one, and the key is needed as before:

```js
connect("http://kalkidb", env.KALKIDB_KEY, { fetch: (url, init) => env.DATABASE.fetch(url, init) })
```

## Without Cloudflare

Any web server that passes requests on will do. It needs a certificate, and must take the port of `--http` as its target. With Caddy, this is all:

```
db.example.com {
  reverse_proxy localhost:30017
}
```

nginx refuses requests over 1 MB unless you allow more: `client_max_body_size 24m;`.

## From any language

`POST /v1/command` takes a command of [MongoDB's](https://www.mongodb.com/docs/manual/reference/command/), with the database in `$db`, and gives its reply.

| | |
| --- | --- |
| `Authorization` | `Bearer` and the key |
| `Content-Type` | `application/json` for [Extended JSON](https://www.mongodb.com/docs/manual/reference/mongodb-extended-json/), or `application/bson` |
| `Accept` | the same two, if the answer shall be in the other one |

The answer has `"ok": 1`, or `"ok": 0` with `errmsg` and `code`. As with MongoDB, a write can be "ok" and still have `writeErrors`. Plain JSON numbers are fine; other types look like
`{"$oid": "..."}` and `{"$date": "..."}`. For more results than fit into one answer, send `{"getMore": <cursor.id>, "collection": "orders", "$db": "shop"}`, until the `id` is 0.

With Python:

```python
import os, requests

def run(command):
    r = requests.post("https://db.example.com/v1/command", json=command, headers={"Authorization": "Bearer " + os.environ["KALKIDB_KEY"]}, timeout=60).json()
    if not r["ok"] or r.get("writeErrors"):
        raise RuntimeError(r)
    return r

orders = run({"find": "orders", "filter": {"item": "tea"}, "$db": "shop"})["cursor"]["firstBatch"]
```

With Go:

```go
body, _ := json.Marshal(map[string]any{"find": "orders", "filter": map[string]any{"item": "tea"}, "$db": "shop"})
req, _ := http.NewRequest("POST", "https://db.example.com/v1/command", bytes.NewReader(body))
req.Header.Set("Authorization", "Bearer "+os.Getenv("KALKIDB_KEY"))
req.Header.Set("Content-Type", "application/json")
res, err := http.DefaultClient.Do(req)
```

With PHP, where an empty filter has to be `(object)[]`, because `[]` becomes a list:

```php
$c = curl_init("https://db.example.com/v1/command");
curl_setopt_array($c, [CURLOPT_RETURNTRANSFER => true, CURLOPT_HTTPHEADER => ["Content-Type: application/json", "Authorization: Bearer " . getenv("KALKIDB_KEY")],
  CURLOPT_POSTFIELDS => json_encode(["find" => "orders", "filter" => (object)[], "\$db" => "shop"])]);
$orders = json_decode(curl_exec($c), true)["cursor"]["firstBatch"];
```

- **The order of fields** in JSON doesn't matter for the command itself, so languages that sort them are fine. It does in a `sort` by several fields and in the key of an index: there, use
  something that keeps the order, such as a struct in Go. In BSON the command has to be the first field.
- **Numbers:** `5` is stored as an integer and `5.0` as a double. A small `long` comes back as `5` and would be stored as an `int` when you send it back; `{"$numberLong": "5"}` keeps it one.
  Languages with types should read a stored double as a float: 5.0 comes back as `5.0`.
- **Dates** may have any number of digits of a second. One without a time zone is taken as UTC.

| Status | Meaning |
| --- | --- |
| 200 | the command ran; look at `writeErrors` |
| 400, 413, 415 | it is wrong, too large (24 MB), or neither JSON nor BSON |
| 401 | there is no such key, or it ended or was stopped |
| 403 | the key may not do this, or the request comes from a web page |
| 429 | the key has used up its limit, or all the cursors it may have are in use. `Retry-After` says when to try again |
| 503 | the server is busy. Nothing was done; try again |

`GET /v1/health` needs no key. It says that the server is on, and whether writes that are sent twice are done once.

### Several commands at once

`POST /v1/batch` runs up to 100 commands one after another. `$db` is for those that name none:

```json
{ "$db": "shop", "transaction": true, "commands": [
  { "insert": "orders", "documents": [{ "item": "tea" }] },
  { "update": "stock", "updates": [{ "q": { "item": "tea" }, "u": { "$inc": { "left": -1 } } }] }
] }
```

The answer has the reply of each in `results`.

- **Without `transaction`**, the commands stop after the first that failed or has `writeErrors`, whose reply is then the last. With `"ordered": false` the others run too. The status is 200 either way.
- **With `transaction`**, a command that fails undoes all. The answer is then that error, with the command's place in `failed`, counted from 0. A transaction that comes into conflict with
  another one runs again by itself, up to ten times. Its commands can't be `count` or `getMore`, as in every transaction, and their results have to fit into one answer.
- `readConcern` and `writeConcern` beside `commands` are for the transaction.
- All commands together have the time that the key allows for one, and each counts towards its commands a minute. Their replies can have 32 MB together.

### From the Atlas Data API

MongoDB ended its Atlas Data API on 30 September 2025. Programs that were written for it can go on with KalkiDB: replace `https://data.mongodb-api.com` by your own address, and the
API key by one of the dashboard's.

```bash
curl https://db.example.com/app/data-abcde/endpoint/data/v1/action/findOne -H "apiKey: $KEY" -H "Content-Type: application/json" \
  -d '{"dataSource": "Cluster0", "database": "shop", "collection": "orders", "filter": {"item": "tea"}}'
```

There are `findOne`, `find`, `insertOne`, `insertMany`, `updateOne`, `updateMany`, `deleteOne`, `deleteMany` and `aggregate`. The name of the app and `dataSource` mean nothing here.
We made this from MongoDB's published description, because the service itself is gone. What to know:

- Answers are plain JSON, where ids and dates are text. With `Accept: application/ejson` they keep their types.
- The key can stand in `apiKey` or in `Authorization: Bearer`. Signing in with an e-mail address or a token of another service doesn't work, nor do requests from web pages.
- `find` gives everything that fits into 16 MB. When there is more, it is an error, never a part.
- A field that we don't know is an error, and so is `deleteMany` without a `filter`.

## What a key may do

| It may | Commands |
| --- | --- |
| Read | `find`, `aggregate`, `count`, `distinct`, `listCollections`, `listIndexes`, `explain`. With a key for single collections, `listCollections` needs `"nameOnly": true, "authorizedCollections": true` |
| Read and write | also `insert`, `update`, `delete`, `findAndModify`, `bulkWrite`, transactions, and `create` for a plain collection |
| Manage collections | also `collMod`, `drop`, `renameCollection`, `createIndexes`, `dropIndexes`, capped collections, and `dbStats` for a whole database |

Everything else is refused for every key: deleting a database, users, settings, other databases, change streams. A role in the database limits each key as well.

- **Limits:** a command may take 30 seconds, and a key may send 6,000 commands a minute and 32 at a time, unless you say otherwise. The page changes these at any time.
  As many as may run, but no more than 32, wait up to 5 seconds for a place. Commands of an open transaction, and its commit, need not wait.
  A key can have 100 open cursors, and what was sorted or grouped for them may take a 64th of the memory (from 32 to 128 MB). One more ends the one that was used least recently, if that was 10 seconds ago, and otherwise gets 429. Stopping, renewing or deleting the key ends them all, and its transactions.
  A key can use as many sessions in half an hour as fit into its share. `/v1/batch` needs none of them.
- **End:** a key can end on a day. **Stop** closes it at once, also for requests that are under way and have more to run, and can be undone, and a **new key** in its place ends the old one.
- **Addresses:** a key can be limited to some addresses. Behind a tunnel or web server, all requests come from that one, so name it with `--httpProxy 127.0.0.1`: then the server
  believes its header `X-Forwarded-For`, and nobody else's. Workers share Cloudflare's addresses with everyone's Workers, so for them this limit keeps few out.
- The server stores a fingerprint of each key, never the key. It has 256 random bits, so there is nothing to guess.

### Keys from a script

The command `manageApiKeys` does what the page does. It takes a user who may manage users, such as `root` or the first user, and runs on the database `admin`:

```bash
mongosh "mongodb://admin:$PASSWORD@localhost:27017" --quiet --eval '
  db.adminCommand({ manageApiKeys: "create", label: "shop worker", access: [{ db: "shop", coll: "orders", level: "write" }] }).key'
```

The key is in the answer once, and nowhere later. The whole command, of which only `label` and `access` are needed:

```js
db.adminCommand({
  manageApiKeys: "create",
  label: "shop worker",
  access: [{ db: "shop", level: "read" }, { db: "shop", coll: "orders", level: "write" }], // read, write or manage; without coll, the whole database
  expires: new Date("2027-12-31"),
  limits: { seconds: 30, minute: 6000, once: 32 },
  from: ["203.0.113.0/24"],
})
```

`"list"` shows all keys, without the secret part. With the `id` from there, `"change"` changes what you name and leaves the rest, `"renew"` replaces the key, and there are `"stop"`, `"start"` and `"delete"`:

```js
db.adminCommand({ manageApiKeys: "renew", id: "4f0c2a9b7e11" })
```

Clients can't run it over HTTP: no key can make another one.

## Not yet

Change streams, sharded clusters (`--shardsvr`, `--configsvr`, `--configdb`) and OAuth. The door has been tested with Cloudflare's Worker runtime on one machine, but
not yet through a real tunnel, nor with Workers VPC.
