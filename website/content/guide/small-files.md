---
title: Images inside documents
seo: "Store images in the database or GridFS | KalkiDB"
description: "When to keep images in a document or in GridFS instead of S3 file storage, with Python examples and a layout that keeps lists fast."
group: Files
order: 32
---

You don't need [file storage](files.md) for a few small images: they can go into the database itself, with any MongoDB driver. This is how the choices compare:

| Size | Keep it as | Why |
| --- | --- | --- |
| up to a few MB | a document with a binary field | one read gets it |
| larger, and always over 16 MB | GridFS, which every driver has | it is stored in pieces, and players can jump to any place |
| any, with names, links and uploads from browsers | [file storage](files.md) | no program of your own in between |

A **binary field** is a field of a document that holds bytes. **GridFS** is MongoDB's way of cutting a large file into pieces that each fit into a document; a document can't be larger than 16 MB.

## Store an image in a document

With Python and `pip install pymongo`, bytes are stored as binary by themselves:

```python title="pymongo"
from pymongo import MongoClient

client = MongoClient("mongodb://localhost:27017")
with open("cat.webp", "rb") as image:
    client.shop.images.replace_one({"_id": "cat-1"}, {"type": "image/webp", "data": image.read()}, upsert=True)

data = client.shop.images.find_one({"_id": "cat-1"})["data"]   # the same bytes again
```

## Keep images apart from their details

```js title="shell"
db.images.insertOne({ _id: "cat-1", type: "image/webp", data: BinData(0, "UklGRg==") })
db.photos.insertOne({ image: "cat-1", album: 7, title: "Our cat", views: 0, created: new Date() })
db.photos.createIndex({ album: 1, created: -1 })
db.photos.find({ album: 7 }).sort({ created: -1 }).limit(20)
```

A query reads whole documents from the disk, even when the projection leaves the image out. In two collections, lists never touch the images. In the shell, `BinData(0, "UklGRg==")` writes bytes as base64 text.

## Store files over 16 MB with GridFS

```python title="pymongo"
import gridfs

bucket = gridfs.GridFSBucket(client.shop)
with open("film.mp4", "rb") as film:
    bucket.upload_from_stream("film.mp4", film)
with open("copy.mp4", "wb") as out:
    bucket.download_to_stream_by_name("film.mp4", out)
```

The second `with` writes `copy.mp4`, the same as `film.mp4`. `client` is the one from above. MongoDB's `mongofiles` program works as well.

## Save disk space and requests

- Store bytes as binary, not as base64 text, which takes a third more.
- `--compress` hardly helps with photos, because JPEG, PNG and WebP are compressed already. Making them smaller before you store them does.
- When your program serves an image, send `ETag` and `Cache-Control` headers, so that browsers don't ask for the same image twice.

**Next:** [store files with S3's protocol](files.md), or see [the limits of the database](limits.md).
