"""Renaming or capping a collection while an index is built leaves no half-built index behind."""
from lab import *
from pymongo.errors import PyMongoError

s = Server()
db = s.c.t
bad = []


def fill(c):
    for i in range(0, 200000, 20000):
        c.insert_many([{"_id": j, "a": j, "b": str(j) * 3} for j in range(i, i + 20000)])


def race(what, work, change):
    said = []

    def go():
        said.append(attempt(work) is not None and "ended")

    t = threading.Thread(target=go)
    t.start()
    time.sleep(.05)
    try:
        change()
    except PyMongoError as e:
        if e.code != 12587:
            raise
        t.join(40)   # refused while an index is built that somebody has asked for, as with MongoDB
        change()
    t.join(40)
    if t.is_alive():
        bad.append(what + ": the builder did not end")


def works(what, f):
    try:
        f()
        print("ok ", what)
    except PyMongoError as e:
        bad.append(what)
        print("BUG", what, str(e)[:200])


index = [{"key": {"a": 1}, "name": "a_1"}]
fill(db.a)
race("index, then rename", lambda: db.a.create_index("a"), lambda: db.a.rename("a2"))
if db.command("collStats", "a2").get("indexBuilds"):
    bad.append("an index is still listed as being built after the rename")
works("createIndexes after rename", lambda: db.command("createIndexes", "a2", indexes=index, maxTimeMS=5000))
works("reIndex after rename", lambda: db.command("reIndex", "a2"))
fill(db.b)
race("_id index, then rename", lambda: list(db.b.find().sort("_id", -1).limit(1)), lambda: db.b.rename("b2"))
works("sort by _id after rename", lambda: list(db.b2.find({}, {"b": 0}).sort("_id", -1).limit(1).max_time_ms(5000)))
fill(db.e)
race("_id index, then convertToCapped", lambda: list(db.e.find().sort("_id", -1).limit(1)), lambda: db.command("convertToCapped", "e", size=1 << 28))
works("sort by _id after convertToCapped", lambda: list(db.e.find({}, {"b": 0}).sort("_id", -1).limit(1).max_time_ms(5000)))
verdict(bool(bad), f"did not work: {bad}" if bad else "nothing half built is left")
