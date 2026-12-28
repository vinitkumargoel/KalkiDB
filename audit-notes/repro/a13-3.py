"""A first createUser that cannot be saved (here: customData too deep for the catalog) ends the localhost exception. Argument: path of the server program. Exit 1: the bug is there, 0: fixed."""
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
    def deep(n):
        x = {}
        for _ in range(n): x = {"a": x}
        return x
    def make(custom):
        try: c.admin.command("createUser", "boss", pwd="pw", roles=["root"], **custom); return 0, ""
        except pymongo.errors.OperationFailure as e: return e.code, e.details["errmsg"]
    for n in range(250, 150, -1):
        r = make({"customData": deep(n)})
        if r[0] == 15 and "stored" in r[1]: break
        if r[0] == 0: sys.exit(f"depth {n} was saved: no save failed")
        if r[0] == 13: break
    print("depth", n, r)
    r = make({})
    print("then", r)
    return "the first user cannot be made any more" if r[0] else ""

d, p = tempfile.mkdtemp(prefix="c4-"), port()
srv = subprocess.Popen([sys.argv[1], "--dbpath", d, "--port", str(p), "--dashboard", "off", *["--auth"]], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
try:
    c = pymongo.MongoClient("127.0.0.1", p, directConnection=True, serverSelectionTimeoutMS=20000)
    c.admin.command("ping")
    bad = main(c)
finally:
    srv.kill(); srv.wait(); shutil.rmtree(d, ignore_errors=True)
print("BUG:" if bad else "fixed", bad or "")
sys.exit(1 if bad else 0)
