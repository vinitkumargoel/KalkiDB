"""$graphLookup on an unindexed connectToField ignores the transaction or snapshot view."""
import subprocess, sys, tempfile, shutil, time, pymongo
from bson import SON


def start(port, *more):
    d = tempfile.mkdtemp(prefix="c7-", dir="/tmp")
    p = subprocess.Popen([sys.argv[1], "--dbpath", d, "--port", str(port), "--dashboard", "off", *more], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    c = pymongo.MongoClient("127.0.0.1", port, directConnection=True, serverSelectionTimeoutMS=15000, socketTimeoutMS=50000)
    if "--replSet" in more:
        try:
            c.admin.command("replSetInitiate", {"_id": "rs0", "members": [{"_id": 0, "host": f"127.0.0.1:{port}"}]})
        except pymongo.errors.OperationFailure as e:
            print("initiate:", e)
        for _ in range(100):
            if c.admin.command("hello").get("isWritablePrimary"):
                break
            time.sleep(0.1)
        c = pymongo.MongoClient("127.0.0.1", port, directConnection=True, socketTimeoutMS=50000)
    c.admin.command("ping")

    def stop():
        p.kill()
        p.wait()
        shutil.rmtree(d, True)
    return c, stop


c, stop = start(31601, "--replSet", "rs0")
bad = []
try:
    db = c.t
    G = lambda coll="c": [{"$graphLookup": {"from": coll, "startWith": "$s", "connectFromField": "next", "connectToField": "k", "as": "r"}}, {"$project": {"r._id": 1, "r.v": 1}}]
    L = lambda coll="c": [{"$lookup": {"from": coll, "localField": "s", "foreignField": "k", "as": "r"}}, {"$project": {"r._id": 1, "r.v": 1}}]
    key = lambda r: sorted((x["_id"], x.get("v")) for x in r[0]["r"])
    for index in (True, False):
        for n in ("c", "a", "new"):
            db[n].drop()
        db.a.insert_one({"_id": 1, "s": 1})
        db.c.insert_many([{"_id": 1, "k": 1, "v": "old"}, {"_id": 2, "k": 9, "v": "old"}])
        if index:
            db.c.create_index("k")

        def look(what, want, s, coll="c"):
            g, l = key(list(db.a.aggregate(G(coll), session=s))), key(list(db.a.aggregate(L(coll), session=s)))
            print(f"index={index} {what}: graphLookup {g} lookup {l} want {want}")
            if g != want:
                bad.append((index, what))

        with c.start_session() as s:
            s.start_transaction()
            db.c.insert_one({"_id": 3, "k": 1, "v": "own"}, session=s)
            look("own insert", [(1, "old"), (3, "own")], s)
            db.c.update_one({"_id": 1}, {"$set": {"v": "own"}}, session=s)
            look("own update", [(1, "own"), (3, "own")], s)
            db.c.delete_one({"_id": 1}, session=s)
            look("own delete", [(3, "own")], s)
            db.new.insert_one({"_id": 5, "k": 1, "v": "n"}, session=s)
            look("own collection", [(5, "n")], s, "new")
            s.abort_transaction()
        with c.start_session(snapshot=True) as s:
            list(db.a.find(session=s))
            db.c.update_one({"_id": 1}, {"$set": {"v": "later"}})
            look("snapshot, updated after", [(1, "old")], s)
            db.c.delete_one({"_id": 1})
            look("snapshot, deleted after", [(1, "old")], s)
finally:
    stop()
print("wrong:", bad)
sys.exit(1 if bad else 0)
