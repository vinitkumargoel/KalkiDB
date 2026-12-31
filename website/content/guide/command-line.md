---
title: Command line
seo: "Database command line with JSON for scripts | KalkiDB"
description: "Query and change your MongoDB-compatible database from the command line: one command each, JSON in and out, for scripts and AI agents."
group: Tools
order: 21
---

Each operation is one command. It takes JSON and answers with one line of JSON, so scripts and AI agents such as Claude Code or Codex can use it without a driver (the library your program would use to connect).

## Run your first commands

With a [server running](first-steps.md) on this machine:

```bash title="run"
kalkidb insert shop.orders '[{"item": "tea", "total": 120}, {"item": "milk", "total": 30}]'
kalkidb describe shop.orders
kalkidb find shop.orders '{"total": {"$gt": 100}}' --sort '{"_id": -1}' --limit 5
kalkidb update shop.orders '{"item": "tea"}' '{"$set": {"paid": true}}' --many
```

A collection is written `<database>.<collection>`. Each command answers with a line of JSON, for example the update:

```json
{"ok":1,"matched":1,"modified":1}
```

## All commands

| Operation | |
| --- | --- |
| `status` | the server, who is signed in, and whether there are transactions |
| `databases` | all databases |
| `collections [database]` | collections and views, and how many documents they hold |
| `describe <collection>` | the fields with their types, from a sample, and the indexes |
| `indexes <collection>` | the indexes |
| `find <collection> [filter]` | documents that fit |
| `count <collection> [filter]` | how many fit |
| `distinct <collection> <field> [filter]` | the different values of a field |
| `aggregate <collection> <pipeline>` | the result of a pipeline |
| `explain <collection> [filter or pipeline]` | how it is worked out, and with which index |
| `watch [collection] [pipeline]` | changes as they happen, for some seconds |
| `insert <collection> <documents>` | adds one, an array, or one on each line |
| `update <collection> <filter> <update>` | changes the first that fits, or all with `--many` |
| `replace <collection> <filter> <document>` | puts a new document in its place |
| `delete <collection> <filter>` | deletes the first that fits, or all with `--many` |
| `create <collection> [options]` | makes a collection or a view |
| `create-index <collection> <key> [options]` | makes an index |
| `drop-index <collection> <name>` | drops an index |
| `rename <collection> <collection>` | gives a collection another name |
| `drop <collection>` | drops a collection |
| `drop-database <database>` | drops a database |
| `run [database] <command>` | any other command of the server |
| `batch <commands>` | several commands. With `--transaction` all happen or none |

`kalkidb help` lists them, and `kalkidb find --help` tells the options of one.

```bash title="run"
kalkidb create-index shop.orders '{"item": 1}'
kalkidb aggregate shop.orders '[{"$group": {"_id": "$item", "n": {"$sum": 1}}}]'
kalkidb run shop '{"collMod": "orders", "validationLevel": "moderate"}'
kalkidb run admin '{"currentOp": 1}'
```

## Sort, limit and other options

| Option | |
| --- | --- |
| `--projection`, `--sort`, `--skip`, `--limit` | shape the answer |
| `--maxBytes <n>` | show at most so many bytes (default: 1,000,000; 0 for any amount) |
| `--lines` | one document on each line, and nothing around them |
| `--many`, `--upsert`, `--arrayFilters` | for changes |
| `--unordered` | go on after an error |
| `--hint`, `--collation` | which index, and how text is compared |
| `--sample <n>` | how many documents `describe` looks at (default: 100) |
| `--seconds`, `--after`, `--fullDocument` | for `watch` |
| `--timeout <seconds>` | default: 60 for what only reads |

At most 100 documents or 1 MB are shown. Whole numbers that JavaScript would round come as `{"$numberLong": "..."}`. `"more": true` says that there are others, and `--limit 0` shows all.

## Where the server is

Without anything, it is `localhost:27017`. Otherwise give an address as the last argument or in `KALKIDB_URI`, or use:

| Option | |
| --- | --- |
| `--host`, `--port` | the server. `--host rs0/a:27017,b:27017` for a replica set |
| `--db <name>` | so a collection is just its name. Use it for names with a dot |
| `-u`, `-p`, `--passwordFile` | who signs in. `KALKIDB_PASSWORD` holds a password too |
| `--authenticationDatabase`, `--authenticationMechanism` | where the user was made (default: `admin`), and how |
| `--tls`, `--tlsCAFile`, `--tlsCertificateKeyFile` | encrypt, and prove who you are |
| `--readOnly` | refuse anything that would change something |

The operations never ask for a password: a missing one is an error.

## Change many things at once

`batch` takes an array of commands, or one on each line. With `--transaction` all happen or none, which needs a [replica set](replica-sets.md), also of one member. A transaction that conflicts with another is tried again, up to five times in all.

```bash title="run"
kalkidb batch '[{"insert": "orders", "documents": [{"item": "rice"}]},
  {"delete": "orders", "deletes": [{"q": {"item": "milk"}, "limit": 1}]}]' --db shop
```

## Follow changes

`watch` shows changes for some seconds, because an agent can't read what never ends. Start the next call where it stopped, with the `resumeToken` it gave. It needs a replica set.

```bash
kalkidb watch shop.orders --seconds 30
kalkidb watch shop.orders --seconds 30 --after '{"_data": "..."}'
```

## Send and read JSON

It is MongoDB's extended JSON: `{"$oid": "..."}` for an id, `{"$date": "2026-12-29T10:00:00Z"}` for a date. Put the whole into single quotes. In place of any JSON, `-` reads it from the standard input and `@orders.json` from a file.

Copy a small collection to another server:

```bash
kalkidb find shop.orders --limit 0 --maxBytes 0 --lines | kalkidb insert shop.orders - mongodb://other:27017
```

## Let a coding agent use the database

1. Make a user with the rights that it needs, and no more:

   ```bash
   kalkidb run shop '{"createUser": "agent", "pwd": "a long random one", "roles": ["read"]}'
   ```

2. Put the address into the environment of the agent, so that it stands in none of its commands:

   ```bash
   export KALKIDB_URI='mongodb://agent:...@localhost:27017/shop?authSource=shop'
   export KALKIDB_READ_ONLY=1
   ```

3. Tell it, in `CLAUDE.md` or `AGENTS.md`:

   ```markdown
   The database is KalkiDB, which works like MongoDB. Use it through the command `kalkidb`: `kalkidb help` lists the operations.
   Look at a collection with `kalkidb describe <database>.<collection>` before you query it.
   ```

> [!NOTE]
> `KALKIDB_READ_ONLY` and `--readOnly` keep a careless agent from a mistake, but an agent can take them away. The user's role is the lock. If you want to approve each change, use [MCP](ai-agents.md).

## Errors and exit codes

An error is one line of JSON on the standard error. The program ends with:

| | |
| --- | --- |
| 0 | done |
| 1 | the server refused it, or a part of it |
| 2 | the command line is wrong. Nothing was sent |
| 3 | no connection. If it broke during a change, look whether that happened |
| 4 | the sign-in failed |
| 5 | it would change something, and `--readOnly` forbids that |

**Next:** [the shell](shell.md) for typing by hand, or [AI agents over MCP](ai-agents.md) to hide data and approve changes.
