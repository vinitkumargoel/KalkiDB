---
title: Dashboard
seo: "Web dashboard for your database and files | KalkiDB"
description: "A web dashboard built into the server: browse MongoDB-compatible data and S3 files, build indexes, find slow queries, manage users."
group: Tools
order: 22
---

The dashboard is a web page that the server serves itself, to look at your data and [stored files](files.md) in a browser.

## Open the dashboard

1. Start a server: `kalkidb --dbpath ./data`.
2. Open <http://localhost:28017> in a browser on the same machine. The port is always 1000 above the database's.

There is nothing to install, and the page loads nothing from the internet. To see something on it, [store a few documents](first-steps.md).

## What you can do on each page

| Page | What you can do there |
| --- | --- |
| Overview | see operations, response times, memory and connections, and warnings about missing indexes or a late backup |
| Metrics | see every number of the last day as a chart, and download it as CSV |
| Databases | see how large each database and collection is |
| Collections | find, add, change and delete documents; run pipelines; see which fields there are; manage indexes |
| Buckets | manage [stored files](files.md), the keys of programs, and the settings of each bucket |
| Slow queries | see the last 200 that took over 100 ms, what they waited for, and how to make them faster |
| Logs | read errors, slow queries and what the server said, and download a time frame |
| Connections | see who is connected and what runs now, and stop it |
| Users | manage users, roles and passwords |
| Agents | let [AI agents](ai-agents.md) in, approve their changes, and see what they did |
| API keys | make keys for the [HTTP API](http-api.md) |
| Replication | see the members of a replica set, and how far behind they are |
| Server | see settings, disk, certificate, log and backup |

`Ctrl K`, or `⌘ K` on a Mac, goes to any page, collection or bucket. **Connect** shows the address for programs, with examples. The button with the sun or moon changes between light and dark.

## Sign in and make the first user

You sign in as a user of the database, and may do there what that user may do anywhere.

- **Without `--auth`** nobody signs in, and only a browser on the same machine gets an answer.
- **With `--auth` and no users yet,** the page asks for the first one. Only a browser on the same machine may answer.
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
