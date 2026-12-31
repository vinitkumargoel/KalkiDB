---
title: Transactions
description: "Multi-document transactions: turn them on with a replica set of one member, then commit changes together from the shell, Node.js or Python."
seo: "Multi-document ACID transactions | KalkiDB"
group: Work with data
order: 15
---

A change to one document is always whole. You need a transaction only when several documents have to change together, such as money that leaves one account and reaches another.

## Turn them on

Transactions need a replica set: a group of servers that keep the same data. One member is enough, so this is still one server. Start it, or restart yours, with `--replSet` and a name for the set:

```bash
kalkidb --dbpath ./data --replSet rs0
```

Then, once, from another terminal:

```bash
kalkidb shell --eval 'rs.initiate({ _id: "rs0", members: [{ _id: 0, host: "localhost:27017" }] })'
```

It answers `ok: 1`. `host` is the name by which your applications reach the server, because drivers connect to the names that the set gives them. If they are on other machines or in other containers, write that name instead of `localhost`. A plain `rs.initiate()` takes the name of the machine.

With `--auth` a set also needs a [key file](replica-sets.md#set-one-up). A server that ran without `--replSet` can be started with it later, on the same data.

## Run a transaction in the shell

A session is a conversation with the server, to which the transaction belongs. What happens inside `withTransaction` is saved together at the end. If the function throws an error, none of it is.

```js title="shell"
db.accounts.insertMany([{ _id: "ann", money: 100 }, { _id: "bob", money: 20 }])

const session = db.getMongo().startSession()
session.withTransaction(() => {
  const accounts = session.getDatabase(db.getName()).accounts
  accounts.updateOne({ _id: "ann" }, { $inc: { money: -30 } })
  accounts.updateOne({ _id: "bob" }, { $inc: { money: 30 } })
})
session.endSession()
db.accounts.find()
```

Ann now has 70 and Bob 50:

```text
[ { _id: 'ann', money: 70 }, { _id: 'bob', money: 50 } ]
```

## Transactions in your application

With a `client` that is [connected](connect.md#connect-from-your-language):

```js tab="Node.js"
const accounts = client.db("shop").collection("accounts");
const session = client.startSession();
await session.withTransaction(async () => {
  await accounts.updateOne({ _id: "ann" }, { $inc: { money: -30 } }, { session });
  await accounts.updateOne({ _id: "bob" }, { $inc: { money: 30 } }, { session });
});
await session.endSession();
```

```python tab="Python"
accounts = client.shop.accounts
with client.start_session() as session:
    with session.start_transaction():
        accounts.update_one({"_id": "ann"}, {"$inc": {"money": -30}}, session=session)
        accounts.update_one({"_id": "bob"}, {"$inc": {"money": 30}}, session=session)
```

Pass the `session` to every operation. One without it runs outside of the transaction.

## Transactions from the command line

Put the commands into `transfer.json`:

```json
[
  { "update": "accounts", "updates": [{ "q": { "_id": "ann" }, "u": { "$inc": { "money": -30 } } }] },
  { "update": "accounts", "updates": [{ "q": { "_id": "bob" }, "u": { "$inc": { "money": 30 } } }] }
]
```

Then run them as one:

```bash
kalkidb batch @transfer.json --db shop --transaction
```

## Write conflicts, time limits and other rules

- **Two transactions that change the same document** can't both go on. One fails with `WriteConflict`, and `withTransaction` tries it again. So its function may run more than once: do nothing in it that can't be repeated, such as sending an e-mail.
- **It reads one moment.** What others write meanwhile isn't seen.
- **Keep it short.** An open transaction holds old versions on the disk, and other writers of its documents wait. By default it ends after 60 seconds.
- **It works over shards** as well, and in the [libraries](embedded.md) and [over HTTP](http-api.md).

## Retryable writes

On a replica set, drivers send a write again when the answer got lost, and the server does it once. That is on by default (`retryWrites`), and also works outside of transactions.

**Next:** [hear of changes as they happen](change-streams.md).
