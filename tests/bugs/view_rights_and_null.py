"""collMod with a viewOn of null asks for the same rights as without one: nobody makes a view show what they may not read."""
from lab import *

s = Server("--auth")
s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
t = pymongo.MongoClient("127.0.0.1", s.port, username="boss", password="pw", directConnection=True).t
t.pub.insert_one({"_id": 1})
t.secret.insert_one({"_id": 1, "pin": "HUSH"})
t.create_collection("v", viewOn="pub", pipeline=[])
t.command("createRole", "r", privileges=[{"resource": {"db": "t", "collection": "pub"}, "actions": ["find"]}, {"resource": {"db": "t", "collection": "v"}, "actions": ["find", "collMod"]}], roles=[])
t.command("createUser", "eve", pwd="pw", roles=["r"])
e = pymongo.MongoClient("127.0.0.1", s.port, username="eve", password="pw", authSource="t", directConnection=True).t
bad = []
for view in ("pub", None):
    for stage in ({"$lookup": {"from": "secret", "pipeline": [], "as": "x"}}, {"$unionWith": "secret"}, {"$graphLookup": {"from": "secret", "startWith": "$_id", "connectFromField": "_id", "connectToField": "_id", "as": "x"}}):
        r = attempt(lambda: e.command("collMod", "v", viewOn=view, pipeline=[stage]))
        if not isinstance(r, str) or "HUSH" in str(attempt(lambda: list(e.v.find()))):
            bad.append(f"viewOn {view}, {next(iter(stage))}: {r}"[:150])
if isinstance(r := attempt(lambda: e.command("collMod", "v", viewOn="pub", pipeline=[{"$match": {"_id": 1}}])), str):
    bad.append(f"what they may is refused: {r}")
verdict(bool(bad), "; ".join(bad) or "refused")
