"""A unique key that others took and gave up after a transaction began is a write conflict for it (try again), not a duplicate key (final).
And an _id that is there is a duplicate at once, also while an open transaction has deleted it and put it back."""
from lab import *
a, = replset(1)
DUP, CONFLICT, bad = 11000, 112, []
a.ok({"createIndexes": "t", "indexes": [{"key": {"n": 1}, "name": "n_1", "unique": True}]}, "db")
a.ok({"insert": "seen", "documents": [{"_id": 1}]}, "db")
put = lambda k: lambda: a.ok({"insert": "t", "documents": [{"_id": k, "n": k}]}, "db")
drop = lambda k: lambda: a.ok({"delete": "t", "deletes": [{"q": {"_id": k}, "limit": 1}]}, "db")
number = lambda k, n: lambda: a.ok({"update": "t", "updates": [{"q": {"_id": k}, "u": {"$set": {"n": n}}}]}, "db")
# what is there at first, what others do then, and what an insert of the _id and one of the number must get
long = "x" * 3000   # keys of long _ids are cut
cases = [("came and went", False, lambda k: [put(k), drop(k)], CONFLICT, CONFLICT), ("came and went twice", False, lambda k: [put(k), drop(k)] * 2, CONFLICT, CONFLICT),
         ("went", True, lambda k: [drop(k)], DUP, DUP), ("went, came and went", True, lambda k: [drop(k), put(k), drop(k)], DUP, CONFLICT),
         ("went and came", True, lambda k: [drop(k), put(k)], DUP, CONFLICT), ("number taken and given up", False, lambda k: [put(k), number(k, "o" + k), drop(k)], CONFLICT, CONFLICT),
         ("number given up", True, lambda k: [number(k, "o" + k)], DUP, DUP), ("nothing", False, lambda k: [], None, None)]
for end in ("", long):
    for name, there, steps, *want in cases:
        for field, code in zip(("_id", "n"), want):
            if end and field == "n": continue
            k = f"{name} {field} {end}"
            if there: put(k)()
            s, w = lsid(), Wire(a.port)
            t = {"lsid": s, "txnNumber": Int64(1), "autocommit": False}
            w.ok({"find": "seen", "startTransaction": True, "readConcern": {"level": "snapshot"}, **t}, "db")
            for step in steps(k): step()
            r = w.run({"insert": "t", "documents": [{"_id": k, "n": "mine " + k} if field == "_id" else {"_id": "mine " + k, "n": k}], **t}, "db")
            got = r.get("code") or (r.get("writeErrors") or [{}])[0].get("code")
            print(f"{name}, {field}{', long' if end else ''}: {got}, wanted {code}")
            if got != code: bad.append(name)
            w.run({"abortTransaction": 1, **t}); w.close()
            drop(k)()
# an open transaction deletes a document and puts it back: another insert of its _id hears at once that it is there
put("back")()
s, w = lsid(), Wire(a.port)
t = {"lsid": s, "txnNumber": Int64(1), "autocommit": False}
w.ok({"delete": "t", "deletes": [{"q": {"_id": "back"}, "limit": 1}], "startTransaction": True, **t}, "db")
w.ok({"insert": "t", "documents": [{"_id": "back", "n": "back"}], **t}, "db")
r = a.run({"insert": "t", "documents": [{"_id": "back", "n": "else"}], "maxTimeMS": 3000}, "db")
got = r.get("code") or (r.get("writeErrors") or [{}])[0].get("code")
print(f"deleted and put back by an open transaction: {got}, wanted {DUP}")
if got != DUP: bad.append("put back")
verdict(bad, "wrong answers: " + ", ".join(bad))
