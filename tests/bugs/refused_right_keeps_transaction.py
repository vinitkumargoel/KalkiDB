"""A statement that its sender has no right to is refused with 13, but must not end their transaction, on a replica set and through a router: MongoDB goes on and commits.
One whose session is killed is gone: its commit says so and nothing of it is kept."""
import base64
from lab import *

key = f"{HOME}/key"
with open(key, "w") as f:
    f.write(base64.b64encode(os.urandom(48)).decode())
os.chmod(key, 0o600)
bad = []


def boss(port):
    return pymongo.MongoClient("127.0.0.1", port, username="boss", password="pw", directConnection=True, serverSelectionTimeoutMS=20000)


def first(s, name, **more):
    s.ok({"replSetInitiate": {"_id": name, "members": [{"_id": 0, "host": f"127.0.0.1:{s.port}"}], **more}})
    if not until(lambda: s.run({"hello": 1}).get("isWritablePrimary"), 40):
        setup("no primary")


def look(where, port):
    b = boss(port)
    d = b.d
    d.c.insert_one({"_id": 1, "a": 1})
    d.z.insert_one({"_id": 1})
    d.command("createRole", "r", privileges=[{"resource": {"db": "d", "collection": "c"}, "actions": ["find", "update"]}], roles=[])
    d.command("createUser", "probe", pwd="pw", roles=["r"])
    c = pymongo.MongoClient("127.0.0.1", port, username="probe", password="pw", authSource="d", directConnection=True, retryWrites=False)
    up = lambda n: {"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$set": {"a": n}}}]}
    for name, q, refused in (("nothing", {"find": "c"}, None), ("an upsert", {"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$set": {"a": 8}}, "upsert": True}]}, 13),
                             ("a $lookup", {"aggregate": "c", "pipeline": [{"$lookup": {"from": "z", "pipeline": [], "as": "x"}}], "cursor": {}}, 13), ("an insert", {"insert": "c", "documents": [{"_id": 5}]}, 13)):
        d.c.update_one({"_id": 1}, {"$set": {"a": 1}})
        with c.start_session() as s:
            s.start_transaction()
            got = [c.d.command(x, session=s, check=False).get("code", "ok") for x in (up(7), q, {"find": "c"})]
            end = attempt(s.commit_transaction)
        a = d.c.find_one({"_id": 1})["a"]
        print(f"{where}, {name}: {got}, commit {end}, a = {a}")
        if got != ["ok", refused or "ok", "ok"] or end is not None or a != 7:
            bad.append(f"{where}: {name}")
    d.c.update_one({"_id": 1}, {"$set": {"a": 1}})
    with c.start_session() as s:
        s.start_transaction()
        c.d.command(up(7), session=s)
        b.admin.command("killAllSessions", [{"user": "probe", "db": "d"}])
        end = attempt(s.commit_transaction)
    a = d.c.find_one({"_id": 1})["a"]
    print(f"{where}, killed: commit {end}, a = {a}")
    if "251" not in str(end) or a != 1:
        bad.append(f"{where}: killed")


one = Server("--replSet", "one", "--keyFile", key)
first(one, "one")
one.ok({"createUser": "boss", "pwd": "pw", "roles": ["root"]})
look("replica set", one.port)

config = Server("--configsvr", "--replSet", "config", "--keyFile", key)
first(config, "config", configsvr=True)
shard = Server("--shardsvr", "--replSet", "s0", "--keyFile", key)
first(shard, "s0")
router = Server("--configdb", f"config/127.0.0.1:{config.port}", "--keyFile", key)
router.ok({"createUser": "boss", "pwd": "pw", "roles": ["root"]})
boss(router.port).admin.command("addShard", f"s0/127.0.0.1:{shard.port}")
look("router", router.port)
verdict(bool(bad), f"transactions after a refused statement: {bad}")
