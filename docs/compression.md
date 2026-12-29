# Storing more on a small disk

`--compress` makes text, numbers and other ordinary documents take a ninth to a third of the space, about half of what MongoDB needs with its default settings, without losing anything. It works on any file system. Pictures don't get
smaller this way: [see below](#pictures).

```bash
kalkidb --dbpath /srv/kalkidb/data --compress
```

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

`tests/shrink.py` checks that every document comes back as it was.

## How it works

The server writes as it always does. Once a data file is full (64 MB) and on disk, threads in the background write a compressed one and put it in its place. The newest file is still being written to, so it is not compressed. Once nobody
has written anything for 10 seconds it ends early, if it holds 4 MB or more, and is compressed too. After a large import it takes a moment until the space is free.

- A file is compressed in blocks of 32 KB, so that reading one document doesn't mean unpacking much else. What the blocks of a file have in common is kept once, in a dictionary of up to 512 KB. In each block, the values of a field are put next to each other. The names of the fields are kept once, and what can be worked out again, such as checksums, is left out. The rest is compressed with zstd.
- **Nothing is lost** when the server is killed or the power fails meanwhile. Each block is unpacked once and compared before the file is used, and the new file is on disk before it takes the place of the old one.
- **Files that would hardly get smaller are left alone**, such as those full of pictures.
- **Data that is there already** is compressed too, oldest first, when you start with the option. Without the option compressed files stay as they are, and can be read all the same.
- **Older versions can't open files that this one has compressed**, not even those that knew an earlier form of `--compress`. They say so and change nothing. To go back to one, save the data with `mongodump` and restore it there.
- `db.serverStatus().kalkidb` tells how large the compressed files were before (`bytesBeforeCompression`) and are now (`bytesCompressed`), and how many were compressed since the start (`segmentsCompressed`).
- On btrfs, files that an older version had the file system compress are compressed again in the new way.

## What it costs

Compressing uses one core while clients write, and all but one when they pause or 64 full files (4 GB) wait. It has the lowest priority, so whoever serves clients goes first. While a file is compressed, up to 64 MB more are needed on the disk.

Documents are unpacked when they are asked for, 32 KB at a time, and stay in memory in up to half of what the machine or container has. As long as what is in use fits there, reads are hardly slower than without
compression. Beyond that, each document that is not there takes about 0.1 ms of a core to unpack. With 714 MB of data, 4 cores, 500 MB of memory and a disk in memory, the mean of
two runs each on 29 December 2026:

| | not compressed | compressed |
| --- | ---: | ---: |
| Space on the disk | 737 MB | 183 MB |
| Read by `_id`, 4 clients | 3,661/s | 3,306/s |
| The slowest 1% of these took at least | 2.7 ms | 3.6 ms |
| Reading all collections, whose documents lie mixed in the files | 622 MB/s | 233 MB/s |
| Start | 1.0 s | 1.5 s |

With enough memory for all of it, importing the same data took place at 240 MB/s without and 226 MB/s with compression (mean of four runs). Reads by `_id` were 3,616 and 3,402 a second then (one run each).

A real disk is slower than this one and there is less to read from it, which makes up for some of that.

**On a hard disk compression makes large data much faster to read.** When all compressed files fit in memory, the server reads them in at the start and keeps them there, and hardly needs the disk
after that. It leaves less memory to documents that are unpacked then. With 1.25 GB of data in 4 million documents, 2 cores, 512 MB of memory and a simulated disk of 7,200 rpm, measured on
29 December 2026 from 16 clients (compressed: the mean of the last two runs; not compressed: of two runs):

| | not compressed | compressed |
| --- | ---: | ---: |
| 20 documents by an index | 44/s | 453/s |

At the first start of a new version the first seconds are slower, because the indexes are built again.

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
