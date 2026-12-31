"""A sign-in that began before the password was changed, or before the user was dropped and made again, may not succeed with the old one."""
import base64, hashlib, hmac
from lab import *

s = Server("--auth")
s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
boss = pymongo.MongoClient("127.0.0.1", s.port, username="boss", password="pw", directConnection=True)


def begin(w, user, pw):
    """The first half. Gives the second."""
    first = f"n={user},r={base64.b64encode(os.urandom(18)).decode()}"
    r = w.ok({"saslStart": 1, "mechanism": "SCRAM-SHA-256", "payload": ("n,," + first).encode(), "options": {"skipEmptyExchange": True}})
    said = r["payload"].decode()
    f = dict(x.split("=", 1) for x in said.split(","))
    mac = lambda k, m: hmac.digest(k, m, "sha256")
    key = mac(hashlib.pbkdf2_hmac("sha256", pw.encode(), base64.b64decode(f["s"]), int(f["i"])), b"Client Key")
    last = f"c=biws,r={f['r']}"
    proof = bytes(a ^ b for a, b in zip(key, mac(hashlib.sha256(key).digest(), f"{first},{said},{last}".encode())))
    return {"saslContinue": 1, "conversationId": r["conversationId"], "payload": f"{last},p={base64.b64encode(proof).decode()}".encode()}


def again():
    boss.admin.command("dropUser", "u")
    boss.admin.command("createUser", "u", pwd="new", roles=["readWriteAnyDatabase"])


bad = []
for what, change in [("password changed", lambda: boss.admin.command("updateUser", "u", pwd="new")), ("dropped and made again", again)]:
    boss.admin.command("createUser", "u", pwd="old", roles=["read"])
    w = Wire(s.port)
    rest = begin(w, "u", "old")
    change()
    r = w.run(rest)
    if r.get("ok") == 1 and w.run({"connectionStatus": 1})["authInfo"]["authenticatedUsers"]:
        may = w.run({"insert": "c", "documents": [{}]}, "t").get("ok")
        bad.append(f"{what}: the old password still signs in" + (", with the rights of the new user" if may and "again" in what else ""))
    boss.admin.command("dropUser", "u")
verdict(bool(bad), "; ".join(bad) or "refused")
