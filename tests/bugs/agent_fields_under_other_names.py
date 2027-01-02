"""What is hidden from an agent in a collection stays hidden when the documents come to another name: by a rename, a copy, `$out`, `$merge` or mapReduce."""
from door_lab import *

L = Doors()
S = "HIDDEN-VALUE"
t = L.c.shop
t.u.insert_many([{"_id": i, "n": i, "ssn": f"{S}-{i}", "card": {"number": f"{S}-{i}", "brand": "v"}} for i in range(20)])
t.closed.insert_one({"_id": 1, "v": S})
t.other.insert_one({"_id": 1, "v": "open"})
one = L.agent({"db": "shop"}, {"db": "shop", "coll": "u", "hide": ["ssn", "card.number"]})


def sees(coll):
    text, _ = one.call("find", database="shop", collection=coll, limit=50)[:2]
    return str(text)


check(S not in sees("u") and "brand" in sees("u"), "an agent reads a collection without the hidden fields")
check("open" in sees("other"), "and others whole")
for what, name, f in [
    ("$out", "by_out", lambda: list(t.u.aggregate([{"$match": {"n": {"$lt": 5}}}, {"$out": "by_out"}]))),
    ("$merge", "by_merge", lambda: list(t.u.aggregate([{"$merge": {"into": "by_merge"}}]))),
    ("$out of a join", "by_join", lambda: list(t.other.aggregate([{"$lookup": {"from": "u", "pipeline": [], "as": "ssn"}}, {"$unwind": "$ssn"}, {"$replaceWith": "$ssn"}, {"$out": "by_join"}]))),
    ("cloneCollectionAsCapped", "by_clone", lambda: t.command("cloneCollectionAsCapped", "u", toCollection="by_clone", size=10**6)),
    ("a rename", "by_name", lambda: t.u.rename("by_name")),
]:
    r = attempt(f)
    check(not isinstance(r, str) and t[name].count_documents({}) > 0, f"{what} works")
    check(S not in sees(name), f"after {what} the fields are still hidden")
t.plain.insert_one({"_id": 1, "v": "open"})
t.plain.rename("plainer")
check("open" in sees("plainer"), "a collection without hidden fields is as open under its new name")
done()
