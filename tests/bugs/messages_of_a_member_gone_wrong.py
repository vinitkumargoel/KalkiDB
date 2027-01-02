"""applyOps leaves the _id of a document as it is, in whatever type it is named, and a request for changes that goes on by itself keeps the server from nothing."""
import bson
from bson import Int64
from lab import *
from door_lab import check, done

s = replset(1)[0]
c = s.c.t.c
c.insert_many([{"_id": 1, "a": 1}, {"_id": 2, "a": 2}])
for named in (1, 1.0, Int64(1), bson.Decimal128("1")):
    for change in ({"$v": 2, "diff": {"u": {"_id": 99}}}, {"$set": {"_id": 99}}, {"_id": 99, "a": 5}):
        attempt(s.c.admin.command, "applyOps", [{"op": "u", "ns": "t.c", "o2": {"_id": named}, "o": change}])
all_ = sorted(d["_id"] for d in c.find())
check(all_ == [1, 2] and c.find_one({"_id": 1}) and not c.find_one({"_id": 99}), f"the _ids stay: {all_}")
check(s.c.t.command("validate", "c", full=True)["valid"], "the collection is as it should be")
check(c.delete_many({}).deleted_count == 2, "and can be emptied")

# one message that is answered again and again without being asked
cpu = lambda: sum(map(int, open(f"/proc/{s.p.pid}/stat").read().split()[13:15])) / os.sysconf("SC_CLK_TCK")
memory = lambda: next(int(l.split()[1]) >> 10 for l in open(f"/proc/{s.p.pid}/status") if l.startswith("RssAnon"))
body = struct.pack("<IB", 1 << 16, 0) + bson.encode({"_pullRecords": 1, "id": 1, "wait": 50, "after": {"x": 1}, "skip": 1e19, "$db": "admin"})
with socket.create_connection(("127.0.0.1", s.port)) as x:
    x.sendall(struct.pack("<iiii", 16 + len(body), 7, 0, 2013) + body)
    time.sleep(.5)
    began, had = cpu(), memory()
    time.sleep(3)
    check(cpu() - began < 1.5 and memory() - had < 100, f"it keeps the server busy for {cpu() - began:.1f} s of 3, with {memory() - had} MB more")
    took = time.time()
    s.run({"hello": 1})
    check(time.time() - took < 1, "others are answered")
done()
