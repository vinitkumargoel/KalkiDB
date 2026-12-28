"""The made-up SCRAM salts of an unknown user must not give away that there is no such user."""
import base64
from lab import *

s = Server("--auth")
s.c.admin.command("createUser", "real", pwd="pw", roles=["root"])


def salt(user, mech):
    w = Wire(s.port)
    r = w.ok({"saslStart": 1, "mechanism": mech, "payload": Binary(f"n,,n={user},r=abcdefghijkl".encode())})
    w.close()
    return base64.b64decode(r["payload"].decode().split(",s=")[1].split(",")[0])


def alike(user):
    return salt(user, "SCRAM-SHA-256").startswith(salt(user, "SCRAM-SHA-1"))


if alike("real"):
    setup("the salts of a real user begin alike")
verdict(alike("nobody"), "the SCRAM-SHA-1 salt of an unknown user begins the SCRAM-SHA-256 one")
