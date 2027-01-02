"""An expression that takes long for one document holds nobody up, in whatever command it stands: reads with any option, filters and pipelines of changes, what findAndModify shows, $merge and explain. And what they find and change is right."""
from lab import *

s = Server()
db = s.c.t
LONG = 6_000_000
def slow(n=LONG, gives=0):
    """Goes round n times, and gives a number."""
    return {"$reduce": {"input": {"$range": [0, n // 1000]}, "initialValue": gives, "in": {"$add": ["$$value", {"$multiply": [0, {"$reduce": {"input": {"$range": [0, 1000]}, "initialValue": 0, "in": {"$add": ["$$value", "$$this"]}}}]}]}}}
TRUE, FEW = {"$expr": {"$eq": [slow(), 0]}}, {"$expr": {"$eq": [slow(1000), 0]}}


def fill():
    db.c.drop()
    db.c.insert_many([{"_id": i, "k": i % 10, "a": [i, i + 1], "n": 0} for i in range(3)] + [{"_id": 99, "other": 1, "k": -1}])
    db.c.create_index("k")


bad = []
def held_up(what, f, wants=None):
    """Runs f beside somebody who writes and reads, and says how long these waited at most."""
    fill()
    end, worst = threading.Event(), {"write": 0, "read": 0}
    def others():
        c = s.client().t.c
        while not end.is_set():
            for k, g in ("write", lambda: c.update_one({"_id": 99}, {"$inc": {"z": 1}})), ("read", lambda: c.find_one({"_id": 99})):
                t = time.time()
                g()
                worst[k] = max(worst[k], time.time() - t)
            time.sleep(.005)
    w = threading.Thread(target=others)
    w.start()
    time.sleep(.05)
    t = time.time()
    try:
        got = f()
    except pymongo.errors.PyMongoError as e:
        got = str(e)[:150]
    took = time.time() - t
    end.set()
    w.join()
    right = wants is None or got == wants
    fine = right and max(worst.values()) < max(.25, took / 4)
    print("ok  " if fine else "BUG ", f"{what}: {took:.2f} s, a write waited {worst['write']:.2f} s, a read {worst['read']:.2f} s", "" if right else f"gave {got!r}, not {wants!r}")
    if took < .4:
        print("     (too short to tell)")
    if not fine:
        bad.append(what)


ids = lambda r: sorted(d["_id"] for d in r["cursor"]["firstBatch"])
q = {"k": {"$gte": 0}, **TRUE}
held_up("find", lambda: ids(db.command("find", "c", filter=q)), [0, 1, 2])
held_up("find with record ids", lambda: [(d["_id"], "$recordId" in d) for d in db.command("find", "c", filter=q, showRecordId=True)["cursor"]["firstBatch"]], [(0, True), (1, True), (2, True)])
held_up("find of keys", lambda: db.command("find", "c", filter=q, returnKey=True, hint={"k": 1})["cursor"]["firstBatch"], [{"k": 0}, {"k": 1}, {"k": 2}])
held_up("find with limits", lambda: ids(db.command("find", "c", filter=TRUE, min={"k": 1}, max={"k": 3}, hint={"k": 1})), [1, 2])
held_up("find with an order", lambda: [d["_id"] for d in db.command("find", "c", filter=q, sort={"n": 1, "_id": -1}, skip=1, limit=1)["cursor"]["firstBatch"]], [1])
held_up("find with a slow projection and record ids", lambda: [d["x"] for d in db.command("find", "c", filter={"k": 1}, projection={"x": slow(gives=7)}, showRecordId=True)["cursor"]["firstBatch"]], [7])
held_up("find in small batches", lambda: [d["_id"] for d in db.c.find(q, show_record_id=True).sort("_id", 1).batch_size(1)], [0, 1, 2])
held_up("count", lambda: db.command("count", "c", query=q)["n"], 3)
held_up("explain", lambda: db.command("explain", {"find": "c", "filter": q, "showRecordId": True}, verbosity="executionStats")["executionStats"]["nReturned"], 3)
held_up("explain of an update", lambda: db.command("explain", {"update": "c", "updates": [{"q": q, "u": {"$set": {"x": 1}}, "multi": True}]}, verbosity="executionStats")["ok"], 1)
many = lambda r: (r.matched_count, r.modified_count)
held_up("update by _id", lambda: many(db.c.update_one({"_id": 1}, [{"$set": {"x": slow(gives=7)}}])), (1, 1))
if db.c.find_one({"_id": 1}).get("x") != 7: bad.append("the update is there")
held_up("update by _id and a slow filter", lambda: many(db.c.update_one({"_id": 1, **TRUE}, {"$inc": {"n": 1}})), (1, 1))
held_up("update of the first", lambda: many(db.c.update_one(q, {"$inc": {"n": 1}})), (1, 1))
held_up("update of many", lambda: many(db.c.update_many({"k": {"$gte": 0}}, [{"$set": {"x": slow(gives=7)}}])), (3, 3))
held_up("update of many by a slow filter", lambda: many(db.c.update_many(q, {"$inc": {"n": 1}})), (3, 3))
held_up("update by a script", lambda: many(db.c.update_one({"$where": "for (let i = 0; i < 3e6; i++); return this._id == 1"}, {"$inc": {"n": 1}})), (1, 1))
held_up("upsert by a script", lambda: str(db.c.update_one({"$where": "for (let i = 0; i < 3e6; i++); return false"}, {"$set": {"_id": "new"}}, upsert=True).upserted_id), "new")
held_up("delete of one", lambda: db.c.delete_one(q).deleted_count, 1)
held_up("delete of many", lambda: db.c.delete_many(q).deleted_count, 3)
held_up("findAndModify", lambda: db.command("findAndModify", "c", query={"_id": 1}, update=[{"$set": {"x": slow(gives=7)}}], new=True)["value"]["x"], 7)
held_up("findAndModify that shows", lambda: db.command("findAndModify", "c", query={"_id": 1}, update={"$inc": {"n": 1}}, fields={"x": slow(gives=7)}, new=True)["value"], {"_id": 1, "x": 7})
held_up("findAndModify that shows the old one", lambda: db.command("findAndModify", "c", query={"_id": 1}, update={"$inc": {"n": 1}}, fields={"n": 1, "x": slow(gives=7)})["value"], {"_id": 1, "n": 0, "x": 7})
held_up("findAndModify that removes", lambda: db.command("findAndModify", "c", query={"_id": 1}, remove=True, fields={"x": slow(gives=7)})["value"], {"_id": 1, "x": 7})
held_up("$merge", lambda: (list(db.c.aggregate([{"$match": {"_id": {"$lt": 3}}}, {"$project": {"y": "$k"}}, {"$merge": {"into": "c", "whenMatched": [{"$set": {"x": slow(gives=7), "y": "$$new.y"}}]}}])), sorted((d["_id"], d["x"], d["y"]) for d in db.c.find({"x": {"$exists": True}}))), ([], [(0, 7, 0), (1, 7, 1), (2, 7, 2)]))
held_up("$graphLookup", lambda: [len(d["r"]) for d in db.c.aggregate([{"$match": {"_id": 0}}, {"$graphLookup": {"from": "c", "startWith": "$k", "connectFromField": "none", "connectToField": "k", "as": "r", "restrictSearchWithMatch": TRUE}}])], [1])

# large documents, and operators that each go through all of one
big = list(range(300_000, 0, -1))
sorts = {f"s{i}": {"$sortArray": {"input": "$a", "sortBy": 1 if i % 2 else -1}} for i in range(40)}
def large(f):
    def g():
        db.c.insert_one({"_id": 5, "a": big})
        return f()
    return g
held_up("sorts in an update", large(lambda: many(db.c.update_one({"_id": 5}, [{"$set": sorts}, {"$project": {"ok": {"$first": "$s1"}}}]))), (1, 1))

# while others keep changing what is changed
fill()
db.c.delete_one({"_id": 99})
end = threading.Event()
def hurry(i):
    c, n = s.client().t.c, 0
    while not end.is_set():
        c.update_one({"_id": i}, {"$inc": {"n": 1}})
        n += 1
    counts[i] = n
counts = {}
ts = [threading.Thread(target=hurry, args=(i,)) for i in range(3)]
[t.start() for t in ts]
mine = {"one": 0, "many": 0, "modify": 0}
add = lambda f: [{"$set": {f: {"$add": [{"$ifNull": ["$" + f, 0]}, 1, slow(200_000)]}}}]
for _ in range(15):
    mine["one"] += db.c.update_one({"_id": 1, **FEW}, add("one")).modified_count
    mine["many"] += db.c.update_many(FEW, add("many")).modified_count
    mine["modify"] += db.command("findAndModify", "c", query={"_id": 1}, update=add("modify"))["lastErrorObject"]["n"]
end.set()
[t.join() for t in ts]
now = list(db.c.find())
got = {k: sum(d.get(k, 0) for d in now) for k in mine}
if got != mine or mine != {"one": 15, "many": 45, "modify": 15} or {d["_id"]: d["n"] for d in now} != counts:
    bad.append(f"changes beside others: {got} are there, {mine} were confirmed, {[d['n'] for d in now]} and {counts}")
end.clear()
ts = [threading.Thread(target=hurry, args=(i,)) for i in range(3)]
[t.start() for t in ts]
n = db.c.delete_many(FEW).deleted_count
end.set()
[t.join() for t in ts]
if n != 3 or db.c.count_documents({}):
    bad.append(f"{n} of 3 documents deleted that others keep changing")
verdict(bool(bad), "; ".join(bad) if bad else "nobody waits, and all is right")
