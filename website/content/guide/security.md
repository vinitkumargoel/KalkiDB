---
title: Security
description: "Secure a KalkiDB server before others reach it: passwords, users and roles, TLS, firewall ports and keys for S3 file storage."
seo: "Secure the database and S3 storage | KalkiDB"
---

At first a server only listens on its own machine and asks nobody for a password. Everyone who can sign in to the machine can read and change everything. Before other machines may reach it, do these five things:

1. Start it with `--auth`.
2. Make the first user at once.
3. Give each application a user of its own.
4. Turn on TLS.
5. Let only the machines that need it reach its ports.

## Make the first user

While there are no users, a connection from the same machine may make one. Start the server with `--auth`, then run this on the same machine, in a second terminal. It asks for the new password and answers `{ ok: 1 }`:

```bash
kalkidb shell admin --eval 'db.createUser({ user: "admin", pwd: passwordPrompt(), roles: ["root"] })'
```

From now on, sign in with `kalkidb shell admin -u admin -p`. A *role* is a named set of rights, and `root` is all of them.

The dashboard asks for the first user too. In containers and scripts, name it in the environment. This turns on `--auth` as well:

```bash
KALKIDB_ROOT_USERNAME=admin KALKIDB_ROOT_PASSWORD_FILE=/run/secrets/db kalkidb --dbpath /data
```

## Give each application a user

```js title="shell auth"
db.getSiblingDB("admin").createUser({ user: "app", pwd: "a long random one", roles: [{ role: "readWrite", db: "shop" }] })
```

At a prompt, write `passwordPrompt()` in place of the password. The dashboard does the same under **Users**.

| Role | Allows |
| --- | --- |
| `read`, `readWrite` | the data of one database |
| `dbAdmin`, `userAdmin`, `dbOwner` | its indexes and settings, its users, or both and the data |
| `readAnyDatabase`, `readWriteAnyDatabase`, `dbAdminAnyDatabase`, `userAdminAnyDatabase` | the same for all databases |
| `clusterMonitor` | to look at how the server does |
| `hostManager`, `clusterManager`, `clusterAdmin` | to run servers and clusters |
| `backup`, `restore` | what the tools need |
| `root` | everything. For people, not for applications |

A role of your own can allow a single collection:

```js title="shell auth"
db.getSiblingDB("shop").createRole({
  role: "orderReader",
  privileges: [{ resource: { db: "shop", collection: "orders" }, actions: ["find"] }],
  roles: [],
})
db.getSiblingDB("admin").createUser({ user: "report", pwd: "another long one", roles: [{ role: "orderReader", db: "shop" }] })
```

Change them later:

```js title="shell auth"
use admin
db.changeUserPassword("app", "a new long one")
db.grantRolesToUser("app", [{ role: "read", db: "stock" }])
db.revokeRolesFromUser("app", [{ role: "read", db: "stock" }])
db.dropUser("report")
```

## What is off until you turn it on

| Door | Turned on by | Needs `--auth` | In a sharded cluster |
| --- | --- | --- | --- |
| [AI agents over MCP](ai-agents.md) | `--mcp <port>` | yes | no |
| [HTTP API](http-api.md) | `--http <port>` | yes | no |
| [S3 file storage](files.md) | `--s3 <port>` | yes | no |

A port given alone, as in `--http 30017`, listens on this machine only. The [dashboard](dashboard.md) is on from the start, for this machine only. To open it to others it needs `--auth`.

## Let other machines in

```bash
kalkidb --auth --bind_ip 0.0.0.0
```

`--bind_ip 0.0.0.0` means: listen on all of this machine's network addresses. The server refuses that without `--auth`. `--noAuth` insists, for a network that only you can reach. In the firewall, open only what is used, and only to the machines that use it:

| Port | For | Open it to |
| --- | --- | --- |
| 27017 | the database | your applications |
| 31017 | file storage, if you give `--s3 0.0.0.0:31017` | your applications, or whoever downloads files |
| 33017 | the same files over SFTP, if you give `--sftp 0.0.0.0:33017` | your applications, or whoever sends files |
| 30017 | the HTTP API, if you give `--http 0.0.0.0:30017` | your applications |
| 29017 | AI agents, if you give `--mcp 0.0.0.0:29017` | the machines that run your agents |
| 28017 | the dashboard | nobody. Use a tunnel: `ssh -L 28017:localhost:28017 <server>` |

Docker publishes ports past the machine's firewall, so write `127.0.0.1:27017:27017` where only this machine needs one.

## Encrypt connections

```bash
kalkidb --auth --bind_ip 0.0.0.0 --tlsMode requireTLS \
  --tlsCertificateKeyFile server.pem --tlsCAFile ca.pem \
  --tlsAllowConnectionsWithoutCertificates
```

TLS encrypts what goes over the network. `server.pem` holds the server's certificate and its private key, and `ca.pem` the certificate of whoever signed it. The last option is for clients that bring no certificate of their own. Connect with:

```bash
kalkidb shell "mongodb://admin@db.example.com/shop?authSource=admin" --tls --tlsCAFile ca.pem
```

| `--tlsMode` | Takes |
| --- | --- |
| `disabled` | plain connections only. The default |
| `allowTLS`, `preferTLS` | both |
| `requireTLS` | encrypted ones only |

The dashboard, `--http`, `--mcp` and `--s3` use the same certificate. Replace the files and run `db.adminCommand({ rotateCertificates: 1 })` to renew it without a restart.

Without TLS, whoever is between an application and the server can read the data.

A server with a `--tlsCAFile` asks every client for a certificate, unless you give `--tlsAllowConnectionsWithoutCertificates`. Don't use `--tlsAllowInvalidCertificates` outside tests: it gives up most of what TLS is for.

**Certificates instead of passwords:** make a user in the database `$external` whose name is the certificate's subject, as `openssl x509 -in client.pem -noout -subject -nameopt RFC2253` prints it behind `subject=`, and sign in with the mechanism `MONGODB-X509`:

```bash
kalkidb shell "mongodb://db.example.com/shop" --tls --tlsCAFile ca.pem \
  --tlsCertificateKeyFile client.pem --authenticationMechanism MONGODB-X509
```

## Protect stored files (S3)

The [file storage](files.md) is off until you start with `--s3`. Its port answers nobody without a key or a signed link, apart from files that you opened to everyone.

- **Give each application a key for its own bucket,** with no more than it needs. `read` gets files, `write` also stores and deletes them, `manage` also changes the bucket's settings and deletes old versions for good.
- **Keep the secret on your server.** Never put it into a web page: hand the browser a [signed link](files.md#let-a-browser-download-or-upload), with a short life.
- **Use TLS,** because whoever reads a signed link on its way can use it until it ends.
- **Open only what is meant for everyone,** such as `photos/public/*`, with a [bucket policy](file-buckets.md).

A key for one bucket, from one network, until a date:

```js title="shell auth"
db.adminCommand({ manageS3Keys: "create", label: "shop uploads", access: [{ bucket: "photos", level: "write" }], from: ["10.0.0.0/8"], expires: ISODate("2027-12-31") })
db.adminCommand({ manageS3Keys: "list" })
```

The first prints the `id` and the `secret`, this once. The second never shows a secret. If one has leaked, `db.adminCommand({ manageS3Keys: "renew", id: "KALKI…" })` gives the key a new secret and ends the old one at once.

### Limit a key to a folder

`folder` and `can` say where a key works and what it may do there: any of `read`, `upload` and `delete`.

```js title="shell auth"
db.adminCommand({ manageS3Keys: "create", label: "scanner", access: [{ bucket: "photos", folder: "scans/", can: ["read", "upload"] }] })
```

For conditions, or to refuse something, make a policy in the form of S3's. A refusal (`Deny`) always wins over a permission. This one refuses every deletion, and gives that to a group:

```js title="shell auth"
db.adminCommand({ manageS3Access: "setPolicy", name: "never-delete", policy: { Version: "2012-10-17", Statement: [{ Effect: "Deny", Action: "s3:Delete*", Resource: "*" }] } })
db.adminCommand({ manageS3Access: "setGroup", name: "photo-team", access: [{ bucket: "photos", level: "write" }], policies: ["never-delete"] })
```

Put a key into the group with `groups: ["photo-team"]`, or a database user with `manageS3Access: "setUser"`. The server refuses to save a policy with anything in it that it doesn't understand. The [dashboard](dashboard.md) has all of this under Buckets, in the tab Access, with a check of who may do what.

## Replica sets and clusters

- **The key file** makes a server a member, which may do everything. Make a long random one (`openssl rand -base64 756`), use the same for all members, and let only the server's user read it. The server refuses a key file that others can read.
- **Members talk in plain text without TLS.** Between machines, turn on TLS with `--tlsClusterFile`.
- **Let applications reach the routers only,** never the shards or config servers. A user needs the role `directShardOperations` to read or change data on a shard directly.

## Keep the secrets

- **Not on a command line,** where others on the machine can read them. The tools ask, or take `--passwordFile`.
- **The data directory isn't encrypted.** It holds stored files and, unencrypted, the secrets of `--s3` keys. Put it on an encrypted disk if someone could take the disk.
- **Encrypt backups** with `--backupKey`, and keep a copy of that file elsewhere.
- **The log** never holds passwords or values of documents. The profiler (`system.profile`) keeps whole queries.

The server also warns when others on the machine can read a key file or a password file. `chmod 400` fixes that.

## Turn off what you don't use

`--noscripting` turns off JavaScript in the server, and `--dashboard off` the dashboard. The HTTP API, MCP and file storage are off until you turn them on.

## Slow down password guessing

After 10 wrong passwords from one address within a minute, answers to more of them wait for 1 to 30 seconds. That stops guessing. Use long random passwords all the same: `openssl rand -hex 24`.

Next: set up [backups](backups.md), and decide what to [watch](monitoring.md).

The Linux packages run the server as a user of its own, which may not change the system, see other users' files or become root. `systemd-analyze security kalkidb` shows what it may do.

## Before you go live

- `--auth` is on, and the first user exists
- each application has its own user with rights for its own database
- TLS is on for every connection that leaves the machine
- the firewall opens only the ports in use, and not the dashboard's
- key files and password files can be read by the server's user only
- [backups](backups.md) run, are encrypted, and a restore was tried
