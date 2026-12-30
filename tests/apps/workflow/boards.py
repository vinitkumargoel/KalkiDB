"""Live boards beside busy workers: many teams change their own steps in one collection, in every way there is, also in transactions that are
given up, and ask for counts, sums, groups, top lists and pages all the time. Each team knows what its steps are, so every answer is checked.

python3 boards.py <uri> [--seconds 60] [--teams 8] [--docs 6000] [--seed 1] [--indexes 0|1|2] [--secondary]
"""
import argparse, collections, datetime as dt, json, random, sys, threading, time, traceback
import pymongo
from bson import Decimal128, Int64
from pymongo import DeleteMany, DeleteOne, InsertOne, ReplaceOne, UpdateMany, UpdateOne
from pymongo.errors import OperationFailure, PyMongoError
from pymongo.read_concern import ReadConcern
from pymongo.write_concern import WriteConcern

a = argparse.ArgumentParser(); a.add_argument("uri"); a.add_argument("--seconds", type=float, default=60); a.add_argument("--teams", type=int, default=8); a.add_argument("--docs", type=int, default=6000)
a.add_argument("--seed", type=int, default=1); a.add_argument("--indexes", type=int, default=0); a.add_argument("--secondary", action="store_true", help="read from secondaries in causally consistent sessions")
a.add_argument("--chaos", action="store_true", help="answers may fail; what a failed write did is looked up")
o = a.parse_args()
client = pymongo.MongoClient(o.uri, retryWrites=True, serverSelectionTimeoutMS=30000)
db = client.get_database("boards", write_concern=WriteConcern("majority"), read_concern=ReadConcern("majority"))
T0 = dt.datetime(2026, 12, 1)
problems, asked, did = [], collections.Counter(), collections.Counter()
stop = time.time() + o.seconds
lock = threading.Lock()

def problem(kind, **kv):
    with lock:
        problems.append(kind)
        if problems.count(kind) <= 3: print("PROBLEM", kind, json.dumps(kv, default=str)[:1500], flush=True)

def step(r, k, i):
    d = {"_id": f"{k}-{i}", "team": k, "state": r.choice(["ready", "leased", "done", "failed"]), "ms": r.choice([r.randrange(1000), r.randrange(100) + 0.5]), "at": T0 + dt.timedelta(minutes=r.randrange(40000)), "tries": r.randrange(5), "name": f"step {r.randrange(300)}"}
    if r.random() < 0.05: d["ms"] = None
    if r.random() < 0.05: del d["ms"]
    if r.random() < 0.3: d["note"] = "x" * r.randrange(1500)
    d["log"] = [{"ms": r.randrange(100)} for _ in range(r.randrange(3))]
    return d

def is_num(x): return isinstance(x, (int, float)) and not isinstance(x, bool)

def team(k):
    r = random.Random(f"{o.seed}/{k}")
    c, n = db.steps, o.docs // o.teams
    model = {}
    for i in range(n): d = step(r, k, i); model[d["_id"]] = d
    c.insert_many(list(model.values()))
    counter = n
    session = client.start_session(causal_consistency=True) if o.secondary else None
    rc = c.with_options(read_preference=pymongo.ReadPreference.SECONDARY) if o.secondary else c

    def change(m, s):
        """One change of the collection and of `m`; what it was."""
        nonlocal counter
        ids = list(m); x = r.random(); i = r.choice(ids); st = r.choice(["ready", "leased", "done", "failed"])
        if x < .22: c.update_one({"_id": i}, {"$set": {"state": st}, "$inc": {"tries": 1}}, session=s); m[i] = {**m[i], "state": st, "tries": m[i]["tries"] + 1}; return "update one"
        if x < .32:
            v = r.choice([r.randrange(1000), None, 7.5]); c.update_one({"_id": i}, {"$set": {"ms": v}}, session=s); m[i] = {**m[i], "ms": v}; return "update ms"
        if x < .40:
            t = r.randrange(5); q = {"team": k, "tries": t, "state": st}; new = r.choice(["ready", "done"])
            res = c.update_many(q, {"$set": {"state": new}, "$inc": {"tries": 1}}, session=s); hit = [j for j in m if m[j]["tries"] == t and m[j]["state"] == st]
            if res.matched_count != len(hit): problem("update many matched", got=res.matched_count, want=len(hit), q=q)
            for j in hit: m[j] = {**m[j], "state": new, "tries": t + 1}
            return "update many"
        if x < .50:
            new = [step(r, k, counter + j) for j in range(r.randrange(1, 12))]; counter += len(new); c.insert_many(new, session=s)
            for d in new: m[d["_id"]] = d
            return "insert"
        if x < .58: c.delete_one({"_id": i}, session=s); del m[i]; return "delete one"
        if x < .62 and len(m) > n * .7:
            lo = r.randrange(1000); q = {"team": k, "ms": {"$gte": lo, "$lt": lo + 12}}; res = c.delete_many(q, session=s); hit = [j for j in m if is_num(m[j].get("ms")) and lo <= m[j]["ms"] < lo + 12]
            if res.deleted_count != len(hit): problem("delete many matched", got=res.deleted_count, want=len(hit), q=q)
            for j in hit: del m[j]
            return "delete many"
        if x < .72: d = step(r, k, i.split("-")[1]); c.replace_one({"_id": i}, d, session=s); m[i] = d; return "replace"
        if x < .80:                                             # the next one of the queue
            got = c.find_one_and_update({"team": k, "state": "ready"}, {"$set": {"state": "leased"}}, sort=[("at", 1), ("_id", 1)], session=s); want = min((d for d in m.values() if d["state"] == "ready"), key=lambda d: (d["at"], d["_id"]), default=None)
            if (got and got["_id"]) != (want and want["_id"]): problem("claimed another one", got=got, want=want)
            if want: m[want["_id"]] = {**want, "state": "leased"}
            return "claim"
        if x < .90:
            js = r.sample(ids, min(8, len(ids))); c.bulk_write([UpdateOne({"_id": j}, {"$set": {"tries": 9, "log": [{"ms": 1}]}}) for j in js], session=s, ordered=False)
            for j in js: m[j] = {**m[j], "tries": 9, "log": [{"ms": 1}]}
            return "bulk"
        c.update_one({"_id": i}, [{"$set": {"ms": {"$add": ["$tries", 1000]}, "log": {"$concatArrays": ["$log", [{"ms": 50}]]}}}], session=s); m[i] = {**m[i], "ms": m[i]["tries"] + 1000, "log": m[i]["log"] + [{"ms": 50}]}; return "pipeline"

    def ask(m, s, where):
        x = r.randrange(9); D = m.values(); st = r.choice(["ready", "leased", "done", "failed"]); lo = r.randrange(1100); t = T0 + dt.timedelta(minutes=r.randrange(40000))
        cc = c if where == "transaction" else rc
        if x == 0: q = {"team": k, "state": st}; got = cc.count_documents(q, session=s); want = sum(d["state"] == st for d in D)
        elif x == 1: q = {"team": k, "ms": {"$gte": lo}}; got = cc.count_documents(q, session=s); want = sum(is_num(d.get("ms")) and d["ms"] >= lo for d in D)
        elif x == 2:
            q = [{"$match": {"team": k}}, {"$group": {"_id": "$state", "n": {"$sum": 1}, "ms": {"$sum": "$ms"}, "a": {"$min": "$at"}, "b": {"$max": "$tries"}}}]; got = {g["_id"]: (g["n"], g["ms"], g["a"], g["b"]) for g in cc.aggregate(q, session=s)}
            by = collections.defaultdict(list); [by[d["state"]].append(d) for d in D]; want = {g: (len(v), sum(d["ms"] for d in v if is_num(d.get("ms"))), min(d["at"] for d in v), max(d["tries"] for d in v)) for g, v in by.items()}
        elif x == 3: q = "top by at"; got = [d["_id"] for d in cc.find({"team": k, "state": st}, {"_id": 1}, session=s).sort([("at", -1), ("_id", 1)]).limit(15)]; want = [d["_id"] for d in sorted((d for d in D if d["state"] == st), key=lambda d: (-d["at"].timestamp(), d["_id"]))[:15]]
        elif x == 4: q = {"team": k, "at": {"$lt": t}, "tries": {"$ne": 2}}; got = sorted(d["_id"] for d in cc.find(q, {"_id": 1}, session=s, batch_size=r.choice([5, 1000]))); want = sorted(d["_id"] for d in D if d["at"] < t and d["tries"] != 2)
        elif x == 5: q = {"distinct": "name"}; got = sorted(cc.distinct("name", {"team": k, "state": st}, session=s)); want = sorted({d["name"] for d in D if d["state"] == st})
        elif x == 6: q = {"team": k, "ms": None}; got = cc.count_documents(q, session=s); want = sum(d.get("ms") is None for d in D)
        elif x == 7: q = [{"$match": {"team": k, "log.ms": {"$gte": 50}}}, {"$count": "n"}]; got = next(iter(cc.aggregate(q, session=s)), {"n": 0})["n"]; want = sum(any(l["ms"] >= 50 for l in d["log"]) for d in D)
        else:
            q = [{"$group": {"_id": "$team", "n": {"$sum": 1}, "t": {"$sum": "$tries"}}}, {"$match": {"_id": k}}]; got = [(g["n"], g["t"]) for g in cc.aggregate(q, session=s)]; want = [(len(m), sum(d["tries"] for d in D))]
        asked[where] += 1
        if got != want: problem(f"answer {x} {where}", team=k, q=q, got=str(got)[:500], want=str(want)[:500]); return False
        return True

    def relearn():
        """After a failure: what is there now is right if it is the state before or after the change."""
        while True:
            try: return {d["_id"]: d for d in c.with_options(read_concern=ReadConcern("linearizable") if False else ReadConcern("majority")).find({"team": k})}
            except PyMongoError: time.sleep(0.2)

    while time.time() < stop and len(problems) < 40:
        before = model; m = dict(model)
        try:
            if r.random() < .3:                                 # several changes at once, given up now and then
                with client.start_session() as s:
                    s.start_transaction(read_concern=ReadConcern("snapshot"), write_concern=WriteConcern("majority"))
                    try:
                        for _ in range(r.randrange(1, 5)):
                            change(m, s)
                            if r.random() < .5: ask(m, s, "transaction")
                        if r.random() < .4: ask(before, None, "beside an open transaction") if not o.secondary else None
                        if r.random() < .4: s.abort_transaction(); did["given up"] += 1; m = before
                        else:
                            s.commit_transaction(); did["committed"] += 1
                            if session: session.advance_cluster_time(s.cluster_time); session.advance_operation_time(s.operation_time)
                    except OperationFailure as e:
                        if e.has_error_label("TransientTransactionError") and not o.chaos:
                            did[f"transaction refused {e.code}"] += 1; m = before
                            if s.in_transaction: s.abort_transaction()
                        else: raise
            else: did[change(m, session)] += 1
            model = m
            for _ in range(r.randrange(1, 4)): ask(model, session, "secondary" if o.secondary else "primary")
        except PyMongoError as e:
            did[f"error {type(e).__name__} {getattr(e, 'code', '')}"] += 1
            if not o.chaos: problem("refused", error=str(e)[:400]); 
            now = relearn()
            if now != before and now != m and not o.chaos: problem("neither before nor after", team=k)
            model = now
        except Exception: problem("test", trace=traceback.format_exc()[-1500:]); return
    try:
        now = relearn()
        if now != model: problem("the end", team=k, extra=[x for x in now if now[x] != model.get(x)][:3], missing=[x for x in model if x not in now][:3])
    except PyMongoError as e: problem("the end", error=str(e))

db.client.drop_database("boards"); db.create_collection("steps")
if o.indexes: db.steps.create_index([("team", 1), ("state", 1), ("at", 1)]); db.steps.create_index([("team", 1), ("ms", 1)]); db.steps.create_index([("log.ms", 1)])
if o.indexes > 1: db.steps.create_index([("state", 1), ("tries", -1), ("team", 1)], partialFilterExpression={"state": {"$in": ["ready", "leased"]}}); db.steps.create_index([("$**", 1)]); db.steps.create_index([("name", "hashed")])
ts = [threading.Thread(target=team, args=(k,)) for k in range(o.teams)]
[t.start() for t in ts]; [t.join() for t in ts]
try: k_ = {x: client.admin.command("serverStatus").get("kalkidb", {}).get(x) for x in ("columnBytes", "columnReads")}
except PyMongoError: k_ = {}
print(json.dumps({"answers": asked, "changes": did, "problems": collections.Counter(problems), **k_}, default=str))
sys.exit(bool(problems))
