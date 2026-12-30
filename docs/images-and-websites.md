# Images and websites

You can keep images, films and all the content of a website in KalkiDB. This page says how to lay them out, what limits there are, and
what a small server with a hard disk can do.

To upload and fetch files by their names, with the libraries for Amazon's S3 and without a program of your own in between, use [the door for files](files.md) instead.

## What goes where

| Size of a file | Keep it as | Why |
| --- | --- | --- |
| up to a few MB | a document with the file in a binary field | one read gets it |
| above that, and always above 16 MB | [GridFS](https://www.mongodb.com/docs/manual/core/gridfs/), which every driver has | it is stored in pieces of 255 KB, so nobody needs memory for all of it, and players can jump to any place |

**Keep the files apart from what you say about them**, in two collections:

```js
db.images.insertOne({ _id: "cat-1", type: "image/webp", data: <the file> })
db.photos.insertOne({ image: "cat-1", album: 7, title: "Our cat", views: 0, created: new Date() })
db.photos.createIndex({ album: 1, created: -1 })
```

- **Lists stay fast.** A query reads whole documents from the disk, also when the projection leaves the image out.
- **Small changes stay small.** A replacement, and any change in a sharded cluster or a transaction, writes all of a document again. Counting a view in the document
  of an 800 KB image that way writes 800 KB, while `$inc` alone writes less than 1 KB ([limits](limits.md)).
- **Thumbnails** go in a collection of their own, for the same reasons.

**Store files as binary, not as base64 text.** Text takes a third more space, and a document then holds an image of 12 MB at most.

**Compression helps pages, hardly images.** [compression.md](compression.md) says how to turn it on and what to do with pictures.

**Let browsers and a proxy cache.** Send an `ETag` and a `Cache-Control` header with each file, so that the database is not asked for the same image again.

## Pages

```js
db.pages.createIndex({ path: 1 }, { unique: true })
db.pages.createIndex({ section: 1, changed: -1, title: 1, path: 1 })
db.pages.find({ section: 7 }, { _id: 0, title: 1, path: 1 }).sort({ changed: -1 }).limit(30)
```

The second index holds everything that this list shows, so no page is read for it. On the hard disk below that made it about 1,300 times as fast:
3,180 lists a second and not 2.4.

**Search:** a [text index](https://www.mongodb.com/docs/manual/core/indexes/index-types/index-text/) finds words in pages, best matches first:

```js
db.pages.createIndex({ title: "text", text: "text" }, { weights: { title: 5 } })
db.pages.find({ $text: { $search: "garden bridge" } }, { title: 1, score: { $meta: "textScore" } }).sort({ score: { $meta: "textScore" } }).limit(10)
```

- **Always set a limit.** With more data than memory, only the pages that can be among the best are read then. Without a limit, all that match are.
- **Phrases (`"garden bridge"`), words to leave out (`-winter`) and further conditions** need a look at every page that matches, so they stay slow on a hard disk.
- **The index lives in memory.** It took 1.4 times as much as the text in our test: 220 MB for 20,000 pages of about 840 words. Text that
  uses fewer different words takes less.
- Index the words, not the HTML: keep them in a field of their own.

## Limits

| | |
| --- | --- |
| One document | 16 MB, as in MongoDB. Larger ones are refused with an error, and nothing is stored |
| All data files | 512 GB ([less on a Raspberry Pi 3 or 4](limits.md#data-and-memory)) |
| Free disk space | The files can be up to half as large again as the data, as space of deleted and changed documents is only taken back when it pays |
| Large replies at once | Those that clients have not yet read may take a sixth of the memory: about twenty images of 8 MB on a server with 1 GB. Past that the slowest readers lose their connection, and the log says so. `--replyMemory <megabytes>` sets another limit. GridFS sends small pieces, so it is far from it |

A full disk refuses new files, while reads and deletes go on. In our test uploads worked again 3 seconds after half of the images were deleted.

## Restarts

After a normal stop, a start takes well under a second. After a crash it reads and checks all data, and nobody is served meanwhile. On a hard disk that is about 14 seconds for each GB with large files in it, and an
SSD is several times faster. The indexes are saved, so they need not be built from the images again. They do have to be built after an update of KalkiDB, and the
first start then takes two to three times as long, so do that at a quiet time.

If a minute after a crash is too long for your site, use a [replica set](replication.md): with three members, the others serve while one restarts.

## What a small server does

One server with 2 cores, 1 GB of memory and a simulated hard disk of 7,200 turns a minute, on 27 December 2026. The images are random bytes of realistic sizes,
half of them below 400 KB and the largest 15 MB. The website has 20,000 pages and 3,000 files. A real disk and real data will differ.

| | |
| --- | --- |
| Storing images, 4 at a time | 85 MB a second |
| Opening any of 3.8 GB of images, one visitor | 34 a second |
| Opening the 100 most popular ones, 16 visitors | 1,270 a second |
| Any page of the website with its 8 files, 8 visitors | 108 pages a second |
| The same, mostly popular pages | 270 pages a second |
| Search for two words, the best 10 of 20,000 pages, not in memory | 0.1 seconds; 0.16 with 4 people searching at once |
| Editors saving pages, with the text index | 118 a second |
| Restart with 4.3 GB | 60 seconds |

The first five rows and the editors were measured before the changes to restarts, search and large replies that came with this page.

A film of 1.5 GB went in and out of GridFS unchanged, on a faster disk. After four kills in the middle of uploads, every confirmed image was there and intact.
