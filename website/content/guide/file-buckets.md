---
title: Bucket settings
description: Keep old versions, delete files after a time, open a folder for everyone, host a website, and hear of new files.
group: Files
order: 31
---

All of this can be set in the [dashboard](dashboard.md) under **Buckets**, on the bucket's tab **Settings**, or with the programs for S3. Settings need a key with the level `manage`.

## Keep older versions

```bash title="aws"
aws s3api put-bucket-versioning --bucket photos --versioning-configuration Status=Enabled
aws s3api list-object-versions --bucket photos --prefix cat.jpg
```

From then on, whatever is replaced or deleted stays. Bring an old version back by copying it over the file, or with the button in the dashboard:

```bash
aws s3api copy-object --bucket photos --key cat.jpg --copy-source "photos/cat.jpg?versionId=…"
```

- Every version takes its whole room until it is deleted by its id, or by a rule.
- Only a key with the level `manage` deletes a version for good. Give programs `write`.
- There is no way back to an older KalkiDB once a bucket keeps versions.

## Delete old files by themselves

```python title="boto3"
s3.put_bucket_lifecycle_configuration(Bucket="photos", LifecycleConfiguration={"Rules": [
    {"ID": "logs", "Status": "Enabled", "Filter": {"Prefix": "logs/"}, "Expiration": {"Days": 30}},
    {"ID": "tidy", "Status": "Enabled", "Filter": {}, "NoncurrentVersionExpiration": {"NoncurrentDays": 90},
     "AbortIncompleteMultipartUpload": {"DaysAfterInitiation": 2}}]})
```

Rules can choose files by the beginning of the name, tags and size. The server looks once an hour.

## Tags

```bash title="aws"
aws s3api put-object-tagging --bucket photos --key 2026/cat.jpg --tagging 'TagSet=[{Key=project,Value=zoo}]'
```

A file has up to 10. The database finds files by a tag, with an index:

```js title="shell auth"
db.getSiblingDB("kalkidb_files").objects.find({ b: "photos", g: ["project", "zoo"] }, { k: 1, n: 1 })
```

## Files for everyone

By default every request needs a key or a link. This opens one folder, so that anyone can read it at a plain address:

```bash title="aws"
aws s3api put-bucket-policy --bucket photos --policy '{"Version": "2012-10-17", "Statement": [
  {"Effect": "Allow", "Principal": "*", "Action": "s3:GetObject", "Resource": "arn:aws:s3:::photos/public/*"}]}'
```

`http://host:31017/photos/public/cat.jpg` then works without a key. `aws s3api delete-bucket-policy --bucket photos` closes it again.

## A website

```bash title="aws"
aws s3 mb s3://www
aws s3 website s3://www --index-document index.html --error-document 404.html
```

It needs a policy that opens its files, as above. `http://host:31017/www/` then shows `index.html`, and so does each folder. Links in the pages have to be relative.

> [!WARNING]
> All websites of a server share one address, so scripts of one can reach what another keeps in the browser. Give the port a host name of its own, and don't host pages of people you don't trust.

## Limit the size

A bucket can have a limit in bytes, in files, or both. Set it in the dashboard. An upload that would go over it is refused with `QuotaExceeded`.

## Tell a program of new files

A bucket can have up to ten web addresses that are told when a file was stored or deleted:

```js title="shell auth"
const hook = db.adminCommand({ manageFileEvents: "create", bucket: "photos", url: "https://shop.example.com/new-photo", events: ["stored"], prefix: "2026/", suffix: ".jpg" })
db.adminCommand({ manageFileEvents: "list", bucket: "photos" })
db.adminCommand({ manageFileEvents: "delete", bucket: "photos", id: hook.id })
```

The address gets a `POST` with JSON in the form of S3's event messages. Check who sends it with the `secret` from the first answer:

```python
t, v1 = (p.split("=")[1] for p in request.headers["X-KalkiDB-Signature"].split(","))
mine = hmac.new(secret.encode(), t.encode() + b"." + body, "sha256").hexdigest()
ok = hmac.compare_digest(mine, v1) and abs(time.time() - int(t)) < 300
```

- Answer with a status from 200 to 299 within 10 seconds, and do long work afterwards. Otherwise the message comes again, for up to a day.
- The same message can come twice. Its `sequencer` is the same then.
- Addresses in private networks are refused unless `--fileEventsTo` names them, as `--fileEventsTo 127.0.0.1,10.0.0.0/8`.

`{ manageFileEvents: "test", … }` sends a test message, and `"renew"` makes a new secret.
