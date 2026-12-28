"""A create refused inside a transaction that reads at majority must not leave the transaction open: that member must still copy the log once it has stepped down."""
from lab import *
a, b = replset(2)
a.ok({"insert": "t", "documents": [{"_id": 1}], "writeConcern": {"w": 2}}, "db")
s, w = lsid(), Wire(a.port)
t = {"lsid": s, "txnNumber": Int64(1), "autocommit": False}
w.ok({"find": "t", "startTransaction": True, "readConcern": {"level": "majority"}, **t}, "db")
r = w.run({"create": "new", **t}, "db"); print("create:", r.get("code"), r.get("errmsg"))
r = w.run({"abortTransaction": 1, **t}); print("abortTransaction:", r.get("code"), r.get("errmsg"))
n = a.ok({"serverStatus": 1})["transactions"]["currentOpen"]; print("transactions.currentOpen:", n)
print("stepdown:", a.run({"replSetStepDown": 60, "secondaryCatchUpPeriodSecs": 10}).get("ok"))
if not until(lambda: primary(b)): setup("b is not primary")
b.ok({"insert": "t", "documents": [{"_id": 2}], "writeConcern": {"w": 1}}, "db")
got = lambda: a.run({"count": "t", "$readPreference": {"mode": "secondary"}}, "db").get("n") == 2
level = until(got, 20)
print("the former primary has the new document after 20 s at most:", level)
r = b.run({"insert": "t", "documents": [{"_id": 3}], "writeConcern": {"w": 2, "wtimeout": 3000}}, "db"); print("insert with w:2:", r.get("writeConcernError", "fine"))
verdict(n != 0 or not level, f"currentOpen {n}, replication goes on: {level}")
