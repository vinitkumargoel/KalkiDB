"""Time series: errors in transactions and of repeatable findAndModify as in MongoDB, an _id of any type, and an option of collMod."""
import datetime as dt
from lab import *

T = dt.datetime(2026, 6, 1)
bad = []


def check(what, got, wanted):
    if got != wanted:
        print(what, "->", str(got)[:300])
        bad.append(what)


def refused(what, code, cmd, **more):
    """The whole command has to fail: with a code of its own, not with an error of one of its statements."""
    r = s.run({**cmd, **more}, "d" if "bulkWrite" not in cmd else "admin")
    check(what, (r.get("ok"), r.get("code"), "codeName" in r), (0, code, True))


s = replset(1)[0]
d = s.c.d
d.create_collection("ts", timeseries={"timeField": "t", "metaField": "m"})
odd = [[1], [1], {"a": [1]}, None, bson.Regex("a"), 7, 7]
r = attempt(d.ts.insert_many, [{"_id": i, "t": T, "m": n} for n, i in enumerate(odd)], ordered=False)
if isinstance(r, str):
    print(r)
check("an _id of any type, also twice", [x["_id"] for x in d.ts.find().sort("m", 1)], odd)
check("validate", d.command("validate", "ts", full=True)["valid"], True)

txn = lambda: {"lsid": lsid(), "txnNumber": Int64(1), "startTransaction": True, "autocommit": False}
refused("insert in a transaction", 263, {"insert": "ts", "documents": [{"t": T}]}, **txn())
refused("bulkWrite in a transaction", 263, {"bulkWrite": 1, "ops": [{"insert": 0, "document": {"t": T}}], "nsInfo": [{"ns": "d.ts"}]}, **txn())
once = lambda: {"lsid": lsid(), "txnNumber": Int64(1)}
refused("repeatable findAndModify that removes", 7308305, {"findAndModify": "ts", "query": {"m": 1}, "remove": True}, **once())
refused("repeatable findAndModify that updates", 7314600, {"findAndModify": "ts", "query": {"m": 1}, "update": {"$set": {"m": 9}}}, **once())
r = s.run({"findAndModify": "ts", "query": {"m": 1}, "remove": True}, "d")
check("the same without repeating", (r.get("ok"), (r.get("value") or {}).get("m")), (1, 1))
check("nothing else changed", d.ts.count_documents({}), len(odd) - 1)

for v in (True, False):
    check(f"collMod: {v}", s.run({"collMod": "ts", "timeseriesBucketsMayHaveMixedSchemaData": v}, "d").get("ok"), 1)
d.plain.insert_one({})
check("collMod of another collection", s.run({"collMod": "plain", "timeseriesBucketsMayHaveMixedSchemaData": True}, "d").get("code"), 72)
verdict(bool(bad), f"time series: {bad}")
