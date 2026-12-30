"""An imported user must not come in under the inner id of another one: whoever may import users into one database would become the administrator, or a
member of the cluster, who may do everything."""
from lab import *
s = Server("--auth")
s.c.admin.command("createUser", "root", pwd="pw", roles=["root"])
login = lambda u, db: pymongo.MongoClient("127.0.0.1", s.port, username=u, password="pw", authSource=db, serverSelectionTimeoutMS=8000)
root = login("root", "admin")
root.app.command("createUser", "owner", pwd="pw", roles=["dbOwner"])
root.app.command("createUser", "pattern", pwd="pw", roles=[])
of = lambda name: root.admin["system.users"].find_one({"user": name})
took = []
for i, (whose, id) in enumerate({"root": of("root")["userId"], "nobody": Binary(b"\0" * 16, 4), "members": Binary(b"\xff" * 16, 4)}.items()):
    owner, name = login("owner", "app"), f"eve{i}"
    owner.app.tmp.drop()
    owner.app.tmp.insert_one({"_id": "app." + name, "user": name, "db": "app", "userId": id, "credentials": of("pattern")["credentials"], "roles": []})
    r = attempt(owner.admin.command, {"_mergeAuthzCollections": 1, "tempUsersCollection": "app.tmp", "db": "app", "drop": False})
    if isinstance(r, str):
        print(f"with the id of {whose}: {r}")
        continue
    if of(name)["userId"] == id:
        took.append(whose)
    if not isinstance(attempt(login(name, "app").admin.command, "getCmdLineOpts"), str):
        took.append(f"{whose} (and its rights)")
ids = [u["userId"] for u in root.admin["system.users"].find()]
verdict(took or len(ids) != len(set(ids)), f"imported with the id of: {took}")
