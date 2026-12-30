"""A transaction that begins while a unique index is built writes a key that is there already, and commits when that index is ready but
the command that builds it, with a second one, is not. The commit has to be refused, and the server has to live."""
from lab import *

s = replset(1)[0]
N, LONG = 100000, "x" * 300
for i in range(0, N, 10000):
    s.ok({"insert": "c", "documents": [{"_id": k, "u": f"{LONG}{k * 7919 % N}", "t": f"some {k} text {k * 7}"} for k in range(i, i + 10000)]}, "t")
said, end, n = {}, time.time() + 40, 0
while time.time() < end:
    n += 1
    s.run({"dropIndexes": "c", "index": "*"}, "t")
    s.run({"delete": "c", "deletes": [{"q": {"_id": N}, "limit": 0}]}, "t")
    a, b = Wire(s.port, 40), Wire(s.port, 40)
    b.send({"createIndexes": "c", "indexes": [{"key": {"u": 1}, "name": "u", "unique": True}, {"key": {"t": "text"}, "name": "t"}], "$db": "t"})
    time.sleep(.004 * (n % 20))         # into the first build
    txn = {"lsid": lsid(), "txnNumber": Int64(1), "autocommit": False}
    r = a.run({"insert": "c", "documents": [{"_id": N, "u": f"{LONG}5"}], "startTransaction": True, **txn}, "t")
    try:
        what = "insert refused"
        if r.get("ok") == 1 and not r.get("writeErrors"):
            time.sleep(.01 * (n % 17))  # into the second
            r = a.run({"commitTransaction": 1, **txn})
            what = "commit " + ("ok" if r.get("ok") == 1 else "refused")
        built = b.recv()
    except OSError:
        s.p.wait(20)
        verdict(True, f"the server ended at a commit in round {n}: " + next((x for x in s.log().splitlines() if x.startswith("fatal")), "?").replace(LONG, "x.."))
    what += ", build " + ("ok" if built.get("ok") == 1 else "refused")
    said[what] = said.get(what, 0) + 1
    if what == "commit ok, build ok":
        verdict(True, "both the unique index and a second document with the same key are there")
verdict(False, f"one of the two was refused each time: {said}")
