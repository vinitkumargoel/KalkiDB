---
title: Server options
description: "Every command line option and environment variable of the KalkiDB server, with defaults: network, memory, S3, backups, TLS."
seo: "Server options and environment variables | KalkiDB"
---

These are the options of the server itself. Options go behind the program's name, as `--port 27018` or `--port=27018`. An option that comes twice, has an empty value or can't do anything is refused. `kalkidb --help` prints this list for your version.

## Basics

| Option | |
| --- | --- |
| `--dbpath <dir>` | where the data is kept (default: `./data`) |
| `--port <n>` | the port (default: 27017) |
| `--bind_ip <addresses>` | addresses to listen on, with commas (default: `127.0.0.1`; `0.0.0.0` for all) |
| `--auth` | users have to sign in |
| `--noAuth` | let everyone in, also from other machines |
| `--noscripting` | run no JavaScript of clients |
| `--setParameter <name>=<value>` | set a parameter. `getParameter` lists them |
| `--help`, `--version` | |

## Resources

| Option | |
| --- | --- |
| `--memoryLimit <n>` | megabytes for indexes, 0 for any amount (default: three quarters of the memory) |
| `--columnMemory <n>` | megabytes for [columns](performance.md#queries-over-a-whole-collection), 0 for none (default: an eighth) |
| `--replyMemory <n>` | megabytes of replies that wait for slow clients, at least 64 (default: a sixth of the memory) |
| `--threads <n>` | event loops, the threads that serve connections, 1 to 1024 (default: one for each core, at least 4) |
| `--maxConns <n>` | most clients at a time (default: 80% of the open files allowed, up to 65536) |
| `--compress` | [compress](performance.md#save-disk-space) data and stored files |
| `--no-compress` | not even time series |
| `--networkMessageCompressors <names>` | `snappy,zstd,zlib`, or `disabled` |

## Dashboard, HTTP API, AI agents and S3

| Option | |
| --- | --- |
| `--dashboard <address:port>` | the [dashboard](dashboard.md) (default: 1000 above the port, this machine only), or `off` |
| `--mcp <address:port>` | [AI agents](ai-agents.md) |
| `--mcpProxy <addresses>` | web servers in front of it that are believed |
| `--agentHistory <days>` | how long their changes are kept, 0 for ever (default: 365) |
| `--dashboardProxy <addresses>` | web servers in front of the dashboard that are believed |
| `--http <address:port>` | the [HTTP API](http-api.md) |
| `--httpProxy <addresses>` | web servers in front of it that are believed |
| `--s3 <address:port>` | [file storage](files.md), by convention on port 31017 |
| `--s3Proxy <addresses>` | web servers in front of it that are believed |
| `--s3Domain <names>` | domains below which each bucket has a name of its own |
| `--filesOn <folders>` | spreads stored files [over several drives](files.md#several-drives), of which some may fail |
| `--filesSpare <n>` | how many of them may fail, 1 of 2 or 3 and 2 of 4 to 7 unless given |
| `--filesLend <folders>` | lets other servers with the same `--keyFile` use these folders as drives |
| `--sftp <address:port>` | the same files [over SFTP](files.md#use-sftp-filezilla-and-scp), by convention on port 33017 |
| `--sftpProxy <addresses>` | tunnels and load balancers in front of it, which say with the PROXY protocol whose connections they pass on |
| `--metrics <address:port>` | numbers for [Prometheus](monitoring.md#prometheus-and-health-checks) and a health check, by convention on port 32017 |
| `--metricsProxy <addresses>` | web servers in front of it that are believed |
| `--proxy <addresses>` | the same as `--sftpProxy` for the database's own port |
| `--fileEventsTo <addresses>` | private addresses that may be [told of new files](file-buckets.md#tell-a-program-of-new-files), as webhooks, queues or databases, or take old ones as [cheaper storage](file-buckets.md#move-old-files-to-cheaper-storage) |
| `--bucketCopiesTo <addresses>` | private addresses that may get [copies of buckets](file-buckets.md#keep-a-copy-on-another-server) |

A port alone, as in `--http 30017`, listens on this machine only. `--mcp`, `--http`, `--s3` and `--sftp` need `--auth`, are off unless given, and don't work in a [sharded cluster](sharding.md).

## Log

| Option | |
| --- | --- |
| `--logDir <dir>` | where the [log files](monitoring.md#the-log) go, or `off` |
| `--logSize <n>` | megabytes for all of them, at least 10 (default: 200, less on a small disk) |
| `--slowms <n>` | from when on an operation is slow (default: 100) |
| `--s3Log` | a line for each request to the file storage |

## Backups and repair

| Option | |
| --- | --- |
| `--backupTo <place>` | [save every change](backups.md) to a directory or `s3://bucket/prefix` |
| `--backupKey <file>` | encrypt it |
| `--backupEvery <seconds>` | default: 10 |
| `--backupFull <hours>` | default: 24 |
| `--backupKeep <days>` | default: 7 |
| `--repairTo <dir>` | [save what can be read](recovery.md#damaged-files) of a damaged database, and end |

## Replica sets and clusters

| Option | |
| --- | --- |
| `--replSet <name>` | be a member of this [replica set](replica-sets.md) |
| `--keyFile <file>` | the secret of the members. Turns on `--auth` |
| `--oplogSize <n>` | megabytes of changes that are kept (default: 990) |
| `--shardsvr`, `--configsvr` | be a part of a [cluster](sharding.md) |
| `--configdb <set/host:port,…>` | be a router |

## Parameters

`--setParameter <name>=<value>` sets one at the start, and `db.adminCommand({ setParameter: 1, <name>: <value> })` changes many while the server runs. `db.adminCommand({ getParameter: "*" })` lists all. The ones you are likely to need:

| Parameter | Default | |
| --- | --- | --- |
| `cursorTimeoutMillis` | 600000 | how long an idle cursor stays |
| `transactionLifetimeLimitSeconds` | 60 | how long a transaction may stay open |
| `ttlMonitorEnabled` | true | delete expired documents |
| `ttlMonitorSleepSecs` | 60 | how often |
| `resyncAutomatically` | true | a damaged or lagging member copies the data again |
| `orphanCleanupDelaySecs` | 900 | when a shard deletes what it has moved away |
| `notablescan` | false | refuse queries that would read every document |
| `tlsUseSystemCA` | false | trust the authorities that the system trusts, at the start only |

## TLS

| Option | |
| --- | --- |
| `--tlsMode <mode>` | `disabled`, `allowTLS`, `preferTLS` or `requireTLS` |
| `--tlsCertificateKeyFile <file>` | the server's certificate and private key |
| `--tlsCertificateKeyFilePasswordFile <file>` | what the key is locked with |
| `--tlsCAFile <file>` | who may sign clients' certificates |
| `--tlsCRLFile <file>` | certificates that no longer count |
| `--tlsClusterFile`, `--tlsClusterPasswordFile`, `--tlsClusterCAFile` | the same for members of a set |
| `--tlsAllowConnectionsWithoutCertificates` | clients need no certificate |
| `--tlsAllowInvalidCertificates` | let in clients whose certificate doesn't hold |
| `--tlsAllowInvalidHostnames` | accept other members' certificates made for another host name |
| `--tlsCertificateKeyFilePassword <text>`, `--tlsClusterPassword <text>` | the password itself. Others on the machine can see it, so use the file |
| `--tlsDisabledProtocols <list>` | `TLS1_2` or `TLS1_3` |
| `--tlsLogVersions <list>` | note who uses these in the log |

TLS needs `--tlsMode`, `--tlsCertificateKeyFile` and `--tlsCAFile` (or `--setParameter tlsUseSystemCA=true`). MongoDB's older `--ssl…` names work too.

## What goes together

| If you give | Then |
| --- | --- |
| `--mcp`, `--http`, `--s3` or `--sftp` | `--auth` is needed, and no sharded cluster |
| `--bind_ip` with other machines' addresses | `--auth`, `--noAuth` or TLS with client certificates is needed |
| `--auth` and `--replSet` | `--keyFile` is needed |
| `--shardsvr` or `--configsvr` | `--replSet` is needed. Only one of them or `--configdb` |
| `--configdb` | no `--dbpath`, `--replSet`, `--compress` or `--backupTo` |
| `--backupKey`, `--backupEvery`, `--backupFull`, `--backupKeep` | only with `--backupTo` |
| `--s3Proxy`, `--s3Log`, `--s3Domain` | only with `--s3` |
| `--filesSpare` | only with `--filesOn` |
| `--filesLend` | only with `--keyFile` |
| `--httpProxy`, `--mcpProxy`, `--sftpProxy`, `--metricsProxy` | only with `--http`, `--mcp`, `--sftp` or `--metrics` |
| `--repairTo` | only with `--dbpath` |

## Environment

| Variable | |
| --- | --- |
| `KALKIDB_ROOT_USERNAME`, `KALKIDB_ROOT_PASSWORD` | the first user. Turns on `--auth` |
| `KALKIDB_ROOT_PASSWORD_FILE` | a file with the password instead |
| `KALKIDB_URI`, `KALKIDB_PASSWORD` | for the [shell](shell.md) and the [command line](command-line.md) |
| `KALKIDB_READ_ONLY` | the command line changes nothing |
| `AWS_REGION`, `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN`, `AWS_ENDPOINT_URL_S3` | for `--backupTo s3://…`. Not for the S3 storage that the server itself offers |
| `CF_ACCESS_CLIENT_ID`, `CF_ACCESS_CLIENT_SECRET` | for the same, if Cloudflare Access protects that place |

## The program's other commands

| Command | |
| --- | --- |
| `kalkidb shell` | [a prompt](shell.md) |
| `kalkidb help` | [operations for scripts](command-line.md) |
| `kalkidb logs` | [the log of a time frame](monitoring.md#send-the-log-to-someone) |
| `kalkidb backup list`, `verify`, `common` | [look at a backup](backups.md#is-it-working) |
| `kalkidb restore` | [bring it back](backups.md#the-machine-is-lost) |
