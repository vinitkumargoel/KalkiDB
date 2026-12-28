"""The first createUser refuses authenticationRestrictions: null, which later ones take. Argument: path of the server program. Exit 1: the bug is there, 0: fixed."""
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
    def make(name, x):
        try: x.admin.command("createUser", name, pwd="pw", roles=["root"], authenticationRestrictions=None); return ""
        except pymongo.errors.OperationFailure as e: return str(e)
    first = make("a", c)
    if first: c.admin.command("createUser", "a", pwd="pw", roles=["root"])
    later = make("b", pymongo.MongoClient(*c.address, username="a", password="pw", directConnection=True))
    print("first:", first, "| later:", later)
    return first if first and not later else ""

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
