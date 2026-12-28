"""Validation details have no limit: the reply gets larger than maxMessageSizeBytes and the client drops the connection."""
import shutil, subprocess, sys, tempfile, time
import pymongo

PORT = 31215
d = tempfile.mkdtemp(prefix="repro-", dir="/tmp")
p = subprocess.Popen([sys.argv[1], "--dbpath", d, "--port", str(PORT), "--dashboard", "off"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
bad = False
try:
    c = pymongo.MongoClient("127.0.0.1", PORT, directConnection=True, serverSelectionTimeoutMS=15000)
    c.admin.command("ping")
    db = c.t
    db.create_collection("v", validator={"$jsonSchema": {"properties": {"a": {"maxLength": 1, "pattern": "^x"}}}})
    try:
        db.v.insert_many([{"_id": i, "a": "b" * 4_000_000} for i in range(10)], ordered=False)
    except pymongo.errors.BulkWriteError as e:
        print("errors:", len(e.details["writeErrors"]))
    except (pymongo.errors.ProtocolError, pymongo.errors.ConnectionFailure) as e:
        print(type(e).__name__, e)
        bad = True
finally:
    p.kill()
    p.wait()
    shutil.rmtree(d, ignore_errors=True)
sys.exit(1 if bad else 0)
