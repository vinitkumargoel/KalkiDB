---
title: Permissions and approvals for agents
seo: "AI agent permissions, approvals and audit log | KalkiDB"
description: "Decide what an AI agent may read and change in your database: hidden fields, approval before a change, limits, and a record of every change."
---

A new agent can read the collections that you choose and nothing else. Everything more is a switch in the dashboard: open **Agents**, then **New agent**, or **Edit** on one that is there.

## Choose what an agent may read

Under **Collections**, choose single collections or a whole database, which includes collections that are made later. The databases `admin`, `config` and `local` can't be chosen.

**Server access** has two more switches: how the server performs, and the server's log. [The tools](mcp-tools.md) say what each shows.

A role in the database limits each agent as well, so a fault in the tools doesn't open other collections. Hidden fields and limits are up to the tools alone.

## Hide fields from an agent

Write the names into **Hidden fields**, such as `email, card.number`. They are taken out before the agent's query runs, so it can't search, sort or count by them either.

- **The agent can't change a collection with hidden fields,** join it to another one, or search it by text or distance.
- **A view can show a hidden field under another name.** Look at your views before you give an agent a whole database.
- **Values in slow queries** can include those of hidden fields. Leave that switch off, as it is at first.

## Let an agent change something

For each collection or database, **Changes** is one of three:

| Choice | What it means |
| --- | --- |
| **Read only** | no changes; so it is at first |
| **Ask me before every change** | all changes wait for your approval |
| **Choose for each kind** | **No**, **After approval** or **Yes** for adding, changing and deleting documents, for creating and for dropping |

Dropping can't be set to **Yes**. What you choose for a collection counts more than what you choose for its database.

## Approve changes before they happen

A change that needs approval does nothing at first. It appears on the page Agents under **Waiting for you**, and on the Overview. **Review** shows who asks, the whole filter and update, how many documents it finds, and the first three of them. Approve it, or refuse it with a reason that the agent can read.

- **What you approve is what happens.** The documents are settled when the agent asks. One that no longer fits the filter is left alone, and none is added.
- **It happens once,** also if two people approve it at the same moment.
- **It happens with your rights.** You need the right to make the same change yourself, and the right to manage users.
- **After 24 hours** a request expires. An agent can have 20 of them waiting.

The agent doesn't hear of your decision by itself. Tell it to go on, and it asks with `check_approval`.

## See what an agent did

The page Agents has two lists under **What agents did**.

**Changes** has every change, also those that were refused or failed: the agent, its address, what it asked for, who approved it, and each document before and after.

- It is written down before the change is made. A change that can't be written down isn't made.
- Nobody can edit the list through the database, administrators included. Someone who can write to the server's files, or start it without `--auth`, still can.
- It is kept for a year. `--agentHistory 30` keeps 30 days, and `0` keeps everything.
- It holds whole documents, also deleted ones. If you have to erase a person's data, it stays here until its time is over.

There is no button to undo a change, but the documents from before are there to put back.

**Calls** has the last 200 calls, with those that were refused. If a call can't be logged, the agent gets no data.

## Limit what a call can do

Change these under **Limits and addresses**. There you can also limit an agent to some addresses.

| Limit | At first | At most |
| --- | ---: | ---: |
| Time for a call | 10 s | 300 s |
| Documents in an answer | 100 | 1,000 |
| Size of an answer | 256 KB | 4 MB |
| Calls in a minute | 60 | 600 |
| Calls at a time | 2 | 8 |
| Documents that a call may change | 100 | 1,000 |

A search that would read all of a collection with more than 100,000 documents is refused, unless you allow it. Documents over 7 MB can't be changed by agents. In a replica set, each member counts calls by itself.

## Stop an agent

**Pause** and **Pause all agents** hold from the next call. **Replace key** ends the old key at once. A key ends after 90 days unless you choose another date.

## Before you give an agent real data

> [!WARNING]
> Documents can hold text that tries to give orders to the AI. KalkiDB marks all data as data, which can't stop every such attack. Let an agent that reads text from strangers ask before each change.

- What an agent reads goes to the company that runs its model. Hide what must not leave.
- An agent with a terminal can also use the [command line](command-line.md), with the rights of the user it signs in as. That has no approvals and no hidden fields.
- MongoDB's own MCP server works too, as a separate program with a connection string. It signs in as a user, so nothing on this page applies to it.

**Next:** [what each tool does](mcp-tools.md), or [secure the server](security.md).
