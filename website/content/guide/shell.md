---
title: The shell
description: A prompt for the commands you know from mongosh, and scripts in JavaScript.
group: Tools
order: 20
---

`kalkidb shell` is part of the program, so there is nothing to install. `mongosh` works with KalkiDB too.

```bash
kalkidb shell                                         # the database test on localhost:27017
kalkidb shell shop                                    # another database there
kalkidb shell "mongodb://ann@db.example.com/shop?authSource=admin"     # another machine; asks for the password
```

## At the prompt

| Type | To |
| --- | --- |
| `help`, `db.help()`, `db.birds.help()`, `rs.help()`, `sh.help()` | see what there is |
| `show dbs`, `show collections`, `show users`, `show roles` | list what the server has |
| `use shop` | go to another database |
| `it` | see the next 20 documents of the last answer |
| Tab | complete commands, collections and operators such as `$group` |
| Up, Down, Ctrl-R | find earlier lines |
| Ctrl-C | drop the line, or stop what is running |
| `exit`, Ctrl-D | leave |

Everything is JavaScript, so variables, functions and loops work:

```js title="shell"
const names = ["heron", "crane", "stork"]
names.forEach((name, i) => db.birds.insertOne({ _id: i, name }))
db.birds.find().map((b) => b.name.toUpperCase())
```

A command waits for its answer without `await`.

## In scripts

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

If you want JSON in and out, the [command line](command-line.md) is made for that.

## Sign in

| Option | |
| --- | --- |
| `-u <name>` | who signs in. The shell asks for the password |
| `--passwordFile <file>` | or takes it from a file |
| `--authenticationDatabase <name>` | where the user was made. An address says it with `?authSource=`; without that, the database in the address counts |
| `--tls`, `--tlsCAFile <file>` | encrypt, and who signed the server's certificate |
| `--tlsCertificateKeyFile <file>` | a certificate of your own |

In the environment, `KALKIDB_PASSWORD` holds a password and `KALKIDB_URI` a whole address. Don't write passwords on the command line, where others on the machine can read them.

## Make it yours

`~/.kalkidbrc.js` runs before the prompt appears:

```js
prompt = () => `${db}: `;
config.set("displayBatchSize", 50);
```

## What it doesn't do

- `require`, `import`, `fetch` and `setTimeout`. Use `load("file.js")` and `sleep(1000)`.
- `mongodb+srv://` addresses. Name the hosts instead.
- Field level encryption, and commands for Atlas.
- Read from secondaries, unless you connect to one directly.
