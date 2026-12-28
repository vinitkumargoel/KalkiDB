"""$indexStats never counts reads through the _id_ index."""
import shutil, subprocess, sys, tempfile, time
import pymongo

PORT = 31211
d = tempfile.mkdtemp(prefix="repro-", dir="/tmp")
p = subprocess.Popen([sys.argv[1], "--dbpath", d, "--port", str(PORT), "--dashboard", "off"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
bad = False
try:
    c = pymongo.MongoClient("127.0.0.1", PORT, directConnection=True, serverSelectionTimeoutMS=15000)
    c.admin.command("ping")
    db = c.t
    db.a.insert_many([{"_id": i} for i in range(4000)])
    q = db.a.find({"_id": {"$gt": 5}})
    assert "_id_" in str(q.explain()["queryPlanner"]["winningPlan"])
    list(q)
    ops = [i["accesses"]["ops"] for i in db.a.aggregate([{"$indexStats": {}}]) if i["name"] == "_id_"]
    print("uses of _id_:", ops)
    bad = ops == [0]
finally:
    p.kill()
    p.wait()
    shutil.rmtree(d, ignore_errors=True)
sys.exit(1 if bad else 0)
