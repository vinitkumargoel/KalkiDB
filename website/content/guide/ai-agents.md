---
title: AI agents over MCP
seo: "MCP server for a MongoDB-compatible database | KalkiDB"
description: "An AI agent database with its own MCP server: connect Claude Code, Codex or Cursor, hide fields and approve each change."
group: Tools
order: 25
---

KalkiDB is a database for AI agents: a MongoDB-compatible database that is itself an MCP server, so there is nothing else to install. MCP (Model Context Protocol) is the way agents such as Claude Code, Codex and Cursor use outside tools. At first an agent only reads what you choose. It changes something only with your permission.

## Start the MCP server

```bash
kalkidb --dbpath ./data --auth --mcp 29017
```

`--auth` makes everyone sign in. `--mcp` opens the address `http://localhost:29017/mcp`, on this machine only.

## Make an agent and choose its permissions

1. Open the dashboard at <http://localhost:28017>. The first time, [make the first user](dashboard.md#sign-in-and-make-the-first-user).
2. Open **Agents** and press **New agent**. Give it a name.
3. Under **Collections**, choose what it may use. For each, **Changes** is **Read only**, **Ask me before every change**, or **Choose for each kind**. Name the **Hidden fields**.
4. Under **Server access**, say whether it may see how the server performs and what the log says.
5. Copy the key. It is shown once, together with the lines below.

## Connect Claude Code, Codex or Cursor

Put your key in the place of `KEY`.

**Claude Code.** Run this in a terminal. `/mcp` in Claude Code then shows whether `kalkidb` is connected.

```bash
claude mcp add --transport http kalkidb http://localhost:29017/mcp --header "Authorization: Bearer KEY"
```

**Codex.** Add this to `~/.codex/config.toml`:

```toml
[mcp_servers.kalkidb]
url = "http://localhost:29017/mcp"
http_headers = { "Authorization" = "Bearer KEY" }
```

**Cursor and others.** Add this to `.cursor/mcp.json`, or where the program keeps its MCP servers:

```json
{
  "mcpServers": {
    "kalkidb": {
      "url": "http://localhost:29017/mcp",
      "headers": { "Authorization": "Bearer KEY" }
    }
  }
}
```

> [!NOTE]
> ChatGPT and the connectors of claude.ai can't connect yet. They sign in through a browser (OAuth), which KalkiDB doesn't offer.

## Check the connection with curl

Any program can talk to the server this way. It lists the tools that your key may use:

```bash
export KEY='paste the key here'
curl http://localhost:29017/mcp -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
  -H "Accept: application/json, text/event-stream" \
  -d '{"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "curl", "version": "1"}}}'

curl http://localhost:29017/mcp -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
  -H "Accept: application/json, text/event-stream" \
  -d '{"jsonrpc": "2.0", "id": 2, "method": "tools/list"}'
```

The first answer has `"serverInfo"` with the name `KalkiDB`, the second a list under `"tools"`.

## What you can ask an agent

| Ask, for example | It uses these tools | You allow |
| --- | --- | --- |
| "What is in the database shop?" | `list_collections` `describe_collection` | collections |
| "How much did each city order?" | `find` `aggregate` `explain` | collections |
| "Why is the search for orders slow?" | `server_health` `slow_queries` `running_operations` `suggest_indexes` | how the server performs |
| "What went wrong last night?" | `read_log` | the log |
| "Mark order 7 as paid." | `insert_documents` `update_documents` `delete_documents` `check_approval` | changes to documents |
| "Add an index on city." | `create_collection` `create_index` `check_approval` | creating |
| "Drop the old collection." | `drop` `check_approval` | dropping |

An agent only hears of the tools that it may use. A role in the database limits it as well. Server code, other collections, the databases `admin`, `config` and `local`, and stages that write (`$out`, `$merge`) are refused.

## Hide fields from the agent

Name the fields that an agent must not see, such as `email` or `card.number`. They are taken out before its query runs, so it can't search, sort or count by them either.

- A collection with hidden fields can't be joined or changed by the agent.
- A view can show a hidden field under another name. Look at your views before you give a whole database.

## Approve changes before they happen

Each of the five kinds of change (add, change and delete documents, create, drop) is **No**, **After approval** or **Yes**. New agents have No everywhere, and dropping always needs an approval.

With **After approval**, nothing happens until you say so. The page Agents, under **Waiting for you**, and the Overview show who asks, the whole filter and update, how many documents it finds, and the first three of them.

- **What you approve is what happens.** A document that no longer fits by then is left alone, and none is added.
- **It happens with your rights,** so you need the right to do the same yourself.
- **After 24 hours** a request expires.

## See what an agent changed

The page Agents has **What agents did**. **Changes** lists every change, with each document before and after. It is written down before the change is made, and nobody can edit it through the database. It is kept for a year; `--agentHistory 30` keeps 30 days. **Calls** shows the last calls, with those that were refused.

There is no button to undo a change, but the documents from before are there to put back.

## Limits, and how to stop an agent

| Limit | At first | Most |
| --- | ---: | ---: |
| Time for a call | 10 s | 300 s |
| Documents in an answer | 100 | 1,000 |
| Size of an answer | 256 KB | 4 MB |
| Calls in a minute | 60 | 600 |
| Calls at a time | 2 | 8 |
| Documents that a call may change | 100 | 1,000 |

A search that would read all of a collection with more than 100,000 documents is refused, unless you allow it. A key ends after 90 days unless you say otherwise.

**Pause** and **Pause all agents** hold from the next call. **Replace key** ends the old key at once.

## Keep it safe

> [!WARNING]
> Documents can hold text that tries to give orders to the AI. Let an agent that reads text from strangers ask before each change.

- What an agent reads goes to the company that runs its model. Hide what must not leave.
- For other machines, use `--mcp 0.0.0.0:29017` together with [TLS](security.md#encrypt-connections).
- Sharded clusters can't be used by agents yet.

An agent with a terminal can also use the [command line](command-line.md). That has every operation, but no approvals and no hidden fields.

**Next:** [use the database from serverless functions](http-api.md), or [secure the server](security.md).
