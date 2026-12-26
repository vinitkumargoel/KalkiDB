# Backups

There are two ways to back up a server while it is in use:

| | `createBackup` | `mongodump` |
| --- | --- | --- |
| What you get | a copy of the data directory | the documents and index definitions, for SandpiperDB or MongoDB |
| Speed | milliseconds, whatever the size | reads every document |
| Holds | the whole server at one moment | what each collection held when its turn came |
| Restoring | start a server on it | `mongorestore` into a running server |
| Where it goes | the same disk first, then anywhere | anywhere |

## Making one

```js
db.adminCommand({ createBackup: 1, backupDir: "/data/backup-monday" })
```

`backupDir` is an absolute path on the server's machine to a directory that does not exist yet, or is empty. The answer says how many `bytes` the
backup has and how many of them were copied (`copiedBytes`). Percona's MongoDB has a command of the same name.

- **Writes go on meanwhile.** The backup holds every write that was confirmed before the command, and may hold some that came during it.
- **It must be on the same file system and mount** as the data directory, because the two share files. It may be inside the data directory, where its
  name has to begin with `backup`.
- **It does not protect from a broken disk until you copy it elsewhere**, for example with `rsync -a /data/backup-monday other-machine:/backups/`.
  Nothing changes in it, so take your time.
- **It takes almost no space at first,** at most 64 MB. As the server cleans up old files, the backup keeps them, up to the full size of the data at
  that moment. Delete backups you have copied.
- With `--auth` it takes the right `fsync`, which the roles `hostManager`, `clusterAdmin` and `root` have. The files belong to the server's system
  user, and nobody else can read them.
- A backup in the making is called `<backupDir>.partial`. If the server dies meanwhile, that directory stays: delete it.
- In a sharded cluster, back up each shard and the config servers. Their backups are not of the same moment.

## Restoring

Copy the backup and start a server on the copy:

```bash
cp -r /data/backup-monday /data/restored
sandpiperdb --dbpath /data/restored
```

You can also start on the backup itself. The server then goes on writing there, so it is no longer a backup.

The backup of a member of a replica set belongs to that set, so start it with the same `--replSet`. To add a member without copying everything over the
network, start it on a backup of another member and add it with `rs.add()`.

## How it works

Data files are only added to, and a full one (64 MB) is never written to again. So a backup needs a second name for each full file (a hard link), a
copy of the newest file up to the last write on disk, and the catalog of that moment. That is what a power cut at that moment would leave behind.
The one thing that used to shorten an older file, undoing writes after a failover, now writes a new file instead.

With 1 million documents (330 to 500 MB) and clients updating them all the time, a backup took 5 to 55 ms. The slowest insert during a backup took
5 ms, and the slowest at other times 15 ms.
