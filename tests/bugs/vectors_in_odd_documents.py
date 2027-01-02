"""A document with very many items where a vector could be keeps neither a search from ending in time nor the others from writing."""
from lab import *
from door_lab import check, done

s = Server()
c = s.c.t.c
DIMS = 8000
c.insert_many([{"_id": i, "p": [{"v": [float((i * j) % 7 - 3) for j in range(DIMS)]}]} for i in range(1, 20)])
elem = lambda t, k, b: bytes([t]) + k.encode() + b"\0" + b
d_ = lambda b: struct.pack("<i", len(b) + 5) + b + b"\0"
inner = d_(elem(4, "v", d_(b"")))
N = 25_000   # (a data file of the build with small segments takes no larger document)
many = d_(b"".join(elem(3, str(j), inner) for j in range(N)))
from bson.raw_bson import RawBSONDocument
for i in range(16):
    c.insert_one(RawBSONDocument(d_(elem(16, "_id", struct.pack("<i", -1 - i)) + elem(4, "p", many))))
c.create_search_index({"name": "v", "type": "vectorSearch", "definition": {"fields": [{"type": "vector", "path": "p.v", "numDimensions": DIMS, "similarity": "cosine"}]}})
ask = {"index": "v", "path": "p.v", "queryVector": [1.0] * DIMS, "limit": 5}
plain = min(timed for timed in [(lambda t: (list(c.find({"p.v": 5})), time.time() - t)[1])(time.time()) for _ in range(3)])
for how in ({"exact": True}, {"numCandidates": 50}):
    best = 9
    for _ in range(3):
        t = time.time()
        got = attempt(lambda: list(c.aggregate([{"$vectorSearch": {**ask, **how}}, {"$project": {"_id": 1}}])))
        best = min(best, time.time() - t)
    check(isinstance(got, list) and len(got) == 5 and all(d["_id"] > 0 for d in got), f"{how} finds the nearest: {str(got)[:100]}")
    check(best < 10 * plain + .3, f"{how} takes {best:.2f} s, a plain find {plain:.2f} s")
worst, stop = [0], []


def write():
    w = pymongo.MongoClient("127.0.0.1", s.port, directConnection=True, retryWrites=False).t.c
    while not stop:
        t = time.time()
        w.update_one({"_id": 1}, {"$inc": {"n": 1}})
        worst[0] = max(worst[0], time.time() - t)


t = threading.Thread(target=write)
t.start()
end = time.time() + 4
while time.time() < end:
    attempt(lambda: list(c.aggregate([{"$vectorSearch": {**ask, "exact": True}}, {"$project": {"_id": 1}}], maxTimeMS=300)))
stop.append(1)
t.join()
check(worst[0] < 1.5, f"a write beside the searches waits {worst[0]:.2f} s at most")
done()
