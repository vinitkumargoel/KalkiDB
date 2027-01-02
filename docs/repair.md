# Repairing damaged data

A server checks its data files at a start after a crash, and in the background. If something in them is damaged, it says which file and does not start again, because going on
could lose more. In this order:

1. **Another member of the replica set has the data:** start the damaged one with an empty directory and let it copy.
2. **You have a backup:** restore it.
3. **Neither, or the backup is too old:** save what can be read.

```bash
kalkidb --dbpath ./data --repairTo ./repaired
kalkidb --dbpath ./repaired
```

The damaged directory is only read, never changed, so nothing gets worse and you can look at it again later. The new directory must be empty
and needs about as much room as the documents and the stored files take. Stop the server first. Nothing of this runs in normal use.

## A single damaged document

A server that runs goes on when it finds one. Queries that need the document get an error that names it, and all others work. A member of a set whose other members have the data gets it from them by itself. Where there
is no other member, either bring it back from a backup, or settle it by hand:

- **Replace or delete it by its `_id`,** as in `replaceOne({_id: 7}, {...})` or `deleteOne({_id: 7})`. Other updates and deletes don't touch it, because nobody can tell whether they mean it.
- **If its `_id` is damaged too,** the error shows what is left of it. `deleteOne({_id: 7}, {hint: {$natural: 1}})` with the `_id` that the error shows takes it away.
- **If the error shows no `_id`,** nothing of the document can be read. `deleteOne({_id: null}, {hint: {$natural: 1}})` takes it away, unless another document has `null` as its `_id`. Repeat it for each such document.

`$out` and `$merge` refuse to copy from a collection with a damaged document until that is settled.

Damage in what a file has of the last small change to a large document harms nothing, because the document is right in memory. `validate` says so, and writes it again as a whole.

`validate` lists the damaged documents of a collection.

## What it saves

- The newest intact version of every document, wherever it is in the files. Each record has a checksum, and the repair goes on behind a damaged one.
- Collections with their options, views, indexes, users and roles, from the file `catalog`.
- The files in buckets, as far as their content is intact. A file with a damaged piece is not saved, and is named.
- Data files with a damaged beginning, that are cut short, or that the disk can only read in part.

At the end it opens the copy to see that it works.

## What it tells you

It lists what it could not save, on the screen and in full in `repair.txt` in the new directory. The program ends with 0 when nothing was
lost, with 2 when something was or has to be checked, and with 1 when the repair itself failed.

| It says | It means |
| --- | --- |
| the document is damaged and was not saved, unless it had been deleted since | No intact version of it is left. If you deleted it later, all is well |
| the newest version is damaged. An older one was saved | You have the document as it was before its last change |
| it was deleted, but that record is damaged, so the document is back | Delete it again |
| a second document with this _id was left out | An older document came back, and a newer one has its `_id` |
| bytes cannot be read, and what they were is not known | Too much is damaged there to say whose they were. Documents may be missing, old, or back again without being listed one by one |
| its content is damaged and was not saved | A file in a bucket is lost, though it is still listed there. Store it again, or delete it |
| the bucket may have been saved with older settings | Its newest settings are damaged. So that nothing is open or deleted by mistake, it is private now and has no rules that delete files. Look at all its settings |
| the index does not fit what was saved, and was left out | Mostly a unique index: an old version that came back has the same value as another document. Put that right and create the index again |

**If the catalog is damaged,** what can still be read of it is used, but without users and roles, since a changed right could let in the
wrong person. Create them again. If nothing of it can be read, the documents are in a database named `recovered`, in one collection for
each that there was, without options and indexes. Collections that you had dropped can be among them.

## What to know

- **The copy belongs to no replica set,** even if the original did. To make a set of it, start it with `--replSet` and a new name. Don't let it
  join the old one, whose other members may have different data. The change history (oplog) is not kept.
- **Members of a sharded cluster** are repaired like others, but nothing checks the copy against the rest of the cluster. Let a shard copy from
  another member instead.
- **In data files from before version 2 of the file format, damage in the last 4 bytes of a document can go unseen,** here and when a server
  starts: their checksum does not always cover them. Files written since have one that does.
- To look at damaged bytes yourself, use the file and position in the report.
