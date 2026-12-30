"""uploads.py [seed] [seconds]: scanners that were offline send batches out of order, twice and in one command for several collections;
reports are merged into others. Every reply, all that is stored and all change events are compared."""
import collections, datetime, json, random, re, sys, time, uuid
import bson
from bson import Binary, Decimal128 as Dec, Int64
from bson import json_util
from both import *
from food import at

def scan(r, n): return {"dev": r.choice("AB"), "n": r.randrange(n), "lot": f"L{r.randrange(8)}", "at": at(r.randrange(300)), **({"t": r.choice([1.5, 4, Dec("2.5"), None])} if r.random() < .7 else {}), **({"gone": at(r.randrange(300))} if r.random() < .3 else {})}
def filt(r, var=False):
    return r.choice([{"_id": r.randrange(40)}, {"dev": r.choice("ABab"), "n": r.randrange(25)}, {"lot": f"L{r.randrange(8)}"}, {"n": {"$gt": r.randrange(25)}}, {"_id": {"$in": [r.randrange(40) for _ in range(3)]}}, {"seen.dev": r.choice("AB")}, {"at": {"$lt": at(r.randrange(300))}, "dev": "A"}, {"t": None}, {"$or": [{"n": 3}, {"lot": "L1"}]}, *([{"$expr": {"$eq": ["$lot", "$$lot"]}}] * 2 if var else [])])
def change(r, var=False):
    s = scan(r, 25)
    return r.choice([{"$set": {"t": s.get("t"), "lot": s["lot"]}}, {"$inc": {"n": r.choice([1, 100])}}, {"$max": {"at": s["at"]}, "$inc": {"v": 1}}, {"$push": {"seen": {"$each": [{"dev": s["dev"], "at": s["at"]}], "$sort": {"at": 1}, "$slice": -3}}}, {"$addToSet": {"seen": {"dev": s["dev"], "at": at(5)}}}, {"$setOnInsert": s, "$currentDate": {}} if False else {"$setOnInsert": {"late": True}, "$min": {"at": s["at"]}}, {"$unset": {"t": ""}, "$rename": {"gone": "was"}},
        {"dev": s["dev"], "n": s["n"], "whole": 1}, [{"$set": {"at": {"$max": ["$at", s["at"]]}, "k": {"$cond": [{"$gt": ["$at", s["at"]]}, "$k", s["dev"]]}}}], [{"$replaceWith": {"$mergeObjects": ["$$ROOT", {"v": {"$add": [{"$ifNull": ["$v", 0]}, 1]}}]}}], {"$set": {"seen.$[e].ok": True}}, {"$set": {"seen.$.last": 1}}, *([[{"$set": {"by": "$$lot"}}]] if var else [])])
def one(r, var, kind="one"):
    u = change(r, var); f = filt(r, var); o = {}
    if isinstance(u, dict) and "seen.$.last" in str(u): f = {"seen.dev": r.choice("AB")}
    if isinstance(u, dict) and "$[e]" in str(u): o["arrayFilters"] = [{"e.dev": r.choice("AB")}]
    if r.random() < .25 and "$expr" not in f and "$[e]" not in str(u): o["upsert"] = True
    if r.random() < .3 and not (isinstance(u, dict) and "whole" in u): o["multi"] = True
    elif r.random() < .5: o["sort"] = r.choice([{"at": -1, "_id": 1}, {"n": 1, "_id": -1}])
    if r.random() < .1: o["collation"] = {"locale": "en", "strength": 2}
    if not o.get("multi") and "sort" not in o: o["sort"] = {"_id": 1}
    if o.get("upsert"): f = {"_id": r.randrange(100, 140)}                      # with more, the order of its fields is open
    return f, u, o
def bulk(r, db):
    var = r.random() < .3; ops = []
    for _ in range(r.randint(1, 9)):
        ns = r.randrange(2); p = r.random()
        if p < .4: d = scan(r, 25); ops.append({"insert": ns, "document": {"_id": r.randrange(60), **d}})
        elif p < .85: f, u, o = one(r, var); ops.append({"update": ns, "filter": f, "updateMods": u, **o})
        else: ops.append({"delete": ns, "filter": filt(r, var), "multi": r.random() < .5} | ({}))
        if "delete" in ops[-1] and not ops[-1]["multi"]: ops[-1]["filter"] = {"_id": r.randrange(60)}
    return {"bulkWrite": 1, "ops": ops, "nsInfo": [{"ns": f"{db}.scans"}, {"ns": f"{db}.lots"}], "ordered": r.random() < .5, **({"errorsOnly": True} if r.random() < .2 else {}), **({"let": {"lot": f"L{r.randrange(8)}"}} if var else {}), "cursor": {"batchSize": r.choice([2, 100])}}
def merge(r):
    src = [{"$match": filt(r)}] if r.random() < .5 else []
    src += r.choice([[{"$group": {"_id": "$lot", "n": {"$sum": 1}, "at": {"$max": "$at"}, "t": {"$avg": "$t"}}}, {"$sort": {"_id": 1}}], [{"$group": {"_id": {"d": "$dev", "l": "$lot"}, "n": {"$sum": "$n"}}}, {"$match": {"_id.d": {"$type": "string"}, "_id.l": {"$type": "string"}}}, {"$project": {"_id": {"$concat": ["$_id.d", "$_id.l"]}, "n": 1, "dev": "$_id.d", "lot": "$_id.l"}}, {"$sort": {"_id": 1}}], [{"$sort": {"_id": 1}}, {"$project": {"seen": 0}}], [{"$sort": {"_id": 1}}, {"$project": {"_id": 0, "dev": 1, "n": 1, "lot": 1}}, {"$match": {"n": {"$ne": None}, "dev": {"$ne": None}}}]])
    into = r.choice(["sums", "lots", "sums", "new"]); on = {}
    if "_id': 0" in str(src): on, into = {"on": ["dev", "n"]}, "scans"; 
    wm = r.choice(["replace", "keepExisting", "merge", "fail", [{"$set": {"n": {"$add": ["$n", "$$new.n"]}, "at": {"$max": ["$at", "$$new.at"]}}}], [{"$replaceWith": {"$mergeObjects": ["$$new", {"was": "$n", "x": "$$k"}]}}]])
    m = {"into": into, "whenMatched": wm, "whenNotMatched": r.choice(["insert", "insert", "discard", "fail"] if on == {} else ["discard", "fail"]), **on}
    if isinstance(wm, list) and "$$k" in str(wm): m["let"] = {"k": r.choice(["$n", "$lot"]), "new": "$$ROOT"}
    if on == {} and r.random() < .1: return {"aggregate": "scans", "pipeline": src + [{"$out": "copy"}], "cursor": {}}
    return {"aggregate": r.choice(["scans", "scans", "lots"]), "pipeline": src + [{"$merge": m}], "cursor": {}}
def raw(cs, db, cmd): return [s.run(db, cmd) for s in cs]
def main(seed, secs):
    b = Both(f"up{seed}", f"/tmp/ft-up-{seed}.jsonl"); b.each(lambda d: d.client.drop_database(d.name)); r = random.Random(seed); end = time.time() + secs; n = 0
    for c in ("scans", "lots"): b("create", {"create": c, "changeStreamPreAndPostImages": {"enabled": True}, **({"validator": {"n": {"$not": {"$gt": 500}}}} if c == "lots" else {})}); b("index", {"createIndexes": c, "indexes": [{"key": {"dev": 1, "n": 1}, "name": "once", "unique": True, "partialFilterExpression": {"n": {"$exists": True}}} if c == "lots" else {"key": {"dev": 1, "n": 1}, "name": "once", "unique": True}, {"key": {"lot": 1, "at": -1}, "name": "l"}]})
    streams = b.each(lambda d: d.watch([], full_document="whenAvailable", full_document_before_change="whenAvailable", show_expanded_events=True, max_await_time_ms=200)); told = [[], []]
    def drain(final=False):
        for s, t in zip(streams, told):
            quiet = 0
            while quiet < (3 if final else 1):
                e = s.try_next()
                if e is None: quiet += 1
                else: t.append({k: v for k, v in e.items() if k not in ("_id", "clusterTime", "wallTime", "collectionUUID", "lsid", "txnNumber")})
    sent = None; sid = [{"id": Binary(uuid.uuid4().bytes, 4)} for _ in range(2)]; txn = 0
    while time.time() < end:
        n += 1; p = r.random(); before = len(b.diffs)
        if p < .5: b("bulkWrite", bulk(r, b.db), db="admin")
        elif p < .7: b("merge", merge(r))
        elif p < .8: b("insert", {"insert": "scans", "documents": [{"_id": r.randrange(60), **scan(r, 25)} for _ in range(r.randint(1, 8))], "ordered": r.random() < .5})
        elif p < .9:
            # a write that the driver repeats, once or twice
            f, u, o = one(r, False); o.pop("multi", 0); txn += 1; c = r.choice([{"update": "lots", "updates": [{"q": f, "u": u, **o}]}, {"findAndModify": "lots", "query": f, "update": u, "new": r.random() < .5, **o}, {"insert": "scans", "documents": [{"_id": r.randrange(60), **scan(r, 25)} for _ in range(3)], "ordered": False}, bulk(r, b.db)])
            if "ops" in c: c["ops"] = [x for x in c["ops"] if not x.get("multi")] or [{"delete": 0, "filter": {"_id": 1}}]
            c = {**c, "txnNumber": Int64(txn), "lsid": {"id": bson.Binary(bytes([seed % 256] * 16), 4)}}
            for k in range(r.choice([2, 3])): b(f"repeat {next(iter(c))}", c, db="admin" if "ops" in c else None)
        else: b("delete", {"delete": r.choice(["scans", "lots", "sums"]), "deletes": [{"q": filt(r), "limit": 0}]})
        if n % 10 == 0 or len(b.diffs) > before:
            bad = 0
            for c in ("scans", "lots", "sums", "new", "copy"): k = len(b.diffs); b("stored " + c, {"find": c, "sort": {"_id": 1}}, db=b.db); bad |= len(b.diffs) > k
            if bad or r.random() < .1: [b.each(lambda d: d[c].delete_many({})) for c in ("scans", "lots", "sums", "new", "copy")]
        if n % 100 == 0: drain()
    drain(True); told = [[json.loads(re.sub(r"tmp\.agg_out\.[-0-9a-f]+", "tmp", json.dumps({**e, "operationDescription": {k: v for k, v in e.get("operationDescription", {}).items() if k != "dropTarget"}}, default=json_util.default))) for e in t] for t in told]; m = min(map(len, told)); j = next((i for i in range(m) if bson.encode({"e": told[0][i]}) != bson.encode({"e": told[1][i]})), None)
    print("events", len(told[0]), len(told[1]), "first other one", j)
    keys = [collections.Counter(json.dumps(e, sort_keys=True) for e in t) for t in told]
    for who, x, y in (("only MongoDB", *keys), ("only KalkiDB", *keys[::-1])): left = list((x - y).elements()); print(" ", who, len(left), collections.Counter((json.loads(e)["operationType"], json.loads(e)["ns"].get("coll")) for e in left), *(e[:500] for e in sorted(left, key=lambda e: json.loads(e)["ns"].get("coll") == "scans")[:3]), sep="\n     ")
    if j is not None: [print("  ", who, i - j, show(t[i], 500)) for who, t in zip(("MongoDB", "KalkiDB"), told) for i in range(max(j - 2, 0), min(j + 4, len(t)))]
    return b.report()
if __name__ == "__main__": sys.exit(1 if main(int(sys.argv[1]) if len(sys.argv) > 1 else 1, float(sys.argv[2]) if len(sys.argv) > 2 else 40) else 0)
