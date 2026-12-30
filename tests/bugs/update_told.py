"""A change stream says what the operators of an update did, also when a value came out the same, an array filter took items that
stayed as they were, or a pipeline left the _id out."""
from lab import *

s = replset(1)[0]
db = s.c.t
NAN = float("nan")
big = "x" * 200
N = [{"k": 1, "s": [{"v": 5}]}, {"k": 1, "s": [{"v": 9}]}]
CASES = {
    "a filter took two items and changed one": ({"l": [{"e": 1, "n": 1}, {"e": 1, "n": 2}]}, {"$set": {"l.$[x].n": 2}}, [{"x.e": 1}], {"l.0": {"e": 1, "n": 2}}, []),
    "a filter took one item": ({"l": [{"e": 1, "n": 1}, {"e": 2, "n": 2}]}, {"$set": {"l.$[x].n": 2}}, [{"x.e": 1}], {"l.0.n": 2}, []),
    "an outer filter took two items": ({"n": N}, {"$set": {"n.$[x].s.$[].v": 9}}, [{"x.k": 1}], {"n.0": {"k": 1, "s": [{"v": 9}]}}, []),
    "a $push whose $slice leaves the array the same": ({"l": [3, 2, 1]}, {"$push": {"l": {"$each": [0], "$slice": 3}}}, None, {"l": [3, 2, 1]}, []),
    "a $push whose $slice cuts new items": ({"l": [1]}, {"$push": {"l": {"$each": [2, 3], "$slice": 2}}}, None, {"l": [1, 2]}, []),
    "a $rename onto an equal value": ({"a": [], "b": []}, {"$rename": {"a": "b"}}, None, {"b": []}, ["a"]),
    "a $rename and an $unset": ({"m": 1, "n": 1}, {"$unset": {"n": 1}, "$rename": {"m": "zz"}}, None, {"zz": 1}, ["n", "m"]),
    "an $unset of an item that is null": ({"l": [None, 2]}, {"$unset": {"l.0": 1}}, None, {"l.0": None}, []),
    "a pipeline that leaves the _id out": ({"z": 1, "big": big}, [{"$unset": "_id"}, {"$set": {"z": 2}}], None, {"z": 2}, ["_id"]),
}
db.create_collection("a")
wrong = []
with db.a.watch(max_await_time_ms=300) as w:
    for i, (name, (doc, u, filters, updated, removed)) in enumerate(CASES.items()):
        db.a.insert_one({"_id": i, **doc})
        db.a.update_one({"_id": i}, u, array_filters=filters)
        db.a.insert_one({"_id": f"end {i}"})
        said = []
        while (e := w.next())["documentKey"]["_id"] != f"end {i}":
            if e["operationType"] != "insert":
                d = e.get("updateDescription", {})
                said.append((e["operationType"], d.get("updatedFields"), d.get("removedFields")))
        if said != [("update", updated, removed)]:
            wrong.append(f"{name}: {said}")
# what the log holds of it can be applied again, and the document keeps its _id
db.b.insert_one({"_id": 1, "a": 1, "b": 2})
s.c.admin.command("applyOps", [{"op": "u", "ns": "t.b", "o2": {"_id": 1}, "o": {"$v": 2, "diff": {"d": {"_id": False, "a": False}}}}])
if (kept := list(db.b.find())) != [{"_id": 1, "b": 2}]:
    wrong.append(f"applied again: {kept}")
verdict(wrong, "\n".join(wrong) or "every event says what was done")
