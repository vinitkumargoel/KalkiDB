"""An upsert on admin.system.users that matches nothing answers ok and writes nothing. Argument: path of the server program. Exit 1: the bug is there, 0: fixed."""
import base64, os, shutil, socket, subprocess, sys, tempfile, time
import pymongo
from bson import Binary, SON

def port():
    for p in range(31300, 31400):
        with socket.socket() as s:
            try: s.bind(("127.0.0.1", p)); return p
            except OSError: pass
    sys.exit("no free port")

def main(c):
    c.admin.command("createUser", "a", pwd="pw", roles=["root"])
    u = c.admin["system.users"].find_one(); u.update(_id="admin.b", user="b"); del u["userId"]
    try: r = c.admin.command("update", "system.users", updates=[{"q": {"_id": "admin.b"}, "u": u, "upsert": True}])
    except pymongo.errors.OperationFailure as e: print("refused:", e); return ""
    print(r, [x["_id"] for x in c.admin["system.users"].find()])
    return "nothing was written, and no error" if not c.admin["system.users"].find_one({"_id": "admin.b"}) and not r.get("writeErrors") else ""

d, p = tempfile.mkdtemp(prefix="c4-"), port()
srv = subprocess.Popen([sys.argv[1], "--dbpath", d, "--port", str(p), "--dashboard", "off", *[]], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
try:
    c = pymongo.MongoClient("127.0.0.1", p, directConnection=True, serverSelectionTimeoutMS=20000)
    c.admin.command("ping")
    bad = main(c)
finally:
    srv.kill(); srv.wait(); shutil.rmtree(d, ignore_errors=True)
print("BUG:" if bad else "fixed", bad or "")
sys.exit(1 if bad else 0)
