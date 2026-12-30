"""crowd.py mongo|kalki [seconds] [workers] [kills]: many sites at once on one server. Lots are mixed and split in transactions while scanners upload twice,
recalls walk the graph in snapshots and a change stream copies the chains. The server may be killed (docker kill -s KILL) meanwhile. Afterwards nothing
confirmed may be missing, no chain broken, no gram made or lost, and every way of reading must agree."""
import collections, hashlib, multiprocessing as mp, random, subprocess, sys, threading, time
import bson, pymongo
from bson import Decimal128 as Dec, Int64
from bson.raw_bson import RawBSONDocument
from pymongo import errors as E
from both import RAW, MONGO, KALKI
from decimal import Decimal
DB = "crowd"; J = pymongo.WriteConcern(w="majority", j=True)
def client(who): return pymongo.MongoClient((MONGO if who == "mongo" else KALKI) + "/?directConnection=true", serverSelectionTimeoutMS=20000, retryWrites=True)
def worker(who, k, end, out):
    c = client(who); db = c.get_database(DB, write_concern=J); r = random.Random(k); n = 0; done = {"lots": [], "events": [], "scans": [], "errors": collections.Counter(), "bad": [], "ops": collections.Counter()}
    def chain(s, site, body):
        """Adds to a chain. The head document makes writers of one site take turns."""
        h = db.heads.find_one_and_update({"_id": site}, {"$inc": {"seq": 1}}, session=s, upsert=True, return_document=pymongo.ReturnDocument.BEFORE) or {"seq": 0}
        prev = "0" * 64
        if h["seq"]: prev = db.ledger.find_one({"site": site, "seq": h["seq"] - 1}, session=s)["hash"]
        x = hashlib.sha256(prev.encode() + bson.encode(body)).hexdigest(); db.ledger.insert_one({"_id": {"site": site, "seq": h["seq"]}, "site": site, "seq": h["seq"], "prev": prev, "hash": x, "body": body}, session=s); return site, h["seq"], x
    def mix(s):
        nonlocal n
        src = [d["_id"] for d in db.lots.aggregate([{"$match": {"qty": {"$gte": Dec("2")}}}, {"$sample": {"size": r.randint(1, 4)}}, {"$project": {"_id": 1}}], session=s)]; new = f"L{k}-{n}"; n += 1; total = Decimal(0); links = []
        for i in sorted(src):
            q = Decimal(r.choice(["0.5", "1.25", "2"]))
            if db.lots.update_one({"_id": i, "qty": {"$gte": Dec(q)}}, {"$inc": {"qty": Dec(-q), "v": 1}}, session=s).modified_count: total += q; links.append({"_id": {"f": i, "t": new}, "f": i, "t": new, "qty": Dec(q)})
        if not links: return None
        db.lots.insert_one({"_id": new, "qty": Dec(total), "v": 0, "from": [l["f"] for l in links]}, session=s); db.links.insert_many(links, session=s)
        return new, chain(s, f"S{r.randrange(8)}", {"kind": "mix", "lot": new, "z": r.random(), "a": [l["f"] for l in links]})
    def recall(s):
        i = db.lots.aggregate([{"$sample": {"size": 1}}], session=s).next()["_id"]
        w = lambda f, a, b: list(db.lots.aggregate([{"$match": {"_id": i}}, {"$graphLookup": {"from": f, "startWith": "$_id", "connectFromField": a, "connectToField": b, "as": "r"}}, {"$unwind": "$r"}, {"$group": {"_id": "$r._id" if f == "lots" else f"$r.{a}"}}], session=s))
        down = {d["_id"] for d in w("links", "t", "f")}; by_lot = {d["_id"] for d in w("lots", "_id", "from")}
        if down != by_lot: done["bad"].append(f"recall of {i}: {len(down)} by links, {len(by_lot)} by lots: {sorted(down ^ by_lot)[:5]}")
        t = list(db.lots.aggregate([{"$group": {"_id": None, "q": {"$sum": "$qty"}}}], session=s))[0]["q"].to_decimal()
        if t != Decimal(START * 100): done["bad"].append(f"a snapshot has {t} in all")
    while time.time() < end:
        what = r.choices(["mix", "recall", "scan"], [6, 1, 4])[0]
        try:
            if what == "mix":
                with c.start_session() as s:
                    x = s.with_transaction(mix, read_concern=pymongo.read_concern.ReadConcern("snapshot"), write_concern=J)
                if x: done["lots"].append(x[0]); done["events"].append(x[1])
            elif what == "recall":
                with c.start_session(snapshot=True) as s: recall(s)
            else:
                d = [{"dev": k, "n": n * 100 + i, "lot": f"L{k}-{r.randrange(max(n, 1))}"} for i in range(r.randint(1, 30))]; n += 1; keys = [x["n"] for x in d]; r.shuffle(d)
                for _ in range(2):
                    try: db.scans.insert_many([dict(x) for x in d], ordered=False)
                    except E.BulkWriteError as e:
                        if any(w["code"] != 11000 for w in e.details["writeErrors"]) or e.details.get("writeConcernErrors"): raise
                done["scans"] += keys
            done["ops"][what] += 1
        except E.PyMongoError as e: done["errors"][f"{what}: {type(e).__name__} {getattr(e, 'code', '')}"] += 1; time.sleep(.1)
    out.put((k, done))
def follower(who, end, got):
    db = client(who).get_database(DB); token = None; quiet = 0
    while quiet < 8:
        try:
            with db.ledger.watch([{"$match": {"operationType": "insert"}}], resume_after=token, max_await_time_ms=300, start_at_operation_time=None if token else got["start"]) as w:
                got["ready"] = True
                while quiet < 8:
                    e = w.try_next(); token = w.resume_token
                    if e: got["events"].append((e["documentKey"]["_id"]["site"], e["documentKey"]["_id"]["seq"], e["fullDocument"]["hash"])); quiet = 0
                    elif time.time() > end + 1: quiet += 1
        except E.PyMongoError as e: got["errors"].append(repr(e)[:100]); time.sleep(.2)
START = 200
def main(who, secs, workers, kills):
    c = client(who); c.drop_database(DB); db = c.get_database(DB, write_concern=J)
    db.ledger.create_index([("site", 1), ("seq", 1)], unique=True); db.links.create_index([("f", 1), ("t", 1)]); db.lots.create_index("from"); db.lots.create_index("qty"); db.scans.create_index([("dev", 1), ("n", 1)], unique=True); db.heads.insert_one({"_id": "x", "seq": 0})
    db.lots.insert_many([{"_id": f"F{i}", "qty": Dec("100"), "v": 0, "from": []} for i in range(START)]); start = c.admin.command("ping")["operationTime"]
    end = time.time() + secs; q = mp.Queue(); ps = [mp.Process(target=worker, args=(who, k, end, q)) for k in range(workers)]; got = {"events": [], "errors": [], "start": start}; [p.start() for p in ps]
    f = threading.Thread(target=follower, args=(who, end, got)); f.start()
    for i in range(kills):
        time.sleep(secs / (kills + 1)); subprocess.run(["docker", "kill", "-s", "KILL", f"ft-{who}"], capture_output=True); subprocess.run(["docker", "start", f"ft-{who}"], capture_output=True)
    res = [q.get(timeout=secs + 120) for _ in ps]; [p.join() for p in ps]; f.join(); bad = []
    lots = {d["_id"]: d for d in db.lots.find()}; led = list(client(who).get_database(DB).get_collection("ledger", RAW).find().sort([("site", 1), ("seq", 1)])); events = {(d["site"], d["seq"]): d["hash"] for d in led}; heads = {d["_id"]: d["seq"] for d in db.heads.find()}
    ops, errors = collections.Counter(), collections.Counter()
    for k, d in res:
        ops += d["ops"]; errors += d["errors"]; bad += d["bad"][:3]
        lost = [x for x in d["lots"] if x not in lots]; bad += [f"lots lost {lost[:3]}"] * bool(lost); lost = [x for x in d["events"] if events.get((x[0], x[1])) != x[2]]; bad += [f"events lost {lost[:3]}"] * bool(lost)
        have = {x["n"] for x in db.scans.find({"dev": k})}; lost = set(d["scans"]) - have; bad += [f"scans lost {len(lost)}"] * bool(lost)
    prev, at = "0" * 64, (None, 0)
    for d in led:
        if d["site"] != at[0]: prev, at = "0" * 64, (d["site"], 0)
        if d["seq"] != at[1] or d["prev"] != prev or hashlib.sha256(prev.encode() + d["body"].raw).hexdigest() != d["hash"]: bad.append(f"chain broken at {d['site']} {d['seq']}"); break
        prev, at = d["hash"], (d["site"], at[1] + 1)
    counts = collections.Counter(s for s, _ in events); bad += [f"head of {s} is {n}, chain has {counts[s]}" for s, n in heads.items() if s != "x" and n != counts[s]]
    total = sum(d["qty"].to_decimal() for d in lots.values()); bad += [f"{total} in all"] * (total != START * 100)
    out = collections.defaultdict(Decimal); into = collections.defaultdict(Decimal)
    for l in db.links.find(): out[l["f"]] += l["qty"].to_decimal(); into[l["t"]] += l["qty"].to_decimal()
    wrong = [i for i, d in lots.items() if d["qty"].to_decimal() != (100 if i[0] == "F" else into[i]) - out[i]]; bad += [f"mass balance wrong for {wrong[:4]}"] * bool(wrong)
    e = got["events"]; bad += ["events repeated"] * (len(set(e)) != len(e)); bad += [f"stream gave {len(e)} of {len(events)}"] * ({(s, q): h for s, q, h in e} != events)
    for s in counts:
        o = [q for t, q, _ in e if t == s]
        if o != sorted(o): bad.append(f"stream out of order for {s}")
    for n in ("lots", "links", "ledger", "scans"):
        v = c[DB].command("validate", n, full=True); a, b_ = db[n].count_documents({}), len(list(db[n].find({}, {"_id": 1}).hint("_id_"))); bad += [f"validate {n}: {v.get('errors')}"] * (not v["valid"]); bad += [f"{n}: {a} and {b_}"] * (a != b_)
    print(f"{who}: {dict(ops)}, {len(lots)} lots, {len(events)} events, {db.scans.estimated_document_count()} scans\n  errors {dict(errors)}\n  " + ("ALL RULES HELD" if not bad else "WRONG: " + "\n    ".join(bad[:12]))); return bool(bad)
if __name__ == "__main__": sys.exit(main(sys.argv[1], float(sys.argv[2]) if len(sys.argv) > 2 else 20, int(sys.argv[3]) if len(sys.argv) > 3 else 12, int(sys.argv[4]) if len(sys.argv) > 4 else 0))
