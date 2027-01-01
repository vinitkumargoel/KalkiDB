"""What an upsert takes over from the filter are the fields that were asked for, not those of a simplified filter."""
from lab import *

s = Server()
c = s.c.t.c
bad = []


def up(q, want, u={"$set": {"z": 1}}):
    c.drop()
    said = attempt(c.update_one, q, u, upsert=True)
    got = c.find_one()
    print(q, got, "" if isinstance(said, pymongo.results.UpdateResult) else said)
    if want(got):
        return
    bad.append(f"{q}: {got}")


up({"_id": 7, "status": "new", "$nor": [{"status": "new"}]}, lambda d: d == {"_id": 7, "status": "new", "z": 1})
up({"_id": 7, "$or": [{"a": 1, "$nor": [{"a": 1}]}, {"b": 2}]}, lambda d: d == {"_id": 7, "z": 1})
up({"$nor": [{"l": {"$ne": 2}}]}, lambda d: "l" not in d)
c.drop()
c.insert_one({"_id": 1, "l": [4]})
said = attempt(c.update_one, {"_id": 1}, {"$set": {"l.00": 9, "l.0": 1}})
got = c.find_one()
print(got, said)
if got["l"] not in ([4], [9], [1]) or got != {"_id": 1, "l": got["l"]}:
    bad.append(f"l.00 and l.0: {got}")
verdict(bool(bad), "; ".join(bad)[:400] if bad else "as with MongoDB")
