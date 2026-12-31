---
title: Bucket settings
seo: "S3 bucket versioning, lifecycle and policy | KalkiDB"
description: "Set up S3 buckets on your own server: versioning, lifecycle rules, public folders, static websites, size limits and file events."
---

A bucket holds files. All of this can be set in the [dashboard](dashboard.md) under **Buckets**, on the bucket's tab **Settings**, or with the programs for S3. Settings need an access key with the level `manage`.

The commands below use the `aws` program, set up as in [store files](files.md#upload-your-first-file-with-the-aws-cli), and `s3` is the [boto3 client](files.md#use-python-and-boto3) from the same page.

## Keep old versions of files (S3 versioning)

```bash title="aws"
aws s3api put-bucket-versioning --bucket photos --versioning-configuration Status=Enabled
aws s3api list-object-versions --bucket photos --prefix cat.jpg
```

From then on, whatever is replaced or deleted stays. The second command lists each version with its `VersionId`. Bring an old version back by copying it over the file with that id, or with the button in the dashboard:

```bash
aws s3api copy-object --bucket photos --key cat.jpg --copy-source "photos/cat.jpg?versionId=…"
```

- Deleting a file only marks it as deleted. Delete the mark by its id (listed under `DeleteMarkers`), and the file is back.
- Every version takes its whole room until it is deleted by its id, or by a rule.
- Only a key with the level `manage` deletes a version for good. Give programs `write`.
- There is no way back to an older KalkiDB once a bucket keeps versions.

## Delete old files automatically (lifecycle rules)

```python title="boto3"
s3.put_bucket_lifecycle_configuration(Bucket="photos", LifecycleConfiguration={"Rules": [
    {"ID": "logs", "Status": "Enabled", "Filter": {"Prefix": "logs/"}, "Expiration": {"Days": 30}},
    {"ID": "tidy", "Status": "Enabled", "Filter": {}, "NoncurrentVersionExpiration": {"NoncurrentDays": 90},
     "AbortIncompleteMultipartUpload": {"DaysAfterInitiation": 2}}]})
```

The first rule deletes files under `logs/` after 30 days. The second deletes old versions after 90 days, and uploads that were never finished after 2. Rules can choose files by the beginning of the name, tags and size. The server looks once an hour, so a file goes up to an hour after its time.

## Move old files to cheaper storage

Old files can leave your disk for Amazon S3 or a service like it, Google Cloud Storage or Azure Blob Storage. Programs read them from KalkiDB as before. Say where they go on the dashboard's page **Buckets**, tab **Cheaper storage**, or with a command:

```js
db.adminCommand({ manageFileTiers: "create", name: "COLD", kind: "s3", endpoint: "https://s3.eu-central-1.example.com", region: "eu-central-1", bucket: "old-files", id: "AKIA…", secret: "…" })
```

Then name it in a rule as the storage class:

```python
s3.put_bucket_lifecycle_configuration(Bucket="photos", LifecycleConfiguration={"Rules": [
    {"ID": "old", "Status": "Enabled", "Filter": {"Prefix": "2024/"}, "Transitions": [{"Days": 90, "StorageClass": "COLD"}]}]})
```

- The copy on your disk goes only when the moved one has been checked.
- While the other service is away, reading a moved file is refused with 503. Everything else goes on.
- Files under 128 KB stay on your disk, unless the rule has a size of its own.
- To bring a file back, copy it onto itself with `--storage-class STANDARD`.
- **A backup doesn't hold the content of moved files.** Set `keepDays` to at least as long as you keep backups.
- There is no way back to an older KalkiDB once files have moved.

Google and Azure need [other fields](https://github.com/vinitkumargoel/kalkidb/blob/main/docs/files.md#moving-old-files-to-cheaper-storage).

## Copy or delete many files at once

A job runs on the server, and goes on when your program ends or the server restarts. Make one on the dashboard's page **Buckets**, tab **Jobs**, or with a command:

```js
db.adminCommand({ manageFileJobs: "create", kind: "copy", bucket: "photos", prefix: "2024/", toBucket: "archive" })
db.adminCommand({ manageFileJobs: "create", kind: "expire", bucket: "photos", prefix: "tmp/", days: 30 })
db.adminCommand({ manageFileJobs: "list" })
```

`expire` deletes files, as a program would: a bucket that keeps versions keeps them as old ones. A copy leaves files that are there already, unless you say `replace: true`. `manageFileJobs: "get"` with the `id` names each file that failed, and why.

## Tag files and find them

A tag is a name with a value that you give a file, such as `project=zoo`.

```bash title="aws"
aws s3api put-object-tagging --bucket photos --key 2026/cat.jpg --tagging 'TagSet=[{Key=project,Value=zoo}]'
```

A file has up to 10. The database finds files by a tag, with an index:

```js title="shell auth"
db.getSiblingDB("kalkidb_files").objects.find({ b: "photos", g: ["project", "zoo"] }, { k: 1, n: 1 })
```

## Make a folder public with a bucket policy

By default every request needs an access key or a [presigned link](files.md#share-a-file-with-a-presigned-link). This opens one folder, so that anyone can read it at a plain address:

```bash title="aws"
aws s3api put-bucket-policy --bucket photos --policy '{"Version": "2012-10-17", "Statement": [
  {"Effect": "Allow", "Principal": "*", "Action": "s3:GetObject", "Resource": "arn:aws:s3:::photos/public/*"}]}'
```

`http://host:31017/photos/public/cat.jpg` then works without a key. `aws s3api delete-bucket-policy --bucket photos` closes it again.

A bucket policy can also name access keys and users, and refuse something to all. This one closes a folder, whatever else a key may do:

```bash title="aws"
aws s3api put-bucket-policy --bucket photos --policy '{"Version": "2012-10-17", "Statement": [
  {"Effect": "Deny", "Principal": "*", "Action": "s3:*", "Resource": "arn:aws:s3:::photos/private/*"}]}'
```

To name a key or a user, write `"Principal": {"AWS": "arn:aws:iam:::user/KALKI…"}` with the id of the key or the name of the user. [More about access rights](security.md#limit-a-key-to-a-folder)

## Host a static website from a bucket

```bash title="aws"
aws s3 mb s3://www
aws s3 website s3://www --index-document index.html --error-document 404.html
```

Upload your pages with `aws s3 sync ./site s3://www`, and open them to everyone with a policy as above, for `arn:aws:s3:::www/*`. `http://host:31017/www/` then shows `index.html`, and so does each folder. Links in the pages have to be relative.

> [!WARNING]
> All websites of a server share one address, so scripts of one can reach what another keeps in the browser. Give the port a host name of its own, and don't host pages of people you don't trust.

## Limit the size of a bucket

A bucket can have a limit in bytes, in files, or both. Set it in the dashboard. An upload that would go over it is refused with `QuotaExceeded`.

## Tell a program of new files

A bucket can have up to ten web addresses of your own programs that are told when a file was stored or deleted. Make one as a user who may write in all databases:

```js title="shell auth"
const hook = db.adminCommand({ manageFileEvents: "create", bucket: "photos", url: "https://shop.example.com/new-photo", events: ["stored"], prefix: "2026/", suffix: ".jpg" })
db.adminCommand({ manageFileEvents: "list", bucket: "photos" })
db.adminCommand({ manageFileEvents: "delete", bucket: "photos", id: hook.id })
```

The address gets a `POST` with JSON in the form of S3's event messages. Check who sends it with the `secret` from the first answer (here in Python, where `body` is the request's bytes):

```python
t, v1 = (p.split("=")[1] for p in request.headers["X-KalkiDB-Signature"].split(","))
mine = hmac.new(secret.encode(), t.encode() + b"." + body, "sha256").hexdigest()
ok = hmac.compare_digest(mine, v1) and abs(time.time() - int(t)) < 300
```

- Answer with a status from 200 to 299 within 10 seconds, and do long work afterwards. Otherwise the message comes again, for up to a day.
- The same message can come twice. Its `sequencer` is the same then.
- Addresses in private networks are refused unless `--fileEventsTo` names them, as `--fileEventsTo 127.0.0.1,10.0.0.0/8`.

`{ manageFileEvents: "test", … }` sends a test message, and `"renew"` makes a new secret.

## Send events to Kafka, Redis, PostgreSQL or RabbitMQ

Make a target once for the server, on the dashboard's page **Event targets** or with a command. Then name it in a bucket's settings, or in S3's own notification setting:

```js title="shell auth"
db.adminCommand({ manageFileTargets: "create", target: { name: "stream", kind: "kafka", host: "kafka.example.com:9092", topic: "files" } })
db.adminCommand({ manageFileTargets: "list" })
```

```python
s3.put_bucket_notification_configuration(Bucket="photos", NotificationConfiguration={"QueueConfigurations": [
    {"QueueArn": "arn:kalkidb:sqs::stream:kafka", "Events": ["s3:ObjectCreated:*", "s3:ObjectRemoved:*"]}]})
```

- The kinds are `kafka`, `redis`, `postgresql`, `amqp` (RabbitMQ) and `webhook`. MySQL, NATS, MQTT, NSQ and Elasticsearch are not among them.
- Redis and PostgreSQL can also hold a mirror: one entry for each file that is there.
- Messages wait for up to a day while a target is away, and uploads never wait for it.

[All settings of targets](https://github.com/vinitkumargoel/kalkidb/blob/main/docs/event-targets.md) are in the source's documentation.

## Keep a copy on another server

A bucket can have live copies on up to ten other servers: KalkiDB, MinIO, Amazon S3 or any other that speaks S3. Make the bucket there, and a key that may read and write it. Then choose "Add a copy" in the bucket's settings on the dashboard, or run:

```js title="JavaScript"
db.adminCommand({ manageBucketCopies: "create", bucket: "photos", url: "https://files.eu.example.com", to: "photos-copy", accessKey: "KALKI…", secretKey: "…" })
```

- Each change goes there within moments. If the other server is away, changes wait, and are copied when it is back.
- Files that you delete here stay there, unless you add `deletes: true`.
- Only the newest state of each file is copied, with its headers, tags and locks. Older versions are not.
- Two servers may copy to each other. Nothing goes in circles.
- Addresses in private networks are refused unless `--bucketCopiesTo` names them, as `--bucketCopiesTo 10.0.0.0/8`.

`{ manageBucketCopies: "list", … }` says how many files wait and what went wrong. `"update"` with `on: false` pauses a copy, `"compare"` looks through all files, and `"delete"` ends it. For rules by prefix and tag, use S3's own `put-bucket-replication` afterwards.

**Next:** [keep small images in the database](small-files.md), or [back up the files](backups.md).
