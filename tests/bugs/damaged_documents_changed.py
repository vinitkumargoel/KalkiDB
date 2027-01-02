"""A damaged document is matched, expired and deleted by nothing that it says itself: only by its _id, or with all others. What is behind a damaged length is kept, the server starts again, and a change stream goes on after an event whose neighbour is damaged."""
import datetime, glob
from lab import *
from door_lab import check, done


def spoil(s, what, to, off=0):
    """Changes what is on the disk, in each data file that has it, as a disk does: the file's times stay."""
    n = 0
    for f in glob.glob(f"{s.dir}/*.seg"):
        b, st = open(f, "rb").read(), os.stat(f)
        i = b.find(what)
        while i >= 0:
            n += 1
            with open(f, "r+b") as o:
                o.seek(i + off)
                o.write(to(b[i + off]) if callable(to) else to)
            i = b.find(what, i + 1)
        os.utime(f, ns=(st.st_atime_ns, st.st_mtime_ns))
    n or setup(f"{what} is in no data file")


def fill(c, **more):
    c.insert_many([{"_id": i, "name": "GOOD-%04d" % i, "st": "KEEP-%04d" % i, "pad": "x" * 200, **more} for i in range(200)])
    for i in range(6):   # the newest part of the log is read from memory
        c.database.other.insert_one({"p": os.urandom(700_000)})


s = replset(1)[0]
t = s.c.t
fill(t.a)
spoil(s, b"KEEP-0007", b"GONE")
r = attempt(lambda: t.a.delete_many({"st": {"$regex": "^GONE"}}).deleted_count)
check(r == 0 or isinstance(r, str), f"nothing is deleted for what only the damage says: {str(r)[:100]}")
attempt(lambda: t.a.replace_one({"st": "GONE-0007"}, {"name": "other"}))
check("other" not in str(attempt(lambda: t.a.find_one({"_id": 7}))), "nor replaced")
r = attempt(lambda: t.a.replace_one({"_id": 7}, {"name": "new"}).modified_count)
check(r == 1 and t.a.find_one({"_id": 7})["name"] == "new", f"by its _id it is: {str(r)[:100]}")

# a date that the damage made
soon = datetime.datetime(2100, 1, 1)
fill(t.ttl, at=soon)
t.ttl.create_index("at", expireAfterSeconds=0)
s.c.admin.command("setParameter", ttlMonitorSleepSecs=1)
good = struct.pack("<q", int((soon - datetime.datetime(1970, 1, 1)).total_seconds() * 1000))
spoil(s, b"GOOD-0009\0\x02st\0\x0a\0\0\0KEEP-0009", b"GOOD")   # (only to see that it is on the disk)
spoil(s, b"\x09at\0" + good, struct.pack("<q", 0), 4)
time.sleep(3)
n = attempt(t.ttl.count_documents, {"_id": {"$gte": 0}})
there = attempt(lambda: t.ttl.estimated_document_count())
check(there == 200, f"nothing expires by a damaged date: {there} of 200, {str(n)[:60]}")
r = attempt(lambda: t.ttl.delete_many({}).deleted_count)
check(r == 200 and t.ttl.count_documents({}) == 0, f"all can go together: {str(r)[:100]}")

# the event before the one to go on after
t.b.insert_one({"_id": 0})
with t.b.watch(max_await_time_ms=300) as w:
    t.private.insert_one({"_id": "p", "v": "GOOD-PRIV"})
    t.b.insert_one({"_id": "E"})
    e = until(w.try_next, 10, 0) or setup("no event")
t.b.insert_one({"_id": "F"})
for i in range(6):
    t.other.insert_one({"p": os.urandom(700_000)})
spoil(s, b"GOOD-PRIV", b"EVIL")


def after():
    with t.b.watch(max_await_time_ms=300, resume_after=e["_id"]) as w:
        x = until(w.try_next, 10, 0)
        return x and x["documentKey"]["_id"]
r = attempt(after)
check(r == "F", f"a stream goes on after an event behind damage: {str(r)[:150]}")
s.kill()

# a length that is damaged
s = Server()
t = s.c.t
fill(t.c)
spoil(s, b"\x10_id\0\x07\0\0\0\x02name\0", lambda b: bytes([b ^ 0x40]), -20)
print("validate:", str(t.command("validate", "c")["errors"])[:200])
r = attempt(lambda: t.c.replace_one({"_id": 7}, {"name": "new"}).modified_count)
check(r == 1 and t.c.find_one({"_id": 7}) == {"_id": 7, "name": "new"}, f"by its _id such a one is replaced: {str(r)[:120]}")
was = min(glob.glob(f"{s.dir}/*.seg"))
while was == max(glob.glob(f"{s.dir}/*.seg")):   # (nothing is moved out of the newest file)
    t.other.insert_many([{"p": os.urandom(700_000)} for _ in range(10)])
t.other.drop()
t.command("compact", "c", force=True)
gone = until(lambda: not os.path.exists(was), 60)
check(gone, "what is behind it is moved, and the file goes")
s.stop()
s._c = None
up = s.start()
check(up, f"it starts again: {s.log()[-200:] if not up else ''}")
if up:
    got = attempt(lambda: {d["_id"] for d in s.c.t.c.find({"_id": {"$gte": 0}})})
    check(isinstance(got, set) and len(got) == 200, f"and all are there: {len(got) if isinstance(got, set) else got}")
done()
