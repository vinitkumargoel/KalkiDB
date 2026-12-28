"""An insert that is answered with ok while a rename replaces its collection is in the oplog before that rename, with its collection's
name, or change streams and other members never hear of it."""
from lab import *

s, = replset(1)
c = pymongo.MongoClient(port=s.port, directConnection=True)
t = c.t
end = time.time() + 6
told, names = [[] for _ in range(4)], 0


def insert(k):
    i = 0
    while time.time() < end:
        i += 1
        if not isinstance(attempt(t.x.insert_one, {"_id": f"{k}-{i}"}), str):
            told[k].append(f"{k}-{i}")


ts = [threading.Thread(target=insert, args=(k,)) for k in range(4)]
for x in ts:
    x.start()
while time.time() < end:
    t.y.insert_one({"_id": "y"})
    c.admin.command("renameCollection", "t.y", to="t.x", dropTarget=True)
    names += 1
for x in ts:
    x.join()
log = list(c.local["oplog.rs"].find({}, {"op": 1, "ns": 1, "o._id": 1}))
nameless = [e for e in log if "op" not in e or "ns" not in e]
seen = {e["o"]["_id"] for e in log if e.get("op") == "i" and "_id" in e.get("o", {}) and isinstance(e["o"]["_id"], str)}
missing = [i for k in told for i in k if i not in seen]
print(f"{names} renames, {sum(map(len, told))} inserts; entries without a name: {len(nameless)}, inserts that are not in the oplog: {len(missing)}")
if names < 5:
    setup("too few renames")
verdict(bool(nameless or missing), f"{len(nameless)} oplog entries say nothing of their collection")
