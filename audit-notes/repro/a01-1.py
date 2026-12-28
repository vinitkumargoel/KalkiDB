from _c1 import *
server(31011, "--auth")
boss = pymongo.MongoClient("127.0.0.1", 31011, directConnection=True)
boss.admin.command("createUser", "boss", pwd="pw", roles=["root"])
boss = pymongo.MongoClient("127.0.0.1", 31011, username="boss", password="pw", directConnection=True)
boss.admin.command("createRole", "killer", privileges=[{"resource": {"db": "a", "collection": ""}, "actions": ["killAnyCursor"]}], roles=[])
boss.admin.command("createUser", "x", pwd="pw", roles=["readWriteAnyDatabase"])
boss.admin.command("createUser", "k", pwd="pw", roles=["killer"])
x = pymongo.MongoClient("127.0.0.1", 31011, username="x", password="pw", directConnection=True)
k = pymongo.MongoClient("127.0.0.1", 31011, username="k", password="pw", directConnection=True)
x.b.c.insert_many([{} for _ in range(10)])
def cursor(): return bson.Int64(x.b.command("find", "c", batchSize=1)["cursor"]["id"])
bad = 0
def kill(who, db, name):
    try: return who[db].command("killCursors", "c", cursors=[cursor()])["cursorsKilled"] != []
    except pymongo.errors.OperationFailure as e: return str(e)[:70]
for what, got, want in [("root", kill(boss, "b", "c"), lambda g: g is True), ("right on a, cursor of b", kill(k, "a", "c"), lambda g: g is not True)]:
    print("ok " if want(got) else "BUG", what, "->", got)
    bad |= not want(got)
sys.exit(bad)
