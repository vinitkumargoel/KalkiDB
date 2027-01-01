"""Many wrong passwords for names that nobody has don't keep others at the same address from signing in, on the database's port and on the
dashboard, also right after a start, when they have to share short turns with them. And those for one name are still slowed down."""
import base64
from lab import *
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(servers.__file__))), "security"))
import dashboard

dash = port()
s = Server("--auth", "--dashboard", f"127.0.0.1:{dash}")
s.c.admin.command("createUser", "root", pwd="pw", roles=["root"])
k = pymongo.MongoClient("127.0.0.1", s.port, username="root", password="pw", directConnection=True)
for i in range(6):
    k.admin.command("createUser", f"u{i}", pwd="pw", roles=[])
k.close()
s.stop()
if not s.start():
    setup("no second start")
over, sent, judged = threading.Event(), [0], []


def guess(name, wait):
    w = Wire(s.port, 30)
    try:
        r = w.run({"saslStart": 1, "mechanism": "SCRAM-SHA-256", "payload": Binary(f"n,,n={name},r=abcdef".encode())})
        nonce = r["payload"].decode().split(",")[0][2:]
        w.send({"saslContinue": 1, "conversationId": 1, "payload": Binary(f"c=biws,r={nonce},p=".encode() + base64.b64encode(os.urandom(32))), "$db": "admin"})
        sent[0] += 1
        if wait:
            return w.recv()
        time.sleep(.05)
    except OSError:
        pass
    finally:
        w.close()


def noise(n):
    i = 0
    while not over.is_set():
        i += 1
        guess("nobody" if n % 2 else f"x{n}-{i}", False)


all_ = [threading.Thread(target=noise, args=(n,)) for n in range(8)]
[t.start() for t in all_]
time.sleep(4)
took, bad = [], []
for i in range(6):
    c = pymongo.MongoClient("127.0.0.1", s.port, username=f"u{i}", password="pw", directConnection=True, serverSelectionTimeoutMS=30000)
    t = time.time()
    r = attempt(c.admin.command, "ping")
    took.append(round(time.time() - t, 2))
    if isinstance(r, str) or took[-1] > 10:
        bad.append(f"u{i} after {took[-1]} s: {r}")
    c.close()
over.set()
[t.join() for t in all_]
print(sent[0], "wrong ones were sent; the right ones took", took, "s")
# one name has its turns, however many connections ask
def one():
    end = time.time() + 8
    while time.time() < end:
        r = guess("u5x", True)
        if r and "Too many" not in r.get("errmsg", ""):
            judged.append(1)
all_ = [threading.Thread(target=one) for _ in range(12)]
[t.start() for t in all_]
[t.join() for t in all_]
print(len(judged), "were looked at for one name")
if len(judged) > 30:
    bad.append(f"{len(judged)} tries for one name in some seconds")
web = [dashboard.Web(dash).sign_in(f"nobody{i}", "no") for i in range(60)]
if dashboard.Web(dash).sign_in("root", "pw") != "ok":
    bad.append("the dashboard keeps a user out")
if (n := sum(dashboard.Web(dash).sign_in("u1", "no") == 403 for _ in range(10))) > 5:
    bad.append(f"{n} tries for one user of the dashboard")
verdict(bool(bad), "; ".join(bad) if bad else "others sign in as always")
