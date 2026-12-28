"""filemd5 of a chunk whose data is BinData of subtype 2 and shorter than 4 bytes must not panic."""
from lab import *
from bson.raw_bson import RawBSONDocument

s = Server()
d = s.c.t
d.fs.chunks.create_index([("files_id", 1), ("n", 1)])
# pymongo gives subtype 2 an inner length, so the bytes are made as subtype 0 and then changed
doc = bson.encode({"_id": 1, "files_id": 1, "n": 0, "data": Binary(b"", 5)})
at = doc.index(b"\x05data\0") + 6 + 4
d.command("insert", "fs.chunks", documents=[RawBSONDocument(doc[:at] + b"\x02" + doc[at + 1:])])
r = attempt(d.command, "filemd5", 1)
print(r)
verdict(isinstance(r, str) or r.get("md5") != "d41d8cd98f00b204e9800998ecf8427e", "filemd5 of an empty chunk")
