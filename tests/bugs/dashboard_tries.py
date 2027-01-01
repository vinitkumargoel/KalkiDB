"""Wrong passwords on the dashboard count for the user they are meant for: who signs in as another neither clears them nor is held up by them.
Two-step sign-in ends the sessions that were opened without it, many sign-ins end only those of the same user, and a proxy is believed if the server knows it."""
import base64, hashlib, hmac
from lab import *
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(servers.__file__))), "security"))
import dashboard

dash, behind = port(), port()
s = Server("--auth", "--dashboard", f"127.0.0.1:{dash}")
for user, roles in (("boss", ["root"]), ("atk", [])):
    (s.c if user == "boss" else pymongo.MongoClient("127.0.0.1", s.port, username="boss", password="pw", directConnection=True)).admin.command("createUser", user, pwd="pw", roles=roles)
W = lambda p=dash: dashboard.Web(p)
bad = []
first = W()
if not until(lambda: first.sign_in("boss", "pw") == "ok"):
    setup("no sign-in")
got = []
for i in range(5):
    got += [W().sign_in("boss", f"no{i}{j}") for j in range(3)]
    if W().sign_in("atk", "pw") != "ok":
        bad.append("another user is held up")
print(got)
if got.count(403) > 5:
    bad.append(f"{got.count(403)} tries for one user")
# one user's many sessions
[W().sign_in("atk", "pw") for _ in range(1100)]
if first.run({"ping": 1}) != "ok":
    bad.append("signed out by another user")
# the second step
def code(secret, t=None):
    key = base64.b32decode(secret + "=" * (-len(secret) % 8))
    h = hmac.new(key, struct.pack(">Q", int((t or time.time()) // 30)), hashlib.sha1).digest()
    return str((struct.unpack(">I", h[h[19] & 15:][:4])[0] & 0x7FFFFFFF) % 10**6).zfill(6)
a, b = W(), W()
if (a.sign_in("atk", "pw"), b.sign_in("atk", "pw")) != ("ok", "ok"):
    setup("no two sessions")
r = a.ask("twostep", {"do": "begin", "pwd": "pw"})
print("two-step:", r)
if isinstance(r, dict) and r.get("secret"):
    r = a.ask("twostep", {"do": "on", "code": code(r["secret"])})
    print({k: "..." for k in r} if isinstance(r, dict) else r)
    now = a.run({"ping": 1}), b.run({"ping": 1})
    if now != ("ok", 401):
        bad.append(f"after two-step sign-in was turned on: {now}")
else:
    setup(f"two-step: {r}")
# behind a proxy
q = Server("--auth", "--dashboard", f"127.0.0.1:{behind}", "--dashboardProxy", "127.0.0.1", start=False)
if not q.start(20):
    verdict(True, f"{bad}, and no proxy can be named", dead_ok=True)
q.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
H = lambda ip: {"X-Forwarded-For": ip, "X-Forwarded-Proto": "https", "Origin": f"https://localhost:{behind}"}
until(lambda: W(behind).sign_in("boss", "pw") == "ok")
def enter(ip, pwd):
    return W(behind).send("/api/signin", bson.encode({"user": "boss", "pwd": pwd}), H(ip))
wrong = [enter("203.0.113.5", "no")[0] for _ in range(7)]
there, other = enter("203.0.113.5", "pw")[0], enter("203.0.113.6", "pw")
print(wrong, there, other[0], other[1]["Set-Cookie"] and "Secure" in other[1]["Set-Cookie"])
if there != 429 or other[0] != 200 or "Secure" not in other[1]["Set-Cookie"]:
    bad.append("behind a proxy")
verdict(bool(bad), f"{bad}" if bad else "each user has tries of their own")
