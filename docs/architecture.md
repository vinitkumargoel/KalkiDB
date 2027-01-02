# How the source is laid out

KalkiDB is one crate: the compiler makes slower code of what is spread over two. Its order comes from the folders of `src/`. They are layers,
lowest first. **A module uses its own folder and those above it in this table, never one below it.**

| Folder | What it owns |
| --- | --- |
| `base` | system calls, locks, waiting, the time and memory a command may take, errors, hashing, compression |
| `types` | BSON, the order of languages, decimals, dates, numbers, and how values look as text |
| `regexes` | the engine for regular expressions: a pattern is read (`parse`), turned into instructions (`compile`) and run over a text (`run`); `scripts` says whether a text is of one script |
| `scripts` | the engine for JavaScript: source is read (`parse`), turned into instructions (`compile`) and run (`run`); `vm` holds the values, `library` what scripts can use |
| `language` | what MongoDB's language means for one document: expressions, filters, updates, projections, accumulators |
| `search` | [search and vector search](search.md): definitions, analyzers, operators and their scores |
| `storage` | the log, collections, indexes, [columns](columns.md), snapshots, transactions, what is stored of users and roles, and the content of files (`blobs`, and `spread` for those on [several drives](drives.md)) |
| `engine` | plans, scans, cursors, joins |
| `pipeline` | the stages of aggregation |
| `commands` | which command does what and who may send it, sessions, administration |
| `network` | event loops, TLS, waiting for news, connections to other servers |
| `replication` | [replica sets](replication.md) |
| `backups` | [backup and restore](backups.md) |
| `sharding` | router, shards and config servers ([sharded clusters](sharding.md)) |
| `doors` | the [dashboard](dashboard.md), the [HTTP API](http.md), [agents](mcp.md), files with S3's protocol (`files`, `s3`) and [over SFTP](sftp.md) (`sftp`), and the numbers for [Prometheus](metrics.md) (`metrics`) |
| `terminal` | the [shell](shell.md) and the [command line](cli.md), which the library leaves out |
| `embedded` | the [library](embedded.md) and its interface for C, which the server leaves out |
| `startup` | options, signals, and how a server starts and ends |

`src/main.rs` names the folders in this order and does nothing else. It is also the root of the library.

The first lines of a folder's `mod.rs` say which of its files does what, where that is not plain from their names. Two folders have threads of
their own that share something:

- **`replication`:** what a member knows about its set is one `State` behind one lock, because an election, a new configuration and the commit point depend on
  each other. Each part of it has a type with its own rules: `Election`, `Reached`, `Copies`, `Health`, `Beats`. Nothing outside of the folder sees the state;
  others ask `Repl`.
- **`backups`:** `createBackup` and `--backupTo` begin with the same copy (`snapshot.rs`). The threads of `--backupTo` share a `Keeper`, and commands reach it
  through the trait `Saving` of `commands`.

## The doors

`web_server` reads requests, writes answers, and counts connections. It knows nothing of what is asked: each door is a `Service` with
`Rules` (how many requests and connections, how long they may take) and one function that answers. The three doors are `dashboard`, `http` and `agents`. They share

- `run`: carries out a command for a user, to its end, and gives the reply;
- `keys`: a key is a user of `$external` with a role, an end, addresses and limits. `http/apps.rs` and `agents/agent.rs` add what their kind may do;
- `limits`: calls in a minute, and how often the log hears of who is turned away.

The trail of what agents change is written in `agents/changes`. That nobody else may write there is a rule of `commands` (`commands/trail.rs`).

## When something lower needs something higher

In this order:

1. Move it down, if it belongs there.
2. Pass the value or a function in.
3. Let the lower module define a small trait or a hook, which the higher one sets at the start. A call through `dyn` and an allocation are fine once for
   each command, but not for each document or key.

What a pipeline needs from above comes to it in three such traits, all in `src/pipeline`:

| Trait | Answers | Set by |
| --- | --- | --- |
| `env::Host` | what only the server knows: statistics, indexes in use, plans that are kept | `commands/about.rs` |
| `elsewhere::Elsewhere` | where a collection is, how to read it, and how to write to it, if it may be on other servers | `sharding/afar.rs` |
| `feed::Feed` | the documents of a pipeline that does not begin with a collection of this server: change streams, the oplog, the answers of shards | `commands/follow.rs`, `sharding/flow.rs`, `sharding/router.rs` |

A stage is the trait `stage::Step`, in a file of its own under `src/pipeline/stages`. It says what it takes, what it gives, and what the optimizer, the rights and the router have to know of it, so a new stage changes that file and the table of names in `parse.rs`. Only the stages that the optimizer rewrites and that run for every document of most pipelines are kinds of the enum `stage::Stage` (`$match`, `$project`, `$group`, `$sort`, `$limit`, `$skip`, `$count`, `$unwind`, `$replaceRoot`, `$lookup`, `$facet`), which keeps a call through a trait object for each document out of the fast path. What an update with a pipeline shares with the stages is below both, in `language/rewrite.rs`.

What `{$meta: ...}` can tell behind each stage (the score of a text search, a distance, the score of `$score`, a sort key) is decided in one place, `pipeline/known.rs`. It says for every stage whether its documents came in or are new, reads the stages in that order, and refuses to read a stage it has no rule for. A new stage needs a line there, and one in `tests/answers/cases/meta.py`, which puts each stage behind each source of a score and reads the result in every way there is.

`cargo test` reads the source and fails when a module uses a higher layer. The uses that were there when the folders were made stand in
`src/layers/exceptions.txt`. That list only gets shorter: the test also fails when a line in it is not needed any more.

## How storage is closed

- **Data changes in one place.** Every folder may read the documents and indexes of a collection (`Data`), but its parts cannot be changed from outside of
  `storage`: records, indexes and the log have to change together. Others call `insert`, `replace`, `remove`, or what `store/indexes.rs` offers.
- **Locks have an order:** one collection, then the catalog, then the end of the log. Only a commit locks several collections, in the order of their ids. A
  build for tests stops at every lock on a collection by a thread that has the catalog locked, also when nobody was in the way. A collection that no other
  thread can know of yet is locked with `write_new`.
- **What a caller has to give comes as a value or a trait:** columns ask their `Caller` for time and memory, transactions keep what others hang on to them in
  `keeps`, and options take the function that checks the stages of a view.

| What | Where |
| --- | --- |
| The database: opening it, its catalog, making and changing collections, and winning space back | `store.rs`: `open`, `catalog`, `change`, `clean`, and `repair` for one that is damaged |
| One collection and its documents | `store/coll.rs` has the locks, `store/data.rs` is how the documents are read, `store/write.rs` how they are changed |
| Building and changing indexes | `store/build.rs`, `store/indexes.rs` |
| The log on its way out, from a command to the disk | `log/append.rs`, `log/flush.rs`, `log/pack.rs` for a segment that is full |
| The log on its way in, when a server starts | `log/known.rs` if it was stopped in good order, else `log/recover.rs`; `log/salvage.rs` reads what is damaged |
| Reading a record at its place | `log/map.rs`, `log/memory.rs` for what is not in memory, `log/packed.rs` and `log/signal.rs` for segments that are compressed |
| Where a document is, and what an index holds | `ids.rs`; `index.rs` with `spec.rs` for the kinds and `btree.rs` for the keys |
| What is made of the documents to spare work later | `cols.rs` for columns, `vectors.rs` for the bits that vector search looks at first, `saved.rs` for indexes on disk |
| What documents were like when a sort found their places | `earlier.rs` |
| Older versions, sessions and transactions | `mvcc.rs`, `txn.rs`; `oplog.rs` for what other members are told |

## How a query is read

`engine/plan` decides how to reach the documents, and `engine/exec` reads them.

| Step | Where |
| --- | --- |
| What the filter says of each field | `plan/conditions.rs`, and `storage/index/bounds.rs` for the ranges of keys. Whether a filter means that a field is there, or that an index of some documents will do, only `needs` and `implies` there tell |
| The ways in which one index can serve, with the ranges of its keys to read | `plan/candidate.rs`; `plan/wild.rs`, `plan/geo.rs` and `plan/hop.rs` for the special ones |
| Which of them costs least | `plan/choose.rs` goes through the steps; `plan/size.rs` counts keys, `plan/compare.rs` compares, `plan/either.rs` tries an `$or` by its branches |
| An open query, which holds no lock between batches | `exec/cursor.rs`; what a sort has left to it is its `Order` |
| Reading on from where the last batch ended | `exec/scan.rs`, with a function for each `Access`: `scan/index.rs`, `scan/collection.rs`, `scan/columns.rs`, `scan/snapshot.rs` |
| Sorting | `exec/sort.rs` finds a way that spares reading, `exec/sorter.rs` keeps the keys, `exec/ranks.rs` gives the documents in the order found, as they were then |
| The first and last document of each group, such as every sensor's last reading, from the ends of an index | `pipeline/ends.rs` asks for the order, `exec/scan.rs` leaps from group to group |
| Finding what to change, and changing it under the write lock | `exec/writes.rs` |

`Run` in `exec/run.rs` goes along with a command from start to end. Each of its parts has one owner: `limits` is set where the command begins, `count` by
whoever reads, `writes` by whoever writes, `planned` by the planner, and `columns` by `storage/cols.rs`. A new field goes into the part of whoever
sets it.

An administrator's filters and settings for indexes belong to `commands`. The engine asks for them through the traits in `exec/rules.rs`.

## Commands

What there is to know of a command stands in one row: what runs it, which right it takes, its options, whether it writes, may be sent again or
belongs in a transaction, what a secondary and a router do with it, and what it counts as. The rows are in lists named `COMMANDS`, each beside the
functions that run them; `src/commands/table.rs` has the type and says what each word in a row means.

- A command is looked up once, when it comes in. From then on `cx.command` is its row, and `cx.name` its present name, also when the client used an older
  one. Whoever wants to know something of a command asks its row (`cx.command.has(WRITES)`), and does not match on names.
- `commands` can't name what is above it, so the folders `replication`, `backups`, `sharding` and `doors` offer their lists, and the start hands them over with
  `table::bring`. The library does the same.
- What a member that is not the primary answers is compared with a list taken from MongoDB, by a unit test in `table.rs`.

A new command is a function and a row.

`src/commands/cmd/` takes a command from its message to the reply, and each step has a file:

1. `wire.rs` takes the message apart and frames the reply.
2. `dispatch.rs` looks the command up, refuses what no command may do, and calls the steps below in turn. A command that would hold up others leaves here
   for the pool, and starts again there.
3. `access.rs` checks the rights. `admit.rs` checks the options that all commands share, and picks the version of the data to read: a session's, a
   majority's or the newest. `../proof.rs` signs the cluster time that goes out, and says which times that come in are to be believed.
4. The command itself runs: the function in its row.
5. `reply.rs` adds what is not the command's own answer: the labels of errors, the write concern, the cluster's time. It also says what the reply has to wait
   for before it may leave.
6. `count.rs` tells serverStatus, top, the profiler and the list of slow commands.

`Cx` (`context.rs`) is one command on its way through these steps, and `Server` (`instance.rs`) is what it runs on. Their fields are in groups by who changes
them: `cx.tally` is what the command has read and changed, `cx.write` how its write is getting on, `cx.reply` and `cx.wait` when it may answer; `srv.clients`,
`srv.ops`, `srv.counters` and `srv.bell` offer methods and keep their locks to themselves.

## Inside `sharding`

`Server.mesh` is what a member of a cluster knows and does; `srv.cluster()` gives it to code that runs nowhere else. It owns the connections to the
other sets, the newest cluster time, the routes, the transactions, and the state of the balancer. A function that needs the server is given it. `afar` answers
what a pipeline asks about collections of other servers; the start puts it into `Server.elsewhere`, so commands and pipelines never name `sharding` for it. What a few commands ask of the whole cluster goes through the trait `Cluster` in `commands/cluster.rs`.

| File | What it does |
| --- | --- |
| `mesh` | speaks to the sets of the cluster: which member, how long, what an answer means, the cluster time |
| `route` | shard keys and where the chunks are |
| `router` | a router's side: finding the shards (`send`), several cursors as one (`merge`), reads, writes, collections, rights (`permit`), transactions (`across`) |
| `shard` | a shard's side: whether a command may run here (`place`), waiting while a place changes (`hold`), cleaning up what has moved (`clean`) |
| `cluster` | the config servers' side: shards, databases, collections, chunks, zones and moves, one change at a time; `balance` decides what moves |
| `moving`, `prepare` | a shard takes documents from another; a transaction on several shards ends the same way on all |

## Rules

- **State has an owner:** `Server`, `Db`, the context of a command or that of a query. A library can have several databases open in one process, so what
  stands in a `static` is shared by them all. What a module keeps for each database, and reaches from everywhere, is an `own::Part` (`src/base/own.rs`).
  What a command has left of its time and memory is counted in `src/base/work.rs`, between `begin` and `end`. A `static` or `thread_local!` says in a comment why it has to be one, and one place sets and clears it.
- **Sizes:** functions stay below 100 lines and files below 1,000 where they can. They are split by task, not by length. A hot loop may be longer if
  splitting it costs speed; a comment says so, with what was measured.
- **What a folder offers:** `pub(super)` or private is the rule. Another folder uses only what is offered on purpose. No `use super::*` outside of tests.
- **Names say what a thing is.** A short general name such as `check` or `put` is for use within one file.
- **Errors** have MongoDB's name for their code, from `src/base/err.rs`. Plain numbers are for codes that MongoDB gives no name either.
- **What is shared:** the clock, random numbers, what the server says (`report`), counted events, base64, the size of stacks and the kind of server in a cluster are in `base`; ids and
  the largest sizes of documents are in `types/bson.rs`. A `static` with a lock that databases share is renewed after a fork: write a `forked()` with
  `base/fork.rs` and add it to the list in `embedded/fork.rs`.
- **What stands around an expression,** such as `$$NOW`, the roles of the user or the variables of an outer operator, is in `language/context.rs`. Its
  values change only while a function given to it runs.
- **Speed and behaviour are measured,** with the tests that [testing.md](testing.md) names.
