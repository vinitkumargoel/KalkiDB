"""A transaction that reaches its time limit while writes are locked with fsync ends by itself, and the server goes on answering."""
from lab import *

s, = replset(1)
s.ok({"insert": "c", "documents": [{"_id": i} for i in range(30000)]}, "r")
s.ok({"setParameter": 1, "transactionLifetimeLimitSeconds": 1})
t = {"lsid": lsid(), "txnNumber": Int64(1), "autocommit": False}
a = Wire(s.port, 40)
a.ok({"insert": "c", "documents": [{"_id": 100000}], "startTransaction": True, **t}, "r")
slow = {"$function": {"body": "function(i) { if (i == 5) sleep(4000); return true }", "args": ["$_id"], "lang": "js"}}
a.send({"aggregate": "c", "cursor": {}, **t, "pipeline": [{"$sort": {"_id": -1}}, {"$match": {"$expr": slow}}, {"$group": {"_id": None, "n": {"$sum": 1}}}], "$db": "r"})
time.sleep(1.5)
b = Wire(s.port, 15)
b.ok({"fsync": 1, "lock": True})
time.sleep(6)
waits = []
for cmd, db in [({"serverStatus": 1}, "admin")] + [({"insert": "other", "documents": [{"a": 1}], "lsid": lsid(), "txnNumber": Int64(1)}, "r") for _ in range(8)]:
    w = Wire(s.port)
    w.send({**cmd, "$db": db})
    waits.append(w)
    time.sleep(.5 if "serverStatus" in cmd else 0)
time.sleep(1)
bad = []
for cmd in ("fsyncUnlock", "ping"):
    try:
        if s.run({cmd: 1}, timeout=10)["ok"] != 1:
            bad.append(cmd)
    except OSError as e:
        bad.append(f"{cmd}: {e}")
if not bad and not until(lambda: s.ok({"count": "other"}, "r")["n"] == 8, 15):
    bad.append("the writes that waited")
verdict(bool(bad), f"no answer: {bad}" if bad else "the server answers, and the writes went on")
