---
title: Update KalkiDB
description: Change to a new version, member by member if you have a set, and go back if you must.
group: Run it
order: 47
---

1. Read what is new in the version.
2. [Make a backup](backups.md). With `--backupTo`, `db.adminCommand({ createBackup: 1 })` makes a full one now.
3. Change the program, and start it again.

| You run it with | Do this |
| --- | --- |
| Docker Compose | change the version in `compose.yaml`, then `docker compose pull && docker compose up -d --wait` |
| The installer | unpack the new download, and run its `sudo ./install.sh`. Data and settings stay |
| A package | install the newer file. A service that runs is started again |
| The source | `git pull && cargo build --release` |

The first start of a new version builds all indexes again, so it takes longer than others: seconds for millions of documents.

## A replica set

Update one member at a time, the primary last, and wait until each is `SECONDARY` again. The set goes on working all the while. Add no members until all have the new version.

## Go back

Name or install the older version again. If it can't read what the newer one has written, it says so, doesn't start, and leaves the data as it is. Then go back to the newer one, or restore the backup.

These make files that older versions may not be able to open: `--compress`, time series on Linux (unless you start with `--no-compress`), small changes in large documents, and buckets that keep versions.
