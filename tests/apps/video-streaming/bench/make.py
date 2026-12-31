"""make.py [folder]: the data and the commands of the benchmark, as BSON files that bench replays. The same for every run."""
import datetime as dt, math, os, random, sys
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
import bson, streaming
from bson import Binary, Int64, ObjectId
from bson.son import SON
from streaming import *

out = sys.argv[1] if len(sys.argv) > 1 else "/tmp/vs-bench"; os.makedirs(f"{out}/data", exist_ok=True); os.makedirs(f"{out}/ops", exist_ok=True)
streaming.DIM = 128
V, U, C, N, FILES = 20_000, 50_000, 500, 500_000, 250
w = World(7, videos=V, users=U, creators=C, views=0); r = w.r


def write(name, docs, folder="data"):
    n = 0
    with open(f"{out}/{folder}/{name}", "wb") as f:
        for d in docs: f.write(bson.encode(d)); n += 1
    print(name, n)


for v in w.videos: v.pop("packed", None)
for c in w.creators: c["balance"] = D("0.00")
write("videos", w.videos); write("users", w.users); write("creators", w.creators)
write("views", (w.view(i) for i in range(N)))
def prog():
    seen = set()
    while len(seen) < 200_000:
        u, v = r.randrange(U), r.randrange(V)
        if (u, v) in seen: continue
        seen.add((u, v)); d = w.videos[v]["dur"]; pos = r.randint(0, d); at = T0 + dt.timedelta(seconds=r.randint(0, 60 * 86400)); dev = r.choice(DEVICES)
        yield SON([("_id", SON([("u", f"u{u}"), ("p", 0), ("v", f"v{v}")])), ("at", at), ("dev", dev), ("devs", {dev: {"pos": pos, "at": at}}), ("done", pos / d >= .95), ("dur", d), ("hist", [{"at": at, "pos": pos, "dev": dev}]), ("pos", pos)])
write("progress", prog())
write("jobs", (SON([("_id", i), ("v", f"v{i}"), ("kind", "probe"), ("needs", []), ("state", "queued"), ("prio", i % 3), ("tries", 0)]) for i in range(200_000)))
CS = 261120
blob = [r.randbytes(CS) for _ in range(16)]
SIZE = 12 * CS  # about 3 MB each
def fid(i): return ObjectId(f"{i:024x}")
write("media.files", (SON([("_id", fid(i)), ("length", Int64(SIZE)), ("chunkSize", CS), ("uploadDate", T0), ("filename", f"v{i}/1080.mp4")]) for i in range(FILES)))
write("media.chunks", (SON([("_id", ObjectId(f"{1:08x}{i * 100 + n:016x}")), ("files_id", fid(i)), ("n", n), ("data", Binary(i.to_bytes(4, "big") + blob[(i + n) % 16][4:]))]) for i in range(FILES) for n in range(12)))
ix = {**INDEXES, "media.chunks": [("files_id_1_n_1", {"files_id": 1, "n": 1}, {"unique": True})]}; streaming.INDEXES.update(ix)
write("indexes", [SON(make_indexes(n)) for n in ("videos", "views", "progress", "users", "jobs", "media.chunks")] + [SON([("create", "playlog"), ("capped", True), ("size", 50_000_000)]), SON([("create", "ledger")]), SON([("create", "daily")])], "ops")

K = 2000
some = lambda f, n=K: [{"cmds": f()} for _ in range(n)]
hot = lambda: w.videos[int(V * r.random() ** 2.5)]
def user(): return r.choice(w.users)
def agg(c, p): return SON([("aggregate", c), ("pipeline", p), ("cursor", {"batchSize": 5000})])
def rep(name):
    def f():
        c, p = reports(w, r)[name]; return [agg(c, p)]
    return f
def browse():
    u = user(); f = allowed(u["region"], u["plan"], w.now); f["cat"] = r.choice(CATS)
    return [SON([("find", "videos"), ("filter", f), ("sort", SON([("published", -1)])), ("limit", 20), ("projection", {"title": 1, "creator": 1, "dur": 1, "stats": 1})])]
def go_on(): return [SON([("find", "progress"), ("filter", {"_id.u": user()["_id"], "done": False}), ("sort", {"at": -1}), ("limit", 10)])]
def save(): v = hot(); return [SON(save_progress(user()["_id"], 0, v["_id"], r.choice(DEVICES), r.randint(0, v["dur"]), v["dur"], w.now + dt.timedelta(seconds=r.randint(0, 10**6))))]
def view():
    x = w.view(0, w.now); del x["_id"]
    return [SON([("insert", "views"), ("documents", [x])]), SON([("update", "videos"), ("updates", [{"q": {"_id": x["v"]}, "u": {"$inc": {"stats.views": 1, "stats.seconds": x["seconds"]}, "$max": {"stats.last": w.now}}}])])]
def log(): return [SON([("insert", "playlog"), ("documents", [SON([("s", r.randint(1, 10**6)), ("v", hot()["_id"]), ("ev", r.choice(["play", "pause", "stall"])), ("t", r.randint(0, 7000)), ("at", w.now), ("q", {"h": 1080, "ms": r.randint(5, 900)})])])])]
def rng():
    i = fid(r.randrange(FILES)); a = r.randint(0, 8)
    return [SON([("find", "media.files"), ("filter", {"_id": i}), ("limit", 1), ("singleBatch", True)]), SON([("find", "media.chunks"), ("filter", {"files_id": i, "n": {"$gte": a, "$lte": a + 3}}), ("sort", {"n": 1})])]
def up():
    return [SON([("insert", "media.chunks"), ("documents", [SON([("files_id", "NEW"), ("n", n), ("data", Binary(r.choice(blob)))]) for n in range(4)])]), SON([("insert", "media.files"), ("documents", [SON([("_id", "NEW"), ("length", Int64(4 * CS)), ("chunkSize", CS), ("uploadDate", w.now), ("filename", "up.mp4")])])])]
def pay():
    c = r.choice(w.creators)["_id"]; x = D(f"{r.randint(1, 99999) / 1000}")
    return [SON([("insert", "ledger"), ("documents", [SON([("c", c), ("month", "2026-11"), ("amount", x), ("kind", "payout")])])]), SON([("update", "creators"), ("updates", [{"q": {"_id": c}, "u": {"$inc": {"balance": x, "entries": 1}}}])]), SON([("find", "creators"), ("filter", {"_id": c}), ("limit", 1), ("singleBatch", True)])]
def search():
    u = user(); return [agg("videos", [{"$match": {"$text": {"$search": " ".join(r.sample(WORDS, 2))}, **allowed(u["region"], u["plan"], w.now)}}, {"$sort": SON([("score", {"$meta": "textScore"}), ("_id", 1)])}, {"$limit": 20}, {"$project": {"title": 1, "score": {"$meta": "textScore"}}}])]
def like():
    v, u = hot(), user(); return [agg("videos", [{"$match": {"cat": v["cat"], **allowed(u["region"], u["plan"], w.now)}}, {"$project": {"title": 1, "score": {"$similarityCosine": [v["vec"], "$vec"]}}}, {"$sort": SON([("score", -1), ("_id", 1)])}, {"$limit": 20}])]
def fused():
    v = hot(); return [agg("videos", [{"$scoreFusion": {"input": {"pipelines": SON([("text", [{"$match": {"$text": {"$search": r.choice(WORDS)}}}]), ("like", [{"$match": {"cat": v["cat"], "state": "ready"}}, {"$score": {"score": {"$similarityCosine": [v["vec"], "$vec"]}, "normalization": "none"}}])]), "normalization": "minMaxScaler"}, "combination": {"weights": {"text": 1, "like": 2}}}}, {"$limit": 20}, {"$project": {"title": 1, "score": {"$meta": "score"}}}])]
def rights():
    return [SON([("update", "videos"), ("updates", [SON([("q", {"creator": r.choice(w.creators)["_id"]}), ("u", {"$set": {"rights.$[x].to": w.now + dt.timedelta(days=r.randint(5, 50))}}), ("multi", True), ("arrayFilters", [{"x.kind": "ads"}])])])])]
def rollup():
    a = T0 + dt.timedelta(days=r.randint(0, 59)); return [agg("views", [{"$match": {"start": {"$gte": a, "$lt": a + dt.timedelta(days=1)}}}, {"$group": {"_id": SON([("v", "$v"), ("d", {"$dateTrunc": {"date": "$start", "unit": "day"}})]), "n": {"$sum": 1}, "s": {"$sum": "$seconds"}}}, {"$merge": {"into": "daily", "whenMatched": "replace"}}])]
OPS = [("open a video page (2 reads by id)", 16, "plain", lambda: [SON([("find", "videos"), ("filter", {"_id": hot()["_id"]}), ("limit", 1), ("singleBatch", True)]), SON([("find", "users"), ("filter", {"_id": user()["_id"]}), ("limit", 1), ("singleBatch", True)])], K),
       ("browse a category with viewing rights", 16, "plain", browse, K), ("continue watching", 16, "plain", go_on, K), ("save watch progress", 16, "plain", save, 50_000), ("start a view (insert and count)", 16, "plain", view, 20_000), ("write to the playback log (capped)", 16, "plain", log, K),
       ("read 1 MB of a video from GridFS", 16, "plain", rng, K), ("upload 1 MB to GridFS", 4, "upload", up, 40), ("take and finish a pipeline job", 8, "job", lambda: [SON(claim("w", w.now))], 1), ("pay a creator (transaction)", 16, "tx", pay, K),
       ("search by text with rights", 16, "plain", search, K), ("similar titles (128 numbers each)", 8, "plain", like, 500), ("search by text and similarity", 8, "plain", fused, 500), ("watched together", 8, "plain", rep("watched together"), 500), ("taste of a user", 8, "plain", rep("taste of a user"), 200),
       ("retention of a video", 8, "plain", rep("retention"), 500), ("stalls by device", 4, "plain", rep("stalls by device"), 200), ("views by day and region", 4, "plain", rep("views by day and region"), 200), ("a creator's month", 8, "plain", rep("creator's month"), 500), ("people watching at once", 4, "plain", rep("people at once"), 200),
       ("change a creator's viewing rights", 8, "plain", rights, K), ("roll up a day ($merge)", 4, "plain", rollup, 200), ("one worker alone: a pipeline job", 1, "job", lambda: [SON(claim("w", w.now))], 1)]
write("list", [SON([("name", n), ("clients", c), ("kind", k), ("cmds", [x["cmds"] for x in ([{"cmds": []}])])]) for n, c, k, f, m in OPS], "ops")
for i, (n, c, k, f, m) in enumerate(OPS): write(f"{i:02}", some(f, m), "ops")
