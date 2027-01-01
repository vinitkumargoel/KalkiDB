"""Whoever may write to the collections of users and roles, and nothing more, can't make himself an administrator with that."""
from guarded import *
from door_lab import check, done

with Guarded(shards=1) as c:
    alone = Server("--auth")
    alone.c.admin.command("createUser", "root", pwd="pw", roles=["root"])
    for where, server in (("a server", alone), ("a router", c.servers["router0"])):
        root = sign(server)
        mine = [{"resource": {"db": "admin", "collection": n}, "actions": ["find", "insert", "update", "remove"]} for n in ("system.users", "system.roles")]
        root.admin.command("createRole", "writer", privileges=mine, roles=[])
        root.admin.command("createUser", "low", pwd="pw", roles=["writer"])
        low = lambda: sign(server, "low").admin
        ways = {
            "update": lambda: low()["system.users"].update_one({"user": "low"}, {"$set": {"roles": [{"role": "root", "db": "admin"}]}}),
            "insert of a user": lambda: low()["system.users"].insert_one({"_id": "admin.more", "user": "more", "db": "admin", "credentials": {}, "roles": [{"role": "root", "db": "admin"}]}),
            "insert of a role": lambda: low()["system.roles"].insert_one({"_id": "admin.all", "role": "all", "db": "admin", "privileges": [{"resource": {"anyResource": True}, "actions": ["anyAction"]}], "roles": []}),
            "change of a role": lambda: low()["system.roles"].update_one({"role": "writer"}, {"$set": {"roles": [{"role": "root", "db": "admin"}]}}),
            "$merge": lambda: list(low().aggregate([{"$documents": [{"_id": "admin.low", "roles": [{"role": "root", "db": "admin"}]}]}, {"$merge": "system.users"}])),
        }
        for what, way in ways.items():
            print("    ", where, what, str(attempt(way))[:120])
        mightier = lambda: not isinstance(attempt(low().command, "createUser", "evil", pwd="pw", roles=["root"]), str)
        check(not mightier(), f"{where}: no more rights than before")
        names = {r["role"] for r in root.admin.command("rolesInfo", 1)["roles"]}
        users = {u["user"] for u in root.admin.command("usersInfo", 1)["users"]}
        check("all" not in names and "more" not in users, f"{where}: and no user or role that it made")
        check(not isinstance(attempt(root.admin.command, "grantRolesToUser", "low", roles=["read"]), str), f"{where}: an administrator still can")
done()
