---
title: Transactions
description: Change several documents together, so that all changes happen or none does.
group: Work with data
order: 15
---

A change to one document is always whole. You need a transaction only when several documents have to change together, such as money that leaves one account and reaches another.

## Turn them on

Transactions need a replica set. One member is enough:

```bash
kalkidb --dbpath ./data --replSet rs0
```

Then, once:

```bash
kalkidb shell --eval 'rs.initiate({ _id: "rs0", members: [{ _id: 0, host: "localhost:27017" }] })'
```

`host` is the name by which your applications reach the server, because drivers connect to the names that the set gives them. If they are on other machines or in other containers, write that name instead of `localhost`. A plain `rs.initiate()` takes the name of the machine.

With `--auth` a set also needs a [key file](replica-sets.md#set-one-up). A server that ran without `--replSet` can be started with it later, on the same data.

## In the shell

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

## In Node.js

```js
const session = client.startSession();
await session.withTransaction(async () => {
  await accounts.updateOne({ _id: "ann" }, { $inc: { money: -30 } }, { session });
  await accounts.updateOne({ _id: "bob" }, { $inc: { money: 30 } }, { session });
});
await session.endSession();
```

Pass the `session` to every operation. One without it runs outside of the transaction.

## In Python

```python
with client.start_session() as session:
    with session.start_transaction():
        accounts.update_one({"_id": "ann"}, {"$inc": {"money": -30}}, session=session)
        accounts.update_one({"_id": "bob"}, {"$inc": {"money": 30}}, session=session)
```

## From the command line

```bash
kalkidb batch @transfer.json --db shop --transaction
```

## What to know

- **Two transactions that change the same document** can't both go on. One fails with `WriteConflict`, and `withTransaction` tries it again. So its function may run more than once: do nothing in it that can't be repeated, such as sending an e-mail.
- **It reads one moment.** What others write meanwhile isn't seen.
- **Keep it short.** An open transaction holds old versions on the disk, and other writers of its documents wait. By default it ends after 60 seconds.
- **It works over shards** as well, and in the [libraries](embedded.md) and [over HTTP](http-api.md).

## Safe retries

On a replica set, drivers send a write again when the answer got lost, and the server does it once. That is on by default (`retryWrites`), and also works outside of transactions.
