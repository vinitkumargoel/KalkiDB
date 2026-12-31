---
title: Connect your application
description: The address, and working code for Node.js, Python, Go, Java, C# and more.
group: Start here
order: 4
---

KalkiDB has no driver of its own that you must use. Take MongoDB's driver for your language and give it KalkiDB's address.

## The address

```text
mongodb://<user>:<password>@<host>:<port>/<database>?authSource=admin
```

| | |
| --- | --- |
| On the same machine, without `--auth` | `mongodb://localhost:27017/shop` |
| With a user | `mongodb://app:secret@db.example.com:27017/shop?authSource=admin` |
| With TLS | add `&tls=true`, and `&tlsCAFile=/path/ca.pem` for an authority of your own |
| A replica set | `mongodb://a:27017,b:27017,c:27017/shop?replicaSet=rs0` |
| One member of a set, whatever it is | add `?directConnection=true` |

`authSource` is the database in which the user was made. A password with signs such as `@`, `/` or `:` has to be written as in a web address: `@` becomes `%40`.

The dashboard shows the address of your server, with examples, under **Connect**.

## Node.js

```bash
npm install mongodb
```

```js
import { MongoClient } from "mongodb";

const client = await MongoClient.connect("mongodb://localhost:27017");
const orders = client.db("shop").collection("orders");
await orders.insertOne({ item: "tea", amount: 2 });
console.log(await orders.find({ item: "tea" }).toArray());
await client.close();
```

One Node.js process is busy with MongoDB's driver long before the database is. For a busy server, look at [the faster clients](node-clients.md). Mongoose works too: only change the address in `mongoose.connect`.

## Python

```bash
pip install pymongo
```

```python title="pymongo"
from pymongo import MongoClient

client = MongoClient("mongodb://localhost:27017")
orders = client.shop.orders
orders.insert_one({"item": "tea", "amount": 2})
print(list(orders.find({"item": "tea"})))
```

## Go

```go
client, err := mongo.Connect(options.Client().ApplyURI("mongodb://localhost:27017"))
if err != nil {
    log.Fatal(err)
}
orders := client.Database("shop").Collection("orders")
_, err = orders.InsertOne(context.TODO(), bson.D{{"item", "tea"}, {"amount", 2}})
```

## Java

```java
try (MongoClient client = MongoClients.create("mongodb://localhost:27017")) {
    MongoCollection<Document> orders = client.getDatabase("shop").getCollection("orders");
    orders.insertOne(new Document("item", "tea").append("amount", 2));
    System.out.println(orders.find(Filters.eq("item", "tea")).first());
}
```

## C#

```csharp
var client = new MongoClient("mongodb://localhost:27017");
var orders = client.GetDatabase("shop").GetCollection<BsonDocument>("orders");
await orders.InsertOneAsync(new BsonDocument { { "item", "tea" }, { "amount", 2 } });
```

Drivers for Rust, PHP, Ruby, Kotlin, Scala, Swift and C connect in the same way.

## Without a driver

| Your program | Use |
| --- | --- |
| can only send web requests, as a Cloudflare Worker | the [HTTP API](http-api.md) |
| is a script or an AI agent with a terminal | the [command line](command-line.md) |
| is an AI agent that should see only some of the data | [MCP](ai-agents.md) |
| is the only one that uses the data | the [library](embedded.md), without a server |

## If it doesn't connect

| You see | It means |
| --- | --- |
| connection refused | the server isn't running, has another port, or only listens on its own machine: see [other machines](security.md#let-other-machines-in) |
| authentication failed | wrong name, password or `authSource` |
| the driver looks for a host you can't reach | the server is a replica set and names its members by names that your machine doesn't know. Add `directConnection=true`, or give the members names that all can reach |
| `Transaction numbers are only allowed on a replica set member or mongos` | [transactions](transactions.md) need `--replSet` |
