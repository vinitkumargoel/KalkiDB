<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/logo-dark.svg">
    <img src="docs/brand/logo-light.svg" alt="KalkiDB" height="150">
  </picture>
</h1>

**The AI-first database that speaks MongoDB and S3.**

KalkiDB is an AI-first database, written in Rust, that gives you MongoDB-compatible documents, S3-compatible file storage, MCP for AI agents and an HTTP API for serverless apps in one server.

| Way in | For | Start with |
| --- | --- | --- |
| **[MCP](docs/mcp.md)** | AI agents such as Claude Code, Codex and Gemini CLI. At first an agent only reads what you allow, and changes can wait for your approval | `--auth --mcp 29017` |
| **[MongoDB's protocol](docs/compatibility.md)** | MongoDB's drivers, Mongoose, `mongosh`, `mongodump` and `mongorestore`. Usually only the address changes | always on, port 27017 |
| **[S3's protocol](docs/files.md)** | aws cli, boto3, the AWS SDK for JavaScript and rclone, for files beside the documents | `--auth --s3 31017` |
| **[HTTP](docs/http.md)** | Cloudflare Workers, Vercel, AWS Amplify and anything else that can send a web request | `--auth --http 30017` |

- **Fast:** 330,600 reads a second where MongoDB does 49,400, and 279,700 inserts where it does 37,700, [side by side on one machine](#how-fast-how-small).
- **Light:** 12 MB of its own memory with a million documents loaded, where MongoDB uses 598 MB.
- **Compatible:** 14,369 of 14,423 test cases give the same answer as a real MongoDB 9.0.9.

"AI-first" means that agents work with the database itself, under permissions that you set. It is not only for vectors, but it has [vector search](docs/search.md#search-by-meaning) with an index, beside your documents.

> **Before you start:** a single server is ready for a trial beside MongoDB, not yet to replace it: nobody has run it in production.
> Use data you have a copy of. [What to know first](#before-you-rely-on-it)

**Website and guide:** [kalkidb.com](https://kalkidb.com)

## Get started

**With Docker**, there is a ready-made image of 14 MB: `ghcr.io/vinitkumargoel/kalkidb`. [docker.md](docs/docker.md) says how to run it in production.

**As a download**, from the [releases](https://github.com/vinitkumargoel/kalkidb/releases/latest):

| System | File |
| --- | --- |
| Linux, on x86-64 or 64-bit ARM | `linux-….tar.gz` with an installer, or a package: `.deb` for Debian and Ubuntu, `.rpm` for Red Hat, Fedora and openSUSE. [What they install, and where they run](installer/README.md) |
| Alpine | `linux-x86_64-alpine.tar.gz` |
| Windows, experimental | `windows-x86_64.zip`, or the `.exe` alone. [It has only run under Wine](docs/windows.md) |
| macOS 14.4 or later, experimental | `macos-aarch64.tar.gz` for Apple silicon, `macos-x86_64.tar.gz` for Intel. [Hardly tried on a real Mac so far](docs/macos.md) |

**From source**, you need Linux, [Rust](https://rustup.rs) and a C compiler. The build takes a few minutes.
([Windows](docs/windows.md) and [macOS](docs/macos.md) have pages of their own.)

```bash
git clone https://github.com/vinitkumargoel/kalkidb
cd kalkidb
cargo build --release
./target/release/kalkidb --dbpath ./data
```

The Docker image and the downloads hold a [tuned build](docs/docker.md#what-is-in-it-and-why), about a tenth faster for writes: `tools/tuned.sh` makes the same one.

It now listens on `localhost:27017`, like MongoDB. If MongoDB is already running there, add `--port 27018` and use that port below.
Open its [shell](docs/shell.md), or connect with the tools you have, such as `mongosh`:

```bash
kalkidb shell      # ./target/release/kalkidb shell after a build
```

```js
// Node.js: npm install mongodb
import { MongoClient } from "mongodb";

const client = await MongoClient.connect("mongodb://localhost:27017");
const birds = client.db("shore").collection("birds");
await birds.insertOne({ name: "heron", legs: 2 });
console.log(await birds.findOne({ name: "heron" }));
await client.close();
```

For a busy Node.js server, take [`@kalkidb/client`](packages/client/README.md) instead of `mongodb`: it has the same methods, and one process gets about 10 times as many single reads and writes done.

Mongoose works as it is: only change the address. Reads and writes of single documents get [1.1 to 1.5 times as fast](docs/benchmarks.md#with-mongoose) as with MongoDB, lists of 20 documents come equally fast, and counts, groups and searches without a fitting index 25 to 300 times. For more, add [`@kalkidb/mongoose`](packages/mongoose/README.md): one line, and your models stay as they are.

### Look around in the dashboard

Open <http://localhost:28017>, on the machine that runs the server. The port is always 1000 above the database's.

![The dashboard's overview, with charts of operations and response times](docs/dashboard.png)

Browse and edit collections, see which fields they have, build indexes, try pipelines, watch every number of the last day in charts, see slow queries and who is connected, and manage files, users and keys. It is part of the one program:
nothing to install, and it loads nothing from the internet. [dashboard.md](docs/dashboard.md) says how to sign in, open it to other machines, or turn it off.

### Or without a server

KalkiDB is also a library that keeps its data in a directory, as SQLite does in a file:

```python
import kalkidb

client = kalkidb.Client("./data")
client.shore.birds.insert_one({"name": "heron", "legs": 2})
```

There are packages for Python, Node.js, Rust and C. [How to build and use them](docs/embedded.md)

### Try it with your own data

Copy a database over from MongoDB, here with KalkiDB on port 27018, then run your application's tests against the copy:

```bash
mongodump --uri mongodb://localhost:27017 --db shop --archive |
  mongorestore --uri mongodb://localhost:27018 --archive
```

### Common options

| To | Add |
| --- | --- |
| Make users sign in | `--auth`, then create the first user in the dashboard, from the same machine |
| Accept connections from other machines | `--bind_ip 0.0.0.0`, together with `--auth` ([how to do it safely](docs/security.md)) |
| Open the dashboard elsewhere, or not at all | `--dashboard 0.0.0.0:28017`, together with `--auth`, or `--dashboard off` |
| Let AI agents use the data, with approval for changes, and look at slow queries | `--mcp 29017`, together with `--auth`, then [make a key](docs/mcp.md) in the dashboard |
| Let Cloudflare Workers and other programs use the data over HTTP | `--http 30017`, together with `--auth`, then [make a key](docs/http.md) in the dashboard |
| Store files too, with the programs and libraries for Amazon's S3 | `--s3 31017`, together with `--auth`, then [make a key](docs/files.md) in the dashboard |
| Keep stored files when a disk fails | `--filesOn` with [the drives to spread them over](docs/drives.md), or a replica set |
| Let FileZilla, `scp` and others use the same files over SFTP | `--sftp 33017`, together with `--auth`, then [connect with a key](docs/sftp.md) |
| Let Prometheus and load balancers watch the server | `--metrics 32017`, then [tell Prometheus](docs/metrics.md) |
| Reach it through Tailscale or a Cloudflare Tunnel | [the options for each service](docs/tunnels.md) |
| Use transactions and change streams | `--replSet rs0`, then run `rs.initiate()` once in `kalkidb shell` |
| Encrypt connections | `--tlsMode requireTLS --tlsCertificateKeyFile <file> --tlsCAFile <file>`, and `--tlsAllowConnectionsWithoutCertificates` if clients have none |

`kalkidb --help` lists them all.

## How fast, how small

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/benchmark-dark.svg">
  <img alt="Reads by id per second: KalkiDB 330,600, MongoDB 49,400. Inserts per second: 279,700 and 37,700. Own memory with 1 million documents: 12 and 598 MB." src="docs/images/benchmark-light.svg">
</picture>

KalkiDB and MongoDB 9.0.9, both measured on one machine on 29 December 2026: 2 cores for the server, 1 million documents and 64 connections. KalkiDB is the tuned build of commit [`9625c25`](https://github.com/vinitkumargoel/kalkidb/commit/9625c251a9f8814ce6251fd2513884fb8dc54c73) with `--threads 2`.

- **You see the gain under load.** With a single connection, reads of one document and inserts are twice as fast as MongoDB's, and behind one
  Node.js process the difference is small, because MongoDB's driver is the bottleneck. With [our own client](packages/client/README.md) reads, inserts and updates
  are about 10 times as fast there as MongoDB's with its driver, and 2 to 4.5 times as fast as [MongoDB's with the same client](docs/benchmarks.md#with-mongodbs-driver-and-with-our-client).
- **Counts and groups over a whole collection gain the most.** In the same test, groups were 31 times as fast as MongoDB's. KalkiDB answers them from [columns in memory](docs/columns.md),
  so the first query or two for a field are slower.
- **Own memory leaves out the file cache.** KalkiDB lets the operating system cache the data files. That counts as the
  program's memory in some tools, but the system takes it back when another program needs it.

[All results, DocumentDB beside them, and how they were measured](docs/benchmarks.md)

### Or SQLite?

As a library, KalkiDB does the same job as SQLite. On one machine with 1 million documents, called from C:

| Compared with SQLite 3.54.1 | KalkiDB is |
| --- | --- |
| Inserts and updates, one thread | **4.6 to 4.8 times as fast** |
| Inserts and updates, four threads | **5 to 7 times as fast** |
| Reads by id | 0.9 times as fast with one thread, 1.3 times with four |
| Reads by id from Python or Node.js | 30 to 55% as fast |
| Own memory | 12 MB, where SQLite uses 2.5 MB |
| Opening the data | 211 ms, where SQLite takes 2 ms |

SQLite also runs on phones, Windows and Macs, and has two decades of use behind it. [The full comparison](docs/sqlite.md)

## What works

| | What you can use | What differs |
| --- | --- | --- |
| **Reading and writing** | find, insert, update, delete, bulk writes, every query and update operator | some details of `explain` |
| **Aggregation** | all 43 stages, 170 expression operators, accumulators and window functions, from `$group` to `$lookup` | |
| **Indexes** | compound, unique, partial, array, text, geo, hashed, wildcard and expiring (TTL) | a few queries that force an index with `hint` |
| **Collections** | capped, clustered, time series, views, validation, collation | small details of time series |
| **Transactions and change streams** | both, on a replica set (one member is enough) | |
| **Replica sets** | elections, failover, rollback, read and write concerns | a set can't include MongoDB servers |
| **[Security](docs/security.md)** | users, roles, passwords, certificates, TLS | no FIPS mode |
| **Tools** | a [shell](docs/shell.md) of its own, `mongosh`, `mongodump`, `mongorestore`, `mongoexport`, `mongoimport`, GridFS | |
| **[AI agents](docs/mcp.md)** | MCP in the server itself: reading, hidden fields, changes with approval, and a record of each | a key only, so programs that need OAuth, such as ChatGPT on the web, can't connect; not in a sharded cluster |
| **[HTTP](docs/http.md)** | MongoDB's queries as web requests, with a key for each program | not tried on Vercel or AWS Amplify themselves; no change streams, and not in a sharded cluster |
| **Files** | images, documents and films [through S3's protocol](docs/files.md), beside the documents | new; not in a sharded cluster |
| **Sharding** | shards, config servers, routers, chunk moves, resharding, zones | new, so try it on a copy first; a cluster can't include MongoDB servers |

Of the 561 features we test, 538 give MongoDB's answer in every case and 23 differ in part. None is missing.
[Every feature, what differs, and DocumentDB beside it](docs/compatibility.md)

## Before you rely on it

A single server passes all our tests that kill it, cut its power, fill its disk and attack it. What it doesn't have yet is months of real use, so keep [a backup with `--backupTo`](docs/backups.md) and check these:

- **Sharding is the newest part.** Its known faults are fixed and it passes our tests, but use a single server or a replica set where you can.
- **File storage over S3 is new**, from the end of December 2026. It is not all of S3: [what is there and what isn't](docs/files.md#what-is-there-and-what-isnt).
- **Indexes must fit in memory.** After a crash, a start also reads and checks all data, so big collections then start more slowly. After a normal stop it takes milliseconds.
- **Some big queries must fit in memory too.** Big sorts, `$group`, `$setWindowFields`, `$fill`, `$bucketAuto` and `$sample` go to disk. Every other stage may use 512 MB; past that the query fails, even with `allowDiskUse`.
- **A power cut can lose the last 100 ms of writes**, as with MongoDB's defaults. Write with `j: true` for what must not be lost.

If data files get damaged, `--repairTo` [saves what can be read](docs/repair.md).

[All limits and differences](docs/limits.md)

## Learn more

- [Docker](docs/docker.md): running the image, updates, backups, and making a new version
- [Without Docker](installer/README.md): installing the download as a service, ARM, Alpine and WSL
- [The dashboard](docs/dashboard.md): signing in, opening it to other machines, what it costs
- [The shell](docs/shell.md): a prompt for the commands of `mongosh`, and scripts in JavaScript
- [From the command line](docs/cli.md): every operation as one command with JSON in and out, for AI agents and scripts
- [AI agents over MCP](docs/mcp.md): Claude Code, Codex, Gemini CLI and others, what they may see, and changes that wait for your approval
- [Over HTTP](docs/http.md): Cloudflare Workers, a domain through a Cloudflare Tunnel, and keys for programs
- [Through Tailscale or a Cloudflare Tunnel](docs/tunnels.md): every service and a backup server, without an open port
- [Storing files, as with S3](docs/files.md): images, documents and backups in the same server, with aws cli, boto3, JavaScript and browsers
- [Stored files on several drives](docs/drives.md): some of them may fail and no file is lost
- [Why was it slow?](docs/slow.md): slow operations, what they waited for, and the server's own work
- [The log](docs/logs.md): errors, crashes and slow queries, and how to send those of a time frame to someone
- [Compatibility](docs/compatibility.md): what works, feature by feature
- [Search and vector search](docs/search.md): `$search` and `$vectorSearch`, as in Atlas
- [Storing more on a small disk](docs/compression.md): what compression saves, and what to do with pictures
- [Benchmarks](docs/benchmarks.md): every number, and how to repeat them
- [In more situations](docs/scenarios.md): hard disks, many connections, transactions, reports, large data, crashes and more, beside MongoDB
- [On a small server](docs/small-servers.md): 1 core and 1 GB, beside MongoDB, with the drawbacks of both
- [Repairing damaged data](docs/repair.md): what `--repairTo` saves, and what its report means
- [For Node.js servers](packages/client/README.md): a client with the methods of MongoDB's driver, about 10 times as fast for single reads and writes
- [For Mongoose](packages/mongoose/README.md): the same models, several times faster, with one more line
- [Inside your application](docs/embedded.md): Python, Node.js, Rust and C, without a server
- [KalkiDB or SQLite?](docs/sqlite.md): numbers, features, and which to take when
- [Keeping going when a server fails](docs/high-availability.md): replica sets, what each failure does, and what is left for you
- [On Windows](docs/windows.md): how to build it, what is different, and what nobody has tried yet
- [On macOS](docs/macos.md): how to build it, what is different, and what nobody has tried yet
- [Alerts](docs/alerts.md): being told by email, Slack or webhook when the disk fills up, a backup fails or a member goes down
- [Files over SFTP](docs/sftp.md): FileZilla, `scp` and others on the same buckets
- [Metrics for Prometheus](docs/metrics.md), and a health check for load balancers
- [Event targets](docs/event-targets.md): telling Kafka, Redis, PostgreSQL, RabbitMQ or a webhook when files change
- [Backups](docs/backups.md): saving every change on another machine, copying the data while it is in use, restoring it, and undoing a mistake
- [After a disaster](docs/recovery.md): damaged files, lost members, lost passwords and a wrong clock
- [Images and websites](docs/images-and-websites.md): keeping files, or a whole site, in the database
- [Security](docs/security.md): how to run it safely
- [Limits](docs/limits.md): what differs from MongoDB
- [How the source is laid out](docs/architecture.md): the layers and the rules for changing them
- [Testing](docs/testing.md): how we try to break it, and how to run the tests
- How it works inside: [transactions and replication](docs/replication.md), [sharding](docs/sharding.md)

Found an answer that differs from MongoDB's? [Open an issue](https://github.com/vinitkumargoel/kalkidb/issues) with the command and both answers.

## License

[Apache 2.0](LICENSE). The sort orders of languages come from Unicode data ([license](src/types/collation-LICENSE.txt)) the rules for reading dates from
timelib ([MIT](src/types/timelib-LICENSE.txt)), and the dashboard's fonts are Geist and Geist Mono ([license](src/doors/web/geist-LICENSE.txt)). MongoDB is a trademark of MongoDB, Inc., which has nothing to do with this project.
