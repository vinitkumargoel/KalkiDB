"""Two-step sign-in: a spare code and a code of the app count once, also when several use it at the same moment and after a restart. And the
server tells nobody who has not signed in which names it knows."""
import base64, hashlib, hmac
from lab import *
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(servers.__file__))), "security"))
import dashboard

dash = port()
s = Server("--auth", "--dashboard", f"127.0.0.1:{dash}")
s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
W = lambda: dashboard.Web(dash)
a, bad = W(), []
if not until(lambda: a.sign_in("boss", "pw") == "ok"):
    setup("no sign-in")


def code(secret):
    h = hmac.new(base64.b32decode(secret + "=" * (-len(secret) % 8)), struct.pack(">Q", int(time.time() // 30)), hashlib.sha1).digest()
    return str((struct.unpack(">I", h[h[19] & 15:][:4])[0] & 0x7FFFFFFF) % 10**6).zfill(6)


secret = a.ask("twostep", {"do": "begin", "pwd": "pw"})["secret"]
spare = a.ask("twostep", {"do": "on", "code": code(secret), "pwd": "pw"})["spare"]


def at_once(codes):
    out, go = [None] * len(codes), threading.Barrier(len(codes))
    def one(i):
        w = W()
        go.wait()
        out[i] = w.sign_in("boss", "pw", code=codes[i])
    ts = [threading.Thread(target=one, args=(i,)) for i in range(len(codes))]
    [t.start() for t in ts]
    [t.join() for t in ts]
    return out


for i in range(2):
    got = at_once([spare[i]] * 4)
    print("the same spare code:", got)
    if got.count("ok") > 1:
        bad.append("a spare code counts twice")
got = at_once(spare[2:4])
left = a.ask("twostep", {"do": "status"})["spare"]
print("two spare codes:", got, left, "left")
if left != len(spare) - 2 - got.count("ok"):
    bad.append("a used spare code came back")
time.sleep(30 - time.time() % 30 + .5)   # (the one that turned it on is used)
now = code(secret)
first = W().sign_in("boss", "pw", code=now)
s.stop()
s.start()
then = W().sign_in("boss", "pw", code=now)
print("a code of the app:", first, "and after a restart:", then)
if first != "ok":
    setup("the code of the app does not work")
if then == "ok":
    bad.append("a code of the app counts again after a restart")

boss = pymongo.MongoClient("127.0.0.1", s.port, username="boss", password="pw", directConnection=True)
boss["$external"].command("createUser", "CN=alice,O=Org", roles=[])


def begins(db, name):
    r = s.run({"saslStart": 1, "mechanism": "SCRAM-SHA-256", "payload": f"n,,n={name.replace(',', '=2C').replace('CN=', 'CN=3D').replace('O=', 'O=3D')},r=abcdefghijkl".encode()}, db)
    return r.get("ok"), r.get("code"), len(r.get("payload", b"")), r.get("errmsg")


known, unknown = begins("$external", "CN=alice,O=Org"), begins("$external", "CN=nobod,O=Org")
print("names:", known, unknown)
if known != unknown:
    bad.append("a name that exists is answered in another way")
verdict(bool(bad), "; ".join(bad) if bad else "each code once, and no names")
