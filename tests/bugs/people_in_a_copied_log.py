"""A log that is copied from another server with applyOps brings its changes of users and roles along: they are made, changed and deleted here too, with the rights that it takes."""
from guarded import *
from door_lab import check, done

s = Server("--auth")
s.c.admin.command("createUser", "root", pwd="pw", roles=["root"])
root = sign(s)
enter = lambda name, pwd="pw": attempt(pymongo.MongoClient("127.0.0.1", s.port, username=name, password=pwd, authSource="desk", directConnection=True).desk.t.find_one)
users = lambda: {u["user"]: u for u in root.desk.command("usersInfo", showCustomData=True)["users"]}
apply = lambda *ops, by=root: attempt(by.admin.command, "applyOps", [{"ns": "admin.system.users", **o} for o in ops])
other = Binary(uuid.uuid4().bytes, 4)   # the UUID that the collection has where the log comes from

for n in ("ann", "bob", "eve"):
    root.desk.command("createUser", n, pwd="pw", roles=["readWrite"], customData={"n": 1})
stored = {u["_id"]: u for u in root.admin["system.users"].find()}
check(enter("ann") is None, "ann can sign in")
r = apply({"op": "d", "o": {"_id": "desk.ann"}})
check(r.get("applied") == 1 and "ann" not in users() and isinstance(enter("ann"), str), f"deleted in the log, deleted here: {r}")
r = apply({"op": "d", "o": {"_id": "desk.bob"}, "ui": other})
check("bob" not in users() and isinstance(enter("bob"), str), f"also where the log tells the collection's UUID: {r}")
check(apply({"op": "d", "o": {"_id": "desk.bob"}}).get("ok") == 1, "and once more changes nothing")

r = apply({"op": "i", "o": stored["desk.ann"]})
check("ann" in users() and enter("ann") is None, f"made in the log, made here, with the password: {r}")
r = apply({"op": "u", "o": {"$v": 2, "diff": {"u": {"customData": {"n": 2}, "roles": [{"role": "read", "db": "desk"}]}}}, "o2": {"_id": "desk.ann"}})
ann = users()["ann"]
check(ann["customData"] == {"n": 2} and [x["role"] for x in ann["roles"]] == ["read"] and enter("ann") is None, f"changed by a difference: {r}")
r = apply({"op": "i", "o": {**stored["desk.ann"], "customData": {"n": 3}}})
check(users()["ann"]["customData"] == {"n": 3}, f"what is made again takes the place of the old one: {r}")
r = apply({"op": "u", "o": {"$v": 2, "diff": {"u": {"customData": {}}}}, "o2": {"_id": "desk.nobody"}})
check(isinstance(r, str), f"a change of a user who is not there is an error: {r}")
r = attempt(root.admin.command, "applyOps", [{"op": "c", "ns": "admin.$cmd", "o": {"applyOps": [{"op": "d", "ns": "admin.system.users", "o": {"_id": "desk.ann"}}]}}])
check("ann" not in users(), f"the same inside of another entry: {r}")

# (root may not write to the collection of roles, as in MongoDB: it takes the role that mongorestore needs to go through a log)
root.admin.command("createRole", "all", privileges=[{"resource": {"anyResource": True}, "actions": ["anyAction"]}], roles=[])
root.admin.command("createUser", "restores", pwd="pw", roles=["all", "root"])
restores = sign(s, "restores")
roles = lambda: {x["role"] for x in root.desk.command("rolesInfo", 1)["roles"]}
role = {"_id": "desk.clerk", "role": "clerk", "db": "desk", "privileges": [], "roles": [{"role": "read", "db": "desk"}]}
r = apply({"op": "i", "ns": "admin.system.roles", "o": role}, by=restores)
check(roles() == {"clerk"}, f"a role is made: {r}")
r = apply({"op": "d", "ns": "admin.system.roles", "o": {"_id": "desk.clerk"}}, by=restores)
check(roles() == set(), f"and deleted: {r}")

mine = [{"resource": {"db": "admin", "collection": "system.users"}, "actions": ["find", "insert", "update", "remove"]}, {"resource": {"cluster": True}, "actions": ["applyOps"]}]
root.admin.command("createRole", "copier", privileges=mine, roles=[])
root.admin.command("createUser", "low", pwd="pw", roles=["copier"])
low = sign(s, "low")
r = [apply({"op": "d", "o": {"_id": "desk.eve"}}, by=low), apply({"op": "i", "o": {**stored["desk.ann"], "roles": [{"role": "root", "db": "admin"}]}}, by=low),
     apply({"op": "u", "o": {"$v": 2, "diff": {"u": {"roles": [{"role": "root", "db": "admin"}]}}}, "o2": {"_id": "admin.low"}}, by=low)]
check(all(isinstance(x, str) for x in r) and set(users()) == {"eve"}, f"it takes the rights that the commands for users take: {[str(x)[:90] for x in r]}")
done()
