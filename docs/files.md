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
2. Open the dashboard's page **Buckets**, tab **Keys**, and make a key. Choose its buckets, and whether it may read, write, or also make and delete the buckets themselves.
3. Copy the id and the secret. The secret is shown once.

The same page finds, shows, uploads, moves and copies files, brings back older versions and deleted files, gives several as one zip, and has the settings of each bucket. It works without `--s3` too: only programs and links need
that. Users need `read` or `readWrite` on `kalkidb_files` for it, which the page Users gives under "Bucket access", or [some buckets and folders](#folders-single-actions-and-conditions). [More about it](dashboard.md#buckets-and-files)

### Keys from a script

Any of MongoDB's drivers can make them, signed in as a user that may manage users:

```js
db.adminCommand({ manageS3Keys: "create", label: "photo upload", access: [{ bucket: "photos", level: "write" }] })
// { id: 'KALKI…', secret: '…', ok: 1 }     the only time that the secret is shown
```

| `level` | What the key may do in that bucket |
| --- | --- |
| `read` | get files and list them |
| `write` | store, replace, copy, rename, tag and delete them too |
| `manage` | make and delete the bucket too, see and change its settings (versions, rules, tags, CORS, who may read it without a key), and delete older versions for good |

`bucket: null` stands for all buckets, also later ones. `expires` (a date) ends a key, and `from: ["10.0.0.0/8"]` says which addresses it may come from. Whatever changes about a key counts from the next request on, also for
links that were made with it:

```js
db.adminCommand({ manageS3Keys: "list" })                                       // never shows a secret
db.adminCommand({ manageS3Keys: "update", id: "KALKI…", stopped: true })
db.adminCommand({ manageS3Keys: "renew", id: "KALKI…" })                        // a new secret; the old one ends at once
db.adminCommand({ manageS3Keys: "delete", id: "KALKI…" })
```

### Folders, single actions and conditions

A key can get less than a whole bucket. `folder` names one folder, and `can` takes the place of `level` with any of `read`, `upload` and `delete`:

```js
db.adminCommand({ manageS3Keys: "create", label: "scanner", access: [{ bucket: "photos", folder: "scans/", can: ["read", "upload"] }] })
```

What a key gets in several entries adds up. For more than that there are **policies** in the form that S3 has, as documents or as JSON. A policy has a name and counts for whoever gets it:

```js
db.adminCommand({ manageS3Access: "setPolicy", name: "own-folder", about: "A folder for each", policy: { Version: "2012-10-17", Statement: [
  { Effect: "Allow", Action: ["s3:GetObject", "s3:PutObject"], Resource: "arn:aws:s3:::photos/${aws:username}/*" },
  { Effect: "Allow", Action: "s3:ListBucket", Resource: "arn:aws:s3:::photos", Condition: { StringLike: { "s3:prefix": "${aws:username}/*" } } },
  { Effect: "Deny", Action: "s3:*", Resource: "arn:aws:s3:::photos/*", Condition: { NotIpAddress: { "aws:SourceIp": ["10.0.0.0/8", "127.0.0.1"] } } }] } })
db.adminCommand({ manageS3Keys: "create", label: "phone", access: [], policies: ["own-folder"] })
```

**Groups** give the same to many keys, and to users of the database, who then see just that on the dashboard's page Buckets:

```js
db.adminCommand({ manageS3Access: "setGroup", name: "photo-team", access: [{ bucket: "photos", level: "write" }], policies: [] })
db.adminCommand({ manageS3Access: "setUser", user: "ann", access: [{ bucket: "photos", folder: "scans/", level: "read" }], groups: ["photo-team"] })
db.adminCommand({ manageS3Access: "check", user: "ann", action: "s3:DeleteObject", bucket: "photos", file: "a.jpg" })     // may Ann do this?
db.adminCommand({ manageS3Access: "list" })
```

- **A refusal always wins.** `Deny` counts whatever else allows it, in a policy, in a group or in the policy of a bucket. What nothing allows is refused.
- **What the server doesn't understand is not saved:** an unknown action, condition or word is an error that names it. Nothing is passed over, since a rule that is half read could allow too much.
- **A change counts from the next request on,** also for links that were made with a key. A policy or a group that is in use can't be deleted.
- `setPolicy`, `setGroup` and `setUser` replace what was there. They take the right to manage all users, as `userAdminAnyDatabase` or `root` has it.
- **`${aws:username}`** is the id of the key, or the name of the user.
- **Conditions** look at `aws:SourceIp`, `aws:CurrentTime`, `aws:EpochTime`, `aws:SecureTransport`, `aws:username`, `aws:Referer`, `aws:UserAgent` and `s3:authType`; for lists also at `s3:prefix`, `s3:delimiter` and `s3:max-keys`,
  for versions at `s3:VersionId`, and for uploads at `s3:x-amz-acl`, `s3:x-amz-storage-class`, `s3:x-amz-metadata-directive` and `s3:x-amz-server-side-encryption`. There are none on tags, and no `ForAllValues` or `ForAnyValue`.
- Roles count as before, and what is given here comes on top. Somebody with the role `read` on `kalkidb_files` can read the list of all files in mongosh, whatever a policy refuses.
- There can be 500 policies and 500 groups, and 50 of each for one key or user.
- `list` never shows a secret, and the dashboard's page Buckets has all of this in its tab **Access**.

### Where the secrets are

**Who can get at a secret:** S3's signatures need the secret itself, so the server keeps it, unencrypted, in its data directory. Whoever can read those files has it, and so has whoever gets a backup that was made without `--backupKey`.
No command shows it, and `mongodump` leaves it out: keys that come back with `mongorestore` have to be renewed.

### Temporary keys

A phone, a visitor or a build job shouldn't hold a secret that lasts. It can have a key that ends by itself after 15 minutes to 12 hours, or 7 days if it comes from a lasting key. The requests are those of
Amazon's Security Token Service, `AssumeRole` and `AssumeRoleWithWebIdentity`, at the same address as the files, as with MinIO. So Amazon's and MinIO's libraries know them.

**From a lasting key**, which stays on your server:

```python
sts = boto3.client("sts", endpoint_url="http://localhost:31017", region_name="us-east-1", aws_access_key_id="KALKI…", aws_secret_access_key="…")
upload_only = '{"Version": "2012-10-17", "Statement": [{"Effect": "Allow", "Action": "s3:PutObject", "Resource": "arn:aws:s3:::photos/phone-7/*"}]}'
key = sts.assume_role(RoleArn="arn:aws:iam::000000000000:role/any", RoleSessionName="phone-7", DurationSeconds=900, Policy=upload_only)["Credentials"]

phone = boto3.client("s3", endpoint_url="http://localhost:31017", region_name="us-east-1", config=Config(signature_version="s3v4"),
                     aws_access_key_id=key["AccessKeyId"], aws_secret_access_key=key["SecretAccessKey"], aws_session_token=key["SessionToken"])
phone.put_object(Bucket="photos", Key="phone-7/cat.jpg", Body=b"...")
```

**From a sign-in**, without any lasting key: a program shows the id token that Google, Okta, Keycloak or another provider gave it. [Single sign-on](dashboard.md#single-sign-on) has to be set up, also where the dashboard is off,
and the person needs a user in the database, as there. A token that was made for another application than the dashboard counts if `KALKIDB_SSO_AUDIENCE` names that.

```bash
aws sts assume-role-with-web-identity --endpoint-url http://localhost:31017 --role-arn arn:aws:iam::000000000000:role/any --role-session-name sam --web-identity-token "$ID_TOKEN"
```

**By hand**, on the dashboard's page **Buckets**, tab **Keys**, or with a command. Any user can make one for what they may do themselves:

```js
db.adminCommand({ temporaryS3Keys: "create", label: "visitor", seconds: 3600 })     // { id: 'KALKT…', secret: '…', token: '…', expires: …, ok: 1 }
db.adminCommand({ temporaryS3Keys: "list" })                                        // never shows a secret
db.adminCommand({ temporaryS3Keys: "end", id: "KALKT…" })                           // or of: "KALKI…" or of: "sam@admin", for all that came from there until now
```

- **It never does more than its parent,** the key or user that it was made for. What the parent may do is looked up at each request, so a right that the parent loses is lost at once. A policy takes more away, and gives nothing.
  A temporary key can't make another.
- **It ends early** when the parent is stopped, deleted, gets a new secret or password, has expired, or may not be used from that address, and links and forms that it signed end with it.
- **The session token has to come with every request.** Programs take it as `aws_session_token` or `AWS_SESSION_TOKEN`.
- **Nothing is stored** when one is made. All members of a replica set know it, and it outlives a restart. The first one ever made for a user, and ending one early, take the primary. The list has those that this server made or
  was shown since it started.
- `RoleArn` can be anything, as there are no roles here. Tags, `PolicyArns`, `ExternalId` and codes of a second step are refused.

## Use it

Every program needs the same four things: the address, the id, the secret, and the region `us-east-1`. If it asks, choose **path style** addresses, unless the server has [`--s3Domain`](#buckets-in-the-name-of-the-host): buckets
are in the path (`http://host:31017/photos/cat.jpg`), not in
the name of the host.

### aws cli

```bash
export AWS_ACCESS_KEY_ID=KALKI… AWS_SECRET_ACCESS_KEY=… AWS_REGION=us-east-1 AWS_ENDPOINT_URL_S3=http://localhost:31017
aws s3 mb s3://photos
aws s3 sync ./pictures s3://photos/2026
aws s3 ls s3://photos/2026/
```

`aws s3 presign` of version 1 of this program, and boto3, make links with an old kind of signature unless they are told `signature_version = s3v4`, as in the first example. The refusal says so. For the program it goes in
`~/.aws/config`, under `s3 =`.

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
read, and whoever has a link needs no browser. The dashboard makes this rule too: the bucket's tab Settings, "Allow my website".

### A form in a page

A form can upload without any script. Your server makes its fields, which say what may be sent and until when, and the page needs no key:

```python
form = s3.generate_presigned_post("photos", "uploads/${filename}", ExpiresIn=600,
    Fields={"Content-Type": "image/jpeg", "success_action_redirect": "https://www.example.com/thanks"},
    Conditions=[{"Content-Type": "image/jpeg"}, {"success_action_redirect": "https://www.example.com/thanks"}, ["content-length-range", 1, 10_000_000]])
```

```html
<form action="{form.url}" method="post" enctype="multipart/form-data">
  <!-- one for each of form.fields -->
  <input type="hidden" name="{name}" value="{value}">
  <input type="file" name="file">
  <button>Send</button>
</form>
```

`createPresignedPost` of `@aws-sdk/s3-presigned-post` does the same in JavaScript. Unlike a link, a form can limit how large the file is (`content-length-range`). The file has to be the last field that counts, and every other
field needs a condition: one that nobody signed is refused. The browser then goes to `success_action_redirect`, with `bucket`, `key` and `etag` added to it. Without that, the answer is 204, or 200 or 201 if `success_action_status`
says so. A form holds for a week at most.

### Older versions

A bucket can keep every file that is replaced or deleted. It is a setting of the bucket, off at first:

```bash
aws s3api put-bucket-versioning --bucket photos --versioning-configuration Status=Enabled
aws s3api list-object-versions --bucket photos --prefix cat.jpg
aws s3api copy-object --bucket photos --key cat.jpg --copy-source "photos/cat.jpg?versionId=…"     # an old one is the current one again
aws s3api delete-object --bucket photos --key cat.jpg --version-id …                               # this one is gone for good (level manage)
```

- **Deleting a file** only puts a mark there: programs find it no more, but its versions stay. Delete the mark by its id, and the file is back.
- **Every version takes its whole room**, until it is deleted by its id.
- `Status=Suspended` keeps what is there, and from then on replaces and deletes as in a bucket without versions. A bucket that has ever kept versions can't be deleted before all of them are.
- **There is no way back to an older KalkiDB** once a bucket keeps versions: an older program doesn't know them and would delete their content, also as a member of the replica set.
- **Only a key with the level `manage` deletes a version by its id.** One with `write` can replace and delete files, and what they were stays. Give programs `write`, and keep the other one elsewhere. A bucket that is paused, or a rule
  for old versions, takes them all the same.

### Locked files

A version of a file can be locked until a date. Until then nobody deletes it: no key, no person on the dashboard, no rule. That is S3's Object Lock, for backups that a thief with your keys can't destroy, and for records that you have to keep.

```bash
aws s3api create-bucket --bucket records --object-lock-enabled-for-bucket
aws s3api put-object-lock-configuration --bucket records --object-lock-configuration '{"ObjectLockEnabled": "Enabled", "Rule": {"DefaultRetention": {"Mode": "GOVERNANCE", "Days": 30}}}'
aws s3api put-object --bucket records --key 2026.pdf --body cat.jpg --object-lock-mode COMPLIANCE --object-lock-retain-until-date 2036-12-31T00:00:00Z
aws s3api put-object-legal-hold --bucket records --key 2026.pdf --legal-hold Status=ON
aws s3api get-object-retention --bucket records --key 2026.pdf
```

- **`COMPLIANCE` holds for everyone.** The date can only be moved further away. If you lock a large file for 100 years by mistake, it takes its room for 100 years.
- **`GOVERNANCE` can be passed by** with `--bypass-governance-retention`, by a key with the level `manage` or a policy that has `s3:BypassGovernanceRetention`. Any key that writes can lock files and make a lock longer.
- **A legal hold** has no date. It stays until a key with the level `manage` takes it off.
- **The default of a bucket** is for new files that don't say themselves until when they are locked, however they come: also copies, uploads in parts, forms and those of the dashboard. Files that are there already stay as they are.
- **Locks need versions.** A bucket that is there gets locks by the second command, once it keeps versions. From then on versions can't be paused, and locks can't be switched off.
- **A file that is deleted or replaced** without the id of a version is locked all the same: it stays as an older version. What is said of a locked version can't be changed either, except its tags.
- **The clock.** If the server's clock is set ahead while it runs, locks don't end for a day, so there is time to notice. That holds for many small steps as for a large one, and for the days after which old files are deleted or moved. The data folder remembers what time it has been, so the same goes for a start with a clock that is ahead, and members of a set tell each other. All the same keep the clock of the machine right, and out of the hands of others.
- **Whoever has the machine can delete its files,** locked or not. Have a [replica set](replication.md) or a [backup](backups.md) that they can't reach. An older KalkiDB doesn't know locks, and would delete locked versions.

### Deleting old files by themselves

```python
s3.put_bucket_lifecycle_configuration(Bucket="photos", LifecycleConfiguration={"Rules": [
    {"ID": "logs", "Status": "Enabled", "Filter": {"Prefix": "logs/"}, "Expiration": {"Days": 30}},
    {"ID": "tidy", "Status": "Enabled", "Filter": {}, "NoncurrentVersionExpiration": {"NoncurrentDays": 90, "NewerNoncurrentVersions": 3},
     "AbortIncompleteMultipartUpload": {"DaysAfterInitiation": 2}}]})
```

- Rules go by prefix, tags and size. Days are counted to the midnight (UTC) that follows, as in S3, and the server looks once an hour, so a file goes up to an hour after its time.
- Answers say when a file will go (`x-amz-expiration`), and the log says what each rule has deleted.
- In a bucket that keeps versions, a rule on files leaves the old version, which goes by `NoncurrentVersionExpiration`.
- A rule can also [move files to cheaper storage](#moving-old-files-to-cheaper-storage) in place of deleting them.
- A rule passes by [locked](#locked-files) versions, and deletes them once their lock has ended.
- If the server's clock is set forward by more than a day, rules go by the time that it was before for a day, as [locks](#locked-files) do.

### Moving old files to cheaper storage

Old files can leave your disk for a service that costs less, and programs read them here as before. First say where that is, with a user that has the role `root` or `clusterAdmin`, or on the dashboard's page Buckets, tab "Cheaper storage":

```js
db.adminCommand({ manageFileTiers: "create", name: "COLD", kind: "s3", endpoint: "https://s3.eu-central-1.example.com", region: "eu-central-1", bucket: "old-files", id: "AKIA…", secret: "…" })
```

Then a rule of a bucket names it as its storage class. Any program for S3's rules can set it:

```python
s3.put_bucket_lifecycle_configuration(Bucket="photos", LifecycleConfiguration={"Rules": [
    {"ID": "old", "Status": "Enabled", "Filter": {"Prefix": "2024/"}, "Transitions": [{"Days": 90, "StorageClass": "COLD"}],
     "NoncurrentVersionTransitions": [{"NoncurrentDays": 7, "StorageClass": "COLD"}]}]})
```

| `kind` | What it needs |
| --- | --- |
| `s3` | Amazon S3 and all that speaks its protocol, another KalkiDB too: `bucket`, `id`, `secret`, and `endpoint` unless it is Amazon's own, `region` if it is not `us-east-1` |
| `google` | Google Cloud Storage: `bucket`, and as `secret` the text of the JSON key file of a service account that may write there |
| `azure` | Azure Blob Storage: the container as `bucket`, the name of the storage account as `id`, and its key as `secret` |

`prefix` is a folder there, `class` the storage class that files get there, such as `STANDARD_IA`, `NEARLINE` or `Cool`. Classes from which a file can't be read at once, such as Glacier's Deep Archive, are refused.

- **The copy here goes last.** The file is copied, and the service compares its checksum. Then the server asks how long it is there, and reads its beginning and end back. Only when that is right and written down does the content here go.
  Whatever breaks in between, the file is still here.
- **Name, tags, `ETag` and versions stay here**, so lists are as fast as before, and lists and answers name the storage class. Reading a moved file takes the way to the other service, and what that costs. Each read goes through this server.
- **What comes back is compared** with what was stored. If the other service gives other bytes, the reader gets an error in place of the end of the file, and the file isn't brought back. A part of a file is
  compared as well, for which the blocks it lies in are fetched as a whole. Of files that an older version moved, only reads of the whole file can be compared.
- **When the other service is away**, reading a moved file is refused with 503, and all else goes on. The dashboard and `manageFileTiers: "list"` say since when, and why.
- **Files under 128 KB stay here**, as with Amazon, because each costs more there than it saves. A rule with a size of its own (`ObjectSizeGreaterThan`) moves them too.
- **To bring a file back**, copy it onto itself: `aws s3 cp s3://photos/a.jpg s3://photos/a.jpg --storage-class STANDARD`. A rule that still fits moves it again. Every other copy, and each new file, begins here, whatever class it asks for.
- **Give it a bucket of its own there**, and change nothing in it by hand: the content is nowhere else. Files lie there under names of the server's own, as they are, without KalkiDB's compression, so encryption is a setting of that bucket.
- **Only public addresses**, unless `--fileEventsTo` names others, as with [events](#tell-a-program-of-new-files). The secret is kept [like those of keys](#keys-from-a-script), and nobody is shown it.
- **Moved files don't come back to an older KalkiDB.** Once files have moved, an older program can't read them.

```js
db.adminCommand({ manageFileTiers: "list" })                                    // files, bytes, failing: {since, why}, never a secret
db.adminCommand({ manageFileTiers: "test", name: "COLD" })                      // stores a small file there, reads and deletes it: { works: true }
db.adminCommand({ manageFileTiers: "update", name: "COLD", keepDays: 14 })      // or another secret, address, class
db.adminCommand({ manageFileTiers: "delete", name: "COLD" })                    // only when no file is there and no rule names it
```

**With backups:** a backup has the documents of moved files, not their content, which stays where it is. So set `keepDays` to at least as long as you keep backups: that is how long the content of a deleted file stays there. A server that comes
from `kalkidb restore` or `createBackup` reads moved files, but moves and deletes none there, since the server that the backup is of may still need them. When that one is gone for good, say `manageFileTiers: "takeOver"`, or select "Take
over" on the dashboard. **A data directory that you copied by hand doesn't know that it is a copy:** don't run both with the same cheaper storage.

### Copying or deleting many files at once

A job does one thing with many files, on the server: it goes on when your program ends, and after a restart. Make one on the dashboard's page Buckets, tab Jobs, or with a command:

```js
db.adminCommand({ manageFileJobs: "count", kind: "copy", bucket: "photos", prefix: "2024/", toBucket: "archive" })       // { files, bytes }: for how many it would be
db.adminCommand({ manageFileJobs: "create", kind: "copy", bucket: "photos", prefix: "2024/", toBucket: "archive", toPrefix: "photos/2024/" })
db.adminCommand({ manageFileJobs: "create", kind: "expire", bucket: "photos", prefix: "tmp/", days: 30, tags: [["state", "done"]] })
db.adminCommand({ manageFileJobs: "list" })                                     // each with its id, state, files, done, passed and failed
```

`kind` is `copy` or `expire`. `prefix`, `tags`, `over` and `under` (bytes) and `days` (since a file was stored) say which files. For a copy, `toPrefix` takes the place of `prefix`, and files that are there already stay, unless you say `replace: true`.
`manageFileJobs: "get"` with the `id` names each file that failed, and why, up to 10,000. `"stop"` ends a job, and `"delete"` takes one that has ended off the list, from which it goes by itself after 90 days.

- **A job is for the files that are there when it is made.** Those that come later stay as they are, so it never meets its own copies.
- **`expire` deletes as a program would:** in a bucket that keeps versions, each file stays as an older version.
- **A job has the rights of whoever makes it**, and asks for them again before each file. When they are gone, it ends.
- Four jobs run at a time, and three of one key or user. The next one is of whoever has had the fewest turns, and among theirs the one with the highest `priority`.
- One key or user can have 100 jobs that have not ended. A job that waits for somebody to confirm it is forgotten after 30 days.
- A job goes on only while the key or user that made it may still do that. One made with a key ends when the key gets a new secret. One made by a user
  goes on after a new password: stop it as well if somebody else may have known the old one.

Programs for **S3 Batch Operations** can make copies too (`create_job` of boto3's `s3control`, with this server as `endpoint_url`): `S3PutObjectCopy` for the files of a CSV manifest or below one prefix, with `ConfirmationRequired`, priority,
`describe_job`, `list_jobs` and `update_job_status`. Such a copy replaces what is there, as with Amazon. Other operations are refused, and so is a report as a file: send `"Report": {"Enabled": false}`. Account and role can be anything.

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

### Files for everyone

By default every request needs a key or a link. A bucket, or a part of it, can be opened so that anyone can read its files at a plain address, as `http://host:31017/photos/public/cat.jpg`:

```bash
aws s3api put-bucket-policy --bucket photos --policy '{"Version": "2012-10-17", "Statement": [
  {"Effect": "Allow", "Principal": "*", "Action": "s3:GetObject", "Resource": "arn:aws:s3:::photos/public/*"}]}'
aws s3api delete-bucket-policy --bucket photos      # private again, from the next request on
```

- `photos/*` opens all files. A second statement with `s3:ListBucket` on `arn:aws:s3:::photos` lets anyone list the names of **all** files of the bucket, also of those they can't read.
- For everyone, a policy can allow no more than that. For keys and users it can do [more](#a-policy-of-a-bucket-for-some).
- `aws s3api put-public-access-block` with `BlockPublicPolicy=true` keeps a bucket from being opened, and `RestrictPublicBuckets=true` closes one whatever its policy says.
- `acl public-read` is refused: use a policy.
- The key needs the level `manage`. On the dashboard it takes the right to manage the database `kalkidb_files`, as `dbAdmin` there or `root` has it, not only the right to write files. The log names who has opened a bucket.
- Downloads that are running go on when a bucket is closed. Browsers and proxies ask again each time (`Cache-Control: no-cache`), and get no content if nothing has changed. Store a file with a `Cache-Control` of its own to have copies kept: they stay for as long as it says, also when the file is deleted or the bucket closed.
- People without a key can't take all connections: [how many they get](#who-gets-a-connection).

### A policy of a bucket, for some

The policy of a bucket can also name keys and users, allow them any action, and refuse something to all. This one lets another key read, and closes a folder to everybody, whatever else they may do:

```bash
aws s3api put-bucket-policy --bucket photos --policy '{"Version": "2012-10-17", "Statement": [
  {"Effect": "Allow", "Principal": {"AWS": "arn:aws:iam:::user/KALKI…"}, "Action": ["s3:GetObject", "s3:ListBucket"], "Resource": ["arn:aws:s3:::photos", "arn:aws:s3:::photos/*"]},
  {"Effect": "Deny", "Principal": "*", "Action": "s3:*", "Resource": "arn:aws:s3:::photos/private/*"}]}'
```

- After `user/` stands the id of a key or the name of a user. A user of another database than `admin` has it in front: `user/shop/ann`. Whoever is named has to be there when the policy is saved. A user who gets the same name later has the same rights.
- [Actions and conditions](#folders-single-actions-and-conditions) are the same as in other policies. `NotPrincipal` and groups are refused, and so is a condition on what everyone may do.
- A bucket can't lock out its owner: whoever may manage the bucket can always read, change and delete its policy.

### A website

A bucket can answer as a web server does:

```bash
aws s3 website s3://www --index-document index.html --error-document 404.html
```

It needs a policy that opens the files, too. `http://host:31017/www/` shows `index.html`, and so does each folder. Links in the pages have to be relative, since the address begins with the name of the bucket.

Pages run scripts only in a bucket that is a website, and only at its plain address: elsewhere, and through a link or with a key, a browser shows them without. All websites of a server have the same address, so scripts of one can reach
what another keeps in the browser. Don't put pages of people you don't trust there, and **give the port a host name of its own**, one that neither the dashboard nor your other websites have.

### Tell a program of new files

A bucket can have up to ten web addresses that are told when a file was stored, replaced or deleted. Make one with a user that may write in all databases, or in the bucket's settings on the dashboard:

```js
db.adminCommand({ manageFileEvents: "create", bucket: "photos", url: "https://shop.example.com/new-photo", events: ["stored"], prefix: "2026/", suffix: ".jpg" })
// { id: '4f0c2a9b7e11', secret: '…', ok: 1 }     the only time that the secret is shown
```

`events` (`stored`, `deleted`, or both if left out), `prefix` and `suffix` say what it is told of. The address gets a `POST` with JSON in the form of S3's event messages, so code for those works. It has up to 50 `Records`:

```json
{"Records": [{"eventSource": "aws:s3", "eventName": "ObjectCreated:Put", "eventTime": "2026-12-30T17:12:31.123Z",
              "s3": {"bucket": {"name": "photos"}, "object": {"key": "2026/my+cat.jpg", "size": 48213, "eTag": "9f…", "sequencer": "00064B…"}}}]}
```

As with S3, the key is escaped as in a form (`urllib.parse.unquote_plus` in Python). The other names are `ObjectCreated:CompleteMultipartUpload`, `ObjectRemoved:Delete` and `ObjectRemoved:DeleteMarkerCreated`. A copy counts as
`Put`; new tags alone are not told. When someone deletes a version by its id, that is an `ObjectRemoved:Delete` with the `versionId` of what is gone: the file itself may still be there. Old versions that a rule deletes are not told.

**Check who sends it.** The header `X-KalkiDB-Signature: t=<seconds>,v1=<hex>` has the HMAC-SHA256 of `<seconds>.<body>` with the secret:

```python
t, v1 = (p.split("=")[1] for p in request.headers["X-KalkiDB-Signature"].split(","))
mine = hmac.new(secret.encode(), t.encode() + b"." + body, "sha256").hexdigest()
ok = hmac.compare_digest(mine, v1) and abs(time.time() - int(t)) < 300
```

- **Answer with a status from 200 to 299 within 10 seconds**, and do long work afterwards. Anything else counts as a no, redirects too, and the message comes again: after 1, 2, 4 seconds and so on, up to every 15 minutes, for a
  day. Then it is dropped, and the log says so.
  At most about 100,000 wait for one address; beyond that the oldest are dropped.
- **Every change is told at least once**, across restarts, power cuts and a change of the primary. So the same message can come twice: its `sequencer` is the same then. Messages of one file come in order. Uploads never wait for
  the program that is told.
- **What can be missing:** if the server is killed within moments of a change, and the same file was changed twice in that time, only the later change may be told. If the database's own room on the disk is full, too, a delete is
  remembered only in memory until there is room. If a bucket or an address is
  deleted, what still waits for it goes too.
- **Only public addresses.** An address that leads to this machine or into a private network is refused, whatever name it has, as others could use the server to reach what they can't. `--fileEventsTo 127.0.0.1,10.0.0.0/8` names
  those that are allowed.
- A copy of the server that is made from a backup tells the same addresses. Start it without a way to them, or switch them off, if you only want to look at it.

```js
db.adminCommand({ manageFileEvents: "list", bucket: "photos" })      // waiting, told (when the last one was taken), failing: {since, why}
db.adminCommand({ manageFileEvents: "test", bucket: "photos", id: "4f0c…" })                 // sends {"Event": "s3:TestEvent"} now: { told: true }
db.adminCommand({ manageFileEvents: "update", bucket: "photos", id: "4f0c…", on: false })    // or url, events, prefix, suffix
db.adminCommand({ manageFileEvents: "renew", bucket: "photos", id: "4f0c…" })                // a new secret; the old one ends at once
db.adminCommand({ manageFileEvents: "delete", bucket: "photos", id: "4f0c…" })
```

In `list`, what stands behind a `?` in an address is shown only to those who may set addresses. It is stored in the database `kalkidb_files`, though, where whoever may read that sees it: go by the signature, and keep passwords out of the address.

**To Kafka, Redis, PostgreSQL or RabbitMQ,** or to one web address for many buckets: make an [event target](event-targets.md), and name it in S3's own setting (`put-bucket-notification-configuration`).
Amazon's queues, topics and functions are refused there, as the server can't reach them.

### Keep a copy on another server

A bucket can have live copies on up to ten other servers: KalkiDB, MinIO, Amazon S3 or any other that speaks S3. A replica set keeps all data on several machines that belong together. This is for one bucket, and for a server that has
nothing else to do with this one. Make the bucket and a key for it there with the level `write` (in a policy, its actions and `s3:ReplicateObject`), then name both here, or in the bucket's settings on the dashboard:

```js
db.adminCommand({ manageBucketCopies: "create", bucket: "photos", url: "https://files.eu.example.com", to: "photos-copy", accessKey: "KALKI…", secretKey: "…" })
// { id: '4f0c2a9b7e11', arn: 'arn:kalkidb:replication::4f0c2a9b7e11:photos-copy', ok: 1 }     once the other server was reached with this key
```

More fields: `prefix` copies only names that begin so. `deletes: true` deletes there what is deleted here from then on; without it, files stay there. `existing: false` leaves out files that were here before. `region` is for clouds that have them.

- **What is copied** is each file as it is now, with its type, headers, own headers, tags and [lock](#locked-files), within moments of a change. Large files go in the same parts, so the ETag is the same too. Older versions stay here. If the bucket there
  keeps versions, it keeps its own.
- **Uploads never wait** for the other server. If it is away, what changed is remembered, across restarts, kills and a change of the primary, and is copied when it is back. A large file goes on where it broke off. A file
  that changed many times meanwhile is sent once.
- **A request without an answer may still be carried out later**, as when the other server hung, or when another member is primary now. Each one says which file it expects to find there, so that it does no harm to a newer one on servers that
  heed `If-Match` and `If-None-Match`. Such a file also counts as waiting for half a minute more, in which it is looked at again. After a restart or a change of the primary this goes for all that waited.
- **If the other server refuses a file**, the rest goes on, and that file is tried again, at last every 15 minutes. `list` and the dashboard say which and why.
- **Files that only the other server has** are never touched. `compare` looks through all files and sends what is missing or different there. It compares content, not headers and tags.
- **Two servers may copy to each other.** What came as a copy is not copied on, so nothing goes in circles, nor from a second server to a third. If the same file is changed on both within moments, it can end up different on each: write it on one side.
- **Locks** go along if the bucket there has locks too; otherwise it refuses locked files. A lock there never becomes shorter, and a legal hold that was put on the copy there stays; one that is taken off here is taken off there. For legal holds, the key there has to have the level `manage`.
- **Only public addresses**, as for events. `--bucketCopiesTo 10.0.0.0/8` names private ones that are allowed.
- The secret is kept as those of S3 keys are, and never shown. A copy of the server that is made from a backup copies to the same places: start it without a way to them, if you only want to look at it.

```js
db.adminCommand({ manageBucketCopies: "list", bucket: "photos" })       // waiting, last (when a file was copied), failing: {since, why}, refused, files: [{key, why}]
db.adminCommand({ manageBucketCopies: "test", bucket: "photos", id: "4f0c…" })                    // { reached: true }
db.adminCommand({ manageBucketCopies: "update", bucket: "photos", id: "4f0c…", on: false })       // or prefix, deletes, region, accessKey and secretKey
db.adminCommand({ manageBucketCopies: "update", bucket: "photos", id: "4f0c…", on: true })        // copies what changed meanwhile
db.adminCommand({ manageBucketCopies: "compare", bucket: "photos", id: "4f0c…" })
db.adminCommand({ manageBucketCopies: "delete", bucket: "photos", id: "4f0c…" })                  // the files there stay
```

S3's own setting has the rules: which prefixes and tags go where, with priorities. Programs read and set it with `get-bucket-replication` and `put-bucket-replication`, once the other server is known here. As `Destination` they give its ARN from
above, or `arn:aws:s3:::photos-copy` if only one place has this bucket name. `head-object` says `ReplicationStatus`: `PENDING`, `COMPLETED` or `FAILED`.

**From a program that is connected to the database**, a change stream on the files does the same without a web address. It needs a replica set, which can have a single member (`--replSet`, with a `--keyFile`), and a user who may read `kalkidb_files`:

```python
for change in client.kalkidb_files.objects.watch([{"$match": {"operationType": {"$in": ["insert", "replace"]}, "fullDocument.b": "photos"}}]):
    print(change["fullDocument"]["k"], change["fullDocument"]["n"])     # the name and the size
```

Keep `change["_id"]` and pass it as `resume_after`, and nothing is missed while the program is away. A delete has only the `_id` of the document, not the name of the file.

### Ask a file with SQL

A CSV or JSON file can be asked for just the lines and fields that you need, as with S3 Select. The server reads the file, and only the answer goes over the line:

```bash
printf 'name,town,age\nAnn,Oslo,31\nBob,Rome,9\n' | aws s3 cp - s3://photos/people.csv
aws s3api select-object-content --bucket photos --key people.csv --expression-type SQL \
  --expression "SELECT s.name FROM S3Object s WHERE s.town = 'Oslo' AND CAST(s.age AS INT) > 18" \
  --input-serialization '{"CSV": {"FileHeaderInfo": "USE"}}' --output-serialization '{"JSON": {}}' found.json
```

- **Files:** CSV with any separator, quotes and comments, JSON with one record a line (`LINES`) or as one document (`DOCUMENT`), as they are or packed with GZIP. Parquet and BZIP2 are refused with `NotImplemented`.
- **SQL:** `SELECT` of fields, sums and terms, `WHERE`, `LIMIT`, `COUNT`, `SUM`, `AVG`, `MIN`, `MAX`, `LIKE`, `IN`, `BETWEEN`, `CASE`, `CAST`, and the functions for text and time that S3 Select has. There is no `GROUP BY`, `ORDER BY` or join, as there is none in S3.
  In JSON, a path goes into the document: `FROM S3Object[*].rows[*] r`. A text that is a number is compared as one, also without `CAST`.
- **A part of a large file** can be asked for with `ScanRange`, if it is not packed. Each line is then in exactly one of the parts.
- **It takes the right to read that file,** and the time of a processor: about a second for 100 MB. Two questions for each processor run at a time; past that the answer is 503. One ends after 30 minutes, when its
  reader leaves, or when a single record takes longer than 20 seconds. A line or a record can have 1 MB.

The dashboard has the same under "Query", beside a file.

### Change a file as it is read

A web service of yours can change files while they are read: hide names, make a picture smaller, turn CSV into JSON. The stored file stays as it is. This is what S3 calls Object Lambda, in the way that MinIO does it, so services
made for that work here. An administrator (`root` or `clusterAdmin`) says once where the service is, here or on the dashboard's page Buckets, tab Functions:

```js
db.adminCommand({ manageFileFunctions: "create", name: "upper", url: "https://shop.example.com/upper" })
// { name: 'upper', arn: 'arn:minio:s3-object-lambda::upper:webhook', url: …, on: true, secret: '…', ok: 1 }
```

A program names it when it reads, with `lambdaArn` in the signed query. Here it makes a link:

```python
from minio import Minio
files = Minio("localhost:31017", "KALKI…", "…", region="us-east-1", secure=False)
print(files.get_presigned_url("GET", "photos", "note.txt", extra_query_params={"lambdaArn": "arn:minio:s3-object-lambda::upper:webhook"}))
```

The service then gets a `POST` with JSON, in which `inputS3Url` is a link to the file for ten minutes. It answers with what the reader is to have, and with two headers that say to which request that belongs:

```python
from flask import Flask, make_response, request
import requests

app = Flask(__name__)

@app.post("/upper")
def upper():
    context = request.json["getObjectContext"]
    text = requests.get(context["inputS3Url"]).text
    answer = make_response(text.upper())
    answer.headers["x-amz-request-route"] = context["outputRoute"]
    answer.headers["x-amz-request-token"] = context["outputToken"]
    return answer
```

- **What the service is told:** beside that link, the reader's address and headers (`userRequest`), such as `Range`, and the id of the key (`userIdentity`). Signatures and cookies are left out.
- **What it can say:** headers of the file as `x-amz-fwd-header-content-type`, `x-amz-fwd-header-x-amz-meta-by` and so on, a status as `x-amz-fwd-status: 206`, and a refusal with `x-amz-fwd-error-code` and `x-amz-fwd-error-message`.
  Other headers don't reach the reader. A page that it makes runs no scripts in a browser.
- **Nobody gets the unchanged file that way.** If the service is away, breaks off or answers something else, the reader gets an error. `HEAD`, parts by their number, copies and requests without a key are refused with this word in their query. `Range` goes to the
  service, which may pass over it and send all.
- **It hides nothing from the key itself:** whoever has a key that may read the file can read it without the service. Give people links instead, or a program between them and the key.
- **Check who sends it,** as with [events](#tell-a-program-of-new-files): `X-KalkiDB-Signature` is made with the secret above. There is no token to set as in MinIO, and no certificate for the server to show.
- **Only public addresses,** as with events: `--fileEventsTo` names those in private networks that may be asked.
- **The way back:** the link leads to the address from which the server asks. If a proxy or another name is between the two, or the server takes only encrypted connections, say how the service reaches it: `server: "https://files.example.com"`. A key that may only come [from
  some addresses](#keys-from-a-script) has to allow that of the service.
- The service has a minute to begin its answer, and may be silent for as long in between. 64 of them are asked at a time; past that the answer is 503.

`"list"`, `"update"` (`url`, `server`, `on: false` to switch it off), `"renew"` for a new secret, `"test"` and `"delete"` take the `name`, but for `"list"`.

### Behind a proxy or a tunnel

The signature covers the address, so a proxy has to pass on the header `Host` as it came, with its port, and leave the path alone. It may replace `Accept-Encoding`, as Cloudflare does. It must not add headers that begin with `x-amz-`. Start the server with
`--s3Proxy 127.0.0.1`, the proxy's address. Without that all requests seem to come from the proxy: keys that are bound to addresses don't work, and behind a proxy on another machine all people without a key share the few connections of one address.

nginx:

```nginx
server {
    listen 443 ssl;
    server_name files.example.com;
    ssl_certificate     /etc/ssl/files.pem;
    ssl_certificate_key /etc/ssl/files.key;

    client_max_body_size 0;                     # else it refuses files of more than 1 MB
    location / {
        proxy_pass http://127.0.0.1:31017;      # with nothing behind the port, or nginx changes the paths
        proxy_set_header Host $http_host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_http_version 1.1;
        proxy_request_buffering off;            # else it stores each upload itself first
        proxy_buffering off;                    # and each download
    }
}
```

Apache, with the modules `ssl`, `proxy` and `proxy_http`:

```apache
<VirtualHost *:443>
    ServerName files.example.com
    SSLEngine on
    SSLCertificateFile    /etc/ssl/files.pem
    SSLCertificateKeyFile /etc/ssl/files.key

    ProxyPreserveHost On
    AllowEncodedSlashes NoDecode
    MergeSlashes Off
    ProxyPass / http://127.0.0.1:31017/ nocanon
</VirtualHost>
```

Caddy and Traefik pass on what is needed by themselves. Cloudflare takes requests of up to 100 MB on its Free and Pro plans: larger files have to come in parts, as the programs above send them by themselves. [More about Cloudflare and Tailscale](tunnels.md)

### Buckets in the name of the host

Some programs only know addresses like `photos.files.example.com/cat.jpg`. Name the domain, or several with commas between them:

```bash
kalkidb --auth --s3 0.0.0.0:31017 --s3Domain files.example.com
```

Point both `files.example.com` and `*.files.example.com` to the server, and give programs the address `http://files.example.com:31017`. Addresses with the bucket in the path go on working. With TLS, the certificate needs
`*.files.example.com` beside `files.example.com`. A star stands for one part of a name only, so a bucket with a dot in its name, as `my.photos`, needs path style there.

## What is there, and what isn't

| | |
| --- | --- |
| **Files** | put, get, head, delete, up to 1,000 deletes in one request, copy, parts of a file (`Range`), own headers (`x-amz-meta-…`), `Cache-Control` and its kind, also set by a link (`response-content-disposition`) |
| **Conditions** | `If-None-Match: *` stores a file only if there is none of that name, `If-Match` only if it is still the one you know. Of many who try at once, one wins. Reading has all four. Deleting has `If-Match`, and time and size |
| **Rename** | another name in the same bucket, in one step and without copying (`aws s3api rename-object`). The old name is given as the key or as `/bucket/key`. Not in a bucket that keeps versions |
| **Large files** | uploads in parts, side by side, up to 10,000 parts of 5 MB to 5 GB, also copied from other files |
| **Lists** | by page, prefix and delimiter, both versions |
| **Checksums** | MD5, CRC32, CRC32C, CRC64NVME, SHA-1, SHA-256 and SHA-512: compared when a file comes, and given back, also for a copy and for each part |
| **Signatures** | version 4, in headers, links and pieces |
| **Temporary keys** | `AssumeRole` and `AssumeRoleWithWebIdentity`, each with a policy that narrows it. [More about them](#temporary-keys) |
| **Versions** | every old state of a file is kept and can be brought back. [More about them](#older-versions) |
| **Locks** | versions that nobody can delete before a date (`GOVERNANCE`, `COMPLIANCE`), legal holds, and a default for each bucket. [More about them](#locked-files) |
| **Rules** | delete old files, old versions and unfinished uploads, or [move them to cheaper storage](#moving-old-files-to-cheaper-storage). [More about them](#deleting-old-files-by-themselves) |
| **Jobs** | copy or delete many files at once, also as S3 Batch Operations has it. [More about them](#copying-or-deleting-many-files-at-once) |
| **Tags** | up to 10 for a file and 50 for a bucket. [More about them](#tags) |
| **Forms** | uploads by HTML form with a signed policy (version 4). [More about them](#a-form-in-a-page) |
| **Rights** | for keys, users and groups, down to a folder, an action or a condition. [More about them](#folders-single-actions-and-conditions) |
| **Public files** | a bucket or a folder that anyone may read, and websites. [More about them](#files-for-everyone) |
| **Events** | web addresses that are told of new and deleted files, signed, in S3's form. [More about them](#tell-a-program-of-new-files). With `put-bucket-notification-configuration` also [Kafka, Redis, PostgreSQL and RabbitMQ](event-targets.md) |
| **Copies** | live copies of a bucket on other servers, with S3's rules. [More about them](#keep-a-copy-on-another-server) |
| **Questions** | SQL about one CSV or JSON file. [More about them](#ask-a-file-with-sql) |
| **Functions** | web services that change a file as it is read. [More about them](#change-a-file-as-it-is-read) |
| **Buckets** | make, delete, list, CORS, tags, also in the name of the host with `--s3Domain` |

**Not there:** access lists, encryption with keys of your own, signatures of version 2.

**Nothing is passed over in silence.** A request that asks for something the server can't do is refused with `NotImplemented`, and changes nothing. That goes for each header and each word in the query, so `--acl public-read`, a
key of your own for encryption or `aws:kms` never look as if they had worked. A program that only asks for such a setting is told that there is none, as S3 does.

Accepted without effect: the storage class of a new file (it begins here, and [a rule](#moving-old-files-to-cheaper-storage) moves it later), who pays, and `AES256`. For that one the answer doesn't say that the file is encrypted, because it isn't: encrypt the disk.

| Limit | |
| --- | --- |
| Name of a file | 1,024 bytes of UTF-8 |
| Name of a bucket | 3 to 63 small letters, digits, dots and dashes |
| One upload or copy in a single request | 5 GB |
| Parts of an upload | 10,000, each but the last at least 5 MB. An upload that isn't finished is given up after 7 days |
| Slow lines | An upload or a download may take as long as it likes, at 4 KB a second or more on average. One that is silent for a minute ends |
| Requests at a time | 256. Past that the answer is 503, and programs try again. [Who gets them](#who-gets-a-connection) |
| Own headers of a file (`x-amz-meta-…`) | 2 KB, names and values together |
| Fields of a form, without the file | 20 KB |
| Addresses of a bucket that are told of changes | 10 |
| Cheaper storage | 50 services or buckets |
| Jobs that have not ended | 100 |
| Everything together | what the disk holds, and what has moved to cheaper storage |
| [Event targets](event-targets.md) of a server, and rules of a bucket that name them | 50, and 100 |
| Copies of a bucket on other servers | 10 |
| Functions that change files | 100, of which 64 are asked at a time |
| Everything together | what the disk holds |

### Who gets a connection

The server answers up to 256 requests at a time, and nobody alone can take them all:

| Who | At a time |
| --- | --- |
| People without a key | 128 together, 16 from one address |
| People with links and forms | 128 together, 32 from one address with links of the same key |
| Everything of one key, its links included | 192 |

An address is the first 64 bits of one with IPv6, and the server's own machine is not counted as one. Where a limit is reached, or all 256 are in use, one that has moved less than 64 KB a second for 10 seconds may be ended for the next one. So a slow line is fine as long as there is room.

## How files are kept

The content lies beside the database's log, in `files/` of the data directory, in volumes of 256 MB, or [spread over several drives](drives.md), of which some may fail. What is known of a file (name, size, type, headers) is a document in the database `kalkidb_files`. You can query it like any
other, and only the server can change it:

```js
db.getSiblingDB("kalkidb_files").objects.find({ b: "photos", n: { $gt: 100e6 } }, { k: 1, n: 1 })     // files over 100 MB
```

- **A file is there when the upload is answered**, on the disk and not only in memory, also after a power cut. An upload that was cut off leaves nothing to see.
- **Nothing is ever in memory as a whole**, however large it is.
- **Whoever reads while a file is replaced** gets the old one or the new one, whole.
- **With `--compress`, files are compressed** where that saves an eighth or more: PDF, text and the like. What many files have in common, such as the font and the logo of invoices, is kept once. Photos and films stay as they are ([how](compression.md#stored-files)). Without the option all files stay as they came.
- **Every record has a checksum**, which is compared at each read, and in the background for files that nobody reads. In a replica set damaged content is fetched again from another member within seconds, and whoever reads
  the file meanwhile gets it whole. `db.serverStatus().files` says how much is damaged now (`damaged`), how many files there are and how much room they take.
- **If no member has a file whole**, the log names it with its bucket, and a read breaks off at the damage. Store it again, or take it from a backup: `kalkidb restore` to another folder, start a server there, and copy the
  file with `aws s3 cp`. `kalkidb --repairTo` [saves files too](repair.md), and names those whose content is lost.
- **Damage takes only what it hits.** A volume that is cut short, or whose first bytes are damaged, keeps all files that can still be read, and the server starts with it. A volume that can't be read at all stays where it is, and one that
  is gone is told: the log says how many files of which bucket lack their content, and the dashboard and `filesStatus` name them. Put the volume back from a copy of the directory `files`, and start again.
- **A start** takes about as long with many files as with few, as each full volume has a list of what is in it.
- **Deleted files** give their room back without a restart. A volume goes at once when nothing in it is needed any more, and one that is more than half empty is written anew within seconds to minutes, slowly, so that others hardly notice.
  So the volumes take up to twice what the files in them have, and the one that is written to now keeps what is dead in it until it is full (256 MB) or nothing in it is needed. With `--backupTo`, a volume stays until the backup has it, and the
  members of a replica set keep deleted files for an hour or two: another one may have to go on with the backup, and one that was away still has to fetch what it saves. No limit of a bucket counts them, but there is an end to it: of more than a tenth of the disk, or 1 GB
  if that is more, the oldest go at once, and all of them when the disk is nearly full. A backup that had not saved one of them by then says so, and lacks it for the time before it was deleted.
  After a restart, what was deleted shortly before counts as stored again for a minute, and then goes. In a replica set of several members that takes an hour or two.
- **When the disk or the system fails** in the middle of something, that upload or delete is refused or the server ends with a reason in the log. What was confirmed before stays whole.
- **When the disk is full**, uploads are refused with the status 507, while reading, deleting and the database go on. That begins when about 384 MB are left, and for files of up to 64 KB later. Delete files, and uploads work again: one that comes meanwhile waits up
  to 10 s for the room.

## How much there is, and limits

- **`db.adminCommand({ filesStatus: 1 })`** says for each bucket how many files it has and how many bytes, how much of a limit there is, what has gone through the S3 door since the start, the newest 200 requests, and which
  files are damaged. It takes the right to read `kalkidb_files`. `db.serverStatus().files.traffic` has the sums, for monitoring.
- **A bucket can have a limit** in bytes, in files, or both, set on the dashboard. The bytes are those of files, their older versions, and uploads in parts that have not ended. An upload that would go over it is refused with
  `QuotaExceeded` (403). A file that takes the place of another only needs room for the difference. A limit below what is there deletes nothing.
- **Is it well, and why was my program refused?** The dashboard's page Buckets, tab Monitoring, shows room, damage, what members and the backup lack, and the last 200 requests with the reason for each refusal.
- **A line for each request:** `--s3Log` writes one to the [log files](logs.md), with everything but the name of the file.
- **When a key was used last** is kept over a restart, and may be an hour old then.

## Backups

- **`--backupTo` saves files too**, within seconds and each byte once: 100 GB of images take about 100 GB there, however many full backups are kept. Deleted ones go when `--backupKeep` is over. [How to set it up](backups.md)
- **`kalkidb restore`** brings them back with the documents, to the same moment: files deleted later are there again. If the content of some is damaged or lost in the backup, it stops and names them. `--evenDamaged` restores the rest. (Files that were still on their way when the server was lost don't stop it: [backups](backups.md).)
- **In a replica set** another member that takes over the saving sends only what the backup lacks.
- **While many files are on their way**, as the first time, the database's changes are saved all the same. `db.serverStatus().kalkidb.backup` has `fileBytesToSend` then, and `savedUpTo` says up to when everything is there
  with its files. A restore to a later moment names the files that had not come yet.
- **`createBackup`** makes a copy that has them. It shares full volumes with the server and copies up to 256 MB of the newest.
- **Files in cheaper storage stay there**, and a backup only knows where. [What that takes](#moving-old-files-to-cheaper-storage)
- **`mongodump` does not have the content.** It writes the documents of `kalkidb_files` alone, and a `mongorestore` of them is refused: leave them out with `--nsExclude 'kalkidb_files.*'`. To take files elsewhere, use `aws s3 sync`.

## Replica sets

Start every member with `--s3`. An upload is answered when a majority has the file on disk, so nothing that was confirmed is lost with one machine of three. The others get it a moment later.

- **Send uploads to the primary.** The others refuse them with the status 503 and name it. They answer reads, perhaps with a state that is a little old.
- **A member that is cut off stops answering.** It can't know which files were closed and which keys deleted since. So when it hasn't had all that the primary has for about half a minute, it refuses everything with the status 503 until
  it has: also where no primary is left, and always with `secondaryDelaySecs`. The HTTP API and the door for agents do the same, and the dashboard for all who may not look after the replica set. Programs should then ask another member.
- **A new member**, or one that was away, copies the database first and then the files. Until it has all, `rs.status().files` says how many it lacks, and it reads those from the others.
- **An upload takes longer** by the time the network needs to bring the file to the next member. With 100 Mbit/s and 20 ms there and back between three members, a small file takes 71 ms and one of 100 MB 18 s; with 10 Mbit/s and
  80 ms, a small one takes 0.25 s and one of 10 MB 17 s.

[Sharded clusters](sharding.md) are not supported: a router has no `--s3`.

## What it costs

Measured on 30 December 2026 with a release build, on a virtual machine with 4 cores of a Xeon and a disk that makes a write safe in 0.1 ms, without TLS. The clients ran on the same 4 cores, so a server of its own does more, and a network less.

| A million files of 4 KB | |
| --- | ---: |
| Storing them, 8 at a time | 5,900 a second |
| The server's own memory with them, index included | 141 MB |
| Opening any one of them | 0.3 ms |
| A list of the 1,000 files of a folder | 3 ms |
| A list of the 1,000 folders | 23 ms |
| Start after a stop, and after a kill | 0.16 s and 0.4 s |
| With all of them in one folder: a page of the list, wherever it is | 3 ms |

| Other work | |
| --- | ---: |
| A file of 200 MB, one connection, in | 350 MB/s |
| The same, out, from the system's cache | 1,160 MB/s |
| A file of 10 KB, one after the other, in and out | 0.42 ms and 0.15 ms |

The database beside it, one client that reads and updates single documents in turn:

| | Read, typical and slowest 1% | Update, typical and slowest 1% |
| --- | ---: | ---: |
| Alone | 0.09 and 0.1 ms | 0.08 and 0.1 ms |
| Beside 4 programs that upload 750 MB a second | 0.07 and 0.9 ms | 0.06 and 0.9 ms |
| Beside 4 that download 2,800 MB a second | 0.12 and 1.3 ms | 0.12 and 1.4 ms |

- **Memory:** about 140 bytes for each file, however large it is. Files that come in parts take more, for each part.
- **Room:** the size of the files and of their older versions, plus what deleted ones still hold: up to as much again, and 384 MB that stay free for the database and for moving files.
- **A disk that needs long to make a write safe**, as hard disks and those in a network do, slows down small uploads, because each is answered only when it is on the disk. Those that come at once share the wait. With 8 ms for
  each time, about 60 files of 10 KB a second go in one after the other, 270 with 8 at a time, and 700 with 64. A file of 200 MB goes in at 260 MB/s.

`tests/files/many.py 1000000` and `tests/files/mix.py` measure most of this on your machine.

## When a real S3 is better

- **Your files must survive the loss of a building or an account.** S3 keeps each file in several data centres. Here it is on one disk, or on those of your replica set, and a [backup](backups.md) elsewhere is up to you.
- **They don't fit on one machine.** Files can't be spread over several here. Old ones can [move elsewhere](#moving-old-files-to-cheaper-storage).
- **Many people far away download them.** Then a service with a network of its own is faster and cheaper, or at least a cache in front of this one.
- **You need** one of the other parts that are missing above.

Since the protocol is the same, moving later is `rclone sync` or `aws s3 sync`, a new address and a new key.
