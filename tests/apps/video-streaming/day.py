"""day.py [seed] [steps]: a day on the platform. Every step goes to both servers and every answer is compared, then all that is stored."""
import datetime as dt, random, sys
from bson import Int64
from bson.son import SON
from pair import Pair
from streaming import *

seed, steps = int(sys.argv[1]) if len(sys.argv) > 1 else 1, int(sys.argv[2]) if len(sys.argv) > 2 else 1500
w = World(seed)
r = random.Random(seed * 7919)
p = Pair("vs_day", out=f"/tmp/vs_day_{seed}.jsonl")


def load(name, docs, n=1000):
    for i in range(0, len(docs), n):
        p.do(f"load {name}", {"insert": name, "documents": docs[i:i + n]})


before = seed % 2  # indexes before or after the data
for n in ("videos", "views", "users", "jobs", "ledger", "progress"):
    if before: p.do("indexes", make_indexes(n))
load("creators", w.creators); load("videos", w.videos); load("users", w.users); load("views", w.views)
load("fans", [SON([("_id", c["_id"]), ("n", r.randint(1, 9)), ("also", r.sample([x["_id"] for x in w.creators], r.randint(0, 3)))]) for c in w.creators])
if not before:
    for n in ("videos", "views", "users", "jobs", "ledger", "progress"):
        p.do("indexes", make_indexes(n))
p.do("a view", {"create": "ready", "viewOn": "videos", "pipeline": [{"$match": {"state": "ready"}}, {"$lookup": {"from": "creators", "localField": "creator", "foreignField": "_id", "as": "by"}}, {"$set": {"by": {"$first": "$by.name"}}}, {"$unset": ["vec", "packed"]}]})
p.do("validator", {"collMod": "ledger", "validator": {"$jsonSchema": {"required": ["c", "month", "amount", "key"], "properties": {"amount": {"bsonType": "decimal", "minimum": 0}, "kind": {"enum": ["payout", "advance", "correction"]}}}}, "validationLevel": "strict"})
ROUGH = {"taste of a user", "catalogue by subtitles", "retention", "trending", "score by vector", "search with fusion", "search with ranks"}
now, njob, nled, workers = w.now, 0, 0, ["w1", "w2", "w3"]
held = {}


def user():
    return r.choice(w.users)


def report():
    rs = reports(w, r)
    n = r.choice(list(rs))
    c, pipe = rs[n]
    p.do("report: " + n, {"aggregate": c, "pipeline": pipe, "cursor": {"batchSize": r.choice([2, 101, 1000])}}, digits=11 if n in ROUGH else 14, sort=n == "views by day and region")


def progress():
    u, v = user(), r.choice(w.videos[:80])
    pos = r.randint(0, v["dur"])
    p.do("save progress", save_progress(u["_id"], r.randrange(len(u["profiles"])), v["_id"], r.choice(DEVICES), pos, v["dur"], now - dt.timedelta(seconds=r.randint(0, 7200))))


def go_on():
    u = user()
    p.do("continue watching", {"find": "progress", "filter": {"_id.u": u["_id"], "done": r.choice([False, {"$ne": True}, True]), "pos": {"$gt": 30}}, "sort": SON([("at", -1), ("_id", 1)]), "limit": 10, "projection": r.choice([{"hist": {"$slice": 2}}, {"devs": 0}, {"hist": {"$elemMatch": {"dev": "tv"}}, "pos": 1}])})
    p.do("abandoned", {"count": "progress", "query": {"at": {"$lt": now - dt.timedelta(hours=1)}, "done": False}})


def browse():
    u = user()
    f = allowed(u["region"], u["plan"], now)
    x = r.random()
    if x < .3: f["cat"] = r.choice(CATS)
    elif x < .5: f["tags"] = {"$in": r.sample(WORDS, 3)}
    elif x < .6: f[f"subs.{u['lang']}"] = {"$exists": True}
    elif x < .7: f[f"subs.{u['lang']}.auto"] = r.random() < .5
    elif x < .8: f["creator"] = {"$in": u["follows"]}
    p.do("browse", {"find": r.choice(["videos", "ready"]), "filter": f, "sort": SON(r.choice([[("published", -1), ("_id", 1)], [("stats.views", -1), ("_id", 1)], [("dur", 1), ("published", -1), ("_id", 1)]])), "skip": r.choice([0, 0, 20]), "limit": 20, "projection": {"title": 1, "stats": 1, "rights.$": 1} if r.random() < .5 else {"title": 1, "by": 1, "rights": {"$filter": {"input": "$rights", "cond": {"$in": [u["region"], "$$this.regions"]}}}}})
    p.do("by title", {"find": "videos", "filter": {"title": {"$gte": r.choice(["ü", "Str", "ca", "O"])}}, "sort": SON([("title", 1), ("_id", 1)]), "limit": 15, "projection": {"title": 1}, "collation": {"locale": "de", "strength": 1}})


def watch():
    n = w.nview; w.nview += 1
    x = w.view(n, now); w.views.append(x)
    p.do("new view", {"insert": "views", "documents": [x]})
    p.do("count view", {"update": "videos", "updates": [{"q": {"_id": x["v"]}, "u": {"$inc": {"stats.views": 1, "stats.seconds": x["seconds"]}, "$max": {"stats.last": now}, "$push": {"recent": {"$each": [{"u": x["u"], "s": x["seconds"]}], "$slice": -3, "$sort": {"s": 1}}}}}]})
    if r.random() < .3:
        p.do("heartbeat", {"update": "views", "updates": [{"q": {"_id": n}, "u": [{"$set": {"segs": {"$concatArrays": [{"$slice": ["$segs", {"$max": [1, {"$subtract": [{"$size": "$segs"}, 1]}]}]}, [[{"$first": {"$last": "$segs"}}, {"$add": [{"$last": {"$last": "$segs"}}, 10]}]]]}, "seconds": {"$add": ["$seconds", 10]}}}]}]})


def upload():
    global njob
    v = w.video(len(w.videos)); v["state"] = "processing"; w.videos.append(v)
    p.do("upload", {"insert": "videos", "documents": [v]})
    p.do("plan jobs", {"insert": "jobs", "documents": plan_jobs(v["_id"], njob)}); njob += len(STEPS)
    if r.random() < .2:
        p.do("plan twice", {"insert": "jobs", "documents": plan_jobs(v["_id"], njob), "ordered": r.random() < .5}); njob += len(STEPS)


def work():
    n = r.choice(workers)
    if n in held and r.random() < .85:
        j = held.pop(n)
        for c in finish(j, n, {"size": r.randint(1, 10**10)}): p.do("finish job", c)
        if j["kind"].startswith("h264"):
            p.do("rendition", {"update": "videos", "updates": [{"q": {"_id": j["v"], "renditions.h": {"$ne": int(j["kind"][5:])}}, "u": {"$push": {"renditions": {"$each": [{"h": int(j["kind"][5:]), "file": f"{j['v']}/{j['kind']}", "state": "new"}], "$sort": {"h": -1}}}}}]})
        if j["kind"] == "package":
            p.do("all renditions", {"findAndModify": "videos", "query": {"_id": j["v"]}, "update": {"$set": {"renditions.$[x].state": "ready"}, "$currentDate": {}}, "arrayFilters": [{"x.state": "new", "x.h": {"$gte": 360}}], "new": True, "fields": {"renditions": 1}})
        if j["kind"] == "publish":
            p.do("publish", {"update": "videos", "updates": [{"q": {"_id": j["v"], "renditions": {"$not": {"$elemMatch": {"state": {"$ne": "ready"}}}}}, "u": {"$set": {"state": "ready", "published": now}}}]})
    else:
        held.pop(n, None)
        a = p.do("claim job", claim(n, now))
        if a.get("value"): held[n] = a["value"]


def rights():
    v = r.choice(w.videos)
    x = r.random()
    if x < .3: u, more = {"$push": {"rights": {"$each": w.rights(), "$position": 0}}}, {}
    elif x < .5: u, more = {"$pull": {"rights": {"to": {"$lt": now, "$ne": None}, "kind": r.choice(["ads", "rent"])}}}, {}
    elif x < .7: u, more = {"$set": {"rights.$[w].to": now + dt.timedelta(days=9)}, "$addToSet": {"rights.$[w].regions": {"$each": r.sample(REGIONS, 2)}}}, {"arrayFilters": [{"w.kind": "ads", "w.to": None}]}
    elif x < .85: u, more = {"$mul": {"rights.$[w].price": D("1.1")}, "$pullAll": {"rights.$[].plans": ["free"]}}, {"arrayFilters": [{"w.price": {"$type": "decimal"}}]}
    else: u, more = [{"$set": {"rights": {"$map": {"input": "$rights", "in": {"$mergeObjects": ["$$this", {"to": {"$cond": [{"$gt": ["$$this.to", "$$this.from"]}, {"$dateAdd": {"startDate": "$$this.to", "unit": "month", "amount": 1, "timezone": ZONES[r.choice(REGIONS)]}}, "$$this.to"]}}]}}}}}], {}
    p.do("change rights", {"update": "videos", "updates": [{"q": r.choice([{"_id": v["_id"]}, {"creator": v["creator"], "cat": v["cat"]}]), "u": u, "multi": True, **more}]})


def payout():
    """A month of a creator in one transaction: sums the views, writes the entry once, changes the balance."""
    global nled
    c = r.choice(w.creators); m = r.choice(["2026-10", "2026-11"])
    a = dt.datetime(2026, int(m[5:]), 1); b = dt.datetime(2026, int(m[5:]) + 1, 1)
    ss = [s.c.start_session() for s in (p.m, p.k)]
    for s in ss: s.start_transaction()
    key = f"{c['_id']}/{m}/{r.randint(0, 1)}"; nled += 1
    x = p.do("payout: sum", {"aggregate": "views", "pipeline": [{"$match": {"c": c["_id"], "start": {"$gte": a, "$lt": b}}}, {"$group": {"_id": None, "n": {"$sum": 1}, "ads": {"$sum": {"$ifNull": ["$ad", D(0)]}}}}], "cursor": {}}, sessions=ss)
    amount = x["rows"][0]["ads"] if x["rows"] else D(r.choice(["0", "-1"]))
    y = p.do("payout: entry", {"insert": "ledger", "documents": [{"_id": nled, "c": c["_id"], "month": m, "amount": amount, "key": key, "kind": r.choice(["payout"] * 6 + ["gift"])}]}, sessions=ss)
    if not y.get("writeErrors"):
        p.do("payout: balance", {"findAndModify": "creators", "query": {"_id": c["_id"]}, "update": {"$inc": {"balance": amount, "entries": Int64(1)}}, "new": True}, sessions=ss)
        p.do("payout: read back", {"aggregate": "ledger", "pipeline": [{"$match": {"c": c["_id"]}}, {"$group": {"_id": "$c", "s": {"$sum": "$amount"}}}, {"$lookup": {"from": "creators", "localField": "_id", "foreignField": "_id", "as": "b", "pipeline": [{"$project": {"balance": 1, "entries": 1}}]}}], "cursor": {}}, sessions=ss)
    for s in ss:
        s.abort_transaction() if y.get("writeErrors") or nled % 7 == 0 else s.commit_transaction()
        s.end_session()


def rollup():
    a = T0 + dt.timedelta(days=r.randint(0, 59))
    p.do("roll up", {"aggregate": "views", "pipeline": [{"$match": {"start": {"$gte": a, "$lt": a + dt.timedelta(days=2)}}}, {"$group": {"_id": SON([("v", "$v"), ("d", {"$dateToString": {"date": "$start", "format": "%Y-%m-%d"}})]), "n": {"$sum": 1}, "s": {"$sum": "$seconds"}, "regions": {"$addToSet": "$region"}}},
        {"$set": {"regions": {"$sortArray": {"input": "$regions", "sortBy": 1}}}}, {"$merge": {"into": "daily", "whenMatched": r.choice(["replace", "merge", [{"$set": {"n": "$$new.n", "s": {"$add": ["$s", 0]}, "times": {"$add": [{"$ifNull": ["$times", 0]}, 1]}}}]]), "whenNotMatched": "insert"}}], "cursor": {}})
    p.do("rolled up", {"find": "daily", "filter": {"_id.d": a.strftime("%Y-%m-%d")}, "sort": {"_id": 1}})


def mass():
    x = r.random()
    if x < .4:
        ids = [r.choice(w.videos)["_id"] for _ in range(5)]
        p.do("bulkWrite", SON([("bulkWrite", 1), ("ops", [{"update": 0, "filter": {"_id": ids[0]}, "updateMods": {"$inc": {"stats.likes": 1}}}, {"update": 1, "filter": {"_id.v": ids[1]}, "updateMods": {"$set": {"seen": True}}, "multi": True}, {"delete": 1, "filter": {"_id.v": ids[2], "done": True}, "multi": True},
              {"insert": 2, "document": {"_id": f"{ids[3]}-{r.randint(0, 3)}", "x": 1}}, {"update": 2, "filter": {"_id": ids[4]}, "updateMods": {"$bit": {"flags": {"xor": 5}}}, "upsert": True}]), ("nsInfo", [{"ns": f"{p.name}.{n}"} for n in ("videos", "progress", "marks")]), ("ordered", r.random() < .5), ("errorsOnly", False)]), db="admin")
    elif x < .6:
        p.do("distinct", {"distinct": "videos", "key": r.choice(["rights.regions", "tags", "age", "series.season", "rights.price", "chapters.at", "subs.de.words"]), "query": r.choice([{}, {"cat": "drama"}])}, sort=True)
    elif x < .8:
        p.do("like a video", {"update": "views", "updates": [{"q": {"u": user()["_id"], "liked": {"$exists": False}}, "u": {"$set": {"liked": True}}, "multi": True, "hint": "u_start"}]})
    else:
        p.do("forget a user", {"delete": "views", "deletes": [{"q": {"u": user()["_id"], "seconds": {"$lt": 60}}, "limit": 0}]})


todo = [(report, 30), (progress, 20), (go_on, 6), (browse, 15), (watch, 12), (upload, 2), (work, 12), (rights, 6), (payout, 4), (rollup, 2), (mass, 5)]
for i in range(steps):
    now += dt.timedelta(seconds=r.randint(1, 90))
    r.choices([f for f, _ in todo], [n for _, n in todo])[0]()
p.stored()
p.report()
