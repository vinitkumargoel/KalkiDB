"""A user with an empty password was taken when it was only to sign in with SCRAM-SHA-1, and when a client had hashed it already."""
import hashlib
from lab import *
s = Server()
db, took = s.c.admin, []
ways = {"SCRAM-SHA-1": dict(pwd="", mechanisms=["SCRAM-SHA-1"]), "both": dict(pwd=""), "hashed, but empty": dict(pwd="", digestPassword=False, mechanisms=["SCRAM-SHA-1"]),
        "hashed": dict(pwd=hashlib.md5(b"u:mongo:").hexdigest(), digestPassword=False, mechanisms=["SCRAM-SHA-1"])}
for name, how in ways.items():
    if not isinstance(attempt(db.command, "createUser", "u", roles=[], **how), str):
        took.append("createUser, " + name)
        db.command("dropUser", "u")
db.command("createUser", "u", pwd="pw", roles=[])
for name, how in ways.items():
    if not isinstance(attempt(db.command, "updateUser", "u", **how), str):
        took.append("updateUser, " + name)
fine = attempt(db.command, "createUser", "v", pwd=hashlib.md5(b"v:mongo:pw").hexdigest(), roles=[], digestPassword=False, mechanisms=["SCRAM-SHA-1"])
if isinstance(fine, str):
    setup(fine)
verdict(took, f"empty passwords taken by: {took}")
