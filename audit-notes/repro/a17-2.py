"""A stream that requires images: a $match on $$ROOT makes an event without its image vanish instead of failing."""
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


c, stop = start(31604, "--replSet", "rs0")
got = {}
try:
    db = c.t
    db.a.insert_one({"_id": 0, "n": 0})
    for i, e in enumerate(({"$eq": ["$operationType", "update"]}, {"$eq": [{"$type": "$$ROOT"}, "object"]}, {"$eq": [{"$type": "$$CURRENT"}, "object"]}), 1):
        with db.a.watch([{"$match": {"$expr": e}}], full_document="required", max_await_time_ms=300) as w:
            db.a.update_one({"_id": 0}, {"$set": {"n": i}})
            try:
                got[str(e)] = "nothing"
                for _ in range(5):
                    if (x := w.try_next()) is not None:
                        got[str(e)] = "event"
                        break
            except pymongo.errors.OperationFailure as x:
                got[str(e)] = f"error {x.code}"
finally:
    stop()
print(got)
sys.exit(0 if len(set(got.values())) == 1 else 1)
