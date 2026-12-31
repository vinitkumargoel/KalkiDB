---
title: Update KalkiDB
description: "Update KalkiDB to a new version: back up first, change the program, update replica sets one member at a time, or go back."
seo: "Update or downgrade the server | KalkiDB"
group: Run it
order: 47
---

1. Read what is new in the version.
2. [Make a backup](backups.md). With `--backupTo`, `db.adminCommand({ createBackup: 1 })` makes a full one now.
3. Change the program, and start it again.

## Change the program

| You run it with | Do this |
| --- | --- |
| Docker Compose | change the version in `compose.yaml`, then `docker compose pull && docker compose up -d --wait` |
| The installer | unpack the new download, and run its `sudo ./install.sh`. Data and settings stay |
| A `.deb` or `.rpm` package | install the newer file with `apt`, `dnf` or `zypper`. A running service is started again |
| `docker run` | stop and remove the container, then run it again with the newer tag and the same volume |
| The source | `git pull && cargo build --release` |

In Docker, name an exact version, such as `0.1.71`, and change it when you decide to. `0.1` and `latest` move by themselves. If you downloaded a file, check it against `SHA256SUMS` first: `sha256sum --check --ignore-missing SHA256SUMS`.

The first start of a new version builds all indexes again, so it takes longer than others: seconds for millions of documents.

Then check: `kalkidb --version` names the new version, and `db.adminCommand({ ping: 1 })` answers `{ ok: 1 }`. If the server doesn't come up, [collect its log](monitoring.md#send-the-log-to-someone). The database and the S3 storage are one program, so this updates both.

## Update a replica set

Update one member at a time, the primary last, and wait until each is `SECONDARY` again. The set goes on working all the while. Add no members until all have the new version.

## Go back to an older version

Name or install the older version again. If it can't read what the newer one has written, it says so, doesn't start, and leaves the data as it is. Then go back to the newer one, or restore the backup.

These make files that older versions may not be able to open: `--compress`, time series on Linux (unless you start with `--no-compress`), small changes in large documents, and buckets that keep versions.
