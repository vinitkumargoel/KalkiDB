# How the source is laid out

KalkiDB is one crate: the compiler makes slower code of what is spread over two. Its order comes from the folders of `src/`. They are layers,
lowest first. **A module uses its own folder and those above it in this table, never one below it.**

| Folder | What it owns |
| --- | --- |
| `base` | system calls, locks, waiting, the time and memory a command may take, errors, hashing, compression |
| `types` | BSON, the order of languages, decimals, dates, numbers, and how values look as text |
| `regexes` | the engine for regular expressions |
| `scripts` | the engine for JavaScript |
| `language` | what MongoDB's language means for one document: expressions, filters, updates, projections, accumulators |
| `storage` | the log, collections, indexes, [columns](columns.md), snapshots, transactions |
| `engine` | plans, scans, cursors, joins |
| `pipeline` | the stages of aggregation |
| `commands` | which command does what and who may send it, sessions, administration |
| `network` | event loops, TLS, waiting for news, connections to other servers |
| `replication` | [replica sets](replication.md) |
| `backups` | [backup and restore](backups.md) |
| `sharding` | router, shards and config servers ([sharded clusters](sharding.md)) |
| `doors` | the [dashboard](dashboard.md), the [HTTP API](http.md), and [agents](mcp.md) |
| `terminal` | the [shell](shell.md) and the [command line](cli.md), which the library leaves out |
| `embedded` | the [library](embedded.md) and its interface for C, which the server leaves out |
| `startup` | options, signals, and how a server starts and ends |

`src/main.rs` names the folders in this order and does nothing else. It is also the root of the library.

## When something lower needs something higher

In this order:

1. Move it down, if it belongs there.
2. Pass the value or a function in.
3. Let the lower module define a small trait or a hook, which the higher one sets at the start. A call through `dyn` and an allocation are fine once for
   each command, but not for each document or key.

`cargo test` reads the source and fails when a module uses a higher layer. The uses that were there when the folders were made stand in
`src/layers/exceptions.txt`. That list only gets shorter: the test also fails when a line in it is not needed any more.

## How a query is read

`engine/plan` decides how to reach the documents, and `engine/exec` reads them.

| Step | Where |
| --- | --- |
| What the filter says of each field | `plan/conditions.rs`, `plan/bounds.rs` |
| The ways in which one index can serve, with the ranges of its keys to read | `plan/candidate.rs`; `plan/wild.rs`, `plan/geo.rs` and `plan/hop.rs` for the special ones |
| Which of them costs least | `plan/choose.rs` goes through the steps; `plan/size.rs` counts keys, `plan/compare.rs` compares, `plan/either.rs` tries an `$or` by its branches |
| An open query, which holds no lock between batches | `exec/cursor.rs`; what a sort has left to it is its `Order` |
| Reading on from where the last batch ended | `exec/scan.rs`, with a function for each `Access`: `scan/index.rs`, `scan/collection.rs`, `scan/columns.rs`, `scan/snapshot.rs` |
| Sorting | `exec/sort.rs` finds a way that spares reading, `exec/sorter.rs` keeps the keys |
| Finding what to change, and changing it under the write lock | `exec/writes.rs` |

`Run` in `exec/run.rs` goes along with a command from start to end. Each of its parts has one owner: `limits` is set where the command begins, `count` by
whoever reads, `writes` by whoever writes, `planned` by the planner, and `columns` by `storage/cols.rs`. A new field goes into the part of whoever
sets it.

An administrator's filters and settings for indexes belong to `commands`. The engine asks for them through the traits in `exec/rules.rs`.

## Rules

- **State has an owner:** `Server`, `Db`, the context of a command or that of a query. A library can have several databases open in one process, so what
  stands in a `static` is shared by them all. A `static` or `thread_local!` says in a comment why it has to be one, and one place sets and clears it.
- **Sizes:** functions stay below 100 lines and files below 1,000 where they can. They are split by task, not by length. A hot loop may be longer if
  splitting it costs speed; a comment says so, with what was measured.
- **What a folder offers:** `pub(super)` or private is the rule. Another folder uses only what is offered on purpose. No `use super::*` outside of tests.
- **Names say what a thing is.** A short general name such as `check` or `put` is for use within one file.
- **Errors** have MongoDB's name for their code, from `src/base/err.rs`. Plain numbers are for codes that MongoDB gives no name either.
- **What is shared:** the clock, random numbers, what the server says (`report`), counted events, base64 and the kind of server in a cluster are in `base`; ids and
  the largest sizes of documents are in `types/bson.rs`. A `static` with a lock that databases share is renewed after a fork: write a `forked()` with
  `base/fork.rs` and add it to the list in `embedded/embed.rs`.
- **Speed and behaviour are measured,** with the tests that [testing.md](testing.md) names.
