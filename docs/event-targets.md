# Event targets: Kafka, Redis, PostgreSQL, RabbitMQ and webhooks

KalkiDB can tell a queue, a database or a web address when a file in a bucket is stored or deleted. A **target** says where messages go, and is there for the whole
server. A **rule** of a bucket says which files and which events go to which target. For a single web address of a single bucket,
[`manageFileEvents`](files.md#tell-a-program-of-new-files) alone does.

Targets are on the dashboard's page **Event targets**, and rules in a bucket's settings under **Events**. Both can be set from a program, too. It takes `--auth`, and a user
who may write in all databases.

## Make a target

```js
db.adminCommand({ manageFileTargets: "create", target: { name: "stream", kind: "kafka", host: "kafka1.example.com,kafka2.example.com", topic: "files",
                                                         mechanism: "SCRAM-SHA-512", user: "kalkidb", password: "…", tls: true } })
// { arn: "arn:kalkidb:sqs::stream:kafka", ok: 1 }
db.adminCommand({ manageFileTargets: "test", name: "stream" })     // sends a test message now: { told: true }, or false and why
```

| `kind` | It takes | What it gets |
| --- | --- | --- |
| `kafka` | `host` (up to 20 brokers with commas between them), `topic`, `user`, `mechanism` (`PLAIN`, `SCRAM-SHA-256` or `SCRAM-SHA-512`) | a message for each event, with `bucket/name` as its key, so all events of a file are in one partition, in order. The topic has to be there |
| `redis` | `host`, `key`, `format`, `database` (0), `user` | `list`: added at its end with `RPUSH`. `stream`: an entry with the field `event`. `hash`: a mirror, see below |
| `postgresql` | `host`, `database`, `table`, `format`, `user` | `log`: a row for each event. `mirror`: see below. The table is made if it isn't there |
| `amqp` | `host`, `exchange`, `routingKey`, `vhost` (`/`), `user` (`guest`) | RabbitMQ: a lasting message for each event, which the broker has confirmed. Without an exchange, `routingKey` names the queue. Both have to be there |
| `webhook` | `url` | a signed `POST` with up to 50 events, as [described for web addresses](files.md#tell-a-program-of-new-files). `create` answers with its `secret`, once |

All but webhooks take a `password` and `tls: true`, which checks the server's certificate. `host` can have a port, as `db.example.com:5433`. A name has 1 to 64
letters, digits, dashes and `_`. There can be 50 targets. MinIO's other kinds, MySQL, NATS, MQTT, NSQ and Elasticsearch, are refused.

```js
db.adminCommand({ manageFileTargets: "list" })                                        // with buckets, waiting, told, failing: {since, why}. Never a password
db.adminCommand({ manageFileTargets: "update", target: { name: "stream", topic: "changes" } })   // the rest stays
db.adminCommand({ manageFileTargets: "update", target: { name: "stream", on: false } })          // a pause: messages wait
db.adminCommand({ manageFileTargets: "renew", name: "hook" })                         // a new secret for a webhook
db.adminCommand({ manageFileTargets: "delete", name: "stream" })                      // not while a bucket uses it
```

If `host`, `user` or `tls` changes, the password has to be given again: it goes to nobody that it wasn't meant for.

## Say what a bucket sends

With S3's own setting, as for MinIO, and a key that manages the bucket:

```python
s3.put_bucket_notification_configuration(Bucket="photos", NotificationConfiguration={"QueueConfigurations": [{
    "Id": "new pictures",
    "QueueArn": "arn:kalkidb:sqs::stream:kafka",                  # arn:minio:sqs::stream:kafka does, too
    "Events": ["s3:ObjectCreated:*", "s3:ObjectRemoved:*"],
    "Filter": {"Key": {"FilterRules": [{"Name": "prefix", "Value": "2026/"}, {"Name": "suffix", "Value": ".jpg"}]}}}]})
```

As in S3, this replaces all rules of the bucket, and an empty configuration removes them. Web addresses made with `manageFileEvents` stay as they are. Or with a command:

```js
db.adminCommand({ manageFileEvents: "create", bucket: "photos", target: "stream", events: ["stored"], prefix: "2026/", suffix: ".jpg" })   // answers with its id
```

| Event | When |
| --- | --- |
| `s3:ObjectCreated:Put`, `:Post`, `:Copy`, `:CompleteMultipartUpload` | a file was stored: by an upload, a form, a copy over S3, or in parts. A new name, and a copy made on the dashboard, count as `Put` |
| `s3:ObjectRemoved:Delete` | a file or one of its versions is gone |
| `s3:ObjectRemoved:DeleteMarkerCreated` | a file was deleted, and its versions are kept |
| `s3:ObjectCreated:*`, `s3:ObjectRemoved:*` | all of these |

Other events of S3, such as reads, tags and restores, are refused, as are Amazon's own queues, topics and functions. A bucket can have 100 rules. Two rules that would
tell one target of the same event of the same file are refused.

## What a message has

```json
{"EventName": "s3:ObjectCreated:Put", "Key": "photos/2026/my cat.jpg", "Records": [{"eventSource": "aws:s3", "eventName": "ObjectCreated:Put", "…": "…"}]}
```

`Records` has one record, [as S3 writes them](files.md#tell-a-program-of-new-files). A table for a `log` has the columns `key`, `sequencer`, `event_time` and `event_data`, and `(key, sequencer)` is unique, so an event that comes twice is there once.

**A mirror** (`format: "hash"` in Redis, `"mirror"` in PostgreSQL) has one entry for each file that is there now: `bucket/name` and the newest event. When the file is
deleted, its entry goes. It has only files that were stored or changed after the rule was made.

## What is promised

- **At least once, in order for each file,** as for web addresses. The same event can come twice, with the same `sequencer`.
- **A target that is away holds nothing up.** Uploads don't wait for it. Messages wait on the disk, about 100,000 for each target and for up to a day, and are tried again after
  1, 2, 4 seconds and so on, up to every 15 minutes. What is older or more is dropped, and the log says so.
- **Only public addresses,** unless `--fileEventsTo` names them, as `--fileEventsTo 10.0.0.5`. This is so for each broker that Kafka names, too. Without TLS a password is sent
  only to an address that is named there.
- Passwords and secrets are kept in the database, where no user can read them, but they are in backups, as the users are.
