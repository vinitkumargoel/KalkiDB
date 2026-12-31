---
title: The shell
seo: "Built-in alternative to mongosh: the shell | KalkiDB"
description: "kalkidb shell is a built-in alternative to mongosh: a JavaScript prompt for your MongoDB-compatible server, and one-off scripts."
group: Tools
order: 20
---

`kalkidb shell` is part of the program, so there is nothing to install. `mongosh` works with KalkiDB too.

## Connect to a server

With a [server running](first-steps.md) on this machine, `kalkidb shell` is all you type. A **database** holds **collections**, and a collection holds documents.

```bash
kalkidb shell                                         # the database test on localhost:27017
kalkidb shell shop                                    # another database there
kalkidb shell "mongodb://ann@db.example.com/shop?authSource=admin"     # another machine; asks for the password
```

A first try, typed at the prompt:

```text
test> use shop
switched to db shop
shop> db.birds.insertOne({ name: "heron", legs: 2 })
{
  acknowledged: true,
  insertedId: ObjectId('…')
}
shop> db.birds.find({ legs: 2 }, { _id: 0 })
[ { name: 'heron', legs: 2 } ]
```

## Commands at the prompt

| Type | To |
| --- | --- |
| `help`, `db.help()`, `db.birds.help()`, `rs.help()`, `sh.help()` | see what there is |
| `show dbs`, `show collections`, `show users`, `show roles` | list what the server has |
| `show profile`, `show log global` | see slow operations and the server's messages |
| `use shop` | go to another database |
| `it` | see the next 20 documents of the last answer |
| Tab | complete commands, collections and operators such as `$group` |
| Up, Down, Ctrl-R | find earlier lines. They are kept in `~/.kalkidb_history`, without lines that may hold a password |
| Ctrl-C | drop the line, or stop what is running |
| `exit`, Ctrl-D | leave |

Everything is JavaScript, so variables, functions and loops work:

```js title="shell"
const names = ["heron", "crane", "stork"]
names.forEach((name, i) => db.birds.insertOne({ _id: i, name }))
db.birds.find().map((b) => b.name.toUpperCase())    // [ 'HERON', 'CRANE', 'STORK' ]
```

A command waits for its answer without `await`.

## Run scripts and one-off commands

```bash
kalkidb shell shop --quiet --eval 'db.birds.countDocuments()'
kalkidb shell shop --quiet --json=relaxed --eval 'db.birds.find()' | jq '.[].name'
kalkidb shell shop report.js
echo 'db.birds.drop()' | kalkidb shell shop --quiet
```

| Option | |
| --- | --- |
| `--eval <code>` | run this and show its value |
| `-f, --file <file>` | run a file. It shows only what it prints |
| `--shell` | show the prompt afterwards |
| `--json[=canonical\|relaxed]` | show values as extended JSON |
| `--quiet` | nothing but what was asked for |
| `--norc` | leave out `~/.kalkidbrc.js` |
| `--nocolor` | no colours |

The shell ends with 0 when all went well and with 1 when something failed. `quit(3)` ends it with 3.

`report.js` is any file of JavaScript that you wrote, with `print()` for what you want to see. If you want JSON in and out, the [command line](command-line.md) is made for that.

For a replica set, name the members and the set. The shell finds the primary, and finds the new one after a failover:

```bash
kalkidb shell "mongodb://a:27017,b:27017/shop?replicaSet=rs0"
```

## Sign in with a user and password

| Option | |
| --- | --- |
| `-u <name>` | who signs in. The shell asks for the password |
| `--passwordFile <file>` | or takes it from a file |
| `--authenticationDatabase <name>` | where the user was made. An address says it with `?authSource=`; without that, the database in the address counts |
| `--tls`, `--tlsCAFile <file>` | encrypt, and who signed the server's certificate |
| `--tlsCertificateKeyFile <file>` | a certificate of your own. With `--authenticationMechanism MONGODB-X509` it also signs you in |
| `-p [text]`, `--host`, `--port` | the password (asked for when left out), and the server without an address |

A server started with `--auth` needs a user; [make the first one](security.md#make-the-first-user).

In the environment, `KALKIDB_PASSWORD` holds a password and `KALKIDB_URI` a whole address. Don't write passwords on the command line, where others on the machine can read them.

## Change the prompt and settings

`~/.kalkidbrc.js` runs before the prompt appears:

```js
prompt = () => `${db}: `;
config.set("displayBatchSize", 50);
```

## What differs from mongosh

- `require`, `import`, `fetch` and `setTimeout`. Use `load("file.js")` and `sleep(1000)`.
- `mongodb+srv://` addresses. Name the hosts instead.
- Field level encryption, and commands for Atlas.
- Read from secondaries, unless you connect to one directly.

Error messages of the language have other words than in Node.js, and `EJSON.parse` keeps a `$numberLong` as a `Long`. Whole numbers are saved as 32-bit integers when they fit, and as doubles otherwise, as in `mongosh`; `Long("5")` and `Decimal128("1.5")` make the others.

**Next:** [the command line](command-line.md), [the dashboard](dashboard.md), or [everything you can do with documents](documents.md).
