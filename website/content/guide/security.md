---
title: Security
description: Users and roles, other machines, TLS, and what to check before you open a server.
group: Run it
order: 40
---

At first a server only listens on its own machine and asks nobody for a password. Before other machines may reach it:

1. Start it with `--auth`.
2. Make the first user at once.
3. Give each application a user of its own.
4. Turn on TLS.
5. Let only the machines that need it reach its ports.

## Make the first user

While there are no users, a connection from the same machine may make one:

```bash
kalkidb shell admin --eval 'db.createUser({ user: "admin", pwd: passwordPrompt(), roles: ["root"] })'
```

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

## Let other machines in

```bash
kalkidb --auth --bind_ip 0.0.0.0
```

The server refuses an address that isn't this machine's without `--auth`. `--noAuth` insists, for a network that only you can reach. Let the firewall pass port 27017 only for your applications, and nobody to the dashboard's 28017.

## Encrypt connections

```bash
kalkidb --auth --bind_ip 0.0.0.0 --tlsMode requireTLS \
  --tlsCertificateKeyFile server.pem --tlsCAFile ca.pem \
  --tlsAllowConnectionsWithoutCertificates
```

`server.pem` holds the certificate and its private key. The last option is for clients that bring no certificate of their own. Connect with:

```bash
kalkidb shell "mongodb://admin@db.example.com/shop?authSource=admin" --tls --tlsCAFile ca.pem
```

| `--tlsMode` | Takes |
| --- | --- |
| `disabled` | plain connections only. The default |
| `allowTLS`, `preferTLS` | both |
| `requireTLS` | encrypted ones only |

The dashboard, `--http`, `--mcp` and `--s3` use the same certificate. Replace the files and run `db.adminCommand({ rotateCertificates: 1 })` to renew it without a restart.

**Certificates instead of passwords:** make a user in the database `$external` whose name is the certificate's subject, and sign in with the mechanism `MONGODB-X509`.

## Keep the secrets

- **Not on a command line,** where others on the machine can read them. The tools ask, or take `--passwordFile`.
- **The data directory isn't encrypted.** Put it on an encrypted disk if someone could take the disk. It also holds the secrets of `--s3` keys.
- **Encrypt backups** with `--backupKey`, and keep a copy of that file elsewhere.
- **The log** never holds passwords or values of documents. The profiler (`system.profile`) keeps whole queries.

## Take away what you don't use

`--noscripting` turns off JavaScript in the server, and `--dashboard off` the dashboard. The HTTP API, MCP and file storage are off until you turn them on.

## Guessing passwords

After 10 wrong passwords from one address within a minute, answers to more of them wait for 1 to 30 seconds. That stops guessing. Use long random passwords all the same: `openssl rand -hex 24`.
