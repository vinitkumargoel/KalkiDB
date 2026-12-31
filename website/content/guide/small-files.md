---
title: Images inside documents
description: When a binary field or GridFS is enough, and how to lay out the collections so that lists stay fast.
group: Files
order: 32
---

You don't need [file storage](files.md) for a few small images. This is how the choices compare:

| Size | Keep it as | Why |
| --- | --- | --- |
| up to a few MB | a document with a binary field | one read gets it |
| larger, and always over 16 MB | GridFS, which every driver has | it is stored in pieces, and players can jump to any place |
| any, with names, links and uploads from browsers | [file storage](files.md) | no program of your own in between |

## Keep the image apart from what you say about it

```js title="shell"
db.images.insertOne({ _id: "cat-1", type: "image/webp", data: BinData(0, "UklGRg==") })
db.photos.insertOne({ image: "cat-1", album: 7, title: "Our cat", views: 0, created: new Date() })
db.photos.createIndex({ album: 1, created: -1 })
db.photos.find({ album: 7 }).sort({ created: -1 }).limit(20)
```

A query reads whole documents from the disk, even when the projection leaves the image out. In two collections, lists never touch the images.

## GridFS

```python
import gridfs

bucket = gridfs.GridFSBucket(client.shop)
with open("film.mp4", "rb") as film:
    bucket.upload_from_stream("film.mp4", film)
with open("copy.mp4", "wb") as out:
    bucket.download_to_stream_by_name("film.mp4", out)
```

`mongofiles` works as well.

## Save room

- Store bytes as binary, not as base64 text, which takes a third more.
- `--compress` hardly helps with photos, because JPEG, PNG and WebP are compressed already. Making them smaller before you store them does.
- Send `ETag` and `Cache-Control` headers, so that browsers don't ask for the same image twice.
