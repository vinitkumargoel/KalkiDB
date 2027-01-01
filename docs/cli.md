# From the command line, for AI agents and scripts

An AI agent that can run commands in a terminal, such as Claude Code or Codex, can do everything with KalkiDB that MongoDB's drivers can. So can a script. The program `kalkidb`
is all it takes: each operation is one command, takes JSON and answers with JSON.

```bash
kalkidb describe shop.orders
kalkidb find shop.orders '{"total": {"$gt": 100}}' --sort '{"_id": -1}' --limit 5
kalkidb update shop.orders '{"item": "tea"}' '{"$set": {"paid": true}}' --many
```

```json
{"ok":1,"matched":3,"modified":3}
```

To type commands yourself, or run JavaScript, use `kalkidb shell` instead. [MCP](mcp.md) is the better way in when an agent should see only some collections or fields, or when you want to approve its changes.

## Let an agent in

1. Make a user for it, with the rights it needs and no more. This one can read the database `shop` and nothing else:

   ```bash
   kalkidb run shop - <<< '{"createUser": "agent", "pwd": "...", "roles": ["read"]}'
   ```

2. Put the address into the environment that the agent runs in. There it stands in neither the agent's commands nor the list of processes:

   ```bash
   export KALKIDB_URI='mongodb://agent:...@localhost:27017/shop?authSource=shop'
   ```

   `kalkidb help` lists the options that say the same one by one, such as `--host`, `--username`, `--passwordFile` and `--tls`.

3. Tell it about the commands, for example in `CLAUDE.md` or `AGENTS.md`:

   ```markdown
   The database is KalkiDB, which works like MongoDB. Use it through the command `kalkidb`: `kalkidb help` lists the operations.
   Look at a collection with `kalkidb describe <database>.<collection>` before you query it.
   ```

`KALKIDB_READ_ONLY=1`, or `--readOnly` for one command, refuses everything that would change something before it is sent. That keeps a careless agent from a mistake. It is no lock, because an agent
can take it away again: the lock is the user's role.

## The operations

A collection is written `<database>.<collection>`. With `--db`, or with a database in the address, the name of the collection is enough. If that name has a dot in it, use `--db`.

| | |
| --- | --- |
| **Look around** | `status`, `databases`, `collections`, `describe`, `indexes` |
| **Read** | `find`, `count`, `distinct`, `aggregate`, `explain`, `watch` |
| **Change documents** | `insert`, `update`, `replace`, `delete` |
| **Change collections** | `create`, `create-index`, `drop-index`, `rename`, `drop`, `drop-database` |
| **Everything else** | `run` sends any command and shows its whole answer; `batch` sends several |

`kalkidb help` says what each one takes, and `kalkidb find --help` lists the options of one. What to know:

- **`describe`** looks at 100 documents, or as many as `--sample` says, and lists the fields they have. `in` is how many of them have the field.
- **`update`, `replace` and `delete` change one document**, the first that fits. With `--many`, `update` and `delete` change all. They always need a filter; `{}` fits everything.
- **`run`** is for users, roles, settings, validation and all that has no operation of its own. Any of [MongoDB's commands](https://www.mongodb.com/docs/manual/reference/command/) that KalkiDB knows works:

  ```bash
  kalkidb run shop '{"collMod": "orders", "validationLevel": "moderate"}'
  kalkidb run admin '{"currentOp": 1}'
  ```

- **`batch`** takes an array of such commands, or one on each line. With `--transaction` they all happen or none does, which needs a [replica set](docker.md#transactions-and-change-streams), if only of one member.
  A transaction that comes into conflict with another one is tried again, up to five times in all. `"committed": null` means that the server's answer to the commit was lost and it is not known whether
  the transaction took place.
- **`watch`** ends after some seconds, because an agent can't read what never ends. Its `resumeToken` goes on where it stopped, so nothing is missed in between:

  ```bash
  kalkidb watch shop.orders --seconds 30
  kalkidb watch shop.orders --seconds 30 --after '{"_data": "..."}'
  ```

## JSON in and out

The JSON is MongoDB's [extended JSON](https://www.mongodb.com/docs/manual/reference/mongodb-extended-json/), so ids, dates and other types survive: `{"_id": {"$oid": "..."}}`,
`{"$date": "2026-12-29T10:00:00Z"}`. Names and text need double quotes, so put the whole into single ones. In place of any JSON, `-` reads it from the standard input and `@orders.json` from
a file.

- **Answers** are one line on the standard output that begins with `"ok": 1`.
- **At most 100 documents or 1 MB** are shown, because an agent has to read all it gets. `"more": true` says that there are others. `--limit` and `--maxBytes` change that, and 0 stands for all.
- **`--lines`** shows one document on each line and nothing around them, for other programs.
- **Whole numbers that JavaScript would round** come as `{"$numberLong": "..."}`.

To copy a collection to another server:

```bash
kalkidb find shop.orders --limit 0 --maxBytes 0 --lines | kalkidb insert shop.orders - mongodb://other:27017
```

That holds the documents in memory while it inserts them, so use `mongodump` for large collections.

## Errors

An error is one line on the standard error:

```json
{"ok":0,"error":{"code":11000,"name":"DuplicateKey","message":"E11000 duplicate key error ...","keyPattern":{"email":1},"keyValue":{"email":"a@example.com"}}}
```

| Ends with | Meaning |
| --- | --- |
| 0 | done |
| 1 | the server refused it, or a part of it. When a part was done, the answer says what |
| 2 | the command line is wrong. Nothing was sent |
| 3 | no connection. When it broke during a change, that may have happened or not |
| 4 | the sign-in failed |
| 5 | it would change something, and `--readOnly` forbids that. Nothing was sent |

What only reads may take 60 seconds, and changes any time; `--timeout` sets another limit.
