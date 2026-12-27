# Storing more on a small disk

`--compress` makes text, numbers and other ordinary documents take about a quarter of the space, without losing anything. It needs the data on a
[btrfs](https://btrfs.readthedocs.io) file system, which Debian, Ubuntu, Fedora and most others have, but Red Hat Enterprise Linux and its copies do not. Pictures don't get smaller this way: [see below](#pictures).

```bash
sandpiperdb --dbpath /srv/sandpiperdb/data --compress
```

## How much it saves

Space on the disk without compression, divided by the space with it:

| Data | Times smaller |
| --- | ---: |
| Flights (many small documents with the same fields) | 10.6 |
| Movies | 5.3 |
| Logs of a web server | 5.2 |
| Orders | 4.6 |
| Users, with 80 random letters each | 4.0 |
| Measurements of sensors | 4.0 |
| Long texts and nested documents (npm packages) | 3.5 |
| JPEG as base64 text | 1.3 |
| JPEG, PNG and WebP as binary | 1.0 |

Full data files with a mix of the first seven took 4 times less. `tests/shrink.py` checks that every document comes back as it was.

## How it works

The server writes as it always does. Once a data file is full (64 MB) and on disk, a thread in the background has btrfs compress it with zstd. So the
newest 64 MB are not compressed yet, and after a large import it takes a moment until the space is free.

- **Nothing is lost** when the server is killed or the power fails meanwhile: btrfs lets go of the old copy only when the new one is written.
- **Files that would hardly get smaller are left alone**, such as those full of pictures.
- **Data that is there already** is compressed too, oldest first, when you start with the option. Without the option the files stay as they are, and can be read all the same.
- `db.serverStatus().sandpiperdb.segmentsCompressed` counts the files compressed since the start.
- `du` and `ls` show the size before compression. `df` shows what is taken, and `compsize /srv/sandpiperdb/data` how well it compresses.
- Mounting btrfs with `compress` instead of using the option does nothing for the data files: the server reserves their space first, so that a full disk can't stop it, and btrfs
  does not compress what goes to reserved space.
- A backup that is copied to another disk is as large as without compression, unless that disk compresses too.

## What it costs

On a simulated hard disk, as a VPS with 2 cores and 1 GB of memory, with 6 million documents of 290 bytes, one run each on 27 December 2026 (both with commit `7716dd2`, before reads and imports of data larger than memory were made faster):

| | ext4, not compressed | btrfs with `--compress` |
| --- | ---: | ---: |
| Space on the disk | 1,866 MB | 756 MB |
| Import, documents a second | 41,500 | 25,400 |
| Insert, 64 clients | 18,700/s | 12,700/s |
| Insert with `j: true`, 1 client | 131/s | 24/s |
| Insert with `j: true`, 64 clients | 1,109/s | 660/s |
| Update across all data, 64 clients | 270/s | 241/s |
| Read by `_id` across all data, 1 client | 156/s | 210/s |
| Reading the whole collection | 15 s | 6 s |
| Start | 23 s | 14 s |

Reads from the disk get faster, because there is less to read. **Writes get slower**, most of all single ones with `j: true`: btrfs needs
several places on the disk for each flush. These documents hold 80 random letters each, so yours probably shrink more.

On a fast disk with the data in memory, inserts and updates were about 10% slower while files were being compressed, and reads were as fast as before.

## Setting it up

With a disk, a volume of your provider or a partition that has nothing on it yet (`mkfs` deletes everything there):

```bash
sudo apt install btrfs-progs
sudo mkfs.btrfs /dev/vdb
sudo mkdir -p /srv/sandpiperdb
echo '/dev/vdb /srv/sandpiperdb btrfs noatime,nofail 0 0' | sudo tee -a /etc/fstab
sudo mount /srv/sandpiperdb
```

Without one, a large file can take its place. It has a fixed size, here 30 GB:

```bash
sudo fallocate -l 30G /srv/sandpiperdb.img
sudo mkfs.btrfs /srv/sandpiperdb.img
sudo mkdir -p /srv/sandpiperdb
echo '/srv/sandpiperdb.img /srv/sandpiperdb btrfs loop,noatime,nofail 0 0' | sudo tee -a /etc/fstab
sudo mount /srv/sandpiperdb
```

To move your data there, stop the server, `sudo cp -a <old folder> /srv/sandpiperdb/data`, and start it with the new `--dbpath` and `--compress`. Keep the old folder until
you have seen that everything is there. In Docker, mount the new folder as `/data` and add `--compress` behind the name of the image.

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
