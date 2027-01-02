"""An earlier version took changes back on a member's data and was killed. This version starts on it: that the log was longer once, by a note that the earlier one doesn't know of, is no
damage. Where no other version was at work, a log that ends too early still is."""
from lab import *
from door_lab import bad, check

K, ALL64 = 0x9E3779B97F4A7C15, (1 << 64) - 1


def hashed(seed, p):
    """hash_bytes() of the server."""
    h = seed ^ len(p) * K & ALL64
    for i in range(0, len(p), 8):
        h = (h ^ int.from_bytes(p[i:i + 8], "little")) * K & ALL64
        h ^= h >> 32
    return h


s = Server("--replSet", "rs0")
initiate([s])
put = lambda n: s.c.t.get_collection("c", write_concern=pymongo.WriteConcern("majority", j=True)).insert_one({"_id": n, "p": "x" * 1000})
file = lambda n: f"{s.dir}/{n}"
put(1)
s.kill()
segs = [f for f in os.listdir(s.dir) if f.endswith(".seg")]
before = {f: open(file(f), "rb").read() for f in segs}
s.start()
until(lambda: primary(s), 30)
for i in range(2, 30):
    put(i)
s.kill()
if not os.path.exists(file("reached")):
    setup("nothing says how far the log went")
# the log ends where it did at first
for f, b in before.items():
    open(file(f), "wb").write(b)
saved = f"{HOME}/saved"
shutil.copytree(s.dir, saved)
check(not s.start() and "cut short or damaged" in s.log(), "a log that lost its end is damaged")
shutil.rmtree(s.dir)
shutil.copytree(saved, s.dir)
# an earlier version writes this file without what it doesn't know
b = open(file("replset"), "rb").read()
d = {k: v for k, v in bson.decode(b[8:], bson.CodecOptions(document_class=bson.SON)).items() if k != "reached"}
d = bson.encode(bson.SON(d))
open(file("replset"), "wb").write(hashed(7, d).to_bytes(8, "little") + d)
check(hashed(7, b[8:]).to_bytes(8, "little") == b[:8], "(the checksum is right)")
check(s.start() and until(lambda: primary(s), 30) and s.c.t.c.count_documents({}) == 1, "after an earlier version was at work, it is not")
put(50)
s.kill()
check(s.start() and until(lambda: primary(s), 30) and s.c.t.c.count_documents({}) == 2, "and it goes on")
verdict(bool(bad), "; ".join(bad) if bad else "all as it should be", dead_ok=True)
