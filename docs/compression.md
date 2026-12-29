# Storing more on a small disk

`--compress` makes text, numbers and other ordinary documents take about a quarter to a fifth of the space, without losing anything. It works on any file system. Pictures don't get
smaller this way: [see below](#pictures).

```bash
kalkidb --dbpath /srv/kalkidb/data --compress
```

## How much it saves

The size of full data files before compression, divided by the size after it. Measured on 29 December 2026 with documents made up for the purpose, 64 MB of each kind:

| Data | Times smaller |
| --- | ---: |
| Flights (many small documents with the same fields) | 14.6 |
| Logs of a web server | 8.3 |
| Measurements of sensors | 7.7 |
| Orders | 5.5 |
| Users, with 80 random letters each | 3.1 |
| Texts of 100 to 900 words | 2.7 |

`tests/disk/shrink.py` checks that every document comes back as it was.

## How it works

The server writes as it always does. Once a data file is full (64 MB) and on disk, threads in the background write a compressed one and put it in its place. The newest 64 MB are not compressed yet,
and after a large import it takes a moment until the space is free.

- A file is compressed in blocks of 64 KB. In each, the values of a field are put next to each other. The names of the fields are kept once, and what can be worked out again, such as checksums, is left out. The rest is compressed with zstd.
- **Nothing is lost** when the server is killed or the power fails meanwhile. Each block is unpacked once and compared before the file is used, and the new file is on disk before it takes the place of the old one.
- **Files that would hardly get smaller are left alone**, such as those full of pictures.
- **Data that is there already** is compressed too, oldest first, when you start with the option. Without the option compressed files stay as they are, and can be read all the same.
- **Versions from before this can't open compressed files.** They say so and change nothing. To go back to one, save the data with `mongodump` and restore it there.
- `db.serverStatus().kalkidb` tells how large the compressed files were before (`bytesBeforeCompression`) and are now (`bytesCompressed`), and how many were compressed since the start (`segmentsCompressed`).
- On btrfs, files that an older version had the file system compress are compressed again in the new way.

## What it costs

Compressing uses one core while clients write, and all but one when they pause or 64 full files (4 GB) wait. It has the lowest priority, so whoever serves clients goes first. While a file is compressed, up to 64 MB more are needed on the disk.

Documents are unpacked when they are asked for, 64 KB at a time, and stay in memory in up to half of what the machine or container has. As long as what is in use fits there, reads are hardly slower than without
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
