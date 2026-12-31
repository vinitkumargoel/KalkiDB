---
title: Monitoring and logs
description: "What to watch on a KalkiDB server, with its database and S3 storage, where the log is and how to send it without values."
seo: "Monitor the server and read its log | KalkiDB"
---

The server sends no alerts itself. Let your monitoring ask it, with a user that has the role `clusterMonitor`:

```bash
kalkidb shell -u monitor -p --eval 'db.adminCommand({ ping: 1 })'     # { ok: 1 }
```

## What to watch

| Look at | Tell somebody when |
| --- | --- |
| does it answer: `db.adminCommand({ ping: 1 })` | it doesn't |
| `serverStatus().kalkidb.backup` | `state` isn't `ok`, or `secondsBehind` keeps growing |
| `rs.status()` | a member isn't `PRIMARY` or `SECONDARY` for minutes, or falls behind |
| the disk | less than a tenth is free |
| the log | it warns that indexes have reached 90% of [their limit](performance.md#plan-the-memory) |
| `serverStatus().files` | `damaged` isn't 0 |
| the certificate | it ends soon. The dashboard's page Server shows when |

```js title="shell"
db.serverStatus().opcounters
db.serverStatus().connections
db.adminCommand({ currentOp: 1, secs_running: { $gt: 5 } })
```

The first counts operations since the start, the second the connections that are open and free, the third lists what has run for more than 5 seconds (`inprog` is empty when nothing has). `db.killOp(<opid>)` stops an operation. `mongostat` and `mongotop` work as well, and the dashboard's **Metrics** has charts of the last day.

## Prometheus and health checks

`--metrics 32017` opens a port with the server's numbers at `/metrics`, for Prometheus, and a health check for load balancers at `/health`, which answers 200 or 503. Prometheus signs in with a user of the role `clusterMonitor`:

```yaml title="prometheus.yml"
scrape_configs:
  - job_name: kalkidb
    basic_auth:
      username: prometheus
      password_file: /etc/prometheus/kalkidb-password
    static_configs:
      - targets: ["localhost:32017"]
```

The port answers only the same machine unless you give an address, as in `--metrics 0.0.0.0:32017`. `/health` needs no sign-in.

## In the dashboard

**Overview** has a health list: missing indexes, disk room, the backup, stored files, the replica set and sign-in. **Slow queries**, **Connections** (with a way to stop what runs), **Replication** and **Logs** show the rest. **Metrics** warns when, in the worst minutes of the time shown, over 5% of commands failed, the processor was over 85% busy, queries read over 100 documents for each result, or over 80% of the connections were taken; and when the disk is over 90% full. It keeps one day, in memory, and can download it as CSV.

## Watch the S3 file storage

```js title="shell"
db.serverStatus().files
```

`blobs` and `bytes` say what is stored, `damaged` should be 0, and `traffic` counts requests, with `refused` and `failed` among them. For each bucket, its limit and the last 200 requests with the reason for each refusal, run `db.adminCommand({ filesStatus: 1 })`, or look at **Buckets**, tab **Monitoring**, in the dashboard. Uploads are refused with the status 507 when about 384 MB of the disk are left.

## The log

Errors, crashes and slow queries go to files in `logs`, inside the data directory. A router has none unless you give `--logDir`. Each line is JSON in the form of MongoDB's log. They take at most 200 MB together, and the oldest go first.

**Values of documents and queries are left out** before anything is written: `{"name": "?string", "age": {"$gt": "?int"}}`. Names of databases, collections, fields and users are in it, and addresses.

| Option | |
| --- | --- |
| `--logDir <dir>` | another place, or `off` |
| `--logSize <n>` | megabytes for all files (default: 200) |
| `--slowms <n>` | from how many milliseconds on a query is slow (default: 100) |
| `--s3Log` | a line for each request to the [file storage](files.md) |

`db.adminCommand({ logRotate: 1 })` begins a new file. To follow the newest one: `tail -f` the files in `logs`, or open **Logs** in the dashboard.

## Send the log to someone

```bash title="run logs"
kalkidb logs --dbpath /data --last 2h
```

This makes one file of a time frame, `kalkidb-logs-….log`, and shows what is in it. It works whether the server runs or not. `--from` and `--to` take times with their zone, such as `2026-12-29T19:30:00+05:30`. The dashboard has the same under **Server**, and with Docker it is:

```bash
docker exec kalkidb kalkidb logs --dbpath /data --last 2h --out - > kalkidb.log
```

To see what is in such a file, with alike errors and slow queries put together:

```bash
kalkidb logs --read kalkidb.log
```

The report puts alike errors and slow queries together, and says when an index may help. What goes wrong in the shell, the [command line](command-line.md), `restore` and `backup`, where no server can note it, is written to `.kalkidb_log` in your home directory, and `kalkidb logs` adds it.
