"""Renaming a collection (or changing cappedSize) while an index is built leaves a half-built index that nobody finishes."""
import sys, threading, time
from c2_common import *
from pymongo.errors import PyMongoError
s = Server(sys.argv[1]); db = s.c.t
def other(): return pymongo.MongoClient("127.0.0.1", s.port, directConnection=True).t
def fill(n):
    for i in range(0, 200000, 20000):
        n.insert_many([{"_id": j, "a": j, "b": str(j) * 3} for j in range(i, i + 20000)])
said = []
def tell(what, f):
    t = time.time()
    try: r = f(); said.append((what, True)); print(f"  {what}: ok {r} in {time.time()-t:.2f}s")
    except PyMongoError as e: said.append((what, False)); print(f"  {what}: {str(e)[:170]} after {time.time()-t:.2f}s")
def race(work, change):
    out = []
    def go():
        try: work(other()); out.append("finished")
        except PyMongoError as e: out.append(str(e)[:120])
    t = threading.Thread(target=go); t.start(); time.sleep(0.05); change(); t.join(60)
    print("  the builder:", out)
print("secondary index, then rename"); fill(db.a)
race(lambda d: d.a.create_index("a"), lambda: db.a.rename("a2"))
print("  indexBuilds:", db.command("collStats", "a2").get("indexBuilds"), "indexes:", [i["name"] for i in db.a2.list_indexes()])
tell("createIndexes again", lambda: db.command("createIndexes", "a2", indexes=[{"key": {"a": 1}, "name": "a_1"}], maxTimeMS=5000))
tell("reIndex", lambda: db.command("reIndex", "a2"))
tell("dropIndexes", lambda: db.command("dropIndexes", "a2", index="a_1"))
tell("createIndexes after dropIndexes", lambda: db.command("createIndexes", "a2", indexes=[{"key": {"a": 1}, "name": "a_1"}], maxTimeMS=5000))
print("_id index, then rename"); fill(db.b)
race(lambda d: list(d.b.find().sort("_id", -1).limit(1)), lambda: db.b.rename("b2"))
tell("find sorted by _id", lambda: list(db.b2.find({}, {"b": 0}).sort("_id", -1).limit(1).max_time_ms(5000)))
print("index, then collMod cappedSize"); db.create_collection("c", capped=True, size=1 << 28); fill(db.c)
race(lambda d: d.c.create_index("a"), lambda: db.command("collMod", "c", cappedSize=1 << 29))
tell("createIndexes again", lambda: db.command("createIndexes", "c", indexes=[{"key": {"a": 1}, "name": "a_1"}], maxTimeMS=5000))
print("_id index, then convertToCapped"); fill(db.e)
race(lambda d: list(d.e.find().sort("_id", -1).limit(1)), lambda: db.command("convertToCapped", "e", size=1 << 28))
tell("find sorted by _id after convertToCapped", lambda: list(db.e.find({}, {"b": 0}).sort("_id", -1).limit(1).max_time_ms(5000)))
bad = [w for w, ok in said if not ok and w != "dropIndexes"]
verdict(bool(bad), f"did not work after the change: {bad}")
