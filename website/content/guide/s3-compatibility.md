---
title: S3 actions by name
seo: "S3 API reference: which actions work | KalkiDB"
description: "Every action of Amazon's S3, and whether KalkiDB's S3-compatible storage does it, does part of it or refuses it. Checked with boto3."
---

KalkiDB speaks the protocol of Amazon's S3 on a port of its own, in the same server as the database. This page names every action that boto3 1.45.11 knows and says what the server does with it. To set it up, read [store files](files.md).

**Works** means that the action does what S3 does, within the limits beside it. **Partly** means that some requests are done and the rest refused. **Not there** means that a request to change something is refused with the status 501 and the code `NotImplemented`, and nothing is changed. A program that only asks for such a setting learns that there is none, or gets the same refusal. `ListDirectoryBuckets` and `WriteGetObjectResponse` are signed for other services of Amazon, so they are refused for their signature.

> [!NOTE]
> The file storage is new, from the end of December 2026, and nobody has used it in production. Keep a copy of what you can't lose.

## Files

| S3 actions | What you do |
| --- | --- |
| `PutObject` | **Works.** Store a file. Up to 5 GB in one request. `If-None-Match: *` stores only if the name is free, `If-Match` only if the file is still the one you know. |
| `GetObject` `HeadObject` | **Works.** Read a file, or a part of it. `Range`, all four conditions, and one part of an upload by its number. |
| `DeleteObject` `DeleteObjects` | **Works.** Delete files. Up to 1,000 in one request, also only if tag, size and time fit. |
| `CopyObject` | **Works.** Copy a file. Within a bucket or from another one, up to 5 GB. Larger ones in parts. |
| `RenameObject` | **Works.** Rename a file. In one step, without copying. Not in a bucket that keeps versions. |
| `CreateMultipartUpload` `UploadPart` `UploadPartCopy` `CompleteMultipartUpload` `AbortMultipartUpload` `ListParts` `ListMultipartUploads` | **Works.** Upload in parts. Up to 10,000 parts of 5 MB to 5 GB. What isn't finished is given up after 7 days. |
| `ListObjectsV2` `ListObjects` | **Works.** List files. By page, prefix and delimiter. |
| `ListObjectVersions` | **Works.** List and read old versions. Once the bucket keeps versions. |
| `GetObjectTagging` `PutObjectTagging` `DeleteObjectTagging` | **Works.** Tag files. Up to 10 for a file. |
| `SelectObjectContent` | **Partly.** Ask a file with SQL. CSV and JSON, as they are or packed with GZIP. Not Parquet or BZIP2. |
| `GetObjectAttributes` | **Works.** Ask for size, checksums and parts. |

## Buckets

| S3 actions | What you do |
| --- | --- |
| `CreateBucket` `HeadBucket` `DeleteBucket` `ListBuckets` `GetBucketLocation` | **Works.** Make, find and delete buckets. All are in the region `us-east-1`. Another region's name is accepted and changes nothing. |
| `GetBucketVersioning` `PutBucketVersioning` | **Works.** Keep old versions. On or paused. A second factor for deleting (MFA delete) is refused. |
| `GetBucketCors` `PutBucketCors` `DeleteBucketCors` | **Works.** Let web pages in (CORS). |
| `GetBucketTagging` `PutBucketTagging` `DeleteBucketTagging` | **Works.** Tag buckets. Up to 50 for a bucket. |
| `GetPublicAccessBlock` `PutPublicAccessBlock` `DeletePublicAccessBlock` | **Works.** Keep a bucket from being opened. |
| `GetBucketLifecycleConfiguration` `PutBucketLifecycleConfiguration` `DeleteBucketLifecycle` `GetBucketLifecycle` `PutBucketLifecycle` | **Partly.** Delete old files by rules. Rules delete files, old versions and unfinished uploads. Rules can also [move files to cheaper storage](file-buckets.md#move-old-files-to-cheaper-storage) that you have named. |
| `GetBucketPolicy` `PutBucketPolicy` `DeleteBucketPolicy` `GetBucketPolicyStatus` | **Partly.** Set a bucket policy. `Allow` and `Deny` for named keys and users, single actions, folders and conditions. For everyone, a policy can allow reading (`s3:GetObject`) and listing (`s3:ListBucket`), and refuse anything. `NotPrincipal`, groups and conditions on tags are refused. |
| `GetBucketWebsite` `PutBucketWebsite` `DeleteBucketWebsite` | **Partly.** Host a website. Index and error page. Redirects and routing rules are refused. |
| `GetBucketAcl` `PutBucketAcl` `GetObjectAcl` `PutObjectAcl` | **Partly.** Set access lists (ACL). Only `private` and what means the same here. Use access keys, or a policy for public files. |
| `GetBucketNotification` `PutBucketNotification` `GetBucketNotificationConfiguration` `PutBucketNotificationConfiguration` | **Partly.** Be told of new files, with [targets of the server](file-buckets.md#send-events-to-kafka-redis-postgresql-or-rabbitmq): Kafka, Redis, PostgreSQL, RabbitMQ and web addresses. Amazon's own queues, topics and functions are refused. |
| `GetBucketReplication` `PutBucketReplication` `DeleteBucketReplication` | **Partly.** Keep a copy elsewhere. Rules by prefix, tag and priority. The other server is [set here first](file-buckets.md#keep-a-copy-on-another-server). Only the newest state of a file is copied. Choosing a storage class, copying the deletion of single versions, and guaranteed times are refused. |

## Signing, links and checksums

| What S3 calls it | What you do |
| --- | --- |
| Signature Version 4 | **Works.** Sign requests. In headers, in links and piece by piece. |
| Presigned URL | **Works.** Share a file with a link. For a week at most. |
| Presigned POST | **Works.** Upload from an HTML form. With a signed policy, which can limit the size. |
| Checksums | **Works.** Check content on its way. MD5, CRC32, CRC32C, CRC64NVME, SHA-1, SHA-256 and SHA-512. |
| Path style | **Works.** Address a bucket by path. `http://host:31017/photos/cat.jpg`. |
| Virtual-hosted style | **Works.** Address a bucket by host name. After `--s3Domain files.example.com`. |
| SSE-S3, SSE-KMS, SSE-C | **Partly.** Ask for encryption by the server. `AES256` is accepted, but files are **not** encrypted, and the answer doesn't say that they are. `aws:kms` and keys of your own are refused. |
| Storage class | **Partly.** Choose a storage class. Any name is accepted, but a new file always begins on your disk. Rules [move it to cheaper storage](file-buckets.md#move-old-files-to-cheaper-storage). |
| Signature Version 2 | **Not there.** Sign the old way. Set `signature_version = s3v4` where a program still uses it. |

## What is not there

| S3 actions | What it would do |
| --- | --- |
| `GetObjectLockConfiguration` `PutObjectLockConfiguration` `GetObjectRetention` `PutObjectRetention` `GetObjectLegalHold` `PutObjectLegalHold` | **Works.** Lock versions until a date in the modes `GOVERNANCE` and `COMPLIANCE`, legal holds, and a default for new files. The bucket has to keep versions, and can't stop that again. |
| `GetBucketEncryption` `PutBucketEncryption` `DeleteBucketEncryption` `UpdateObjectEncryption` | **Not there.** Encrypt a bucket. Encrypt the disk. |
| `GetBucketOwnershipControls` `PutBucketOwnershipControls` `DeleteBucketOwnershipControls` | **Not there.** Let other accounts own files. Everything belongs to the server. |
| `GetBucketLogging` `PutBucketLogging` | **Not there.** Write access logs to a bucket. `--s3Log` writes each request to the [log](monitoring.md). |
| `RestoreObject` `GetBucketDefaultStorageClass` `PutBucketDefaultStorageClass` `GetBucketIntelligentTieringConfiguration` `PutBucketIntelligentTieringConfiguration` `DeleteBucketIntelligentTieringConfiguration` `ListBucketIntelligentTieringConfigurations` | **Not there.** Default classes, tiers that move files by how often they are read, archive and restore. Files in cheaper storage can be read at once, without a restore. |
| S3 Batch Operations | **Partly.** `CreateJob`, `DescribeJob`, `ListJobs`, `UpdateJobPriority` and `UpdateJobStatus` of S3 Control, for `S3PutObjectCopy`. Reports as files and other operations are refused. |
| `GetBucketAccelerateConfiguration` `PutBucketAccelerateConfiguration` `GetBucketRequestPayment` `PutBucketRequestPayment` | **Not there.** Speed up transfers, or let the reader pay. |
| `GetBucketAnalyticsConfiguration` `PutBucketAnalyticsConfiguration` `DeleteBucketAnalyticsConfiguration` `ListBucketAnalyticsConfigurations` `GetBucketInventoryConfiguration` `PutBucketInventoryConfiguration` `DeleteBucketInventoryConfiguration` `ListBucketInventoryConfigurations` `GetBucketMetricsConfiguration` `PutBucketMetricsConfiguration` `DeleteBucketMetricsConfiguration` `ListBucketMetricsConfigurations` | **Not there.** Reports: analytics, inventory, metrics. Use `filesStatus`, or a [query on the files](files.md#mongodb-and-s3-in-one-server-link-a-file-to-a-document). |
| `CreateBucketMetadataConfiguration` `GetBucketMetadataConfiguration` `DeleteBucketMetadataConfiguration` `CreateBucketMetadataTableConfiguration` `GetBucketMetadataTableConfiguration` `DeleteBucketMetadataTableConfiguration` `UpdateBucketMetadataAnnotationTableConfiguration` `UpdateBucketMetadataInventoryTableConfiguration` `UpdateBucketMetadataJournalTableConfiguration` `GetObjectAnnotation` `PutObjectAnnotation` `DeleteObjectAnnotation` `ListObjectAnnotations` | **Not there.** Metadata tables and annotations. Use tags, or a document of your own. |
| `ListDirectoryBuckets` `CreateSession` | **Not there.** Directory buckets and their sessions. |
| `GetBucketAbac` `PutBucketAbac` `GetObjectTorrent` `WriteGetObjectResponse` `GetPart` | **Not there.** Access by attributes, torrents, answers of Lambda (services that change files [answer directly](files.md), as with MinIO), single parts. |

Nor can it add to the end of a file that is there (`WriteOffsetBytes`), or send whoever asks for a file to another address (`WebsiteRedirectLocation`). Files don't work in a [sharded cluster](sharding.md).

## Limits

| | |
| --- | --- |
| Name of a file | 1,024 bytes of UTF-8 |
| Name of a bucket | 3 to 63 small letters, digits, dots and dashes |
| One upload or copy in a single request | 5 GB |
| Own headers of a file (`x-amz-meta-…`) | 2 KB, names and values together |
| Requests at a time | 256. Past that the answer is 503, and programs try again |
| Slowest line | 4 KB a second on average. A line that is silent for a minute ends |
| Everything together | what the disk holds, and what has moved to cheaper storage |

## Programs we test

aws cli, boto3, rclone, s3cmd and the AWS SDK for JavaScript, each with its default settings. Two need to be told something: `aws s3 presign` of version 1 and boto3 make links with the old signature unless `signature_version` is `s3v4`.

**Next:** [store your first file](files.md), or [set up a bucket](file-buckets.md).
