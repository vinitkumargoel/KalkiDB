---
title: Connect your application
description: "Connect Node.js, Python, Go, Java, C# or Rust to KalkiDB with MongoDB drivers: connection strings, working code and how to fix errors."
seo: "Connect with a MongoDB driver | KalkiDB"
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

## Connect from your language

Each program stores an order and reads it back. First install the driver:

```bash tab="Node.js"
npm install mongodb
```

```bash tab="Python"
pip install pymongo
```

```bash tab="Go"
go mod init app
go get go.mongodb.org/mongo-driver/v2/mongo
```

```bash tab="Java"
# Maven or Gradle: add org.mongodb:mongodb-driver-sync
```

```bash tab="C#"
dotnet add package MongoDB.Driver
```

```bash tab="Rust"
cargo add mongodb --features sync
```

Then run this:

```js tab="Node.js" title="app.mjs"
import { MongoClient } from "mongodb";

const client = await MongoClient.connect("mongodb://localhost:27017");
const orders = client.db("shop").collection("orders");
await orders.insertOne({ item: "tea", amount: 2 });
console.log(await orders.find({ item: "tea" }).toArray());
await client.close();
```

```python tab="Python" title="app.py"
from pymongo import MongoClient

client = MongoClient("mongodb://localhost:27017")
orders = client.shop.orders
orders.insert_one({"item": "tea", "amount": 2})
print(list(orders.find({"item": "tea"})))
client.close()
```

```go tab="Go" title="main.go"
package main

import (
    "context"
    "fmt"
    "log"

    "go.mongodb.org/mongo-driver/v2/bson"
    "go.mongodb.org/mongo-driver/v2/mongo"
    "go.mongodb.org/mongo-driver/v2/mongo/options"
)

func main() {
    ctx := context.Background()
    client, err := mongo.Connect(options.Client().ApplyURI("mongodb://localhost:27017"))
    if err != nil {
        log.Fatal(err)
    }
    defer client.Disconnect(ctx)

    orders := client.Database("shop").Collection("orders")
    _, err = orders.InsertOne(ctx, bson.M{"item": "tea", "amount": 2})
    if err != nil {
        log.Fatal(err)
    }
    var order bson.M
    if err := orders.FindOne(ctx, bson.M{"item": "tea"}).Decode(&order); err != nil {
        log.Fatal(err)
    }
    fmt.Println(order)
}
```

```java tab="Java" title="App.java"
import com.mongodb.client.MongoClient;
import com.mongodb.client.MongoClients;
import com.mongodb.client.MongoCollection;
import com.mongodb.client.model.Filters;
import org.bson.Document;

public class App {
    public static void main(String[] args) {
        try (MongoClient client = MongoClients.create("mongodb://localhost:27017")) {
            MongoCollection<Document> orders =
                client.getDatabase("shop").getCollection("orders");
            orders.insertOne(new Document("item", "tea").append("amount", 2));
            System.out.println(orders.find(Filters.eq("item", "tea")).first());
        }
    }
}
```

```csharp tab="C#" title="Program.cs"
using MongoDB.Bson;
using MongoDB.Driver;

var client = new MongoClient("mongodb://localhost:27017");
var orders = client.GetDatabase("shop").GetCollection<BsonDocument>("orders");
await orders.InsertOneAsync(new BsonDocument { { "item", "tea" }, { "amount", 2 } });
Console.WriteLine(await orders.Find(new BsonDocument("item", "tea")).FirstAsync());
```

```rust tab="Rust" title="src/main.rs"
use mongodb::{bson::{doc, Document}, sync::Client};

fn main() -> mongodb::error::Result<()> {
    let client = Client::with_uri_str("mongodb://localhost:27017")?;
    let orders = client.database("shop").collection::<Document>("orders");
    orders.insert_one(doc! { "item": "tea", "amount": 2 }).run()?;
    println!("{:?}", orders.find_one(doc! { "item": "tea" }).run()?);
    Ok(())
}
```

Each prints the order that it stored, with the `_id` that the database gave it. Drivers for PHP and Ruby connect in the same way, and we test them too. Those for other languages speak the same protocol, but we haven't tried them. Mongoose works too: only change the address in `mongoose.connect`.

One Node.js process is busy with MongoDB's driver long before the database is. For a busy server, look at [the faster clients](node-clients.md).

## Connect from a tool

| Tool | How |
| --- | --- |
| KalkiDB's [shell](shell.md) | `kalkidb shell "mongodb://ann@localhost:27017/shop?authSource=admin"` |
| `mongosh` | give it the same connection string |
| `mongodump`, `mongorestore`, `mongoimport`, `mongoexport` | they work as with MongoDB: see [Move from MongoDB](move-from-mongodb.md) |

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

**Next:** [insert, find and update documents](documents.md).
