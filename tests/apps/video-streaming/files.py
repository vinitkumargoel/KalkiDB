"""files.py [seed] [rounds]: video files in GridFS. The driver's own GridFS writes and reads on both servers: uploads, byte ranges as a player asks for
them, two uploads of one name, renames, deletes under a reader, broken files, uploads in a transaction. The bytes are checked against the original, too."""
import datetime as dt, hashlib, random, sys
import gridfs, pymongo
from bson import ObjectId, Int64, Binary
from bson.son import SON
from gridfs.errors import CorruptGridFile, NoFile
from pair import Pair

seed, rounds = int(sys.argv[1]) if len(sys.argv) > 1 else 1, int(sys.argv[2]) if len(sys.argv) > 2 else 400
r = random.Random(seed)
p = Pair("vs_files", out=f"/tmp/vs_files_{seed}.jsonl")
sides = (p.m, p.k)
buckets = [gridfs.GridFSBucket(s.db, "media", chunk_size_bytes=65536) for s in sides]
kept = {}
n = wrong = 0


def both(what, f):
    """f(side, bucket) on each; the results or the errors must be the same."""
    out = []
    for s, b in zip(sides, buckets):
        try:
            out.append({"rows": [f(s, b)]})
        except Exception as e:
            out.append({"driver": type(e).__name__, "code": getattr(e, "code", None) or 0, "text": "" if isinstance(e, NoFile) else str(e)[:200]})
    p.compare(what, SON(), *out)
    return out


def new_id():
    global n
    n += 1
    return ObjectId(f"{n:024x}")


def data(size):
    return r.randbytes(min(size, 5000)) * (size // 5000 + 1)


def upload():
    size = r.choice([0, 1, 65535, 65536, 65537, 200_000, 1_000_000, r.randint(1, 3_000_000)])
    d, i, cs = data(size)[:size], new_id(), r.choice([65536, 65536, 255 * 1024, 1000 if size < 300_000 else 65536, 1 << 20])
    name = f"v{r.randint(0, 20)}/{r.choice([360, 720, 1080])}.mp4"

    def go(s, b):
        g = b.open_upload_stream_with_id(i, name, chunk_size_bytes=cs, metadata=SON([("v", name.split('/')[0]), ("sha", hashlib.sha256(d).hexdigest())]))
        at = 0
        while at < len(d):
            k = 70_001
            g.write(d[at:at + k]); at += k
        g.close()
    both("upload", go)
    for s in sides: s.db["media.files"].update_one({"_id": i}, {"$set": {"uploadDate": dt.datetime(2026, 12, 1) + dt.timedelta(seconds=n)}})
    kept[i] = (name, d, cs)


def given_up():
    i, d = new_id(), data(300_000)
    def go(s, b):
        g = b.open_upload_stream_with_id(i, "broken.mp4"); g.write(d); g.abort()
        return s.db["media.chunks"].count_documents({"files_id": i})
    both("upload given up", go)


def ranges():
    global wrong
    if not kept: return
    i = r.choice(list(kept)); name, d, cs = kept[i]
    asks = []
    for _ in range(r.randint(1, 5)):
        a = r.choice([0, r.randint(0, len(d)), max(0, len(d) - 100), len(d), cs, cs - 1 if cs <= len(d) else 0])
        asks.append((a, r.choice([1, 100, 65536, 70000, 10**7])))
    def go(s, b):
        g = b.open_download_stream(i)
        out = []
        for a, k in asks:
            g.seek(a); x = g.read(k)
            if x != d[a:a + k]: out.append(f"wrong bytes at {a}+{k}")
            out.append(hashlib.md5(x).hexdigest())
        return out
    x = both("ranges", go)
    if "wrong bytes" in str(x): print("WRONG", x)
    a = r.randint(0, max(0, len(d) - 1)); k = r.randint(1, 500_000)
    # as the Node.js driver asks for start and end, and as a server may do it alone in one pipeline
    p.do("chunks of a range", {"find": "media.chunks", "filter": {"files_id": i, "n": {"$gte": a // cs, "$lte": (a + k) // cs}}, "sort": {"n": 1}, "batchSize": r.choice([1, 2, 100]), "projection": r.choice([{"_id": 0}, {"_id": 0, "n": 1}, {"_id": 0, "size": {"$binarySize": "$data"}}])})
    p.do("files with their chunks", {"aggregate": "media.files", "pipeline": [{"$match": {"filename": name}}, {"$lookup": {"from": "media.chunks", "localField": "_id", "foreignField": "files_id", "as": "c", "pipeline": [{"$group": {"_id": None, "bytes": {"$sum": {"$binarySize": "$data"}}, "n": {"$sum": 1}, "last": {"$max": "$n"}}}]}}, {"$sort": {"_id": 1}}], "cursor": {}})


def by_name():
    name = f"v{r.randint(0, 20)}/{r.choice([360, 720, 1080])}.mp4"
    rev = r.choice([-1, -2, 0, 1])
    both("by name", lambda s, b: (lambda g: [str(g._id), g.length, hashlib.md5(g.read()).hexdigest()])(b.open_download_stream_by_name(name, revision=rev)))
    p.do("newest of each name", {"aggregate": "media.files", "pipeline": [{"$sort": SON([("filename", 1), ("uploadDate", -1)])}, {"$group": {"_id": "$filename", "id": {"$first": "$_id"}, "n": {"$sum": 1}, "size": {"$sum": "$length"}}}, {"$sort": {"_id": 1}}], "cursor": {}})


def remove():
    if len(kept) < 5: return
    i = r.choice(list(kept)); name, d, cs = kept.pop(i)
    if r.random() < .5:
        def go(s, b):  # the file goes while somebody reads it
            g = b.open_download_stream(i); x = g.read(cs) if d else b""; b.delete(i)
            try: x += g.read()
            except CorruptGridFile as e: return ["gone in the middle", str(e)]
            return hashlib.md5(x).hexdigest()
        both("deleted under a reader", go)
    else:
        both("delete", lambda s, b: b.delete(i))
    both("read a deleted one", lambda s, b: b.open_download_stream(i).read(10))


def rename():
    if not kept: return
    i = r.choice(list(kept))
    both("rename", lambda s, b: b.rename(i, kept[i][0]))


def damaged():
    if not kept: return
    i = r.choice(list(kept)); name, d, cs = kept[i]
    if len(d) <= cs: return
    k = r.randrange((len(d) + cs - 1) // cs)
    how = r.choice(["missing", "short", "twice"])
    def go(s, b):
        c = s.db["media.chunks"]; old = c.find_one({"files_id": i, "n": k})
        if how == "missing": c.delete_one({"_id": old["_id"]})
        if how == "short": c.update_one({"_id": old["_id"]}, {"$set": {"data": Binary(bytes(old["data"])[:-1])}})
        if how == "twice":
            try: c.insert_one({"files_id": i, "n": k, "data": b"x"}); return "a chunk twice"
            except pymongo.errors.DuplicateKeyError as e: return ["refused", str(e.details.get("keyPattern"))]
        try: out = hashlib.md5(b.open_download_stream(i).read()).hexdigest()
        except CorruptGridFile as e: out = str(e)
        m = s.db.command("filemd5", i, root="media", check=False)
        c.replace_one({"_id": old["_id"]}, old, upsert=True)
        return [out, m.get("md5"), m.get("code"), m.get("numChunks"), s.db.command("filemd5", i, root="media")["md5"] == hashlib.md5(d).hexdigest()]
    both("damaged: " + how, go)


def in_transaction():
    i, d = new_id(), data(r.randint(1, 900_000))
    keep = r.random() < .6
    def go(s, b):
        with s.c.start_session() as ses:
            ses.start_transaction()
            with b.open_upload_stream_with_id(i, "tx.mp4", session=ses) as g: g.write(d)
            seen = [len(b.open_download_stream(i, session=ses).read()), s.db["media.files"].count_documents({"_id": i}), s.db["media.chunks"].count_documents({"files_id": i}, session=ses)]
            ses.commit_transaction() if keep else ses.abort_transaction()
        return seen + [s.db["media.chunks"].count_documents({"files_id": i})]
    both("upload in a transaction", go)
    if keep:
        kept[i] = ("tx.mp4", d, 65536)
        for s in sides: s.db["media.files"].update_one({"_id": i}, {"$set": {"uploadDate": dt.datetime(2026, 12, 1) + dt.timedelta(seconds=n)}})


def patch():
    """Bytes in the middle of a file change, as when a header is written last: with an update and with a pipeline."""
    if not kept: return
    i = r.choice(list(kept)); name, d, cs = kept[i]
    if len(d) < 200: return
    x = r.randbytes(16); d = x + d[16:]; kept[i] = (name, d, cs)
    p.do("first bytes changed", {"update": "media.chunks", "updates": [{"q": {"files_id": i, "n": 0}, "u": {"$set": {"data": Binary(d[:cs])}}}]})


todo = [(upload, 5), (given_up, 1), (ranges, 12), (by_name, 3), (remove, 2), (rename, 1), (damaged, 2), (in_transaction, 1), (patch, 1)]
for _ in range(rounds):
    r.choices([f for f, _ in todo], [k for _, k in todo])[0]()
p.do("stored files", {"find": "media.files", "sort": {"_id": 1}})
p.do("stored chunks", {"find": "media.chunks", "sort": SON([("files_id", 1), ("n", 1)]), "projection": {"_id": 0}})
p.do("orphans", {"aggregate": "media.chunks", "pipeline": [{"$lookup": {"from": "media.files", "localField": "files_id", "foreignField": "_id", "as": "f"}}, {"$match": {"f": []}}, {"$count": "n"}], "cursor": {}})
p.do("indexes", {"listIndexes": "media.chunks"}); p.do("indexes", {"listIndexes": "media.files"})
p.report()
