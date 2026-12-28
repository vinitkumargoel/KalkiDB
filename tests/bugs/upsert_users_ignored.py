"""An upsert on admin.system.users or system.roles must write the document or say that it does not."""
from lab import *

s = Server()
a = s.c.admin
a.command("createUser", "a", pwd="pw", roles=["root"])
u = a["system.users"].find_one()
u.update(_id="admin.b", user="b")
del u["userId"]
bad = []
for coll, doc in (("system.users", u), ("system.roles", {"_id": "admin.r", "role": "r", "db": "admin", "privileges": [], "roles": []})):
    r = attempt(a.command, "update", coll, updates=[{"q": {"_id": doc["_id"]}, "u": doc, "upsert": True}])
    print(coll, r)
    if not isinstance(r, str) and not r.get("writeErrors") and not a[coll].find_one({"_id": doc["_id"]}):
        bad.append(coll)
# without upsert, and an upsert that matches, work as before
a.command("update", "system.users", updates=[{"q": {"_id": "admin.none"}, "u": {"$set": {"customData": {}}}}])
r = a.command("update", "system.users", updates=[{"q": {"_id": "admin.a"}, "u": {"$set": {"customData": {"x": 1}}}, "upsert": True}])
if r["n"] != 1 or r["nModified"] != 1:
    setup(f"an upsert that matches: {r}")
verdict(bool(bad), f"nothing was written and no error: {bad}" if bad else "upsert is not passed over")
