"""\\K reached through a subroutine call in a lookahead: a match that ends before it starts."""
import shutil, subprocess, sys, tempfile, time
import pymongo

PORT = 31213
d = tempfile.mkdtemp(prefix="repro-", dir="/tmp")
p = subprocess.Popen([sys.argv[1], "--dbpath", d, "--port", str(PORT), "--dashboard", "off"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
bad = False
try:
    c = pymongo.MongoClient("127.0.0.1", PORT, directConnection=True, serverSelectionTimeoutMS=15000)
    c.admin.command("ping")
    db = c.t
    db.r.insert_one({"s": "ab"})
    for op in ("$regexFind", "$regexFindAll"):
        try:
            print(op, list(db.r.aggregate([{"$project": {"r": {op: {"input": "$s", "regex": r"(?=(?1))(?(DEFINE)(ab\K))"}}}}])))
        except pymongo.errors.OperationFailure as e:
            print(op, e.details.get("codeName"))
            bad |= e.details.get("codeName") == "InternalError"
finally:
    p.kill()
    p.wait()
    shutil.rmtree(d, ignore_errors=True)
sys.exit(1 if bad else 0)
