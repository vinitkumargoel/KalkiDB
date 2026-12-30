"""What distinct answers must not depend on where it is asked. It gave null for a missing field only outside of transactions, also for
filters that are always true and in time series, where MongoDB does not, and in a transaction it read every document."""
import datetime
from lab import *

s, = replset(1)
db = s.c.t
db.a.create_index("a")
db.a.insert_many([{"_id": i, "a": i % 10} for i in range(3000)] + [{"_id": 3000}])
db.create_collection("ts", timeseries={"timeField": "t"})
db.ts.create_index("a")
db.ts.insert_many([{"t": datetime.datetime(2026, 1, 1), "a": 1}, {"t": datetime.datetime(2026, 1, 1)}])
read = lambda: sum(s.c.admin.command("serverStatus")["metrics"]["queryExecutor"][k] for k in ("scanned", "scannedObjects"))
wrong = []


def check(what, got, null):
    if (None in got) != null:
        wrong.append(f"{what}: {'no' if null else 'a'} null")


def ask(where, **more):
    check(f"no filter {where}", db.a.distinct("a", **more), True)
    check(f"not equal {where}", db.a.distinct("a", {"a": {"$ne": 1}}, **more), True)
    for q in ({"$and": [{}]}, {"$expr": True}, {"a": {"$nin": []}}):
        check(f"{q} {where}", db.a.distinct("a", q, **more), False)
    check(f"a collation {where}", db.a.distinct("a", collation={"locale": "en"}, **more), False)


ask("outside")
check("time series", db.ts.distinct("a"), False)
with s.c.start_session() as t, t.start_transaction():
    ask("in a transaction", session=t)
    db.a.update_one({"_id": 1}, {"$set": {"b": 1}})
    db.a.insert_one({"a": "x" * 3000})   # a key that is cut short, which says less than others
    db.a.delete_one({"_id": 3000})
    ask("in a transaction, after others wrote", session=t)
    before = read()
    db.a.distinct("a", session=t)
    if (n := read() - before) > 100:
        wrong.append(f"{n} keys and documents read for 10 values in a transaction")
verdict(wrong, "; ".join(wrong) or "the same everywhere")
