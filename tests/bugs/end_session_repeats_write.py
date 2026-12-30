"""endSessions for a session whose retryable write is running: the same write, sent again, may not be done a second time."""
from lab import *

s = replset(1)[0]
s.c.t.c.insert_one({"_id": 1, "n": 0})
hold, one = lsid(), lsid()
h, a, b, x = (Wire(s.port, 40) for _ in range(4))
# a transaction keeps the document, so that the write has to wait
h.ok({"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$set": {"h": 1}}}], "lsid": hold, "txnNumber": Int64(1), "startTransaction": True, "autocommit": False}, "t")
write = {"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$inc": {"n": 1}}}], "lsid": one, "txnNumber": Int64(1), "$db": "t"}
a.send(write)
time.sleep(.5)
x.ok({"endSessions": [one]})
b.send(write)
time.sleep(.5)
h.ok({"abortTransaction": 1, "lsid": hold, "txnNumber": Int64(1), "autocommit": False})
got = a.recv(), b.recv()
n = s.c.t.c.find_one({"_id": 1})["n"]
verdict(n != 1, f"one write with one number, sent twice, was done {n} time(s)" + ("" if n == 1 else f": {got}"))
