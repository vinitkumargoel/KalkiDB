# Stored files on several drives

Normally [stored files](files.md) lie in the data folder, so on one disk. If it fails, they are gone from this server, and come back from [a backup](backups.md) or from the other members of [a replica set](replication.md).
With `--filesOn` the server spreads them over several drives instead: each file is cut into pieces, a few more are worked out from them, and each drive gets another piece. As many drives as there are spare pieces may fail, and
every file can still be read. It is what MinIO and others call erasure coding. **It is off unless you turn it on**, and without it nothing about the files on disk is different.

```bash
kalkidb --dbpath /data --auth --s3 31017 --filesOn /mnt/disk1/files,/mnt/disk2/files,/mnt/disk3/files,/mnt/disk4/files
```

- **From 2 to 16 drives**, each a disk of its own with an empty folder on it. Two folders on one disk work, but both are gone with it: the server says so at the start, and so does the dashboard.
- **How many may fail** follows from how many there are. `--filesSpare 1` and so on sets it, below the number of drives.

| Drives | May fail | Room that 100 GB of files take |
| --- | --- | --- |
| 2 | 1 | 200 GB |
| 3 | 1 | 150 GB |
| 4 | 2 | 200 GB |
| 6 | 2 | 150 GB |
| 8 | 3 | 160 GB |
| 12 | 4 | 150 GB |

- **The drives should be about equally large.** The smallest one limits what fits.
- **Files that are stored already move there in the background**, with the server in use. The setting is remembered: a start without the option goes on with the same drives.
- **Another list of drives**, longer or shorter, is a start with the new one. All files are brought to it, and a drive that is not in it any more can go when the dashboard doesn't show it any more. It takes room for the files on both while they move.
- **Back to the data folder:** `--filesOn off`. Leave the drives in place until the dashboard's list of them is gone.

## When a drive fails

Nothing has to be done at once. Files are read from the other drives, and uploads go on. The dashboard's page Server, tab Drives, shows which one it is and how many more may fail, the page Buckets says so too, and an [alert](alerts.md) goes out if
you have set them up.

- **If it comes back**, as after a loose cable or a mount that was missing, the server goes on with it by itself and makes the pieces that it has missed.
- **If it is broken**, put a new disk in, mount it with an empty folder, and choose Replace on the tab Drives. Or, in the shell:

```js
db.adminCommand({ manageFileDrives: "list" })                                                    // the drives, each with its id
db.adminCommand({ manageFileDrives: "replace", id: NumberLong("4711"), place: "/mnt/disk5/files" })     // or the folder it had
```

- **What it had is made again there** from the pieces on the others, first of all where the least is left to spare. Until that is done, it counts as failed for the files that still lack a piece.
- **If more drives are away than may fail**, files can't be read and uploads are refused (503) until enough are back. Nothing is deleted meanwhile.
- **A disk that returns wrong bytes** is noticed: each piece has a checksum, which is compared at each read, and in the background for files that nobody reads. The right piece is worked out from the others and written again.
- **A drive that belongs to another server, or is used by one**, is not touched. Nor is one that was used with a newer copy of the data folder: that is how files would be lost when an old copy is started by mistake. That holds for lent drives too: a copy of the data folder that is started beside the original doesn't get them as long as the original uses them.
  Only if the old copy is the right one: `{ manageFileDrives: "trust" }`.

The command takes the right `serverStatus` to list and `setParameter` to change, as `clusterAdmin` and `root` have them.

## Drives in other machines

A server can lend folders of its machine to others with the same [key file](replication.md):

```bash
kalkidb --dbpath /data --auth --keyFile member.key --filesLend /mnt/disk1/lent                                     # on 10.0.0.2, 10.0.0.3 and 10.0.0.4, port 27017
kalkidb --dbpath /data --auth --keyFile member.key --s3 31017 --filesOn /mnt/disk1/files,10.0.0.2:27017/mnt/disk1/lent,10.0.0.3:27017/mnt/disk1/lent,10.0.0.4:27017/mnt/disk1/lent
```

A machine that is away counts as all its drives, so use no more of one than may fail: the server warns otherwise. The pieces go over the network as the other members' data does, encrypted if the servers have
[TLS](security.md). A machine that starts again is noticed within about 5 seconds. If more start again at once than may fail, the files on them give the error 503 until then.

**What this does not do:** it doesn't make the server itself safe. The names of the files, and which piece is where, are in the data folder of the one server that has `--filesOn`, and only that server gives the files out. While it is
away, no file can be reached, though all pieces are there. If its data folder is lost, the pieces on the drives are of no use without a backup of it. MinIO, where any machine of the group answers, is ahead there. For a service that goes on when a
machine fails, use [a replica set](files.md#replica-sets): each member has all files, on one disk or on its own drives.

## What to know

- **It doesn't replace a backup.** A file that somebody deletes is deleted on all drives. [`--backupTo`](backups.md) works as without drives, saves each byte once, and so without the spare pieces. `kalkidb restore` puts files into the
  data folder. Start with `--filesOn` and an empty folder on each drive to spread them again.
- **A copy of the data folder alone lacks the files.** `createBackup` has them. It has to copy them all, as it can't share what is on other disks. While so many drives are away that some files can't be read, it is refused.
- **`--repairTo` reads lent drives too,** if it gets the `--keyFile`, and the `--tls` options if the lenders want them.
- **The rest of the database stays in the data folder**, documents and the list of files included. Put it on a mirrored disk, use a replica set, or have a backup.
- **An upload is confirmed** when enough drives have flushed it that the file can be read. If a drive is away or fails in that moment, the file has fewer spare pieces until the repair, and with the last drives that can be done without,
  it has none. In a power cut at that moment and the loss of a drive at once, such a new file can be lost.
- **After a crash**, a volume (256 MB of files) that was being written to is only repaired when all drives are there or replaced, as an absent one may know more of it. It can be read before that.
- **Older versions of KalkiDB** refuse the data folder while files are on drives, and don't harm it.
- **Not with** `--configdb` (a router has no files), and not as [a library](embedded.md).
