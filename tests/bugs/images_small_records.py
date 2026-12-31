"""A small change to a large document writes little to the log, also where change streams or a repeated findAndModify may ask for all of
the document as it was before and after. Those answers must be right, with a base that is about to leave the oplog, and after a kill."""
import random
from lab import *

SIZE, EDITS = 200_000, 300
s = Server("--replSet", "rs0", "--oplogSize", "8")
initiate([s])
db = s.c.t
R = random.Random(5)


def files():
    return sum(e.stat().st_size for e in os.scandir(s.dir) if e.name.endswith(".seg"))


db.create_collection("a", changeStreamPreAndPostImages={"enabled": True})
now = {"_id": 1, "n": 0, "list": [{"t": f"line {i} " + "x" * 80} for i in range(SIZE // 100)]}
db.a.insert_one(now)
was, bad = bson.decode(bson.encode(now)), []
with db.a.watch(full_document="required", full_document_before_change="required", max_await_time_ms=500) as w:
    token = w.resume_token
    before = files()
    states, whole = [was], 0
    for i in range(EDITS):
        k, now = R.randrange(4) if i % 5 == 0 else R.randrange(3), bson.decode(bson.encode(now))
        now["n"] = i + 1
        at = R.randrange(len(now["list"]))
        if k == 0:
            now["list"][at]["t"] = f"new {i}" * R.randrange(1, 9)
            db.a.update_one({"_id": 1}, {"$set": {"n": i + 1, f"list.{at}.t": now["list"][at]["t"]}})
        elif k == 1:
            now["list"].append({"t": f"end {i}"})
            db.a.update_one({"_id": 1}, {"$inc": {"n": 1}, "$push": {"list": {"t": f"end {i}"}}})
        elif k == 2:
            now["list"][at].pop("t", None)
            db.a.update_one({"_id": 1}, [{"$set": {"n": i + 1}}, {"$replaceWith": {"$literal": now}}] if i % 2 else {"$inc": {"n": 1}, "$unset": {f"list.{at}.t": ""}})
        else:
            db.a.replace_one({"_id": 1}, now)
        whole += k == 3
        states.append(now)
    grew = files() - before

    def follow(w, first):
        for i in range(first, EDITS + 1):
            e = None
            for _ in range(20):
                if (e := w.try_next()) is not None:
                    break
            if e is None:
                return bad.append(f"no event {i}")
            if e["fullDocument"] != states[i] or e["fullDocumentBeforeChange"] != states[i - 1]:
                return bad.append(f"event {i} ({e['operationType']}) has other images")

    follow(w, 1)
# (a replacement brings all of the document, but not the one before it as well: less than half as much as before)
if grew > (whole * 1.3 + 10) * SIZE:
    bad.append(f"{EDITS} small changes to {SIZE} bytes took {grew} bytes")

# only small ones, for longer than the oplog is: the document that they were made to leaves it, and no image may be missing
db.b.insert_one({"_id": 1, "n": 0, "a": "a" * 50_000})
db.command("collMod", "b", changeStreamPreAndPostImages={"enabled": True})


def fill(i):
    db.fill.insert_one({"_id": i, "x": os.urandom(400_000)})
    db.fill.delete_one({"_id": i})
    if i % 4 == 0:
        time.sleep(.6)   # the cleaner comes by


for i in range(8):
    fill(i)
with db.b.watch(full_document="required", full_document_before_change="required", max_await_time_ms=500) as w:
    db.b.update_one({"_id": 1}, {"$inc": {"n": 1}})
    for i in range(8, 20):
        fill(i)
        db.b.update_one({"_id": 1}, {"$inc": {"n": 1}})
    time.sleep(1.5)
    mark = None
    for i in range(1, 14):
        e = next(x for x in iter(w.try_next, 0) if x)
        if (e["fullDocumentBeforeChange"]["n"], e["fullDocument"]["n"]) != (i - 1, i):
            bad.append(f"event {i} of the second collection has other images")
        if i == 9:
            mark = e["_id"]

# a findAndModify that comes twice (without a driver, which would send a session of its own)
one = lsid()


def modify(n, new):
    return s.ok({"findAndModify": "a", "query": {"_id": 1}, "update": {"$inc": {"n": 1000}}, "new": new, "txnNumber": Int64(n), "lsid": one}, "t")["value"]


for n in 1, 2:
    first, again = modify(n, n == 2), modify(n, n == 2)
    if first != again or first["n"] != EDITS + 1000 * (2 * n - 2):
        bad.append(f"findAndModify {n} gave {first['n']}, and {again['n']} when it was repeated")

s.kill()
if not s.start():
    verdict(True, "the server does not start again")
s._c = None
until(lambda: primary(s), 20)
with s.c.t.b.watch(full_document="required", full_document_before_change="required", max_await_time_ms=500, resume_after=mark) as w:
    for i in range(10, 14):
        e = next(x for x in iter(w.try_next, 0) if x)
        if (e["fullDocumentBeforeChange"]["n"], e["fullDocument"]["n"]) != (i - 1, i):
            bad.append(f"event {i} has other images after a kill")
again = modify(2, True)
if again != first:
    bad.append(f"findAndModify gave {first['n']}, and {again['n']} when it was repeated after a kill")
verdict(bad, f"{grew} bytes for {EDITS} changes; {bad[:4]}")
