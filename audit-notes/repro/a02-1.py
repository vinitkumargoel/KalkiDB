"""Deleted documents come back after a restart when a collection is renamed while the cleaner copies its deletion markers.
Needs a build with tiny-segments (/tmp/t/kalkidb)."""
import sys, threading, time
from c2_common import *
s = Server(sys.argv[1], repl="repl" in sys.argv, more=["--oplogSize", "1"] if "repl" in sys.argv else []); db = s.c.t
pad = b"x" * int(os.environ.get("REPRO_PAD", "3000"))
N = 6000
GAP = float(os.environ.get("REPRO_GAP", "0.003"))  # seconds between renames
# old segments: small documents of `a` between big ones that stay, so these segments are never cleaned
for i in range(0, N, 1000):
    ops_a = [{"_id": j} for j in range(i, i + 1000)]
    for k in range(0, 1000, 100):
        db.a.insert_many(ops_a[k:k + 100])
        db.keep.insert_many([{"p": pad} for _ in range(30)])
# deletions, between versions of a hot document, so that these segments are mostly waste
db.hot.insert_one({"_id": 1, "p": pad})
for j in range(N):
    db.a.delete_one({"_id": j})
    if j % 4 == 0: db.hot.update_one({"_id": 1}, {"$set": {"p": pad, "n": j}})
print("left before", db.a.count_documents({}))
stop = time.time() + 25
def rename():
    c = pymongo.MongoClient("127.0.0.1", s.port, directConnection=True)
    a, b = "a", "b"
    while time.time() < stop:
        c.t[a].rename(b); a, b = b, a
        time.sleep(GAP)
    if a != "a": c.t[a].rename("a")
def hot():
    c = pymongo.MongoClient("127.0.0.1", s.port, directConnection=True)
    n = 0
    while time.time() < stop:
        n += 1; c.t.hot.update_one({"_id": 1}, {"$set": {"p": pad, "n": -n}})
ts = [threading.Thread(target=f) for f in (([rename] if "norename" not in sys.argv else []) + [hot])]
[t.start() for t in ts]
while time.time() < stop:
    db.command("compact", "keep")
[t.join() for t in ts]
before = db.a.count_documents({})
s.stop(); s.start()
after = s.c.t.a.count_documents({})
verdict(after != before, f"documents in a: {before} before the restart, {after} after ({N} were deleted)")
