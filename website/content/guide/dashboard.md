---
title: Dashboard
seo: "Web dashboard for your database and files | KalkiDB"
description: "A web dashboard built into the server: browse documents and files, build indexes, find slow queries, approve AI agents and manage users."
---

The dashboard is a web page that the server serves itself, to look at your data and [stored files](files.md) in a browser.

## Open the dashboard

1. Start a server: `kalkidb --dbpath ./data`.
2. Open <http://localhost:28017> in a browser on the same machine. The port is always 1000 above the database's.

There is nothing to install, and the page loads nothing from the internet. To see something on it, [store a few documents](first-steps.md). With Docker, publish port 28017 and add `--dashboard 0.0.0.0:28017`, as in [Install](install.md#run-it-with-docker).

<img src="/guide/dashboard-collections-light.png" alt="The dashboard page Collections, showing 240 orders of a shop as a table with their item, city, amount and price" width="1280" height="720" loading="lazy">
<img src="/guide/dashboard-collections-dark.png" alt="The dashboard page Collections, showing 240 orders of a shop as a table with their item, city, amount and price" width="1280" height="720" loading="lazy">

## What you can do on each page

| Page | What you can do there |
| --- | --- |
| Overview | see operations, response times, memory and connections, and warnings about missing indexes or a late backup |
| Metrics | see every number of the last day as a chart, and download it as CSV |
| Databases | see how large each database and collection is; make, rename and delete collections and indexes, with the same as a shell command |
| Collections | find, add, change and delete documents, as a table or JSON; undo a change; export; run pipelines and see each stage; see which fields there are; manage indexes |
| Buckets | manage [stored files](files.md), the keys of programs, and the settings of each bucket |
| Slow queries | see the last 200 that took over 100 ms, what they waited for, and how to make them faster |
| Logs | read errors, slow queries and what the server said, and download a time frame |
| Connections | see who is connected and what runs now, and stop it |
| Users | manage users, roles and passwords |
| Agents | let [AI agents](ai-agents.md) in, approve their changes, and see what they did |
| API keys | make keys for the [HTTP API](http-api.md) |
| Replication | see the members of a replica set, and how far behind they are |
| Server | see settings, disk, certificate, log and backup |

`Ctrl K`, or `⌘ K` on a Mac, goes to any page, collection or bucket by a part of its name, runs commands such as **New collection**, and finds a document in all collections by its `_id`. **Connect** shows the address of your server with the steps for eight languages, the shell, backups, HTTP, files and AI agents. The button with the sun or moon changes between light and dark. The dashboard also fits a phone.

## Work with documents

Open **Collections** and pick one. Filter by conditions or by text, sort, choose the columns, and change a value with a double click or a whole document in the panel beside it. The tab **Pipeline** shows the documents after each stage of an [aggregation](aggregation.md).

## Read the charts

**Metrics** shows the last hour in steps of 5 seconds and the last day in steps of a minute. Choose a time, or drag over a chart and all charts show that time. **Compare** draws the time before as a dotted line, and **Download CSV** gives you the numbers. A warning appears when over 5% of commands fail, the processor is over 85% busy, queries look at over 100 documents for each result, over 80% of connections are taken, or the disk is over 90% full.

## Sign in and make the first user

You sign in as a user of the database, and may do there what that user may do anywhere.

- **Without `--auth`** nobody signs in, and only a browser on the same machine gets an answer.
- **With `--auth` and no users yet,** the page asks for the first one, with a password of at least 12 characters. Only a browser on the same machine may answer.
- **In a container,** name the first user with [`KALKIDB_ROOT_USERNAME`](security.md#make-the-first-user).

A user is a name and a password with rights; `--auth` makes the server ask for one. A sign-in lasts 12 hours. After five wrong passwords, that address waits a minute.

## Open it from another machine

The safest way is a tunnel, which needs no change on the server:

```bash
ssh -L 28017:localhost:28017 db.example.com
```

Then open <http://localhost:28017> on your own machine. To open the port instead, you need `--auth`, and should have [TLS](security.md#encrypt-connections):

```bash
kalkidb --auth --dashboard 0.0.0.0:28017
```

`--dashboard off` turns it off.

## What the dashboard does not do

- It shows one server, not a whole cluster.
- Its numbers and slow queries are in memory, so they begin anew when the server restarts.
- It sends no alerts. Let your monitoring ask [`serverStatus`](monitoring.md).
- It has been tested only in Chromium, and needs a browser from 2024 or later.

**Next:** [monitor the server](monitoring.md), or [secure it](security.md).
