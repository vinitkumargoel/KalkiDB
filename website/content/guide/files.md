---
title: Store files, as with S3
seo: "Self-hosted S3-compatible storage | KalkiDB"
description: "Self-hosted S3-compatible storage in a MongoDB-compatible database server. Upload with aws, boto3, JavaScript or rclone."
---

KalkiDB is one server, written in Rust, with a MongoDB-compatible database and S3-compatible file storage. You run it on your own machine, and your program keeps its documents and its images, films or backups there. It uses MongoDB's drivers for the documents, and the programs and libraries for Amazon's S3 for the files.

> [!NOTE]
> KalkiDB is in beta, and nobody has run it in production. File storage is new, from the end of December 2026. It passes tests that kill the server and fill its disk. Keep a copy of what you can't lose.

**It fits** when your files fit on the disk of your server and you want one thing to run and back up instead of two. **It doesn't fit** when files must survive the loss of a data centre, or need the disks of several machines: see [when a real S3 is better](#when-a-real-s3-is-better).

Three words of S3 come up below. A **bucket** holds files, much as a top folder does. A **key** is the name of one file in it, such as `2026/cat.jpg`. An **access key** is the pair of id and secret with which a program signs in.

## Start a self-hosted S3 server

1. [Install KalkiDB](install.md), and start it with sign-in and S3 turned on:

   ```bash
   kalkidb --dbpath ./data --auth --s3 31017
   ```

   The database listens on port 27017, the dashboard on 28017 and S3 on 31017. All of them answer only the same machine.

2. Open <http://localhost:28017> on that machine. It asks you to make the first user, who may do everything.
3. Go to **Buckets**, tab **Keys**, and press **Create key**. Give it a name. Under **Permissions** choose **All buckets, also later ones** and, as access, **Read, write, and manage buckets**, so that it can make your first bucket.
4. Copy the **id** and the **secret**. The secret is shown only this once.

Without a browser, make the user and the key in [the shell](shell.md):

```bash
kalkidb shell admin --eval 'db.createUser({ user: "admin", pwd: passwordPrompt(), roles: ["root"] })'
kalkidb shell admin -u admin
```

```js title="shell auth"
db.adminCommand({ manageS3Keys: "create", label: "first key", access: [{ bucket: null, level: "manage" }] })
```

The answer holds `id` and `secret`. `bucket: null` means all buckets. For your application, make a second key that can do less:

```js title="shell auth"
db.adminCommand({ manageS3Keys: "create", label: "photo upload", access: [{ bucket: "photos", level: "write" }] })
```

| Level | The key may, in that bucket |
| --- | --- |
| `read` | get files and list them |
| `write` | also store, replace, copy, rename, tag and delete them |
| `manage` | also make and delete the bucket, change its settings, and delete older versions for good |

For one folder, single actions or conditions, use [finer access rights](security.md#limit-a-key-to-a-folder).

A key can end on a day (`expires`) and be limited to addresses (`from: ["10.0.0.0/8"]`). In a container, add `--s3 0.0.0.0:31017` to the server's options and publish the port, for example with `-p 127.0.0.1:31017:31017`.

A phone or a build job shouldn't hold a secret that lasts. Your server can trade its key for one that ends after minutes, with `AssumeRole` of Amazon's libraries, or you make one on the dashboard's page **Buckets**, tab **Keys**, under **Temporary keys**. It never does more than the key or user that it comes from.

## Upload your first file with the AWS CLI

Every program needs the same four things: the address `http://localhost:31017`, the id, the secret and the region `us-east-1`. If it asks, choose **path style** addresses: the bucket is in the path, not in the name of the host.

With the `aws` program, version 2.13 or later:

```bash title="aws"
export AWS_ACCESS_KEY_ID=KALKI… AWS_SECRET_ACCESS_KEY=… AWS_REGION=us-east-1
export AWS_ENDPOINT_URL_S3=http://localhost:31017

aws s3 mb s3://photos
echo "hello" > hello.txt
aws s3 cp hello.txt s3://photos/hello.txt
aws s3 ls s3://photos/
```

The last three lines answer:

```text title="output"
make_bucket: photos
upload: ./hello.txt to s3://photos/hello.txt
2026-12-31 10:15:02          6 hello.txt
```

`aws s3 sync ./pictures s3://photos/2026` copies a whole folder, and only what changed the next time. The dashboard's page **Buckets** shows the same files, and can upload and download them.

## Use Python and boto3

Install it with `pip install boto3`.

```python title="boto3"
import boto3
from botocore.config import Config

s3 = boto3.client("s3", endpoint_url="http://localhost:31017", region_name="us-east-1",
                  aws_access_key_id="KALKI…", aws_secret_access_key="…",
                  config=Config(signature_version="s3v4", s3={"addressing_style": "path"}))

s3.put_object(Bucket="photos", Key="note.txt", Body=b"from Python", ContentType="text/plain")
print(s3.get_object(Bucket="photos", Key="note.txt")["Body"].read())        # b'from Python'
print([f["Key"] for f in s3.list_objects_v2(Bucket="photos")["Contents"]])  # the names: hello.txt, note.txt and what else is there
```

`s3.upload_file("cat.jpg", "photos", "2026/cat.jpg", ExtraArgs={"ContentType": "image/jpeg"})` uploads a file from disk, in parts when it is large. Keep `signature_version="s3v4"`: without it boto3 makes links with an old kind of signature, which the server refuses.

## Use the AWS SDK for JavaScript

Install it with `npm install @aws-sdk/client-s3 @aws-sdk/s3-request-presigner`, and save this as `upload.mjs`:

```js title="JavaScript"
import { S3Client, PutObjectCommand, GetObjectCommand } from "@aws-sdk/client-s3";

const s3 = new S3Client({
  endpoint: "http://localhost:31017", region: "us-east-1", forcePathStyle: true,
  credentials: { accessKeyId: "KALKI…", secretAccessKey: "…" },
});

await s3.send(new PutObjectCommand({ Bucket: "photos", Key: "js.txt", Body: "from JavaScript", ContentType: "text/plain" }));
const file = await s3.send(new GetObjectCommand({ Bucket: "photos", Key: "js.txt" }));
console.log(await file.Body.transformToString()); // from JavaScript
```

This runs on a server. Never put a secret into a web page.

## Copy files with rclone

Add this to the file that `rclone config file` names:

```ini title="rclone.conf"
[kalkidb]
type = s3
provider = Other
access_key_id = KALKI…
secret_access_key = …
region = us-east-1
endpoint = http://localhost:31017
```

```bash
rclone copy ./pictures kalkidb:photos/2026
rclone ls kalkidb:photos
```

This also moves files from another S3: give rclone both, and `rclone sync old:photos kalkidb:photos`. `sync` deletes from the target what the source doesn't have.

## Use SFTP, FileZilla and scp

Start the server with `--sftp 33017` as well, and programs for SFTP reach the same buckets with the same keys. The id is the user name, and the secret the password:

```bash
sftp -P 33017 KEY_ID@localhost
scp -P 33017 photo.jpg KEY_ID@localhost:/photos/
```

In FileZilla or WinSCP, choose the protocol SFTP and fill in the host, the port, the id and the secret. The folders on top are your buckets. A key can do no more here than over S3, and there is no shell. A file appears once it has arrived as a whole.

## Share a file with a presigned link

A presigned link lets whoever has it get or store one file, without an access key, until it ends. Your server makes it, with the `s3` client from above:

```python tab="Python"
link = s3.generate_presigned_url("get_object", Params={"Bucket": "photos", "Key": "hello.txt"}, ExpiresIn=3600)
print(link)  # http://localhost:31017/photos/hello.txt?X-Amz-Algorithm=…
```

```js tab="Node.js"
import { getSignedUrl } from "@aws-sdk/s3-request-presigner";

const wanted = new GetObjectCommand({ Bucket: "photos", Key: "hello.txt" });
const link = await getSignedUrl(s3, wanted, { expiresIn: 3600 });
```

Open it in a browser, or `curl "<the link>"`: it prints `hello`.

A link holds for a week at most, and ends early when its access key is stopped or renewed. Whoever has it can use it, so keep the time short. To open a whole folder to everyone, without links, [set a bucket policy](file-buckets.md#make-a-folder-public-with-a-bucket-policy).

## Let a browser download or upload

The browser sends the file straight to KalkiDB, with a link that your server made for this one upload:

```python title="boto3"
upload = s3.generate_presigned_url("put_object", Params={"Bucket": "photos", "Key": "dog.jpg"}, ExpiresIn=600)
```

Give `upload` to your page, which sends the file that the visitor chose:

```js
const file = document.querySelector('input[type="file"]').files[0];
const answer = await fetch(upload, { method: "PUT", body: file });
if (!answer.ok) throw new Error(await answer.text());
```

The browser refuses this until the bucket allows the address of your website (CORS). In the dashboard, open the bucket, tab **Settings**, and press **Allow my website**. Or:

```bash title="aws"
aws s3api put-bucket-cors --bucket photos --cors-configuration '{"CORSRules": [{"AllowedOrigins": ["https://www.example.com"], "AllowedMethods": ["GET", "PUT"], "AllowedHeaders": ["*"], "ExposeHeaders": ["ETag"]}]}'
```

The visitor's browser has to reach the S3 port, so a public website needs the server [behind a name and a certificate](#run-it-behind-a-proxy-with-tls). To limit how large an upload may be, use an HTML form with a signed policy instead (`generate_presigned_post` with `content-length-range`).

## MongoDB and S3 in one server: link a file to a document

This is the reason to have both in one place. Store the file, and keep its bucket and name in the document that it belongs to. Install the driver with `pip install pymongo boto3`:

```python title="boto3"
from pymongo import MongoClient

db = MongoClient("mongodb://admin:change-me@localhost:27017/?authSource=admin").shop

photo = {"bucket": "photos", "key": "products/mug.jpg"}
s3.put_object(Bucket=photo["bucket"], Key=photo["key"], Body=b"picture of a mug", ContentType="image/jpeg")
db.products.insert_one({"_id": "mug", "name": "Cat mug", "price": 9, "photo": photo})

product = db.products.find_one({"_id": "mug"})
link = s3.generate_presigned_url("get_object", Params={"Bucket": product["photo"]["bucket"], "Key": product["photo"]["key"]}, ExpiresIn=3600)
```

Put your own user and password into the address, and real bytes into `Body`, as `open("mug.jpg", "rb")`. `link` is what your web page shows in an `<img>`.

- **These are two steps, not one transaction.** Upload first, then write the document. If the second step fails, a file is left over that no document names; delete it, or try again.
- **One backup holds both.** With [`--backupTo`](backups.md), a restore brings back documents and files of the same moment.

The server also keeps a document about each file, which you can query but not change:

```js title="shell auth"
db.getSiblingDB("kalkidb_files").objects.find({ b: "photos", k: /^products\// }, { k: 1, n: 1 })
db.getSiblingDB("kalkidb_files").objects.find({ b: "photos", n: { $gt: 100e6 } }, { k: 1, n: 1 })   // over 100 MB
db.adminCommand({ filesStatus: 1 })
```

`b` is the bucket, `k` the name and `n` the size in bytes. `filesStatus` says how much each bucket holds, and shows the last requests with the reason for each refusal. To be told of new files, use [events](file-buckets.md#tell-a-program-of-new-files).

## What works with S3's protocol, and what doesn't

Storing, reading, copying, renaming and deleting work, and so do uploads in parts, conditions, checksums, versions, locked files, tags and links. Some [bucket settings](file-buckets.md) work in part: lifecycle rules, policies, websites, events and copies on other servers.

**Not there:** access lists beyond `private`, replication to elsewhere, encryption with keys of your own, and signatures of version 2. Files are not encrypted on the disk: encrypt the disk if you need that. Files don't work in a sharded cluster.

A request to change something the server can't do is refused with the code `NotImplemented`, and nothing is changed. [Every S3 action by name, and the limits](s3-compatibility.md)

## Run it behind a proxy, with TLS

To let other machines in, listen on all addresses with `--s3 0.0.0.0:31017`, and use a certificate, either the server's own ([TLS](security.md#encrypt-connections)) or a proxy's. The signature of a request covers the address, so a proxy has to pass on the header `Host` as it came, and leave the path alone. Start the server with `--s3Proxy 127.0.0.1`, the proxy's address. For nginx:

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

## Keep the files safe

- An upload is answered when the file is on the disk, and in a [replica set](replica-sets.md) when most members have it. Start every member with `--s3`, and send uploads to the primary.
- [`--backupTo`](backups.md) saves files too. `mongodump` does **not** have their content.
- `--compress` makes PDFs and text smaller. Photos stay as they are.
- When the disk is nearly full, uploads are refused with the status 507, and the database goes on.

### Several drives

With `--filesOn` stored files are spread over 2 to 16 drives, with spare pieces, and some of the drives may fail without a file being lost: 1 of 2 or 3, 2 of 4 to 7. It is off unless you give it.

```bash
kalkidb --dbpath ./data --auth --s3 31017 --filesOn /mnt/disk1/files,/mnt/disk2/files,/mnt/disk3/files,/mnt/disk4/files
```

- Files that are stored already move there in the background.
- The dashboard's page Server, tab Drives, shows each drive and replaces one that has failed.
- 100 GB of files take 200 GB on four drives, and 150 GB on six.
- It protects from disks that fail, not from the loss of the machine: the list of the files stays in the data folder of that server. For that, use a [replica set](replica-sets.md) or [a backup](backups.md).

## When a real S3 is better

- **Your files must survive the loss of a building or an account.** Amazon S3 keeps them in several data centres. Here they are on one disk, or on those of your replica set, and a backup elsewhere is up to you.
- **They don't fit on one machine.** Files can't be spread over several here.
- **Many people far away download them.** A service with a network of its own, or a cache in front of this server, is faster.
- **You need** another part that is missing above.

The protocol is the same, so moving later is `rclone sync` or `aws s3 sync`, a new address and a new key.

**Next:** [set up your buckets](file-buckets.md), look up [an S3 action](s3-compatibility.md), or [decide between files and documents for small images](small-files.md).
