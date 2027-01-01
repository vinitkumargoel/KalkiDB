"""Only documents that are in a partial index with an expiry go: who is in it is decided under the index's collation. And a command that was refused before it ran is not noted with a made-up duration."""
import datetime
from lab import *

s = Server("--setParameter", "ttlMonitorSleepSecs=1")
t, old, ci = s.c.t, datetime.datetime(2020, 1, 1), {"locale": "en", "strength": 2}
below, same = {"s": {"$lt": "b"}}, {"s": "exp"}
t.a.create_index("d", expireAfterSeconds=0, partialFilterExpression=below, collation=ci)
t.create_collection("b", collation=ci)
t.b.create_index("d", expireAfterSeconds=0, partialFilterExpression=below)
t.c.create_index("d", expireAfterSeconds=0, partialFilterExpression=same, collation=ci)
t.create_collection("e", collation=ci)
t.e.create_index("d", expireAfterSeconds=0, partialFilterExpression=same, collation={"locale": "simple"})
t.z.create_index("d", expireAfterSeconds=0)
for n in "abcez":
    t[n].insert_many([{"_id": i, "s": v, "d": old} for i, v in enumerate(["a", "A", "B", "Z", "exp", "EXP"])])
if not until(lambda: t.z.count_documents({}) == 0, 90):
    setup("nothing expires")
time.sleep(2)
bad = []
for n, left in (("a", ["B", "EXP", "Z", "exp"]), ("b", ["B", "EXP", "Z", "exp"]), ("c", ["A", "B", "Z", "a"]), ("e", ["A", "B", "EXP", "Z", "a"])):
    got = sorted(d["s"] for d in t[n].find({}, collation={"locale": "simple"}))
    if got != left:
        bad.append(f"{n}: {got} are left, not {left}")
s.run({"insert": "c", "documents": [{"x": Binary(b"\x99\x99", 7)}]}, "t")
time.sleep(.5)
import re
long = [int(x) for x in re.findall(r'"durationMillis":(\d+)', s.log()) if int(x) > 300_000]
if long:
    bad.append(f"a command took {long[0]} ms")
verdict(bool(bad), "; ".join(bad) or "only those of the index")
