# Storing more on a small disk

`--compress` makes text, numbers and other ordinary documents take a ninth to a third of the space, about half of what MongoDB needs with its default settings, without losing anything. It works on any file system. Pictures don't get
smaller this way: [see below](#pictures).

```bash
kalkidb --dbpath /srv/kalkidb/data --compress
```

**[Time series](#time-series) are compressed without the option**, unless you start with `--no-compress`.

## How much it saves

The size of all data files in MB, without indexes and MongoDB's journal, after the server had nothing to do for a while. Measured on 29 December 2026 with MongoDB 9.0.9:

| Data | Not compressed | `--compress` | MongoDB | MongoDB with zstd |
| --- | ---: | ---: | ---: | ---: |
| 1 million documents with 9 fields, 291 bytes each | 318.9 | 62.6 | 145.5 | 83.3 |
| Orders | 202.4 | 43.0 | 91.4 | 56.9 |
| Text, 100 bytes a document | 117.6 | 12.9 | 39.7 | |
| Text, 1 KB | 260.2 | 72.5 | 171.8 | 104.3 |
| Text in nested documents, 10 KB | 259.5 | 78.4 | 158.8 | 106.1 |
| Text, 1 MB | 257.4 | 70.5 | 157.2 | 71.1 |

Since then (version 0.1.72) files got smaller again, most of all where values repeat or are numbers. Measured on 30 December 2026 with 210 MB of each kind, made up for this, on the same machine with both versions:

| Data | 0.1.71 | 0.1.72 |
| --- | ---: | ---: |
| Orders | 23.8 | 17.1 |
| Readings of sensors | 16.3 | 7.3 |
| Web requests | 30.6 | 22.2 |
| Users | 26.4 | 18.1 |
| Text, 1 KB | 57.2 | 55.9 |
| 10 million documents with 9 fields, of which one is random letters (3.1 GB) | 625.9 | 569.0 |

Compressing takes up to a quarter longer, and unpacking as long as before.

`tests/disk/shrink.py` checks that every document comes back as it was.

## How it works

The server writes as it always does. Once a data file is full (64 MB) and on disk, threads in the background write a compressed one and put it in its place. The newest file is still being written to, so it is not compressed. Once nobody
has written anything for 10 seconds it ends early, if it holds 4 MB or more, and is compressed too. After a large import it takes a moment until the space is free.

- A file is compressed in blocks of 32 KB, so that reading one document doesn't mean unpacking much else. What the blocks of a file have in common is kept once, in a dictionary of up to 512 KB. In each block, the values of a field are put next to each other. The names of the fields are kept once, and what can be worked out again, such as checksums, is left out. Values that come again and again, such as a status or a city, are kept once in each block, and numbers, dates, UUIDs and digits within texts take only the bits they need. The rest is compressed with zstd.
- **Nothing is lost** when the server is killed or the power fails meanwhile. Each block is unpacked once and compared before the file is used, and the new file is on disk before it takes the place of the old one.
- **Files that would hardly get smaller are left alone**, such as those full of pictures.
- **Data that is there already** is compressed too, oldest first, when you start with the option. Without the option compressed files stay as they are, and can be read all the same.
- **Older versions can't open files that this one has compressed**, not even those that knew an earlier form of `--compress`. They say so and change nothing. To go back to one, save the data with `mongodump` and restore it there.
- `db.serverStatus().kalkidb` tells how large the compressed files were before (`bytesBeforeCompression`) and are now (`bytesCompressed`), and how many were compressed since the start (`segmentsCompressed`).
- On btrfs, files that an older version had the file system compress are compressed again in the new way.

## Stored files

`--compress` also compresses files that are [stored through S3](files.md). Each piece of 1 MB is compressed by itself, so reading from the middle of a file stays fast.

- **What files have in common is kept once.** PDFs that one program makes, such as invoices, carry the same fonts, logo and layout. The server finds such parts in the background, within a minute or so, and then stores them once in each volume (256 MB). Files that came before are written anew then.
- **Photos (JPG) don't get smaller.** They are packed already, and what could still be won takes far too long to undo. They cost hardly anything either: the server notices and stores them as they are.
- **Files that are there already** are compressed too when you start with the option, in the background. Without it, compressed files can still be read.
- **Every byte and every ETag stays as it was.** When an old file is written anew, the new form is unpacked and compared first. What files share is kept twice in each volume, so one bad place on a disk doesn't damage them all.
- **Older versions can't open the directory** once a compressed file is in it. They say so and change nothing.
- A [backup](backups.md) sends volumes that were written anew once more, unless it has the same files already.

Measured on 30 December 2026 on 4 cores that the clients shared, short runs with `--compress`, version 0.1.71 and this one. The photos and mixed PDFs are 77 and 762 files from public collections, 126 MB of each kind. The 400 invoices were made up for this,
with one logo and one font:

| | Photos (JPG): before | now | Mixed PDFs: before | now | Invoices of one kind (PDF): before | now |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| On the disk, MB | 125.8 | 119.7 | 125.9 | 102.4 | 17.6 | 1.0 |
| Upload, 1 client, MB/s | 347 | 413 | 205 | 190 | 85 | 92 |
| Upload, 4 clients, MB/s | 1,046 | 1,087 | 470 | 452 | 200 | 250 |
| Download, 1 client, MB/s | 1,290 | 1,409 | 588 | 551 | 225 | 224 |
| Download, 4 clients, MB/s | 2,941 | 4,135 | 1,897 | 1,692 | 943 | 885 |

72 of the 77 photos did not shrink at all: what was saved is in 5 unusual files. Of the mixed PDFs a third stayed as they are.

`tests/files/pictures.py` checks JPG and PDF files from every side, and takes a folder with your own.

## Time series

Readings of sensors differ little from each other, so they shrink most, and MongoDB always compresses them. So on Linux the server does it too, without being asked: it compresses every full data file of which more than half
belongs to time series, in the way that is described above. In a test with 2 million readings each took 9 bytes instead of 109, and the queries took as long as before. MongoDB needs 2 to 3 bytes, as it stores up to 1,000 readings together as one document.

- Files with mostly other documents stay as they are. Time series that share their files with many others may thus stay as they are too: `--compress` takes all files.
- Time series that an older version has written are compressed after the first start.
- **Older versions, and KalkiDB on macOS and Windows, can't open the files then.** Start with `--no-compress` if you may want to go back, from the first start on: it leaves compressed what is compressed already.
- The [library](embedded.md) doesn't compress them, but reads what the server has compressed.

## What it costs

Compressing uses one core while clients write, and all but one when they pause or 64 full files (4 GB) wait. It has the lowest priority, so whoever serves clients goes first. While a file is compressed, up to 64 MB more are needed on the disk.

Documents are unpacked when they are asked for, 32 KB at a time, and stay in memory in up to half of what the machine or container has, or up to three quarters where that leaves room for the data files and
everything else. As long as what is in use fits there, reads are hardly slower than without compression. Beyond that, each document that is not there takes about 0.05 ms of a core to unpack.

So the cost is largest while the data as it was would fit in memory, but not in the part for unpacked documents, and small when there is far more data than memory, as then less has to come from the disk.
Requests a second with 2 cores and 4 GB of memory, one run each on 29 December 2026, documents of 291 bytes:

| | 10 million: not compressed | `--compress` | MongoDB | 30 million: not compressed | `--compress` | MongoDB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Data files | 3.1 GB | 0.6 GB | 1.5 GB | 9.4 GB | 1.9 GB | 4.4 GB |
| Bulk load, documents | 1,000,881 | 1,035,953 | 618,662 | 758,202 | 720,131 | 605,717 |
| Any document by `_id`, 64 clients | 182,784 | 97,659 | 30,278 | 82,028 | 49,251 | 17,745 |
| Those read most, 64 clients | 184,840 | 261,609 | 43,466 | 253,988 | 179,407 | 52,228 |
| 20 documents from all over by an index, 16 clients | 59,405 | 7,028 | 4,454 | 6,624 | 3,088 | 2,296 |
| Updates, 64 clients | 116,491 | 40,362 | 11,799 | 46,486 | 18,627 | 7,164 |
| Inserts, 64 clients | 119,476 | 130,703 | 36,760 | 108,730 | 115,776 | 37,972 |

After a clean stop, 10 million compressed documents open in 0.7 seconds, about as fast as MongoDB. After a crash the start reads and checks all data files, which takes about 1.5 times as long when they are compressed (30 million documents: 14.8 instead of 8.8 seconds).

## Without the option: copies on hard disks

A hard disk needs about a hundredth of a second to find a document that is not in memory. Compressed, several times as many documents fit there. So on such a disk, once the documents no longer fit in memory, the server
puts a small compressed copy of each full data file (64 MB) beside it, `<number>.pak`, and reads from that. This is for Linux, and happens by itself.

- **The data files stay as they are.** Whatever is written goes there alone, and older versions can open them as before. A copy holds nothing that they don't: where one is damaged, missing or out of date, the data file is read.
  You can delete the copies while the server is stopped, and leave them out of copies of a backup. They hold your documents, so keep them as private as the data.
- They need more room on the disk, as much as the table above says for `--compress`: with the documents of our benchmark a fifth of the data. No more are made when less than 4 GB or a tenth of the disk is free.
- A thread with the lowest priority makes them, and waits while much is written. When queries need the disk too, it rests half of the time.
- Whether a disk is slow is measured: it is when most reads of 4 KB from different places take more than 2 thousandths of a second.
- `db.serverStatus().kalkidb.copyBytes` tells how large they are.

## Pictures

JPEG, PNG and WebP are compressed already, so nothing that loses nothing makes them much smaller. Three things do help, in your application, before
it stores them. Measured with nine photos:

| Change | Times smaller | What is lost |
| --- | ---: | --- |
| Store the bytes as `Binary`, not as base64 text | 1.3 | nothing |
| JPEG through `jpegtran -optimize -progressive` | 1.07 | nothing |
| PNG to lossless WebP: photos | 1.3 | nothing |
| PNG to lossless WebP: logos and screenshots | 1.7 | nothing |
| JPEG (quality 92) to WebP at quality 80 | 3.1 | a little detail, which can't be brought back |
| PNG photos to WebP at quality 80 | 13 | a little detail, which can't be brought back |

A picture that is larger than it is ever shown wastes the most: halving its width and height leaves a quarter of the pixels.

## Numbers with too many digits

A sensor that writes 21.483920174 when it is right to 0.1 fills the disk with noise. Rounding to 2 decimals before storing made our measurements 6.4 instead of 4
times smaller. The server never rounds by itself.
