"""The estimate of a pattern's size overflows. Only a build with overflow checks (debug) shows it as InternalError."""
import shutil, subprocess, sys, tempfile, time
import pymongo

PORT = 31214
d = tempfile.mkdtemp(prefix="repro-", dir="/tmp")
p = subprocess.Popen([sys.argv[1], "--dbpath", d, "--port", str(PORT), "--dashboard", "off"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
bad = False
try:
    c = pymongo.MongoClient("127.0.0.1", PORT, directConnection=True, serverSelectionTimeoutMS=15000)
    c.admin.command("ping")
    db = c.t
    db.r.insert_one({"s": "ab"})
    n = "a"
    for _ in range(4):
        n = "(?:" + n + "){65535}"
    try:
        print("accepted:", list(db.r.find({"s": {"$regex": n}})))
        bad = True
    except pymongo.errors.OperationFailure as e:
        print(e.details.get("codeName"), e.details.get("errmsg"))
        bad = e.code != 51091
finally:
    p.kill()
    p.wait()
    shutil.rmtree(d, ignore_errors=True)
sys.exit(1 if bad else 0)
