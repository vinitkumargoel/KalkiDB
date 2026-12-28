"""updateMany, deleteMany and updateOne draw $sampleRate / $rand twice."""
import shutil, subprocess, sys, tempfile, time
import pymongo

PORT = 31210
d = tempfile.mkdtemp(prefix="repro-", dir="/tmp")
p = subprocess.Popen([sys.argv[1], "--dbpath", d, "--port", str(PORT), "--dashboard", "off"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
bad = False
try:
    c = pymongo.MongoClient("127.0.0.1", PORT, directConnection=True, serverSelectionTimeoutMS=15000)
    c.admin.command("ping")
    db = c.t
    db.a.insert_many([{"_id": i} for i in range(8000)])
    found = len(list(db.a.find({"$sampleRate": .5})))
    rate = db.a.update_many({"$sampleRate": .5}, {"$inc": {"x": 1}}).matched_count
    rand = db.a.update_many({"$expr": {"$lt": [{"$rand": {}}, .5]}}, {"$inc": {"x": 1}}).matched_count
    gone = db.a.delete_many({"$sampleRate": .5}).deleted_count
    db.o.insert_one({"_id": 1})
    one = 8 * sum(db.o.update_one({"$sampleRate": .5}, {"$inc": {"x": 1}}).matched_count for _ in range(1000))
    print("of 8000, about 4000 expected each: find", found, "updateMany $sampleRate", rate, "$rand", rand, "deleteMany", gone, "updateOne (scaled)", one)
    bad = any(not 3500 < n < 4500 for n in (rate, rand, gone, one))
finally:
    p.kill()
    p.wait()
    shutil.rmtree(d, ignore_errors=True)
sys.exit(1 if bad else 0)
