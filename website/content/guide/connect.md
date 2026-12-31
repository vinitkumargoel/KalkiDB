---
title: Connect your application
description: "Connect Node.js, Python, Go, Java or C# to KalkiDB with MongoDB's official drivers: the connection string, working code and common errors."
seo: "Connect with a MongoDB driver | KalkiDB"
group: Start here
order: 4
---

A driver is the library through which your code talks to the database. KalkiDB needs none of its own: take MongoDB's driver for your language and give it KalkiDB's address. The server has to be running, as in [first steps](first-steps.md).

## The connection string

The address, also called a connection string or URI, has this form. On your own machine, start with `mongodb://localhost:27017`.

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

## Connect from Node.js

In an empty folder:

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

Save it as `app.mjs` and run `node app.mjs`. It prints the order it has stored:

```text
[ { _id: new ObjectId('…'), item: 'tea', amount: 2 } ]
```

One Node.js process is busy with MongoDB's driver long before the database is. For a busy server, look at [the faster clients](node-clients.md). Mongoose works too: only change the address in `mongoose.connect`.

## Connect from Python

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

Save it as `app.py` and run `python app.py`. It prints:

```text
[{'_id': ObjectId('…'), 'item': 'tea', 'amount': 2}]
```

## Connect from Go

After `go mod init app`, get the driver with `go get go.mongodb.org/mongo-driver/v2/mongo`.

```go
package main

import (
    "context"
    "log"

    "go.mongodb.org/mongo-driver/v2/bson"
    "go.mongodb.org/mongo-driver/v2/mongo"
    "go.mongodb.org/mongo-driver/v2/mongo/options"
)

func main() {
    client, err := mongo.Connect(options.Client().ApplyURI("mongodb://localhost:27017"))
    if err != nil {
        log.Fatal(err)
    }
    orders := client.Database("shop").Collection("orders")
    _, err = orders.InsertOne(context.TODO(), bson.D{{"item", "tea"}, {"amount", 2}})
    if err != nil {
        log.Fatal(err)
    }
}
```

## Connect from Java

Add the dependency `org.mongodb:mongodb-driver-sync`. Inside a method:

```java
// import com.mongodb.client.*;
// import com.mongodb.client.model.Filters;
// import org.bson.Document;
try (MongoClient client = MongoClients.create("mongodb://localhost:27017")) {
    MongoCollection<Document> orders = client.getDatabase("shop").getCollection("orders");
    orders.insertOne(new Document("item", "tea").append("amount", 2));
    System.out.println(orders.find(Filters.eq("item", "tea")).first());
}
```

## Connect from C#

Add the driver with `dotnet add package MongoDB.Driver`.

```csharp
using MongoDB.Bson;
using MongoDB.Driver;

var client = new MongoClient("mongodb://localhost:27017");
var orders = client.GetDatabase("shop").GetCollection<BsonDocument>("orders");
await orders.InsertOneAsync(new BsonDocument { { "item", "tea" }, { "amount", 2 } });
```

Drivers for Rust, PHP, Ruby, Kotlin, Scala, Swift and C connect in the same way.

## Use KalkiDB without a driver

| Your program | Use |
| --- | --- |
| can only send web requests, as a Cloudflare Worker | the [HTTP API](http-api.md) |
| is a script or an AI agent with a terminal | the [command line](command-line.md) |
| is an AI agent that should see only some of the data | [MCP](ai-agents.md) |
| is the only one that uses the data | the [library](embedded.md), without a server |
| stores files, such as images | an S3 library, after you [turn on file storage](files.md) |

## Fix connection errors

| You see | It means |
| --- | --- |
| connection refused | the server isn't running, has another port, or only listens on its own machine: see [other machines](security.md#let-other-machines-in) |
| authentication failed | wrong name, password or `authSource` |
| the driver looks for a host you can't reach | the server is a replica set and names its members by names that your machine doesn't know. Add `directConnection=true`, or give the members names that all can reach |
| `Transaction numbers are only allowed on a replica set member or mongos` | [transactions](transactions.md) need `--replSet` |

Next: [insert, find and update documents](documents.md).
