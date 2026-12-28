"""profile with a level above 2 and slowms makes system.profile though the profiler stays off. Argument: path of the server program. Exit 1: the bug is there, 0: fixed."""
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
    c.t.c.insert_one({})
    print(c.t.command("profile", 5, slowms=100), c.t.command("profile", -1)["was"], c.t.list_collection_names())
    return "system.profile was made" if "system.profile" in c.t.list_collection_names() else ""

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
