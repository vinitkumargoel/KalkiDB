---
title: Store files, as with S3
description: Keep images, documents and films in the same server, with the programs and libraries for Amazon's S3.
group: Files
order: 30
---

KalkiDB can keep your application's files too. It speaks the protocol of Amazon's S3, so `aws`, boto3, the AWS SDKs and `rclone` work with it.

> [!NOTE]
> File storage came at the end of December 2026. It passes tests that kill the server and fill its disk, but nobody has used it for real yet. Keep a copy of what you can't lose.

**It fits** when the files fit on your server's disk and you want one thing to run and back up instead of two. **It doesn't fit** when files must survive the loss of a data centre, or need more than one machine's disks.

## Turn it on

1. Start the server with `--auth` and `--s3`. The usual port is 4000 above the database's:

   ```bash
   kalkidb --auth --s3 31017
   ```

2. Make a key in the dashboard under **Buckets**, tab **Keys**, or in the shell:

   ```js title="shell auth"
   db.adminCommand({ manageS3Keys: "create", label: "photo upload", access: [{ bucket: "photos", level: "manage" }] })
   ```

3. Keep the `id` and the `secret`. The secret is shown only this once.

| Level | The key may, in that bucket |
| --- | --- |
| `read` | get files and list them |
| `write` | also store, replace, copy, rename, tag and delete them |
| `manage` | also make and delete the bucket, change its settings, and delete older versions for good |

`bucket: null` stands for all buckets. `expires` ends a key on a day, and `from: ["10.0.0.0/8"]` says where it may be used.

## Use it

Every program needs the address, the id, the secret and the region `us-east-1`. If it asks, choose **path style** addresses.

### aws

```bash title="aws"
export AWS_ACCESS_KEY_ID=KALKI… AWS_SECRET_ACCESS_KEY=… AWS_REGION=us-east-1 AWS_ENDPOINT_URL_S3=http://localhost:31017
aws s3 mb s3://photos
aws s3 cp cat.jpg s3://photos/2026/cat.jpg
aws s3 sync ./pictures s3://photos/2026
aws s3 ls s3://photos/2026/
```

### Python

```python title="boto3"
import boto3
from botocore.config import Config

s3 = boto3.client("s3", endpoint_url="http://localhost:31017", region_name="us-east-1", config=Config(signature_version="s3v4"),
                  aws_access_key_id="KALKI…", aws_secret_access_key="…")
s3.upload_file("cat.jpg", "photos", "2026/cat.jpg", ExtraArgs={"ContentType": "image/jpeg"})
```

### JavaScript

```js
import { S3Client, PutObjectCommand } from "@aws-sdk/client-s3";

const s3 = new S3Client({ endpoint: "http://localhost:31017", region: "us-east-1", forcePathStyle: true,
  credentials: { accessKeyId: "KALKI…", secretAccessKey: "…" } });
await s3.send(new PutObjectCommand({ Bucket: "photos", Key: "cat.jpg", Body: bytes, ContentType: "image/jpeg" }));
```

## Let a browser download or upload

Never put a secret into a web page. Let your server make a link that ends by itself:

```python title="boto3"
link = s3.generate_presigned_url("get_object", Params={"Bucket": "photos", "Key": "2026/cat.jpg"}, ExpiresIn=3600)
upload = s3.generate_presigned_url("put_object", Params={"Bucket": "photos", "Key": "dog.jpg"}, ExpiresIn=600)
```

```js
await fetch(upload, { method: "PUT", body: file });
```

A script in a page may only do this if the bucket allows the address of your website. In the dashboard that is the bucket's **Settings**, "Allow my website", or:

```bash title="aws"
aws s3api put-bucket-cors --bucket photos --cors-configuration '{"CORSRules": [{"AllowedOrigins": ["https://www.example.com"], "AllowedMethods": ["GET", "PUT"], "AllowedHeaders": ["*"], "ExposeHeaders": ["ETag"]}]}'
```

A link holds for a week at most, and ends early when its key is stopped or renewed. HTML forms with a signed policy work too (`generate_presigned_post`), and can limit how large a file may be.

## Find files with the database

What is known of a file is a document that you can query, but not change:

```js title="shell auth"
db.getSiblingDB("kalkidb_files").objects.find({ b: "photos", n: { $gt: 100e6 } }, { k: 1, n: 1 })   // over 100 MB
db.adminCommand({ filesStatus: 1 })
```

`b` is the bucket, `k` the name and `n` the size. `filesStatus` tells how much each bucket holds, and shows the last requests with the reason for each refusal.

## What works

| | |
| --- | --- |
| Files | put, get, head, delete, copy, rename, parts of a file (`Range`), own headers |
| Conditions | `If-Match` and `If-None-Match`, for reading and for storing |
| Large files | uploads in parts, up to 10,000 of them |
| Checksums | MD5, CRC32, CRC32C, CRC64NVME, SHA-1, SHA-256, SHA-512 |
| Buckets | [versions, rules, tags, public files, websites and events](file-buckets.md) |

**Not there:** object lock, access lists, other policies than "anyone may read", encryption with keys of your own, and signatures of version 2. A request for something the server can't do is refused, never passed over in silence.

## Limits

| | |
| --- | --- |
| One upload in a single request | 5 GB. Larger files go in parts, which most programs do by themselves |
| Name of a file | 1,024 bytes |
| Requests at a time | 256 |
| Everything together | what the disk holds |

## Behind a proxy

The signature covers the address. So the proxy has to pass on the header `Host` as it came, and leave the path alone. Start the server with `--s3Proxy 127.0.0.1`, the proxy's address. For nginx:

```nginx
client_max_body_size 0;
location / {
    proxy_pass http://127.0.0.1:31017;
    proxy_set_header Host $http_host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_http_version 1.1;
    proxy_request_buffering off;
    proxy_buffering off;
}
```

For addresses such as `photos.files.example.com`, start with `--s3Domain files.example.com`.

## Keep them safe

- An upload is answered when the file is on the disk, and in a replica set when most members have it.
- [`--backupTo`](backups.md) saves files too. `mongodump` does **not** have their content.
- `--compress` makes PDFs and text smaller. Photos stay as they are.
- When the disk is nearly full, uploads are refused with the status 507, and the database goes on.
- Files don't work in a sharded cluster.
