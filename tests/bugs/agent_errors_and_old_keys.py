"""What an agent may not see is in no error message either, not behind a view, nor under a name with a dot; what was asked for with a key that has been replaced can't be approved any more, and no change brings the approver's roles to where the agent reads."""
from door_lab import *

L = Doors()
db = L.c.shop
db.u.insert_one({"_id": 1, "name": "ann", "ssn": "HUSH-1", "card": {"number": "HUSH-2"}, "card.number": "HUSH-3", "o": {"x": 1}})
db.command("create", "noSsn", viewOn="u", pipeline=[{"$unset": ["ssn", "card"]}])
db.command("create", "pub", viewOn="u", pipeline=[{"$project": {"name": 1}}])
db.command("createRole", "views", privileges=[{"resource": {"db": "shop", "collection": c}, "actions": ["find"]} for c in ("noSsn", "pub")], roles=[])
db.command("createUser", "low", pwd="pw", roles=["views"])
low = pymongo.MongoClient("127.0.0.1", L.s.port, username="low", password="pw", authSource="shop", directConnection=True).shop
hides = L.agent({"db": "shop", "coll": "u", "hide": ["ssn", "card.number"]})
views = L.agent({"db": "shop", "coll": "noSsn"}, {"db": "shop", "coll": "pub"})
count, group = {"$count": "c"}, {"$group": {"_id": 1, "n": {"$sum": 1}}}
firsts = [{"$replaceWith": ["$$ROOT"]}, {"$set": {"z": {"$toInt": "$ssn"}}}, {"$set": {"z": {"$toDate": "$ssn"}}}]
for p in [[f, last] for f in firsts for last in (count, group)] + [[{"$facet": {"a": [f, count]}}] for f in firsts]:
    short = json.dumps(p)[:70]
    check("HUSH" not in hides.call("aggregate", database="shop", collection="u", pipeline=p)[0], f"hidden fields are in no error of {short}")
    for v in ("pub", "noSsn"):
        said = views.call("aggregate", database="shop", collection=v, pipeline=p)[0]
        check("HUSH-1" not in said, f"nor for an agent behind {v}")
        check("HUSH-1" not in str(attempt(lambda: list(low[v].aggregate(p)))), f"nor for a user behind {v}")
check("HUSH" not in hides.call("find", database="shop", collection="u")[0], "a field with a dot in its name is hidden as well")

db.w.insert_many([{"_id": i} for i in range(3)])
a = L.agent({"db": "shop", "coll": "w", "may": {"insert": "ask", "update": "ask", "delete": "ask"}})
import re


def asked(tool, **more):
    said, wrong = a.call(tool, database="shop", collection="w", **more)
    return None if wrong else (re.search(r"number is ([0-9a-f]{16})\b", said) or [None, None])[1]


decide = lambda n: L.web.ask("agents", {"do": "approve", "write": n})
n = asked("update_documents", filter={"_id": 1}, update=[{"$set": {"who": "$$USER_ROLES"}}])
if n:
    print(decide(n))
check("boss" not in str(list(db.w.find())), "no approval writes who approved where the agent reads")
n = asked("delete_documents", filter={"_id": 2})
if not n:
    setup("the agent can ask for nothing")
L.manage("agents", "key", id=a.id)
r = decide(n)
check(r["ok"] != 1 and db.w.count_documents({}) == 3, f"what was asked for with the old key can't be approved: {r}")
done()
