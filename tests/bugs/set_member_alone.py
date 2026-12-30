"""What is changed while a member runs without --replSet stays changed: users, passwords, roles, rules and drops."""
from lab import *

s = replset(1)[0]
a, t = s.c.admin, s.c.t
for u in ("gone", "boss", "less"):
    a.command("createUser", u, pwd="old", roles=["root"], mechanisms=["SCRAM-SHA-256"])
t.create_collection("ruled")
t.dropped.insert_one({"_id": 1})
s.stop()
more, s.more = s.more, ["--dashboard", "off"]
s.start() or setup("no start alone")
a.command("dropUser", "gone")
a.command("updateUser", "boss", pwd="new", mechanisms=["SCRAM-SHA-256"])
a.command("revokeRolesFromUser", "less", roles=["root"])
t.command("collMod", "ruled", validator={"n": {"$exists": True}})
t.dropped.drop()
s.kill()    # an upgrade in place of the kill does the same: whatever makes the next start read the log
s.more = more
s.start() or setup("no start as a member")
until(lambda: primary(s)) or setup("no primary")


def can(user, pw):
    try:
        pymongo.MongoClient("127.0.0.1", s.port, username=user, password=pw, directConnection=True).admin.command("ping")
        return True
    except pymongo.errors.OperationFailure:
        return False


back = [what for what, is_back in {
    "the dropped user": can("gone", "old"),
    "the old password": can("boss", "old") or not can("boss", "new"),
    "the revoked role": a.command("usersInfo", "less")["users"][0]["roles"] != [],
    "a collection without its rule": not t.ruled.options().get("validator"),
    "the dropped collection": "dropped" in t.list_collection_names()}.items() if is_back]
verdict(bool(back), "back again: " + ", ".join(back) if back else "all changes hold")
