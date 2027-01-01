"""What one member says can't use up the terms of a set step by step, set the clock of a shard years ahead, or have it look for its config servers elsewhere."""
import hashlib
from guarded import *

bad = []
s = guarded_set(3)
LEAP, term = 1 << 24, 1
w = [member_wire(x) for x in s]
for _ in range(260):
    term = min(2**32 - 1, term + LEAP)
    for x in w:
        x.run({"replSetUpdatePosition": 1, "term": Int64(term)})
if not until(lambda: any(attempt(lambda: primary(x)) is True for x in s), 30):
    bad.append("no primary any more")
now = max(x.run({"replSetGetStatus": 1}).get("term", 0) for x in w)
if now > 1 << 26:
    bad.append(f"the term is {now}")

with Guarded(1) as k:
    k.r.t.c.insert_one({"_id": 0})
    sh, lsid = k.servers["s0"], uuid.uuid4().bytes
    w, sess = member_wire(sh), {"id": Binary(lsid, 4)}
    w.ok({"create": "c"}, "zz")
    w.ok({"insert": "c", "documents": [{"_id": 1}], "lsid": sess, "txnNumber": Int64(1), "startTransaction": True, "autocommit": False}, "zz")
    part = Binary(lsid + hashlib.sha256(b"__system@local").digest() + struct.pack("<q", 1), 0)
    p = w.run({"_prepare": part, "by": "s0", "term": Int64(5), "lsid": sess})
    for at in (bson.Timestamp(4294967000, 1), bson.Timestamp(4294967295, 4294967295)):
        r = w.run({"_decide": part, "at": at, "term": Int64(100)})
        if p["ok"] == 1 and r["ok"] == 1:
            bad.append(f"a transaction may end in the year 2106: {r}"[:150])
    w.run({"_decide": part, "term": Int64(101)})
    if (t := w.run({"ping": 1}).get("operationTime")) and t.time > time.time() + 400 * 86400:
        bad.append(f"the shard's clock is at {t}")
    if isinstance(r := attempt(lambda: k.r.t.c.insert_one({"_id": 1})), str):
        bad.append(f"no write through the router: {r}")
    r = w.run({"_beShard": "s0", "config": "config/127.0.0.1:1"})
    if r["ok"] == 1:
        bad.append("a shard takes other config servers")
    sh.kill()
    sh.start()
    if not until(lambda: not isinstance(attempt(lambda: k.r.t.d.insert_one({})), str), 40):
        bad.append("the shard does not find its config servers any more")
verdict(bool(bad), "; ".join(bad) or "refused")
