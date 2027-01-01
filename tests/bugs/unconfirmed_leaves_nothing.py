"""While most members of a set can't be reached: a key that is deleted goes with its role, and a spare code that lets nobody in still counts."""
import base64, hashlib, hmac
from guarded import *
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(servers.__file__))), "security"))
import dashboard

dash = port()
s = [Server("--replSet", "rs0", "--keyFile", key_file(), *(["--dashboard", f"127.0.0.1:{dash}"] if i == 0 else [])) for i in range(3)]
initiate(s, settings={"electionTimeoutMillis": 30000})
s[0].c.admin.command("createUser", "root", pwd="pw", roles=["root"])
root, bad = sign(s[0]), []
made = {"manageS3Keys": root.admin.command("manageS3Keys", "create", label="k", access=[{"bucket": "bkt", "level": "read"}]),
        "manageApiKeys": root.admin.command("manageApiKeys", "create", label="k", access=[{"db": "app", "level": "read"}])}
W = lambda: dashboard.Web(dash)
a = W()
if not until(lambda: a.sign_in("root", "pw") == "ok"):
    setup("no sign-in")
secret = a.ask("twostep", {"do": "begin", "pwd": "pw"})["secret"]
h = hmac.new(base64.b32decode(secret + "=" * (-len(secret) % 8)), struct.pack(">Q", int(time.time() // 30)), hashlib.sha1).digest()
code = str((struct.unpack(">I", h[h[19] & 15:][:4])[0] & 0x7FFFFFFF) % 10**6).zfill(6)
spare = a.ask("twostep", {"do": "on", "code": code, "pwd": "pw"})["spare"]
time.sleep(1)


def others(x):
    for m in s[1:]:
        m.p.send_signal(x)


others(signal.SIGSTOP)
since = time.time()
first = W().sign_in("root", "pw", code=spare[0])
took = time.time() - since
others(signal.SIGCONT)
print(f"a spare code without the others: {first} after {took:.1f} s")
if first == "ok":
    bad.append("a spare code lets in that may come back")
time.sleep(5)
left = a.ask("twostep", {"do": "status"})["spare"]
then, twice = W().sign_in("root", "pw", code=spare[0]), W().sign_in("root", "pw", code=spare[0])
print("the same code with them:", then, "and once more:", twice, "left before:", left, "of", len(spare))
if then != "ok":
    bad.append("a spare code is gone that let nobody in")
if twice == "ok":
    bad.append("a spare code counts twice")

others(signal.SIGSTOP)
said = {}
ts = [threading.Thread(target=lambda c, k: said.update({c: attempt(sign(s[0]).admin.command, c, "delete", id=k["id"])}), args=x, daemon=True) for x in made.items()]
[t.start() for t in ts]
[t.join(45) for t in ts]
others(signal.SIGCONT)
until(lambda: any(m.c.admin.command("hello").get("isWritablePrimary") for m in s), 60)
time.sleep(3)
p = next(m for m in s if m.c.admin.command("hello").get("isWritablePrimary"))
r = sign(p)
for command in made:
    print(command, "delete:", said.get(command, "no answer"))
    if isinstance(said.get(command), dict):
        bad.append(f"{command} says that it is deleted")
users = {u["user"] for u in r["$external"].command("usersInfo", 1)["users"]}
roles = {x["role"] for x in r.admin.command("rolesInfo", 1)["roles"]}
print("users:", users, "roles:", roles)
if roles - users:
    bad.append("the role of a deleted key is left")
verdict(bool(bad), "; ".join(bad) if bad else "nothing is left and nothing is lost", dead_ok=True)
