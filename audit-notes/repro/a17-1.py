"""$unset of a.0 with $pull (or $pullAll, $pop) of a.00 panics."""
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


c, stop = start(31603)
bad = 0
try:
    for op, v in (("$pull", 1), ("$pullAll", [1]), ("$pop", 1), ("$push", 1), ("$inc", 1)):
        c.t.a.drop()
        c.t.a.insert_one({"_id": 1, "a": [[1]]})
        try:
            r = c.t.a.update_one({"_id": 1}, {"$unset": {"a.0": 1}, op: {"a.00": v}}).raw_result
        except Exception as e:
            r = repr(e)[:300]
        print(op, r)
        try:
            print("  document:", c.t.a.find_one())
        except Exception as e:
            print("  then:", repr(e)[:200])
        if op in ("$pull", "$pullAll") and ("panic" in str(r).lower() or "internal" in str(r).lower() or "AutoReconnect" in str(r)):
            bad = 1
finally:
    stop()
sys.exit(bad)
