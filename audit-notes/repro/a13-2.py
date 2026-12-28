"""Made-up salts of an unknown user: the one for SCRAM-SHA-1 begins the one for SCRAM-SHA-256. Argument: path of the server program. Exit 1: the bug is there, 0: fixed."""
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
    c.admin.command("createUser", "real", pwd="pw", roles=["root"])
    def salt(user, mech):
        x = pymongo.MongoClient(*c.address, directConnection=True)
        r = x.admin.command("saslStart", 1, mechanism=mech, payload=Binary(f"n,,n={user},r=abcdefghijkl".encode()))
        x.close()
        return base64.b64decode(r["payload"].decode().split(",s=")[1].split(",")[0])
    def same(user): a, b = salt(user, "SCRAM-SHA-1"), salt(user, "SCRAM-SHA-256"); return b.startswith(a)
    print("real", same("real"), "nobody", same("nobody"))
    return "unknown names can be told apart" if same("nobody") and not same("real") else ""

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
