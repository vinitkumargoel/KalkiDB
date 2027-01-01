"""A byte that goes bad in a data file while the server runs is not written elsewhere as if it were good, comes into no backup, and deleting or replacing that document leaves nothing behind in the indexes."""
import datetime, glob
from lab import *
from door_lab import check, done

EVIL = "EVIL-0007"


def spoil(s, what=b"GOOD-0007", to=EVIL.encode()):
    n = 0
    for f in glob.glob(f"{s.dir}/*.seg"):
        b, st = open(f, "rb").read(), os.stat(f)
        i = b.find(what)
        while i >= 0:
            n += 1
            with open(f, "r+b") as o:
                o.seek(i)
                o.write(to)
            i = b.find(what, i + 1)
        os.utime(f, ns=(st.st_atime_ns, st.st_mtime_ns))
    n or setup(f"{what} is in no data file")


def fill(c, **more):
    c.insert_many([{"_id": i, "v": "GOOD-%04d" % i, "n": 0, "pad": "x" * 200, **more} for i in range(200)])
    for i in range(6):   # the newest part of the log is read from memory
        c.database.other.insert_one({"p": os.urandom(700_000)})


told = lambda r: isinstance(r, str) and ("damaged" in r or "DataCorruption" in r)
values = lambda c: attempt(lambda: [d.get("v") for d in c.find({"_id": 7})])

m = replset(2)
db = m[0].c.get_database("t", write_concern=pymongo.WriteConcern(w=2))
c = db.c
fill(c)
db.into.insert_many([{"_id": i, "v": "GOOD-%04d" % i} for i in range(200)])
for i in range(6):
    db.other.insert_one({"p": os.urandom(700_000)})
spoil(m[0])
for what, f in {
    "$out": lambda: list(c.aggregate([{"$out": "o"}])),
    "$merge": lambda: list(c.aggregate([{"$merge": {"into": "into", "whenMatched": "replace"}}])),
    "cloneCollectionAsCapped": lambda: db.command("cloneCollectionAsCapped", "c", toCollection="k", size=10**7),
    "updateOne": lambda: c.update_one({"_id": 7}, {"$set": {"n": 1}}),
    "an update that makes it larger": lambda: c.update_one({"_id": 7}, {"$set": {"more": "y" * 5000}}),
    "findAndModify": lambda: c.find_one_and_update({"_id": 7}, {"$inc": {"n": 1}}),
    "createBackup": lambda: m[0].c.admin.command("createBackup", 1, backupDir=servers.folder() + "/b"),
}.items():
    r = attempt(f)
    check(told(r), f"{what}: {str(r)[:130]}")
second = m[1].c.get_database("t", read_preference=pymongo.ReadPreference.SECONDARY_PREFERRED)
check(values(second.c) == ["GOOD-0007"], f"the other member still has what was good: {values(second.c)}")
for n in "ok":
    check(EVIL not in str(values(db[n])), f"no copy {n} has it")
[s.kill() for s in m]

for how in ("delete", "replace", "delete by another field", "expire"):
    s = Server("--replSet", "rs0", "--setParameter", "ttlMonitorSleepSecs=1")
    initiate([s])
    c = s.c.t.c
    c.create_index("v", unique=True)
    if how == "expire":
        c.create_index("at", expireAfterSeconds=0)
    fill(c, at=datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(seconds=5))
    if how in ("delete", "replace"):
        spoil(s)
    else:
        spoil(s, b"\x10_id\0\x07\0\0\0", b"\x10_id\0\x47\0\0\1")
    said = attempt({
        "delete": lambda: c.delete_one({"_id": 7}).deleted_count,
        "replace": lambda: c.replace_one({"_id": 7}, {"v": "OTHER"}).modified_count,
        "delete by another field": lambda: c.delete_many({"n": 0}).deleted_count,
        "expire": lambda: until(lambda: c.count_documents({}) == 0, 20) or "they stay",
    }[how])
    alive = attempt(lambda: s.c.admin.command("ping")["ok"]) == 1
    check(alive, f"{how}: the server goes on: {str(said)[:100]}")
    if not alive:
        continue
    found = attempt(lambda: [d["v"] for d in c.find({"v": {"$in": ["GOOD-0007", EVIL]}})])
    check(found in ([], ["GOOD-0007"]) or told(found), f"{how}: what is gone is found no more: {str(found)[:120]}")
    if not isinstance(said, str):
        v = s.c.t.command("validate", "c")
        check(v["valid"], f"{how}: the indexes are right: {str(v.get('errors'))[:160]}")
        check(not isinstance(attempt(c.insert_one, {"_id": "new", "v": "GOOD-0007"}), str), f"{how}: the value can be used again")
    s.kill()
done()
