# AI agents

Claude Code, Codex, Cursor and other AI agents can look at the database: find data, explain why a query is slow, and read the log. They speak
the [Model Context Protocol](https://modelcontextprotocol.io) with the server itself, so there is nothing else to install. For now they only read.

## Let one in

1. Start the server with `--auth` and `--mcp`:

   ```bash
   kalkidb --auth --mcp 29017
   ```

2. Open the dashboard's page **Agents** and press **New agent**. Choose which collections it may read, which of their fields stay hidden, and
   whether it may see how the server performs and what the log says.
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

An agent only hears of the tools it may use. No tool changes anything: `suggest_indexes` gives the command for an index and leaves it to you.

- **Hidden fields** are taken out of each document before the agent's query sees it, so it can't search, sort or count by them either. A
  collection with hidden fields can't be joined to another one, nor searched by text or distance. A path such as `card.number` hides that part only. A view can show a hidden
  field under another name, so look at the views too before you give a whole database.
- **Slow queries** come without the values that people searched for, unless you allow those. The names of all collections and fields can stand in them.
- **The log** can hold names, addresses and parts of documents, in any of its lines. Give it only to agents that may see them.
- **Everything else is refused**: other collections, the databases `admin`, `config` and `local`, stages that write, and server-side JavaScript.

A role in the database limits each agent as well, so a fault in the tools does not open other collections. Hidden fields and the limits below are up to the tools alone.

## Limits

| Limit | At first | Most |
| --- | ---: | ---: |
| Time for a call | 10 s | 300 s |
| Documents in an answer | 100 | 1,000 |
| Size of an answer | 256 KB | 4 MB |
| Calls in a minute, on each member | 60 | 600 |
| Calls at a time, on each member | 2 | 8 |

A search that would read all of a collection with more than 100,000 documents is refused, with a hint about the index it needs, unless you allow
such reads. A key ends after 90 days unless you say otherwise, and can be limited to some addresses.

## Watching and stopping

The page Agents lists every call: when, which tool and collection, how long it took, how many documents it gave, and why it was refused. The calls
are kept in `local.agentLog` on the member that answered them. It holds 32 MB, and the oldest go first. If a call can't be written there, the agent gets no data.

**Stop** and **Stop all** hold from the next call. **New key** ends the old key at once. Who may manage users may manage agents.

## Good to know

- **Documents can hold text that tries to give orders to the AI.** The server marks all data as data, which helps but can't prevent every such
  attack. Be careful with an agent that reads text from strangers and can also send messages or change other systems.
- **What an agent reads goes to the company that runs its model.** Hide what must not leave.
- **The key is a password.** The server keeps only its SHA-256. On other machines (`--mcp 0.0.0.0:29017`), use `--tlsMode requireTLS` or a web
  server with `https` in front; the server warns in its log otherwise. Behind another web server, limits by address see that server's address.
- In a replica set, start each member with `--mcp`. Agents are the same on all of them. Sharded clusters can't be used by agents yet.
- Each agent is a user `agent.<id>` in the database `$external`, with a role of the same name in `admin`. Leave both to the page.

## MongoDB's own MCP server

`mongodb-mcp-server` works too, with a connection string and the rights of that user. It has more tools, among them ones that write, but knows no hidden fields, and nothing of the page Agents.
