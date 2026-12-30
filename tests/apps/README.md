# Real applications

`shadow.py` stands between an application and MongoDB. The application talks to MongoDB and notices nothing, while every command also goes
to KalkiDB and the two answers are compared. This finds what nobody thought of writing a case for, and shows before a move whether
an application would get other answers.

```bash
pip install pymongo
mongod --port 27018 --dbpath /tmp/a --replSet rs             # both empty, or with the same data; then replSetInitiate on each
kalkidb --port 27019 --dbpath /tmp/b --replSet rs
python3 tests/apps/shadow.py --listen 27017 --mongodb 27018 --ours 27019 --out differences.jsonl
# start the application with mongodb://127.0.0.1:27017/?replicaSet=rs, use it, then stop shadow.py with Ctrl-C
```

It prints how many answers were the same and writes each kind of difference once, with the command. Two kinds are no fault: MongoDB puts the
fields that an upsert takes from its filter in random order, and either server may return documents in any order when the command has no sort.

[`bank-ledger`](bank-ledger/README.md) is an application of our own: a bank that runs on both databases and compares them.
[`workflow`](workflow/README.md) is a workflow engine with workers in three languages, run while servers, workers and the network fail. It found reports that hang on replica sets.
[`insurance`](insurance/README.md) is an insurance company with policies in two times, claims and reinsurance. It found updates that store another of two equal values, and has a benchmark.
[`rocketchat`](rocketchat/README.md) runs Rocket.Chat's own test suites on both, a large workspace, an upgrade and a crash, and shows two bugs in the choice of indexes.
[`ad-bidding`](ad-bidding/README.md) is an ad bidding platform: auctions, budgets and caps that many clients fight for, late sales, and a benchmark. It found a delete in `bulkWrite` that takes the wrong document.

[`appsmith`](appsmith/README.md) runs Appsmith, a large Java product, and its test suites on both, with benchmarks. It found that regular expressions on an indexed field read every document.

## What was run on 26 December 2026

Applications, used through their web APIs: about 30,000 commands, and no difference besides those two kinds.

| Application | Driver |
| --- | --- |
| Rocket.Chat 9.1 and 6.13, WeKan | Node.js, Meteor (reads the oplog) |
| LibreChat, GrowthBook | Node.js, Mongoose |
| Nightscout | Node.js |
| Komodo | Rust |

Test suites of applications and libraries, on MongoDB 9.0.9 and on KalkiDB:

| Suite | Passed on MongoDB | On KalkiDB | What differs |
| --- | ---: | ---: | --- |
| NodeBB | 8,593 | 8,593 | |
| Parse Server | 6,160 | 6,161 | 5 tests failed only on MongoDB, most by its speed on a busy machine. On KalkiDB 3 read the plan of a `$group`, 1 the text of an error |
| Mongoose | 5,018 | 5,018 | On a replica set 4 tests of change streams fail now and then, one of them always: they write before their stream is open, and count on a slow write |
| Spring Data MongoDB | 2,677 | 2,677 | |
| TypeORM | 1,729 | 1,729 | |
| Laravel MongoDB | 1,730 | 1,729 | 1 expects a collection to take at least 8 kB of disk |
| MongoEngine | 1,202 | 1,202 | |
| Agenda | 297 | 297 | |
| connect-mongo | 52 | 52 | |

Beanie, Mongoid and Django ran too, but not to the end on both. 8 tests of Beanie failed on KalkiDB, all of which fail on MongoDB too or read the plan
of a `$count`. Mongoid passed 18,473 and failed 9 for reasons of its own. Of Django's database tests, those that were reached within half an hour all passed.
The suites are those of the projects themselves and are not copied here.

[social-feed](social-feed/README.md) is an application of our own, a social network, that runs the same steps on both servers.
