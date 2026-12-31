---
title: AI agents over MCP
seo: "MCP server for your database, with approvals | KalkiDB"
description: "The database is its own MCP server: let Claude Code or Cursor query data, hide fields, and approve each change before it happens."
group: Tools
order: 25
---

MCP (Model Context Protocol) is how AI agents such as Claude Code and Cursor use outside tools. KalkiDB speaks it itself, so there is nothing else to install. At first an agent can only read what you choose. It changes something only with your permission.

## Connect Claude Code or another agent

1. Start the server with `--auth` and `--mcp`:

   ```bash
   kalkidb --auth --mcp 29017
   ```

2. Open the dashboard at <http://localhost:28017>. The first time, [make the first user](dashboard.md#sign-in-and-make-the-first-user). Then open **Agents** and press **New agent**. Choose which collections it may use, which fields stay hidden, and what it may change.
3. Copy the key, which is shown once. For Claude Code:

   ```bash
   claude mcp add --transport http kalkidb http://localhost:29017/mcp --header "Authorization: Bearer kalki_..."
   ```

   Other programs need the same two things: the address `http://localhost:29017/mcp`, and the header.

In Claude Code, `/mcp` then shows `kalkidb` as connected. Ask, for example, "Why is the search for orders slow?"

> [!NOTE]
> Programs that can only sign in through a browser (OAuth), such as ChatGPT and the connectors of claude.ai, can't connect yet.

## Tools an agent gets

| You allow | It gets these tools |
| --- | --- |
| Collections | `list_collections` `describe_collection` `find` `aggregate` `explain` |
| How the server performs | `server_health` `slow_queries` `running_operations` `suggest_indexes` |
| The log | `read_log` |
| Changes to documents | `insert_documents` `update_documents` `delete_documents` `check_approval` |
| Creating | `create_collection` `create_index` `check_approval` |
| Dropping | `drop` `check_approval` |

An agent only hears of the tools that it may use. A role in the database limits it as well.

## Hide fields from the agent

Name the fields that an agent must not see, such as `email` or `card.number`. They are taken out before its query runs, so it can't search or sort by them either.

- A collection with hidden fields can't be joined or changed by the agent.
- A view can show a hidden field under another name. Look at your views before you give a whole database.

## Approve changes before they happen

Each of the five kinds of change (add, change and delete documents, create, drop) is **No**, **After approval** or **Yes**. New agents have No everywhere, and dropping always needs an approval.

With **After approval**, nothing happens until you say so. The page Agents and the Overview show who asks, the whole filter and update, how many documents it finds, and the first three of them.

- **What you approve is what happens.** A document that no longer fits by then is left alone, and none is added.
- **It happens with your rights,** so you need the right to do the same yourself.
- **After 24 hours** a request expires.

## See what an agent changed

**What agents changed** lists every change, with each document before and after. It is written down before the change is made, and nobody can edit it through the database. It is kept for a year; `--agentHistory 30` keeps 30 days.

There is no button to undo a change, but the documents from before are there to put back.

## Limits on each call

| Limit | At first | Most |
| --- | ---: | ---: |
| Time for a call | 10 s | 300 s |
| Documents in an answer | 100 | 1,000 |
| Size of an answer | 256 KB | 4 MB |
| Calls in a minute | 60 | 600 |
| Calls at a time | 2 | 8 |
| Documents that a call may change | 100 | 1,000 |

A search that would read all of a collection with more than 100,000 documents is refused, unless you allow it. A key ends after 90 days unless you say otherwise.

**Stop** ends an agent from its next call on, and **Stop all** ends all of them.

## Keep it safe

> [!WARNING]
> Documents can hold text that tries to give orders to the AI. Let an agent that reads text from strangers ask before each change.

- What an agent reads goes to the company that runs its model. Hide what must not leave.
- For other machines, use `--mcp 0.0.0.0:29017` together with [TLS](security.md#encrypt-connections).
- Sharded clusters can't be used by agents yet.

An agent with a terminal can also use the [command line](command-line.md). That has every operation, but no approvals and no hidden fields.

**Next:** [use the dashboard](dashboard.md), or [secure the server](security.md).
