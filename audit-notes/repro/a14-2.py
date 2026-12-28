"""$graphLookup without an index misses documents inserted into `from` between getMores; with an index it finds them."""
import subprocess, sys, tempfile, shutil, time, pymongo
from bson import SON


def start(port, *more):
    d = tempfile.mkdtemp(prefix="c7-", dir="/tmp")
    p = subprocess.Popen([sys.argv[1], "--dbpath", d, "--port", str(port), "--dashboard", "off", *more], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    c = pymongo.MongoClient("127.0.0.1", port, directConnection=True, serverSelectionTimeoutMS=15000, socketTimeoutMS=50000)
    if "--replSet" in more:
        try:
            c.admin.command("replSetInitiate", {"_id": "rs0", "members": [{"_id": 0, "host": f"127.0.0.1:{port}"}]})
        except pymongo.errors.OperationFailure as e:
            print("initiate:", e)
        for _ in range(100):
            if c.admin.command("hello").get("isWritablePrimary"):
                break
            time.sleep(0.1)
    c.admin.command("ping")

    def stop():
        p.kill()
        p.wait()
        shutil.rmtree(d, True)
    return c, stop


c, stop = start(31602)
got = {}
try:
    db = c.t
    for index in (True, False):
        db.a.drop(), db.c.drop()
        db.a.insert_many([{"_id": i, "s": i} for i in range(3000)])
        db.c.insert_one({"_id": 0, "k": 0})
        if index:
            db.c.create_index("k")
        cur = db.a.aggregate([{"$graphLookup": {"from": "c", "startWith": "$s", "connectFromField": "n", "connectToField": "k", "as": "r"}}], batchSize=2)
        next(cur)
        db.c.insert_one({"_id": 1, "k": 2999})
        got[index] = [len(d["r"]) for d in cur][-1]
finally:
    stop()
print("found in the last document, by index or not:", got)
sys.exit(0 if got[True] == got[False] else 1)
