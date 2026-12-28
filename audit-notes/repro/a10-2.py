"""Sessions killed while a commitTransaction runs: the commit is carried out, but its session then says that it was aborted, so a
retried commit fails with TransientTransactionError and a driver runs the whole transaction again."""
import sys, threading, time
from bson.int64 import Int64
from _c6 import *
a, = replset(sys.argv[1], 1)
a.ok({"insert": "t", "documents": [{"_id": -1}]}, "db")
bad = tried = 0
for n in range(6):
    s, w = lsid(), Wire(a.port, 60)
    t = {"lsid": s, "txnNumber": Int64(1), "autocommit": False}
    for i in range(3):
        w.ok({"insert": "t", "documents": [{"_id": f"{n}.{i}.{j}", "x": j} for j in range(30000)], **({"startTransaction": True} if i == 0 else {}), **t}, "db")
    k = Wire(a.port); w.send({"commitTransaction": 1, **t, "$db": "admin"})
    time.sleep(.002 * n + .002); k.run({"killSessions": [s]})
    first = w.recv(); there = a.ok({"count": "t", "query": {"_id": f"{n}.0.0"}}, "db")["n"]
    again = a.run({"commitTransaction": 1, **t})
    print("commit:", first.get("ok"), first.get("errmsg"), "| documents there:", bool(there), "| commit again:", again.get("ok"), again.get("code"), again.get("errorLabels"))
    bad += bool(there and again.get("ok") != 1); w.close(); k.close()
    if bad: break
verdict(bad, "a commit that came through and was then denied")
