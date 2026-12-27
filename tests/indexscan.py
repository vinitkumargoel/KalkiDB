"""Random documents with arrays in arrays, random indexes and filters: an index must find what a scan finds.
usage: indexscan.py <port> [seconds] [seed]"""
import bson, random, sys, time, pymongo
port, secs, seed = int(sys.argv[1]), float(sys.argv[2]) if len(sys.argv) > 2 else 20, int(sys.argv[3]) if len(sys.argv) > 3 else random.randrange(10**6)
R = random.Random(seed); c = pymongo.MongoClient("127.0.0.1", port).indexscan[f"c{seed}"]
PATHS = ["a", "b", "a.x", "a.y", "a.x.z", "b.x", "a.0", "a.x.0"]
num = lambda: R.randrange(6)
def val(d=0):
    k = R.random()
    if k < .45: return num()
    if k < .5: return None
    if k < .55: return R.choice(["a", "ab", "b", bson.Regex("^a")])
    if d > 3: return 1
    if k < .78: return [val(d + 1) for _ in range(R.randrange(4))]
    return {f: val(d + 1) for f in "xyz" if R.random() < .6}
def ops(): return {o: num() for o in R.sample(["$gt", "$gte", "$lt", "$lte", "$eq", "$ne"], R.choice([1, 2, 2]))} if R.random() < .85 else R.choice([{"$in": [num(), None]}, {"$in": [num(), num()]}, {"$exists": R.random() < .5}, {"$size": 2}, {"$regex": R.choice(["^a", "^b", "a"])}, {"$in": [num(), bson.Regex("^a")]}, {"$eq": [num(), num()]}, {"$eq": []}, {"$in": [[num()], None]}, {"$not": {"$gt": num()}}])
def elem(d=0):
    if R.random() < .4: return {"$elemMatch": {"$elemMatch": ops()} if R.random() < .15 else ops()}
    f = {R.choice(["x", "y", "x.z", "z"]): elem(d + 1) if d < 2 and R.random() < .25 else cond(d + 1) for _ in range(R.choice([1, 2]))}
    return {"$elemMatch": f}
def cond(d=0):
    k = R.random(); return num() if k < .2 else None if k < .25 else elem(d) if k < .55 and d < 2 else ops()
def query():
    q = {R.choice(PATHS): cond() for _ in range(R.choice([1, 1, 2, 3]))}
    k = R.random(); return {"$and": [q, {R.choice(PATHS): cond()}]} if k < .25 else {"$or": [q, {R.choice(PATHS): cond()}]} if k < .35 else q
end, n, plans = time.time() + secs, 0, [0, 0]
while time.time() < end:
    c.drop(); docs = [{"_id": i, **{f: val() for f in "ab" if R.random() < .9}} for i in range(R.choice([5, 60, 300]))]
    key = [(p, R.choice([1, -1])) for p in R.sample(PATHS, R.choice([1, 1, 2, 3]))]; wild = R.random() < .15
    if wild: key = [(R.choice(["$**", "a.$**"]), 1)]
    ok = []
    try: c.create_index(key, **({"sparse": True} if not wild and R.random() < .1 else {}))
    except pymongo.errors.OperationFailure: continue
    for d in docs:
        try: c.insert_one(d); ok.append(d)
        except pymongo.errors.OperationFailure as e: assert e.code in (171, 11000, 16746), e
    for _ in range(60):
        q = query(); n += 1
        if R.random() < .1: f = R.choice("ab"); v = R.choice(docs).get(f); q = {f: R.choice([{"$eq": v}, {"$in": [v, num()]}])}   # an array or a document as a whole
        scan = sorted(x["_id"] for x in c.find(q, hint=[("$natural", 1)])); cur = c.find(q); idx = sorted(x["_id"] for x in cur)
        if scan != idx: print("seed", seed, "index", key, "filter", q, len(scan), len(idx), cur.explain()["queryPlanner"]["winningPlan"], "\nmissing", [d for d in ok if d["_id"] in set(scan) - set(idx)][:2], "extra", [d for d in ok if d["_id"] in set(idx) - set(scan)][:2]); sys.exit(1)
        # the same order too: what the documents are sorted by, one after the other
        by = [(p, d * R.choice([1, 1, -1]) if R.random() < .1 else d) for p, d in ([] if wild else key)[R.choice([0, 0, 0, 1]):][:R.choice([1, 2, 3])]] or [(R.choice(PATHS), 1)]
        if R.random() < .3: by = [(p, -d) for p, d in by]
        lim = R.choice([0, 1, 3, 10]); f = q if R.random() < .6 else {}; s = []
        for h in ([("$natural", 1)], None):
            cur = c.find(f, {"_id": 1, "k": {"$meta": "sortKey"}}, sort=by, limit=lim, hint=h)
            try: s.append([x["k"] for x in cur])
            except pymongo.errors.OperationFailure as e: s.append(e.code)
        if s[0] != s[1]: print("seed", seed, "index", key, "filter", f, "sort", by, lim, cur.explain()["queryPlanner"]["winningPlan"], "\nscan ", s[0], "\nindex", s[1]); sys.exit(1)
        plans["SORT" not in str(cur.explain()["queryPlanner"]["winningPlan"])] += 1
print(f"seed {seed}: OK, {plans[1]} sorts by index, {plans[0]} not,, {n} filters")
