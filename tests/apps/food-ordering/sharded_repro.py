"""Transactions through a router, by raw commands: what a failed statement does to the rest of the transaction.

    python3 sharded_repro.py <mongos port> <kalki router port>

Both clusters need two shards. Uses only the database "rr" (dropped first).
"""
import sys, time, uuid
from bson import Binary, Int64
from probes import Conn


def short(r):
    if not isinstance(r, dict): return str(r)[:80]
    if r.get("writeErrors"): return "writeErrors %s" % r["writeErrors"][0]["code"]
    if float(str(r.get("ok"))) == 1: return "ok"
    return "%s%s" % (r.get("code"), " +" + ",".join(r["errorLabels"]) if r.get("errorLabels") else "")


class Tx:
    def __init__(self, c): self.c, self.first, self.lsid, self.token = c, True, {"id": Binary(uuid.uuid4().bytes, 4)}, None
    def __call__(self, cmd, db="rr"):
        x = {**cmd, "lsid": self.lsid, "txnNumber": Int64(1), "autocommit": False, "$db": db}
        if self.first: x["startTransaction"], self.first = True, False
        r = self.c.ask(x); self.token = r.get("recoveryToken") or self.token; return r
    def commit(self, token=True): return self({"commitTransaction": 1, **({"recoveryToken": self.token} if token and self.token else {})}, "admin")


def run(port):
    c = Conn(port); res = {}
    c.ask({"dropDatabase": 1, "$db": "rr"})
    for col in "abs": 
        if col == "s": c.ask({"enableSharding": "rr", "$db": "admin"}); assert short(c.ask({"shardCollection": "rr.s", "key": {"_id": "hashed"}, "$db": "admin"})) == "ok"
        assert short(c.ask({"insert": col, "documents": [{"_id": i, "v": 0} for i in range(20)], "$db": "rr"})) == "ok"
    kept = lambda col: c.ask({"count": col, "query": {"_id": "k"}, "$db": "rr"})["n"]
    clean = lambda col: c.ask({"delete": col, "deletes": [{"q": {"_id": "k"}, "limit": 0}], "$db": "rr"})
    for col in "as":
        up = {"update": col, "updates": [{"q": {"_id": 1}, "u": {"$inc": {"v": 1}}}]}; fam = {"findAndModify": col, "query": {"_id": 1}, "update": {"$inc": {"v": 1}}}
        kind = {"a": "unsharded", "s": "sharded"}[col]
        for name, cmd in (("update", up), ("findAndModify", fam)):
            for n in (1, 2):
                clean(col); a, b = Tx(c), Tx(c); a(up)
                if n == 2: b({"insert": col, "documents": [{"_id": "k"}]})
                r = b(cmd); a.commit(); res["%s: %s conflicts as statement %d, then commit" % (kind, name, n)] = (short(r), short(b.commit()), "insert kept %s" % kept(col))
        bad = {"$out": {"aggregate": col, "pipeline": [{"$out": "zz"}], "cursor": {}}, "$unionWith": {"aggregate": col, "pipeline": [{"$unionWith": "b"}], "cursor": {}}, "$currentOp": {"aggregate": col, "pipeline": [{"$currentOp": {}}], "cursor": {}}, "tailable": {"find": col, "tailable": True},
               "readConcern in statement 2": {"find": col, "readConcern": {"level": "local"}}, "$divide by 0": {"aggregate": col, "pipeline": [{"$project": {"x": {"$divide": [1, "$v"]}}}], "cursor": {}}, "$bad operator": {"find": col, "filter": {"$bad": 1}}, "bad update": {"update": col, "updates": [{"q": {"_id": 1}, "u": {"$set": {"_id": 9}}}]},
               "duplicate": {"insert": col, "documents": [{"_id": 3}]}, "create existing": {"create": col}, "writeConcern": {**up, "writeConcern": {"w": 1}}, "unknown field": {"find": col, "zzz": 1}, "count": {"count": col}, "validate": {"validate": col}, "getLastError": {"getLastError": 1}}
        for name, cmd in bad.items():
            clean(col); t = Tx(c); t({"insert": col, "documents": [{"_id": "k"}]}); r = t(cmd); res["%s: insert, %s, commit" % (kind, name)] = (short(r), short(t.commit()), "insert kept %s" % kept(col))
        for what in ("killSessions", "endSessions", "killAllSessions"):
            clean(col); t = Tx(c); t({"insert": col, "documents": [{"_id": "k"}]}); r = c.ask({what: [] if what[:7] == "killAll" else [t.lsid], "$db": "admin"}); time.sleep(.3)
            res["%s: insert, %s, commit" % (kind, what)] = (short(r), short(t.commit()), "insert kept %s" % kept(col))
    # a transaction with a lower number than a retryable write of the same session
    t = Tx(c); r = c.ask({"insert": "a", "documents": [{"_id": "r"}], "lsid": t.lsid, "txnNumber": Int64(11), "$db": "rr"}); res["transaction number below that of an earlier retryable write"] = (short(r), short(t({"insert": "a", "documents": [{"_id": "low"}]})), short(t.commit()))
    c.ask({"insert": "s", "documents": [{"_id": "r"}], "$db": "rr"})
    # first look into a new database with a small batch
    n = 0
    for i in range(20):
        c.ask({"dropDatabase": 1, "$db": "rr2"}); c.ask({"insert": "a", "documents": [{"_id": i} for i in range(9)], "$db": "rr2"}); t = Tx(c); r = t({"find": "a", "batchSize": 2}, "rr2"); t.commit(); n += short(r) != "ok"; last = short(r) if short(r) != "ok" else ""
    res["find in a transaction right after drop and insert, 20 times"] = ("%d failed" % n, last)
    return res


m, k = run(int(sys.argv[1])), run(int(sys.argv[2])); same = 0
for x in m:
    if m[x] == k[x] and "-v" not in sys.argv: same += 1
    else: print("%s%s\n   MongoDB: %s\n   KalkiDB: %s" % ("" if m[x] != k[x] else "= ", x, " | ".join(m[x]), " | ".join(k[x])))
print("%d the same, %d differ" % (same, len(m) - same))
