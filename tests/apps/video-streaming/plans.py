"""plans.py [seed] [questions] [--keep]: pages and lists of the platform over bench/make.py's data (run that first), with random filters, sorts and limits.
Compares the answers, and lists where KalkiDB reads many times the documents or takes much longer."""
import collections, datetime as dt, random, sys, time
import bson
from bson.son import SON
from pair import CODEC, Pair, show
from streaming import *

keep = "--keep" in sys.argv; a = [x for x in sys.argv[1:] if x != "--keep"]
seed, count = int(a[0]) if a else 1, int(a[1]) if len(a) > 1 else 600
D_ = "/tmp/vs-bench"
p = Pair("vs_plans", fresh=not keep)
if not keep:
    for n in ("users", "creators", "videos", "views", "progress", "jobs"):
        docs = []
        for d in bson.decode_file_iter(open(f"{D_}/data/{n}", "rb"), CODEC):
            docs.append(d)
            if len(docs) == 5000: [s.db[n].insert_many(docs) for s in (p.m, p.k)]; docs = []
        if docs: [s.db[n].insert_many(docs) for s in (p.m, p.k)]
    for n in ("videos", "views", "progress", "users", "jobs"): p.do("index", make_indexes(n))
r = random.Random(seed)
NOW = T0 + dt.timedelta(days=60)
V = lambda: f"v{int(20000 * r.random() ** 2.5)}"
U = lambda: f"u{r.randrange(50000)}"
day = lambda: T0 + dt.timedelta(days=r.randint(0, 59))


def views():
    f = {}
    for k, g in r.sample([("u", lambda: r.choice([U(), {"$in": [U() for _ in range(r.choice([2, 20]))]}])), ("v", lambda: r.choice([V(), {"$in": [V() for _ in range(5)]}])), ("c", lambda: f"c{r.randrange(500)}"), ("start", lambda: r.choice([{"$gte": day()}, {"$lt": day()}, {"$gte": day(), "$lt": day() + dt.timedelta(days=9)}])),
                         ("buf.ms", lambda: {"$gt": r.choice([10, 8900])}), ("dev", lambda: "tv"), ("seconds", lambda: {"$gt": 3000}), ("liked", lambda: r.choice([True, {"$exists": True}, {"$ne": None}])), ("region", lambda: {"$in": ["DE", "FR"]})], r.randint(1, 3)): f[k] = g()
    return "views", f, [("start", -1), ("start", 1), ("seconds", -1), ("_id", 1), ("v", 1), ("buf.ms", -1)]


def videos():
    f = {}
    for k, g in r.sample([("cat", lambda: r.choice([r.choice(CATS), {"$in": r.sample(CATS, 2)}])), ("state", lambda: r.choice(["ready", {"$ne": "blocked"}, "blocked"])), ("tags", lambda: r.choice([r.choice(WORDS), {"$all": r.sample(WORDS, 2)}, {"$in": r.sample(WORDS, 3)}])), ("creator", lambda: r.choice([f"c{r.randrange(500)}", {"$in": [f"c{r.randrange(500)}" for _ in range(9)]}])),
                         ("published", lambda: {"$lte": day()}), ("rights", lambda: allowed("DE", "basic", NOW)["rights"]), ("rights.to", lambda: {"$gte": day(), "$lt": day() + dt.timedelta(days=3)}), ("rights.regions", lambda: r.choice(["*", "TR"])), ("series.id", lambda: f"s{r.randint(0, 12)}"), ("series.season", lambda: 2), ("subs.de.words", lambda: {"$gt": 8900}), ("subs.fr", lambda: {"$exists": True}), ("dur", lambda: 90), ("age", lambda: {"$gte": 16})], r.randint(1, 3)): f[k] = g()
    return "videos", f, [("published", -1), ("stats.views", -1), ("_id", 1), ("dur", 1), ("rights.from", 1), ("series.episode", 1), ("title", 1)]


def progress():
    f = {}
    for k, g in r.sample([("_id.u", lambda: r.choice([U(), {"$in": [U() for _ in range(9)]}])), ("_id.v", lambda: V()), ("done", lambda: r.choice([False, True, {"$ne": True}])), ("at", lambda: r.choice([{"$gte": day()}, {"$lt": T0 + dt.timedelta(hours=9)}])), ("pos", lambda: {"$gt": 7000}), ("dev", lambda: "tv")], r.randint(1, 3)): f[k] = g()
    return "progress", f, [("at", -1), ("at", 1), ("pos", -1), ("_id", 1)]


def jobs():
    f = {}
    for k, g in r.sample([("state", lambda: r.choice(["queued", {"$in": ["queued", "running"]}, {"$ne": "done"}])), ("prio", lambda: r.choice([2, {"$gte": 1}])), ("lease", lambda: {"$lt": NOW}), ("v", lambda: f"v{r.randrange(20000)}"), ("kind", lambda: "probe"), ("tries", lambda: 0)], r.randint(1, 3)): f[k] = g()
    return "jobs", f, [("prio", -1), ("_id", 1), ("v", 1), ("kind", 1)]


def stages(x):
    out = [x["stage"]] if "stage" in x else []
    for k in ("inputStage",): out += stages(x[k]) if k in x else []
    for y in x.get("inputStages", []): out += stages(y)
    return out + ([x["indexName"]] if "indexName" in x else [])


slow = []
for _ in range(count):
    make = r.choices([views, videos, progress, jobs], [5, 5, 3, 2])[0]; c, f, sorts = make(); y = r.random()
    if y < .25: f = {"$or": [f, make()[1]]}
    elif y < .4: f = {**{k: v for k, v in list(f.items())[:1]}, "$or": [make()[1], make()[1]]}
    cmd = SON([("find", c), ("filter", f)])
    if r.random() < .8:
        s = r.sample(sorts, r.choice([1, 1, 2])); cmd["sort"] = SON(s + ([("_id", 1)] if "_id" not in dict(s) else []))
    if r.random() < .8: cmd["limit"] = r.choice([1, 10, 50])
    if "limit" not in cmd or "sort" not in cmd: cmd = SON([("count", c), ("query", f)]) if "sort" not in cmd or r.random() < .5 else SON(list(cmd.items()) + [("limit", 100)])
    for s in (p.m, p.k): s.run(cmd)
    n = len(p.times); p.do("page", cmd)
    ex = [s.run(SON([("explain", SON(cmd)), ("verbosity", "executionStats")])) for s in (p.m, p.k)]
    try: docs = [e["executionStats"]["totalDocsExamined"] + e["executionStats"]["totalKeysExamined"] for e in ex]
    except KeyError: continue
    _, tm, tk = p.times[n]
    if docs[1] > 8 * docs[0] + 200 or tk > 3 * tm and tk > .004: slow.append((tk / tm, docs, tm, tk, cmd, [" ".join(stages(e["queryPlanner"]["winningPlan"]))[:150] for e in ex]))
slow.sort(key=lambda x: -x[3])
for q, docs, tm, tk, cmd, st in slow[:40]: print(f"{tm * 1000:.1f} ms / {tk * 1000:.1f} ms, read {docs[0]} / {docs[1]}: {show(cmd, 420)}\n     M {st[0]}\n     K {st[1]}")
print(len(slow), "of", count, "read much more or are slower on KalkiDB"); p.report()
