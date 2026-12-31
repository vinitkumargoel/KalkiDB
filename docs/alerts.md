# Alerts

KalkiDB tells you by email, Slack or webhook when something is wrong. Set it up on the dashboard's page **Alerts**, or with the command
`manageAlerts`. The server has to ask for a sign-in (`--auth`), so that nobody else can make it send messages.

If you have Prometheus already, it can read [the server's numbers](metrics.md) instead.

## What is looked at

| Rule | Is wrong when | Usual value |
| --- | --- | ---: |
| `disk` | the disk with the data is this many percent full | 90 |
| `backup` | with `--backupTo`: the backup fails, or is this many minutes behind | 60 |
| `member` | a member of the replica set can't be reached, or there is no primary, for this many minutes | 1 |
| `connections` | this many percent of the allowed connections are open | 90 |
| `files` | a stored file does not match its checksum | |
| `certificate` | the server's certificate ends within this many days | 14 |

While there is a channel, the server looks every half minute. An alert is sent once, again each day while it lasts (`repeatHours`, 0 for
never), and once more when it has been over for two minutes (`resolved`). In a replica set each member looks at its own disk, connections and
certificate, and the primary tells of members. Without a primary, the first member that can be reached does.

What is wrong and what has happened is kept in memory. After a restart, what is still wrong is told once more.

## With commands

```js
db.adminCommand({ manageAlerts: "setChannel", channel: { kind: "email", host: "smtp.example.com", security: "starttls",
  user: "kalkidb", password: "...", from: "kalkidb@example.com", to: ["ops@example.com"] } })
db.adminCommand({ manageAlerts: "setChannel", channel: { kind: "slack", url: "https://hooks.slack.com/services/..." } })
db.adminCommand({ manageAlerts: "setChannel", channel: { kind: "webhook", url: "https://example.com/alerts" } })  // answers with id and secret
db.adminCommand({ manageAlerts: "test", id: "..." })                                   // { sent: true }, or why not
db.adminCommand({ manageAlerts: "setRules", rules: { disk: { on: true, value: 80 } }, repeatHours: 6 })
db.adminCommand({ manageAlerts: "get" })                                               // settings, what is wrong now, history
db.adminCommand({ manageAlerts: "deleteChannel", id: "..." })
```

`get` needs the right `serverStatus` on the cluster, the others `setParameter`. The settings are kept in the server's own data and reach all
members of a set. Passwords, signing secrets and Slack's addresses are never shown again. A dump does not take them along: set them again
after restoring one.

## What a webhook gets

```json
{"source":"KalkiDB","server":"db1:27017","alert":"disk","state":"firing","title":"The disk is filling up","message":"...","at":"2026-12-31T11:31:50.000+00:00"}
```

`state` is `firing`, `resolved` or `test`. The header `x-kalkidb-signature` is `t=<seconds>,v1=<hex>`: HMAC-SHA256 with the channel's secret
over `<seconds>.<body>`. A status from 200 to 299 counts as delivered; anything else is tried again every five minutes.

## Where it connects

Mail servers and webhooks on private networks and on the server's own machine are allowed, as only an administrator of the cluster can name
them. Link-local addresses, where clouds hand out credentials, are refused. A password is not sent without encryption to another machine.
