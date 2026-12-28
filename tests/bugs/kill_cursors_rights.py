"""killAnyCursor counts on the cluster or on the cursor's own namespace, never on the namespace that killCursors merely names."""
from lab import *

s = Server("--auth")
s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])


def client(user):
    return pymongo.MongoClient("127.0.0.1", s.port, username=user, password="pw", directConnection=True)


boss = client("boss")
boss.admin.command("createRole", "killer", privileges=[{"resource": {"db": "a", "collection": ""}, "actions": ["killAnyCursor"]}], roles=[])
boss.admin.command("createUser", "x", pwd="pw", roles=["readWriteAnyDatabase"])
boss.admin.command("createUser", "k", pwd="pw", roles=["killer"])
x, k = client("x"), client("k")
x.a.c.insert_many([{} for _ in range(10)])
x.b.c.insert_many([{} for _ in range(10)])


def cursor(db):
    return Int64(x[db].command("find", "c", batchSize=1)["cursor"]["id"])


def kill(who, named, of):
    try:
        return who[named].command("killCursors", "c", cursors=[cursor(of)])["cursorsKilled"] != []
    except pymongo.errors.OperationFailure as e:
        return str(e)[:100]


bad = []
for what, who, named, of, may in [("root, right on the cluster", boss, "b", "b", True), ("right on a, its own cursor", k, "a", "a", True),
                                  ("right on a, names b for a cursor of a", k, "b", "a", True), ("right on a, names a for a cursor of b", k, "a", "b", False),
                                  ("the owner", x, "b", "b", True)]:
    got = kill(who, named, of)
    if (got is True) != may:
        bad.append(f"{what} -> {got}")
verdict(bool(bad), "; ".join(bad) or "as MongoDB has it")
