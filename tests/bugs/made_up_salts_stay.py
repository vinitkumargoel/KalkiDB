"""What a server says to a sign-in of nobody stays the same after another start, as it does for a user."""
import base64
from lab import *

s = Server("--auth")
s.c.admin.command("createUser", "real", pwd="pw", roles=["root"])

def salt(user, mech="SCRAM-SHA-256"):
    w = Wire(s.port)
    r = w.ok({"saslStart": 1, "mechanism": mech, "payload": Binary(f"n,,n={user},r=abcdefghijkl".encode())})
    w.close()
    return base64.b64decode(r["payload"].decode().split(",s=")[1].split(",")[0])

names = ["real", "nobody", "ghost"]
before = [salt(n) for n in names]
s.stop()
if not s.start():
    setup("it did not start again")
after = [salt(n) for n in names]
if before[0] != after[0]:
    setup("a user's own salt has changed")
verdict(before != after or len(set(before)) < 3, "the answers about names that nobody has are others after a start")
