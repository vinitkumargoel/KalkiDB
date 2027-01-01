"""The data of a member of a replica set that is started on its own, without --replSet: documents that were changed a little many times are whole there too, can be changed on, and are right when it is back in its set."""
import random
from lab import *

R, bad = random.Random(1), []


def changes(c, n):
    for _ in range(n):
        c.update_one({"_id": R.randrange(2000)}, R.choice([{"$inc": {"n": 1}}, {"$push": {"a": {"$each": [7], "$slice": -8}}}, {"$set": {"m": 2}}, {"$unset": {"m": 1}}]))


def look(s, when, want=None):
    c = s.c.app.kv
    v = attempt(lambda: s.c.app.command("validate", "kv", full=True)["valid"])
    got = attempt(lambda: {d["_id"]: d for d in c.find()})
    sums = attempt(lambda: list(c.aggregate([{"$group": {"_id": None, "n": {"$sum": "$n"}}}]))[0]["n"])
    right = isinstance(got, dict) and len(got) == 2000 and (want is None or got == want) and sums == sum(d["n"] for d in got.values())
    print("ok  " if v is True and right else "BUG ", f"{when}: valid {v}, documents {'right' if right else str(got)[:200]}")
    if not (v is True and right):
        bad.append(when)
    return got


for more in ((), ("--compress",)):
    name = " ".join(more) or "plain"
    s = Server("--replSet", "rs0", *more)
    initiate([s])
    s.c.app.kv.insert_many([{"_id": i, "s": "x" * 4000, "n": R.randrange(1000), "a": [1, 2, 3]} for i in range(2000)])
    changes(s.c.app.kv, 6000)
    want = look(s, f"{name}, in the set")
    own, member = more, s.more
    for turn in (1, 2):
        s.stop()
        s.more, s._c = own, None
        s.start() or setup("no start alone")
        want = look(s, f"{name}, alone {turn}", want) if turn == 1 or isinstance(want, dict) else None
        if not isinstance(want, dict):
            break
        r = attempt(changes, s.c.app.kv, 2000)
        if isinstance(r, str):
            bad.append(f"{name}: a change is refused: {r[:150]}")
        want = look(s, f"{name}, changed alone {turn}")
        if not isinstance(want, dict):
            break
        s.stop()
        s.more, s._c = member, None
        s.start() or setup("no start in the set")
        until(lambda: primary(s), 30) or setup("not primary again")
        want = look(s, f"{name}, back in the set {turn}", want)
    s.stop()
verdict(bool(bad), f"{bad}" if bad else "they are whole wherever it runs")
