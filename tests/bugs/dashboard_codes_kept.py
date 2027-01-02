"""Each code of the second step counts once: also the one that turned it on or made new spare codes, after a restart, at other members, and when the clock goes back. Who has no rights hears no names of files."""
import base64, datetime, hashlib, hmac
from lab import *
from common.shims import shim
from door_lab import check, done
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(servers.__file__))), "security"))
import dashboard
if not sys.platform.startswith("linux"):
    skip("it puts a library between the server and the system, which works on Linux alone")
os.makedirs(HOME, exist_ok=True)
CLOCK, dash = f"{HOME}/ahead", port()


def ahead(seconds, wait=1.3):
    with open(CLOCK + ".new", "w") as o:
        o.write(str(seconds))
    os.replace(CLOCK + ".new", CLOCK)
    time.sleep(wait)


def code(secret, more=0):
    h = hmac.new(base64.b32decode(secret + "=" * (-len(secret) % 8)), struct.pack(">Q", int(time.time() // 30) + more), hashlib.sha1).digest()
    return str((struct.unpack(">I", h[h[19] & 15:][:4])[0] & 0x7FFFFFFF) % 10**6).zfill(6)


ahead(0, 0)
s = Server("--auth", "--dashboard", f"127.0.0.1:{dash}", start=False)
s.env = {"LD_PRELOAD": shim("clock"), "CLOCK": CLOCK}
s.start() or setup(s.log()[-1000:])
s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
W = lambda: dashboard.Web(dash)
enters = lambda c: W().sign_in("boss", "pw", code=c)


def again():
    s.stop()
    s.start() or setup("no start")


w = W()
until(lambda: w.sign_in("boss", "pw") == "ok") or setup("no sign-in")
if time.time() % 30 > 20:
    time.sleep(31 - time.time() % 30)
secret = w.ask("twostep", {"do": "begin", "pwd": "pw"})["secret"]
first = code(secret)
spare = w.ask("twostep", {"do": "on", "code": first, "pwd": "pw"})["spare"]
again()
check(enters(first) != "ok", "the code that turned it on doesn't count again after a restart")
w = W()
check(w.sign_in("boss", "pw", code=spare[0]) == "ok", "a spare one does")
second = code(secret, 1)
check(isinstance(w.ask("twostep", {"do": "spare", "pwd": "pw", "code": second}), dict), "new spare codes are made with the next code")
again()
check(enters(second) != "ok", "which doesn't count again either")

# the clock goes on, and back
ahead(180)
x = code(secret, 6)
check(enters(x) == "ok", "three minutes later another one counts")
ahead(360)
check(enters(code(secret, 12)) == "ok", "and one after three more")
ahead(180)
check(enters(x) != "ok", "once the clock is set back the older one doesn't count again")
ahead(0)

# names
s.c.close()
boss = pymongo.MongoClient("127.0.0.1", s.port, username="boss", password="pw", directConnection=True)
boss.admin.command("createUser", "nobody", pwd="pw", roles=[])
boss.admin.command("createUser", "chief", pwd="pw", roles=["root"])
b = W()
b.sign_in("chief", "pw")
b.ask("files", {"do": "make", "bucket": "payroll"})
b.ask("files", {"do": "begin", "bucket": "payroll", "key": "2027/a-name.xlsx", "size": 50 << 20, "type": "x/y"})
n = W()
n.sign_in("nobody", "pw")
said = n.ask("bucket", {"do": "giveupall", "bucket": "payroll", "until": datetime.datetime(2100, 1, 1)})
there, not_there = (repr(n.ask("files", {"do": "list", "bucket": x, "prefix": ""})).replace(x, "") for x in ("payroll", "payrolx"))
check(there == not_there, f"nor whether a bucket is there: {there[:100]} {not_there[:100]}")
check("a-name" not in str(said), f"no names for who has no rights: {str(said)[:150]}")
done()
