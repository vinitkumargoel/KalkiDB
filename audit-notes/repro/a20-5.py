"""eval must take a comment after the last semicolon.
Argument: path of the server program. Exit 1: the bug is there, 0: fixed, 2: the check could not run."""
import os, shutil, subprocess, sys, tempfile, traceback
import pymongo
from bson.decimal128 import Decimal128

PORT = 31718
def ev(db, e):
    return list(db.aggregate([{"$documents": [{"d": 0}]}, {"$project": {"_id": 0, "v": e}}]))[0]["v"]
def js(db, body):
    return ev(db, {"$function": {"body": body, "args": [], "lang": "js"}})
def dec(bits):
    return Decimal128.from_bid(bits.to_bytes(16, "little"))
def broken(db, pid):
    try:
        v = js(db, "function(){return eval('1; // done')}")
    except pymongo.errors.OperationFailure as e:
        print(e.details["errmsg"])
        return True
    print(v)
    return v != 1

d = tempfile.mkdtemp(prefix="repro-")
p = subprocess.Popen([sys.argv[1], "--dbpath", d, "--port", str(PORT), "--dashboard", "off"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
code = 2
try:
    c = pymongo.MongoClient("127.0.0.1", PORT, serverSelectionTimeoutMS=20000)
    c.admin.command("ping")
    code = 1 if broken(c.t, p.pid) else 0
except Exception:
    traceback.print_exc()
finally:
    p.kill()
    p.wait()
    shutil.rmtree(d, ignore_errors=True)
print(["fixed", "bug is there", "could not check"][code])
sys.exit(code)
