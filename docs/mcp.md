# AI agents

Claude Code, Codex, Cursor and other AI agents can use the database: find data, explain why a query is slow, read the log, and change data where you allow it. They speak
the [Model Context Protocol](https://modelcontextprotocol.io) with the server itself, so there is nothing else to install. At first an agent can only read. It changes something only with your
permission: for a kind of change in general, or for each single change.

An agent that can run commands in a terminal can also use [the command line](cli.md), which has every operation but no approvals and no hidden fields.

## Let one in

1. Start the server with `--auth` and `--mcp`:

   ```bash
   kalkidb --auth --mcp 29017
   ```

2. Open the dashboard's page **Agents** and press **New agent**. Choose which collections it may use, which of their fields stay hidden, what
   it may change there, and whether it may see how the server performs and what the log says.
3. Copy the key, or the lines for your program, which the page shows once. For Claude Code that is:

   ```bash
   claude mcp add --transport http kalkidb http://localhost:29017/mcp --header "Authorization: Bearer kalki_..."
   ```

Then ask, for example, "why is the search for orders slow?". Programs that can only sign in through a browser (OAuth), such as ChatGPT and the
connectors of claude.ai, can't connect yet.

## What an agent can use

| Permission | Tools |
| --- | --- |
| Collections | `list_collections`, `describe_collection`, `find`, `aggregate`, `explain` |
| How the server performs | `server_health`, `slow_queries`, `running_operations`, `suggest_indexes` |
| The server's log | `read_log` |
| Add, change or delete documents | `insert_documents`, `update_documents`, `delete_documents`, `check_approval` |
| Create collections and indexes | `create_collection`, `create_index`, `check_approval` |
| Drop collections and indexes | `drop`, `check_approval` |

An agent only hears of the tools it may use.

- **Hidden fields** are taken out of each document before the agent's query sees it, so it can't search, sort or count by them either. A
  collection with hidden fields can't be joined to another one, nor searched by text or distance. A path such as `card.number` hides that part only, in each item of an array
  too, so a number in a path is refused. An index that holds a hidden field is not used for the agent, as its order would tell of it. A view of such a
  collection can't be read either, as it could show a hidden field under another name, unless you name the view itself among what the agent may read.
  When somebody renames such a collection, or copies documents out of it with `$out`, `$merge`, `mapReduce` or `cloneCollectionAsCapped`, the same fields stay hidden in the new one, and a collection that the agent can't read
  isn't opened by a copy either: the page Agents shows that as *Can't read it*, and there you can change it. That goes for the agents there are at that time. An agent that you make later knows nothing of older copies, and a program
  that reads and writes by itself is not seen, so look at what a new agent may read.
- **Slow queries** come without the values that people searched for, unless you allow those. The names of all collections and fields can stand in them.
- **The log** can hold names, addresses and parts of documents, in any of its lines. Give it only to agents that may see them.
- **Everything else is refused**: other collections, the databases `admin`, `config` and `local`, stages that write (`$out`, `$merge`), and server-side JavaScript.

A role in the database limits each agent as well, so a fault in the tools does not open other collections. Hidden fields and the limits below are up to the tools alone.

## What it may change

For each collection, or for a whole database, there is a switch for each of the five kinds: add, change and delete documents, create and drop. Each is
**No**, **After approval** or **Yes**. New agents have No everywhere. Dropping always needs an approval. What you set for a collection counts more than what you
set for its database, and nothing can be changed in a collection with hidden fields.

**After approval** means that nothing happens at first. The change appears on the page Agents under *Waiting for you*, and on the Overview: who asks, the
whole filter and update, how many documents it finds, and the first three of them. Then you approve or refuse it, with a reason if you like, which the agent gets to read.

- **What you approve is what happens.** The documents are settled when the agent asks. One that no longer fits the filter by the time you approve is left as it is, and none is added. If the collection, view or index was
  replaced or dropped meanwhile, nothing is done.
- **It happens once,** also if two people approve it at the same moment or the server restarts.
- **It happens with your rights.** You need the right to do the same yourself, and to manage users. The agent's own role never gets it.
- After 24 hours a request expires. An agent can have 20 of them waiting. Those of an agent that was stopped can't be approved.

An update or delete needs a filter that isn't empty, never adds a document, and is refused if it finds more documents than the limit below. Documents over 7 MB can't be changed by agents, nor made larger than that. A filter that asks who runs it (`$$USER_ROLES`) is refused.

## What has been changed

*What agents did* on the page Agents lists every change, those that were refused or failed too. Each shows the agent and its program, the address, when, what it
asked for, who approved it, and each document before and after, field by field. **Download** gives all of that as a JSON file. It also lists who made, changed or stopped an agent.

- **It is written down first.** A change that can't be written down isn't made. If the server stops in the middle of one, the change is marked *Interrupted*, is not taken up again, and the documents that it may have changed stand there as they were before. When only the agent hangs up, a change that was begun is finished, and a search ends.
- **Nobody can edit it through the database,** `root` included. It is in `admin.agentWrites` and `admin.agentChanges`, which only the server itself writes to. Reading them takes the right to see users besides the right to read them.
- Somebody who can write to the server's files, or start it without `--auth`, can still change it. If you need proof against that, copy the collections to another place regularly.
- It is kept for a year. `--agentHistory 30` keeps 30 days, and 0 everything. Set the same on all members of a replica set. Its size is about twice that of the documents that were changed.
- It holds the documents themselves, also after they were deleted. If you have to erase a person's data, it stays here until its time is over.

There is no button to undo a change, but the documents from before are there to put back.

## Limits

| Limit | At first | Most |
| --- | ---: | ---: |
| Time for a call | 10 s | 300 s |
| Documents in an answer | 100 | 1,000 |
| Size of an answer | 256 KB | 4 MB |
| Calls in a minute, on each member | 60 | 600 |
| Calls at a time, on each member | 2 | 8 |
| Documents that a call may change | 100 | 1,000 |

A search that would read all of a collection with more than 100,000 documents is refused, with a hint about the index it needs, unless you allow
such reads, also when it is to change them. A key ends after 90 days unless you say otherwise, and can be limited to some addresses.

## Watching and stopping

The page Agents lists every call under *Calls*: when, which tool and collection, how long it took, how many documents it gave, and why it was refused. The calls
are kept in `local.agentLog` on the member that answered them. It holds 32 MB, and the oldest go first. If a call can't be written there, the agent gets no data.

**Pause** and **Pause all agents** hold from the next call. **Replace key** ends the old key at once. Who may manage users may manage agents.
This list of calls, unlike the one of changes, is an ordinary collection that administrators can change.

## Good to know

- **Documents can hold text that tries to give orders to the AI.** The server marks all data as data, which helps but can't prevent every such
  attack. Be careful with an agent that reads text from strangers and can also send messages or change something, and let it ask before each change.
- **What an agent reads goes to the company that runs its model.** Hide what must not leave.
- **The key is a password.** The server keeps only its SHA-256. On other machines (`--mcp 0.0.0.0:29017`), use `--tlsMode requireTLS` or a web
  server with `https` in front; the server warns in its log otherwise. Behind another web server or a [tunnel](tunnels.md), name it with `--mcpProxy 127.0.0.1`, or limits by address see that server's address.
- In a replica set, start each member with `--mcp`. Agents are the same on all of them. Sharded clusters can't be used by agents yet.
- Each agent is a user `agent.<id>` in the database `$external`, with a role of the same name in `admin`. Leave both to the page.

## MongoDB's own MCP server

`mongodb-mcp-server` works too, with a connection string and the rights of that user. It has more tools, but knows no hidden fields, no approvals, and nothing of the page Agents.
