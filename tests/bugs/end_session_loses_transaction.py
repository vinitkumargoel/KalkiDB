"""endSessions for a session whose transaction runs a statement: the transaction still has to end when its time is up or it is killed."""
from lab import *

s = replset(1)[0]
s.c.admin.command("setParameter", 1, transactionLifetimeLimitSeconds=2)
s.c.t.c.insert_many([{"_id": i, "n": 0} for i in range(3)])
hold, one = lsid(), lsid()
h, a, x = (Wire(s.port, 40) for _ in range(3))
SLOW = {"$expr": {"$function": {"body": "function() { const e = Date.now() + 1200; while (Date.now() < e); return true; }", "args": [], "lang": "js"}}}
txn = {"lsid": one, "txnNumber": Int64(1), "autocommit": False, "$db": "t"}
a.ok({"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$set": {"n": 1}}}], "startTransaction": True, **txn}, "t")
a.send({"find": "c", "filter": {"_id": 0, **SLOW}, **txn})
time.sleep(.4)
x.ok({"endSessions": [one]})
first = a.recv()
if first.get("ok") != 1:
    setup(f"the slow statement failed: {first}")
time.sleep(5)
x.run({"killAllSessions": []})
w = Wire(s.port, 8)
try:
    r = w.run({"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$set": {"n": 2}}}], "maxTimeMS": 5000}, "t")
    left = r.get("n") != 1 and f"a write to its document fails: {r.get('errmsg') or r.get('writeErrors')}"
except (OSError, TimeoutError):
    left = "a write to its document waits for ever"
w = Wire(s.port, 8)
try:
    r = w.run({"drop": "c", "maxTimeMS": 5000}, "t")
    gone = r.get("ok") != 1 and f"drop fails: {r.get('errmsg')}"
except (OSError, TimeoutError):
    gone = "drop waits for ever"
open_ = s.run({"serverStatus": 1}).get("transactions", {}).get("currentOpen")
verdict(bool(left or gone), "; ".join(x for x in [left, gone] if x) + f"; the server counts {open_} open transactions" if left or gone else "it has ended")
