# Storing files, as with S3

KalkiDB can keep the files of your application too: images, documents, films, backups. It speaks the protocol of Amazon's S3, so the programs and libraries you have for that
work, and one server does what otherwise takes a database and a second service.

```python
import boto3
from botocore.config import Config

s3 = boto3.client("s3", endpoint_url="http://localhost:31017", region_name="us-east-1", config=Config(signature_version="s3v4"),
                  aws_access_key_id="KALKI…", aws_secret_access_key="…")
s3.create_bucket(Bucket="photos")
s3.upload_file("cat.jpg", "photos", "2026/cat.jpg", ExtraArgs={"ContentType": "image/jpeg"})
link = s3.generate_presigned_url("get_object", Params={"Bucket": "photos", "Key": "2026/cat.jpg"}, ExpiresIn=3600)     # opens in a browser, for an hour
```

- **It is for** an application whose files fit on the disk of its server, and which wants one thing to run, watch and back up instead of two.
- **It is not for** files that must outlive a data centre, or more of them than one machine's disks hold. [When a real S3 is better](#when-a-real-s3-is-better)

> **New.** This came at the end of December 2026. It passes our tests, which kill the server and fill its disk, but nobody has used it for real yet. Keep a copy of what you can't lose.

## Start it

1. Start the server with `--auth` and `--s3`. By convention the port is 4000 above the database's:

   ```bash
   kalkidb --auth --s3 31017
   ```

   This listens on the same machine only. For others, write `--s3 0.0.0.0:31017`, and use a certificate: with
   `--tlsMode requireTLS --tlsCertificateKeyFile server.pem --tlsCAFile ca.pem --tlsAllowConnectionsWithoutCertificates`, this port takes `https`.
2. Open the dashboard's page **Files** and make a key. Choose its buckets, and whether it may read, write, or also make and delete the buckets themselves.
3. Copy the id and the secret. The secret is shown once.

The same page shows buckets and files, takes uploads and makes links. It works without `--s3` too: only programs and links need that. [More about it](dashboard.md)

### Keys from a script

Any of MongoDB's drivers can make them, signed in as a user that may manage users:

```js
db.adminCommand({ manageS3Keys: "create", label: "photo upload", access: [{ bucket: "photos", level: "write" }] })
// { id: 'KALKI…', secret: '…', ok: 1 }     the only time that the secret is shown
```

| `level` | What the key may do in that bucket |
| --- | --- |
| `read` | get files and list them |
| `write` | store, replace, copy and delete them too |
| `manage` | make and delete the bucket too, and change its settings |

`bucket: null` stands for all buckets, also later ones. `expires` (a date) ends a key, and `from: ["10.0.0.0/8"]` says which addresses it may come from. Whatever changes about a key counts from the next request on, also for
links that were made with it:

```js
db.adminCommand({ manageS3Keys: "list" })                                       // never shows a secret
db.adminCommand({ manageS3Keys: "update", id: "KALKI…", stopped: true })
db.adminCommand({ manageS3Keys: "renew", id: "KALKI…" })                        // a new secret; the old one ends at once
db.adminCommand({ manageS3Keys: "delete", id: "KALKI…" })
```

**Who can get at a secret:** S3's signatures need the secret itself, so the server keeps it, unencrypted, in its data directory. Whoever can read those files has it, and so has whoever gets a backup that was made without `--backupKey`.
No command shows it, and `mongodump` leaves it out: keys that come back with `mongorestore` have to be renewed.

## Use it

Every program needs the same four things: the address, the id, the secret, and the region `us-east-1`. If it asks, choose **path style** addresses: buckets are in the path (`http://host:31017/photos/cat.jpg`), not in
the name of the host.

### aws cli

```bash
export AWS_ACCESS_KEY_ID=KALKI… AWS_SECRET_ACCESS_KEY=… AWS_REGION=us-east-1 AWS_ENDPOINT_URL_S3=http://localhost:31017
aws s3 mb s3://photos
aws s3 sync ./pictures s3://photos/2026
aws s3 ls s3://photos/2026/
```

`aws s3 presign` of version 1 of this program, and boto3, make links with an old kind of signature unless they are told `signature_version = s3v4`, as in the first example. The refusal says so. For the program it goes in `~/.aws/config`, under `s3 =`.

### JavaScript

```js
import { S3Client, PutObjectCommand } from "@aws-sdk/client-s3";
import { getSignedUrl } from "@aws-sdk/s3-request-presigner";

const s3 = new S3Client({ endpoint: "http://localhost:31017", region: "us-east-1", forcePathStyle: true, credentials: { accessKeyId: "KALKI…", secretAccessKey: "…" } });
await s3.send(new PutObjectCommand({ Bucket: "photos", Key: "cat.jpg", Body: bytes, ContentType: "image/jpeg" }));
const upload = await getSignedUrl(s3, new PutObjectCommand({ Bucket: "photos", Key: "dog.jpg" }), { expiresIn: 600 });    // a browser may PUT to this address
```

### From a browser

Never put a secret into a web page. Let your server make a link, as above, and let the page use that. An `<img>` or a download needs nothing more. A script that reads or uploads is refused by the browser unless the bucket
allows the page's address (CORS):

```bash
aws s3api put-bucket-cors --bucket photos --cors-configuration '{"CORSRules": [{"AllowedOrigins": ["https://www.example.com"], "AllowedMethods": ["GET", "PUT"], "AllowedHeaders": ["*"], "ExposeHeaders": ["ETag"]}]}'
```

```js
await fetch(uploadLink, { method: "PUT", body: file });
```

A link holds for a week at most, for one file and one method. Whoever has it can use it, so keep its time short. It ends early when its key is stopped or renewed. The rule for CORS is no lock: it only tells browsers which pages may
read, and whoever has a link needs no browser.

### Behind a proxy or a tunnel

The signature covers the address, so a proxy has to pass on the header `Host` as it came, with its port, and leave the path alone: `proxy_set_header Host $http_host;` in nginx, `ProxyPreserveHost On` in Apache. Caddy and Traefik do
so by themselves. It must not add headers that begin with `x-amz-`. Give nginx `client_max_body_size 0;` and `proxy_request_buffering off;` too, or it refuses or stores large uploads itself.

Name the proxy with `--s3Proxy 127.0.0.1`, or all requests seem to come from it, and keys that are bound to addresses don't work. Cloudflare takes requests of up to 100 MB on its Free and Pro plans: larger files have to come in parts, as the programs above
send them by themselves.

### Tags

A tag is a name with a value that says what a file belongs to. It comes with the file, or later, and can be changed at any time: the content, the `ETag` and `Last-Modified` stay as they are.

```bash
aws s3api put-object --bucket photos --key cat.jpg --body cat.jpg --tagging "project=zoo&state=new"
aws s3api put-object-tagging --bucket photos --key cat.jpg --tagging 'TagSet=[{Key=project,Value=zoo},{Key=state,Value=done}]'     # these instead of the old ones
```

A file has 10 at most, a bucket 50. A name has up to 128 letters and a value up to 256: letters and digits of any language, spaces and `+ - = . _ : / @`, as in S3. A copy has the tags of its source, unless it says
`x-amz-tagging-directive: REPLACE`. A new file of the same name starts without. In a bucket that keeps versions, each version has its own. The database finds files by a tag, with an index:

```js
db.getSiblingDB("kalkidb_files").objects.find({ b: "photos", g: ["project", "zoo"] }, { k: 1, n: 1 })
```

That index takes about 8 bytes for each tag, and nothing for files without one.

## What is there, and what isn't

| | |
| --- | --- |
| **Files** | put, get, head, delete, up to 1,000 deletes in one request, copy, parts of a file (`Range`), own headers (`x-amz-meta-…`), `Cache-Control` and its kind, also set by a link (`response-content-disposition`) |
| **Conditions** | `If-None-Match: *` stores a file only if there is none of that name, `If-Match` only if it is still the one you know. Of many who try at once, one wins. Reading has all four |
| **Large files** | uploads in parts, side by side, up to 10,000 parts of 5 MB to 5 GB, also copied from other files |
| **Lists** | by page, prefix and delimiter, both versions |
| **Checksums** | MD5, CRC32, CRC32C, CRC64NVME, SHA-1, SHA-256 and SHA-512: compared when a file comes, and given back |
| **Signatures** | version 4, in headers, links and pieces |
| **Tags** | up to 10 for a file and 50 for a bucket. [More about them](#tags) |
| **Buckets** | make, delete, list, CORS, tags |

**Not there:** versions of a file and object lock, lifecycle rules, public buckets and policies, access lists, events, replication to elsewhere, buckets in the name of the host, website hosting, uploads by HTML form,
signatures of version 2. Asked for a setting that it doesn't have, the server answers as S3 does when none is made, and refuses to set it. There is no public access: every request needs a key or a link.

| Limit | |
| --- | --- |
| Name of a file | 1,024 bytes of UTF-8 |
| Name of a bucket | 3 to 63 small letters, digits, dots and dashes |
| One upload or copy in a single request | 5 GB |
| Parts of an upload | 10,000, each but the last at least 5 MB. An upload that isn't finished is given up after 7 days |
| Slow lines | An upload or a download may take as long as it likes, at 4 KB a second or more on average. One that is silent for a minute ends |
| Connections at a time | 256. Past that the answer is 503, and programs try again |
| Everything together | what the disk holds |

## How files are kept

The content lies beside the database's log, in `files/` of the data directory, in volumes of 256 MB. What is known of a file (name, size, type, headers) is a document in the database `kalkidb_files`. You can query it like any
other, and only the server can change it:

```js
db.getSiblingDB("kalkidb_files").objects.find({ b: "photos", n: { $gt: 100e6 } }, { k: 1, n: 1 })     // files over 100 MB
```

- **A file is there when the upload is answered**, on the disk and not only in memory, also after a power cut. An upload that was cut off leaves nothing to see.
- **Nothing is ever in memory as a whole**, however large it is.
- **Whoever reads while a file is replaced** gets the old one or the new one, whole.
- **Files are not compressed**, as images and films hardly shrink. `--compress` changes nothing for them.
- **Every record has a checksum.** The server reads old files in the background and names damaged ones in the log. `db.serverStatus().files` counts them (`damaged`), and says how many files there are and how much room they take.
  `kalkidb --repairTo` [saves files too](repair.md), and names those whose content is lost.
- **A start** takes about as long with many files as with few, as each full volume has a list of what is in it.
- **Deleted files** give their room back without a restart. A volume goes at once when nothing in it is needed any more, and one that is more than half empty is written anew within seconds to minutes, slowly, so that others hardly notice.
  So the volumes take up to twice what the files in them have. With `--backupTo`, a volume stays until the backup has it.
- **When the disk is full**, uploads are refused with the status 507, while reading, deleting and the database go on. That begins when about 384 MB are left. Delete files, and uploads work again: one that comes meanwhile waits up to 10 s for the room.

## Backups

- **`--backupTo` saves files too**, within seconds and each byte once: 100 GB of images take about 100 GB there, however many full backups are kept. Deleted ones go when `--backupKeep` is over. [How to set it up](backups.md)
- **`kalkidb restore`** brings them back with the documents, to the same moment: files deleted later are there again. If the backup lacks the content of some, it stops and names them. `--evenDamaged` restores the rest.
- **In a replica set** another member that takes over the saving sends all files once more, as each arranges them in its own way.
- **`createBackup`** makes a copy that has them. It shares full volumes with the server and copies up to 256 MB of the newest.
- **`mongodump` does not have the content.** It writes the documents of `kalkidb_files` alone, and a `mongorestore` of them is refused: leave them out with `--nsExclude 'kalkidb_files.*'`. To take files elsewhere, use `aws s3 sync`.

## Replica sets

Start every member with `--s3`. An upload is answered when a majority has the file on disk, so nothing that was confirmed is lost with one machine of three. The others get it a moment later.

- **Send uploads to the primary.** The others refuse them with the status 503 and name it. They answer reads, perhaps with a state that is a little old.
- **A new member**, or one that was away, copies the database first and then the files. Until it has all, `rs.status().files` says how many it lacks, and it reads those from the others.
- **An upload takes longer** by the time the network needs to bring the file to the next member.

[Sharded clusters](sharding.md) are not supported: a router has no `--s3`.

## What it costs

Measured on 30 December 2026 with a release build, on a virtual machine with 4 cores of a Xeon and a disk that makes a write safe in 0.1 ms, without TLS. The clients ran on the same 4 cores, so a server of its own does more, and a network less.

| A million files of 4 KB | |
| --- | ---: |
| Storing them, 8 at a time | 5,600 a second |
| The server's own memory with them, index included | 141 MB |
| Opening any one of them | 0.5 ms |
| A list of the 1,000 files of a folder | 3 ms |
| A list of the 1,000 folders | 23 ms |
| Start after a stop, and after a kill | 0.16 s |

| Other work | |
| --- | ---: |
| A file of 200 MB, one connection, in | 350 MB/s |
| The same, out, from the system's cache | 1,160 MB/s |
| A file of 10 KB, one after the other, in and out | 0.42 ms and 0.15 ms |

The database beside it, one client that reads and updates single documents in turn:

| | Read, typical and slowest 1% | Update, typical and slowest 1% |
| --- | ---: | ---: |
| Alone | 0.09 and 0.1 ms | 0.08 and 0.1 ms |
| Beside 4 programs that upload 710 MB a second | 0.07 and 0.4 ms | 0.06 and 0.5 ms |
| Beside 4 that download 2,600 MB a second | 0.17 and 1.7 ms | 0.17 and 1.8 ms |

- **Memory:** about 140 bytes for each file, however large it is. Files that come in parts take more, for each part.
- **Room:** the size of the files, plus what deleted ones still hold: up to as much again, and 384 MB that stay free for the database and for moving files.
- **A hard disk or a disk in the network** is slower than all of this, because an upload is answered only when it is on the disk. We have not measured one with files.

`tests/files/many.py 1000000` and `tests/files/mix.py` measure most of this on your machine.

## When a real S3 is better

- **Your files must survive the loss of a building or an account.** S3 keeps each file in several data centres. Here it is on one disk, or on those of your replica set, and a [backup](backups.md) elsewhere is up to you.
- **They don't fit on one machine.** Files can't be spread over several here.
- **Many people far away download them.** Then a service with a network of its own is faster and cheaper, or at least a cache in front of this one.
- **You need** versions, rules that delete old files, public buckets, or one of the other parts that are missing above.

Since the protocol is the same, moving later is `rclone sync` or `aws s3 sync`, a new address and a new key.
