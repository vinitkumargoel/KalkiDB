"""explain of an $or on many different fields takes time that grows with the square of their number."""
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


c, stop = start(31606)
took = []
try:
    c.t.a.insert_one({"_id": 1})
    for n in (4000, 8000, 16000):
        f = {"$or": [{f"f{i}": 1} for i in range(n)]}
        t = time.time()
        list(c.t.a.find(f))
        q = time.time() - t
        t = time.time()
        c.t.command("explain", {"find": "a", "filter": f}, verbosity="queryPlanner")
        took.append(time.time() - t)
        print(n, "find", round(q, 2), "explain", round(took[-1], 2), flush=True)
finally:
    stop()
sys.exit(1 if took[2] > 3 * took[1] else 0)
