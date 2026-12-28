"""$graphLookup without an index sees what its transaction or snapshot sees, as $lookup does."""
from lab import *

s = replset(1)[0]
c = s.c
db = c.t
GRAPH = lambda coll: [{"$graphLookup": {"from": coll, "startWith": "$s", "connectFromField": "next", "connectToField": "k", "as": "r"}}, {"$project": {"r._id": 1, "r.v": 1}}]
bad = []
for index in (True, False):
    for n in ("c", "a", "new"):
        db[n].drop()
    db.a.insert_one({"_id": 1, "s": 1})
    db.c.insert_many([{"_id": 1, "k": 1, "v": "old"}, {"_id": 2, "k": 9, "v": "old"}])
    if index:
        db.c.create_index("k")

    def look(what, want, session, coll="c"):
        got = sorted((x["_id"], x.get("v")) for x in list(db.a.aggregate(GRAPH(coll), session=session))[0]["r"])
        print("ok " if got == want else "BUG", f"index={index} {what}: {got}")
        if got != want:
            bad.append(what)

    with c.start_session() as session:
        session.start_transaction()
        db.c.insert_one({"_id": 3, "k": 1, "v": "own"}, session=session)
        look("own insert", [(1, "old"), (3, "own")], session)
        db.c.update_one({"_id": 1}, {"$set": {"v": "own"}}, session=session)
        look("own update", [(1, "own"), (3, "own")], session)
        db.c.delete_one({"_id": 1}, session=session)
        look("own delete", [(3, "own")], session)
        db.new.insert_one({"_id": 5, "k": 1, "v": "n"}, session=session)
        look("own collection", [(5, "n")], session, "new")
        session.abort_transaction()
    with c.start_session(snapshot=True) as session:
        list(db.a.find(session=session))
        db.c.update_one({"_id": 1}, {"$set": {"v": "later"}})
        look("snapshot, updated after", [(1, "old")], session)
        db.c.delete_one({"_id": 1})
        look("snapshot, deleted after", [(1, "old")], session)
verdict(bool(bad), f"wrong: {bad}")
