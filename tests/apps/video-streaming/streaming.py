"""The data layer of a video streaming platform. Everything here only makes commands, and does not know which server gets them."""
import datetime as dt, math, random, struct
from bson import Binary, Decimal128, Int64
from bson.son import SON

T0 = dt.datetime(2026, 10, 1)
REGIONS = ["DE", "FR", "US", "BR", "IN", "JP", "TR", "GB"]
ZONES = {"DE": "Europe/Berlin", "FR": "Europe/Paris", "US": "America/New_York", "BR": "America/Sao_Paulo", "IN": "Asia/Kolkata", "JP": "Asia/Tokyo", "TR": "Europe/Istanbul", "GB": "Europe/London"}
PLANS = ["free", "basic", "premium"]
LANGS = ["en", "de", "fr", "es", "tr", "pt"]
DEVICES = ["tv", "phone", "web", "tablet"]
CATS = ["drama", "comedy", "documentary", "sport", "kids", "news"]
WORDS = """night river city winter secret garden running light ocean storm silent mountain broken summer dragon paper glass kitchen detective island train
machine letters golden desert singing wolves children stories falling stars hidden house last first long road painted sky iron bridge cooking travels
Straße Über Fluß Märchen été café rêve gecesi şehir dağ canção coração niño""".split()
DIM = 16


def D(x):
    return Decimal128(str(x))


def unit(r, base=None, spread=1.0):
    v = [r.gauss(0, 1) * spread + (base[i] if base else 0) for i in range(DIM)]
    n = math.sqrt(sum(x * x for x in v)) or 1
    return [round(x / n, 6) for x in v]


def packed(v):
    """The same vector as a BSON binary vector of float32."""
    return Binary(b"\x27\x00" + struct.pack(f"<{len(v)}f", *v), 9)


class World:
    """What the platform is filled with, the same for the same seed."""

    def __init__(self, seed, videos=300, users=200, creators=25, views=6000):
        r = self.r = random.Random(seed)
        self.now = T0 + dt.timedelta(days=60)
        self.creators = [SON([("_id", f"c{i}"), ("name", f"{r.choice(WORDS).title()} Studios {i}"), ("country", r.choice(REGIONS)), ("currency", r.choice(["EUR", "USD", "JPY"])),
                              ("tiers", [SON([("from", 0), ("rate", D("0.0021"))]), SON([("from", 50), ("rate", D("0.00335"))]), SON([("from", 200), ("rate", D("0.00512"))])][:r.randint(1, 3)]),
                              ("minimum", D(r.choice(["0.50", "1", "2.00"])))]) for i in range(creators)]
        self.centres = [unit(r) for _ in CATS]
        self.videos = [self.video(i) for i in range(videos)]
        self.users = [SON([("_id", f"u{i}"), ("plan", r.choice(PLANS)), ("region", r.choice(REGIONS)), ("lang", r.choice(LANGS)), ("born", T0 - dt.timedelta(days=r.randint(3000, 25000))),
                           ("profiles", [SON([("p", j), ("name", r.choice(WORDS)), ("kids", r.random() < .3)]) for j in range(r.randint(1, 4))]),
                           ("follows", r.sample([c["_id"] for c in self.creators], r.randint(0, 6)))]) for i in range(users)]
        self.views = [self.view(i) for i in range(views)]
        self.nview = views

    def rights(self):
        r = self.r
        out = []
        for _ in range(r.choice([1, 1, 2, 3])):
            a = T0 + dt.timedelta(days=r.randint(-60, 70), hours=r.choice([0, 0, 6]))
            w = SON([("regions", ["*"] if r.random() < .25 else r.sample(REGIONS, r.randint(1, 5))), ("from", a), ("to", r.choice([None, a + dt.timedelta(days=r.randint(5, 90))])),
                     ("plans", r.sample(PLANS, r.randint(1, 3))), ("kind", r.choice(["subscription", "rent", "ads"]))])
            if w["kind"] == "rent":
                w["price"] = D(r.choice(["2.99", "3.990", "5", "12.50"]))
            if w["regions"] == ["*"] and r.random() < .6:
                w["except"] = r.sample(REGIONS, r.randint(1, 3))
            out.append(w)
        return out

    def video(self, i):
        r = self.r
        cat = r.randrange(len(CATS))
        dur = r.choice([90, 600, 1500, 2700, 5400, 7261])
        d = SON([("_id", f"v{i}"), ("title", " ".join(r.choice(WORDS) for _ in range(r.randint(2, 5)))), ("description", " ".join(r.choice(WORDS) for _ in range(r.randint(5, 30)))),
                 ("lang", r.choice(LANGS)), ("creator", r.choice(self.creators)["_id"]), ("cat", CATS[cat]), ("tags", r.sample(WORDS, r.randint(0, 6))), ("dur", dur),
                 ("published", T0 + dt.timedelta(minutes=r.randint(-90 * 1440, 55 * 1440))), ("state", r.choice(["ready"] * 8 + ["processing", "blocked"])), ("rights", self.rights()),
                 ("vec", unit(r, self.centres[cat], .5)), ("stats", SON([("views", 0), ("seconds", Int64(0)), ("likes", r.randint(0, 500))])),
                 ("chapters", [SON([("at", j * dur // 5), ("title", r.choice(WORDS))]) for j in range(r.randint(0, 5))]),
                 ("subs", SON((l, SON([("auto", r.random() < .5), ("words", r.randint(50, 9000))])) for l in r.sample(LANGS, r.randint(0, 4))))])
        d["packed"] = packed(d["vec"])
        if r.random() < .4:
            d["series"] = SON([("id", f"s{r.randint(0, 12)}"), ("season", r.randint(1, 3)), ("episode", r.randint(1, 12))])
        if r.random() < .1:
            del d["packed"]
        if r.random() < .05:
            d["age"] = r.choice([12, 16, 18, 18.0, Int64(16), "PG"])
        return d

    def view(self, i, at=None):
        r = self.r
        u = self.users[min(int(r.paretovariate(.7)) - 1, len(self.users) - 1)] if r.random() < .5 else r.choice(self.users)
        v = self.videos[int(len(self.videos) * r.random() ** 2.5)]
        segs, pos = [], 0
        for _ in range(r.choice([1, 1, 2, 3, 6])):
            pos = max(0, min(v["dur"] - 1, pos + r.randint(-300, 400)))
            end = min(v["dur"], pos + r.randint(1, 1200))
            segs.append([pos, end])
            pos = end
        d = SON([("_id", i), ("u", u["_id"]), ("p", r.randrange(len(u["profiles"]))), ("v", v["_id"]), ("c", v["creator"]), ("region", u["region"]), ("dev", r.choice(DEVICES)),
                 ("start", at or T0 + dt.timedelta(seconds=r.randint(0, 60 * 86400), milliseconds=r.randint(0, 999))), ("segs", segs), ("seconds", sum(b - a for a, b in segs)),
                 ("buf", [SON([("at", r.randint(0, v["dur"])), ("ms", r.choice([r.randint(20, 9000), r.random() * 1000, Int64(r.randint(1, 500))]))]) for _ in range(r.choice([0, 0, 0, 1, 4]))])])
        if r.random() < .4:
            d["ad"] = D(r.choice(["0.0012", "0.01", "0.0100", "0.00037", "1E-7"]))
        if r.random() < .1:
            d["liked"] = r.random() < .8
        return d


INDEXES = {
    "videos": [("creator_1_published_-1", {"creator": 1, "published": -1}, {}), ("rights", {"rights.regions": 1, "rights.from": 1, "rights.to": 1}, {}),
               ("ready", {"cat": 1, "published": -1}, {"partialFilterExpression": {"state": "ready"}}), ("tags", {"tags": 1, "stats.views": -1}, {}),
               ("text", {"title": "text", "description": "text"}, {"weights": {"title": 8, "description": 1}, "language_override": "none"}), ("subs", {"subs.$**": 1}, {}),
               ("series", {"series.id": 1, "series.season": 1, "series.episode": 1}, {"sparse": True}), ("title_de", {"title": 1}, {"collation": {"locale": "de", "strength": 1}})],
    "views": [("u_start", {"u": 1, "start": -1}, {}), ("v_start", {"v": 1, "start": 1}, {}), ("c_start", {"c": 1, "start": 1}, {}), ("start", {"start": 1}, {}), ("buf", {"buf.ms": 1}, {})],
    "progress": [("user", {"_id.u": 1, "at": -1}, {}), ("open", {"at": 1}, {"partialFilterExpression": {"done": False}}), ("v", {"_id.v": 1}, {})],
    "jobs": [("next", {"state": 1, "prio": -1, "_id": 1}, {}), ("lease", {"lease": 1}, {"sparse": True}), ("once", {"v": 1, "kind": 1, "h": 1}, {"unique": True})],
    "users": [("follows", {"follows": 1}, {}), ("region", {"region": 1, "plan": 1}, {})],
    "ledger": [("c", {"c": 1, "month": 1}, {}), ("key", {"key": 1}, {"unique": True})],
}


def make_indexes(name, only=None):
    return {"createIndexes": name, "indexes": [SON([("key", SON(k)), ("name", n)] + list(o.items())) for n, k, o in INDEXES[name] if not only or n in only]}


# ---- viewing rights ----

def allowed(region, plan, at):
    """The filter for videos that this user may see now."""
    return {"state": "ready", "published": {"$lte": at}, "rights": {"$elemMatch": {"regions": {"$in": [region, "*"]}, "except": {"$ne": region}, "from": {"$lte": at}, "$or": [{"to": None}, {"to": {"$gt": at}}], "plans": plan}}}


def allowed_expr(region, plan, at, rights="$rights"):
    """The same as an expression, for lists that come from a $lookup."""
    return {"$anyElementTrue": [{"$map": {"input": {"$ifNull": [rights, []]}, "as": "w", "in": {"$and": [
        {"$or": [{"$in": [region, "$$w.regions"]}, {"$in": ["*", "$$w.regions"]}]}, {"$not": [{"$in": [region, {"$ifNull": ["$$w.except", []]}]}]},
        {"$lte": ["$$w.from", at]}, {"$gt": [{"$ifNull": ["$$w.to", dt.datetime(9999, 1, 1)]}, at]}, {"$in": [plan, "$$w.plans"]}]}}}]}


# ---- watch progress from many devices ----

def save_progress(u, p, v, dev, pos, dur, at):
    """The newest position wins, whatever order the devices' messages arrive in, and the last five are kept."""
    new = {"$gt": [at, {"$ifNull": ["$at", dt.datetime(1970, 1, 1)]}]}
    return {"findAndModify": "progress", "query": {"_id": SON([("u", u), ("p", p), ("v", v)])}, "upsert": True, "new": True, "update": [
        {"$set": {"pos": {"$cond": [new, pos, "$pos"]}, "dev": {"$cond": [new, dev, "$dev"]}, "dur": dur, f"devs.{dev}": {"$cond": [{"$gt": [at, {"$ifNull": [f"$devs.{dev}.at", dt.datetime(1970, 1, 1)]}]}, {"pos": pos, "at": at}, f"$devs.{dev}"]},
                  "hist": {"$slice": [{"$sortArray": {"input": {"$concatArrays": [{"$ifNull": ["$hist", []]}, [{"at": at, "pos": pos, "dev": dev}]]}, "sortBy": {"at": -1, "pos": -1}}}, 5]}, "at": {"$max": ["$at", at]}}},
        {"$set": {"done": {"$gte": [{"$divide": ["$pos", "$dur"]}, 0.95]}}}]}


# ---- the pipeline that prepares an upload ----

STEPS = {"probe": [], "h264-360": ["probe"], "h264-1080": ["probe"], "thumbs": ["probe"], "speech": ["probe"], "package": ["h264-360", "h264-1080", "thumbs"], "publish": ["package", "speech"]}


def plan_jobs(v, first):
    return [SON([("_id", first + i), ("v", v), ("kind", k), ("needs", list(n)), ("state", "waiting" if n else "queued"), ("prio", i % 3), ("tries", 0)]) for i, (k, n) in enumerate(STEPS.items())]


def claim(worker, now, lease=30):
    return {"findAndModify": "jobs", "query": {"$or": [{"state": "queued"}, {"state": "running", "lease": {"$lt": now}}]}, "sort": SON([("prio", -1), ("_id", 1)]), "new": True,
            "update": {"$set": {"state": "running", "worker": worker, "lease": now + dt.timedelta(seconds=lease)}, "$inc": {"tries": 1}}}


def finish(job, worker, out):
    return [{"update": "jobs", "updates": [{"q": {"_id": job["_id"], "state": "running", "worker": worker}, "u": {"$set": {"state": "done", "out": out}, "$unset": {"lease": "", "worker": ""}}}]},
            {"update": "jobs", "updates": [{"q": {"v": job["v"], "needs": job["kind"]}, "multi": True, "u": [{"$set": {"needs": {"$setDifference": ["$needs", [job["kind"]]]}}}, {"$set": {"state": {"$cond": [{"$and": [{"$eq": ["$needs", []]}, {"$eq": ["$state", "waiting"]}]}, "queued", "$state"]}}}]}]}]


# ---- reports ----

def merged_segments(field="$segs"):
    """Overlapping parts of one viewing as few parts, so that what was seen twice counts once."""
    return {"$reduce": {"input": {"$sortArray": {"input": field, "sortBy": 1}}, "initialValue": [], "in": {"$cond": [
        {"$and": [{"$gt": [{"$size": "$$value"}, 0]}, {"$lte": [{"$first": "$$this"}, {"$last": {"$ifNull": [{"$last": "$$value"}, [-1]]}}]}]},
        {"$concatArrays": [{"$cond": [{"$gt": [{"$size": "$$value"}, 1]}, {"$slice": ["$$value", {"$subtract": [{"$size": "$$value"}, 1]}]}, []]},
                           [[{"$first": {"$last": "$$value"}}, {"$max": [{"$last": {"$last": "$$value"}}, {"$last": "$$this"}]}]]]},
        {"$concatArrays": ["$$value", ["$$this"]]}]}}}


def reports(w, r):
    """Reports with random choices in them: name -> (collection, pipeline, whether the order is settled)."""
    v, u, c = r.choice(w.videos), r.choice(w.users), r.choice(w.creators)
    a = T0 + dt.timedelta(days=r.randint(0, 40)); b = a + dt.timedelta(days=r.choice([1, 7, 30]))
    span = {"start": {"$gte": a, "$lt": b}}
    zone = ZONES[r.choice(REGIONS)]
    q = v["vec"]
    sim = r.choice(["$similarityCosine", "$similarityDotProduct", "$similarityEuclidean"])
    words = " ".join(r.sample(WORDS, r.randint(1, 3)))
    k = r.randint(3, 25)
    may = allowed(u["region"], u["plan"], w.now)
    top = [{"$sort": SON([("score", -1), ("_id", 1)])}, {"$limit": k}]
    out = {
        "home page: categories": ("videos", [{"$match": may}, {"$setWindowFields": {"partitionBy": "$cat", "sortBy": {"published": -1}, "output": {"rank": {"$rank": {}}}}},
                                             {"$match": {"rank": {"$lte": 5}}}, {"$sort": SON([("cat", 1), ("rank", 1), ("_id", 1)])}, {"$project": {"title": 1, "cat": 1, "rank": 1}}]),
        "rights as expression": ("videos", [{"$match": {"$expr": {"$ne": [{"$and": [{"$eq": ["$state", "ready"]}, {"$lte": ["$published", w.now]}, allowed_expr(u["region"], u["plan"], w.now)]}, False]}}}, {"$sort": {"_id": 1}}, {"$project": {"_id": 1}}]),
        "rights that end soon": ("videos", [{"$unwind": {"path": "$rights", "includeArrayIndex": "n"}}, {"$match": {"rights.to": {"$gte": a, "$lt": b}, "rights.regions": r.choice([u["region"], "*"])}},
                                            {"$group": {"_id": {"$dateTrunc": {"date": "$rights.to", "unit": "week", "timezone": zone, "startOfWeek": "mon"}}, "videos": {"$addToSet": "$_id"}, "n": {"$sum": 1}}},
                                            {"$set": {"videos": {"$sortArray": {"input": "$videos", "sortBy": 1}}}}, {"$sort": {"_id": 1}}]),
        "availability calendar": ("videos", [{"$match": {"_id": {"$in": [x["_id"] for x in r.sample(w.videos, 20)]}}}, {"$unwind": "$rights"},
                                             {"$set": {"day": {"$map": {"input": {"$range": [0, {"$min": [40, {"$dateDiff": {"startDate": "$rights.from", "endDate": {"$ifNull": ["$rights.to", w.now]}, "unit": "day", "timezone": zone}}]}, 7]}, "in": {"$dateAdd": {"startDate": "$rights.from", "unit": "day", "amount": "$$this", "timezone": zone}}}}}},
                                             {"$unwind": "$day"}, {"$group": {"_id": {"$dateToString": {"date": "$day", "format": "%G-W%V %Z", "timezone": zone}}, "v": {"$addToSet": "$_id"}}}, {"$project": {"n": {"$size": "$v"}}}, {"$sort": {"_id": 1}}]),
        "retention": ("views", [{"$match": {"v": v["_id"]}}, {"$unwind": "$segs"}, {"$project": {"s": {"$range": [{"$floor": {"$divide": [{"$first": "$segs"}, 60]}}, {"$ceil": {"$divide": [{"$last": "$segs"}, 60]}}]}, "u": 1}},
                                {"$unwind": "$s"}, {"$group": {"_id": {"m": "$s", "u": "$u"}}}, {"$group": {"_id": "$_id.m", "people": {"$sum": 1}}}, {"$densify": {"field": "_id", "range": {"step": 1, "bounds": [0, 30]}}},
                                {"$fill": {"sortBy": {"_id": 1}, "output": {"people": {"value": 0}}}},
                                {"$setWindowFields": {"sortBy": {"_id": 1}, "output": {"smooth": {"$avg": "$people", "window": {"documents": [-2, 2]}}, "drop": {"$derivative": {"input": "$people"}, "window": {"documents": [-1, 0]}}}}}]),
        "seen once": ("views", [{"$match": {"v": v["_id"], **span}}, {"$set": {"m": merged_segments()}}, {"$set": {"net": {"$sum": {"$map": {"input": "$m", "in": {"$subtract": [{"$last": "$$this"}, {"$first": "$$this"}]}}}}}},
                                {"$sort": {"_id": 1}}, {"$project": {"m": 1, "net": 1, "seconds": 1}}]),
        "stalls by device": ("views", [{"$match": span}, {"$unwind": "$buf"}, {"$group": {"_id": "$dev", "p": {"$percentile": {"input": "$buf.ms", "p": [.5, .95, .99], "method": "approximate"}}, "med": {"$median": {"input": "$buf.ms", "method": "approximate"}},
                                                                                              "worst": {"$topN": {"n": 3, "sortBy": SON([("buf.ms", -1), ("_id", 1)]), "output": ["$_id", "$buf.ms"]}}, "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}]),
        "hours of the day": ("views", [{"$match": span}, {"$group": {"_id": SON([("d", {"$isoDayOfWeek": {"date": "$start", "timezone": zone}}), ("h", {"$hour": {"date": "$start", "timezone": zone}})]), "s": {"$sum": "$seconds"}, "u": {"$addToSet": "$u"}}},
                                       {"$project": {"s": 1, "u": {"$size": "$u"}}}, {"$sort": {"_id": 1}}]),
        "watched together": ("views", [{"$match": {"v": v["_id"]}}, {"$group": {"_id": "$u"}}, {"$lookup": {"from": "views", "localField": "_id", "foreignField": "u", "pipeline": [{"$match": {"v": {"$ne": v["_id"]}, "seconds": {"$gt": 200}}}, {"$group": {"_id": "$v", "s": {"$sum": "$seconds"}}}], "as": "o"}},
                                       {"$unwind": "$o"}, {"$group": {"_id": "$o._id", "score": {"$sum": 1}, "s": {"$sum": "$o.s"}}}, *top, {"$lookup": {"from": "videos", "localField": "_id", "foreignField": "_id", "as": "v", "pipeline": [{"$project": {"_id": 0, "title": 1, "ok": allowed_expr(u["region"], u["plan"], w.now)}}]}}, {"$match": {"v.ok": True}}]),
        "taste of a user": ("views", [{"$match": {"u": u["_id"]}}, {"$sort": SON([("start", -1), ("_id", 1)])}, {"$limit": 40}, {"$lookup": {"from": "videos", "localField": "v", "foreignField": "_id", "as": "v"}}, {"$unwind": "$v"},
                                      {"$set": {"weight": {"$multiply": [{"$min": [1, {"$divide": ["$seconds", "$v.dur"]}]}, {"$exp": {"$divide": [{"$dateDiff": {"startDate": w.now, "endDate": "$start", "unit": "day"}}, 14]}}]}}},
                                      {"$unwind": {"path": "$v.vec", "includeArrayIndex": "i"}}, {"$group": {"_id": "$i", "x": {"$sum": {"$multiply": ["$weight", "$v.vec"]}}}}, {"$sort": {"_id": 1}}, {"$group": {"_id": None, "taste": {"$push": "$x"}}},
                                      {"$lookup": {"from": "videos", "let": {"t": "$taste"}, "as": "best", "pipeline": [{"$match": may}, {"$project": {"score": {"$round": [{"$similarityCosine": ["$$t", "$vec"]}, 9]}}}, *top]}}, {"$project": {"taste": 0}}]),
        "similar videos": ("videos", [{"$match": {"_id": {"$ne": v["_id"]}, **may}}, {"$project": {"title": 1, "score": {sim: {"vectors": [q, "$vec"], "score": r.random() < .5}}}}, *top]),
        "similar, packed": ("videos", [{"$match": {"packed": {"$exists": True}}}, {"$project": {"score": {sim: [packed(q), "$packed"]}}}, *top]),
        "similar, mixed": ("videos", [{"$project": {"score": {sim: [r.choice([packed(q), q]), {"$ifNull": ["$packed", "$vec"]}]}}}, *top]),
        "score by vector": ("videos", [{"$match": may}, {"$score": {"score": {sim: [q, "$vec"]}, "normalization": r.choice(["none", "sigmoid", "minMaxScaler"]), "weight": r.choice([.3, 1])}}, {"$set": {"score": {"$round": [{"$meta": "score"}, 9]}}}, *top, {"$project": {"score": 1}}]),
        "search with fusion": ("videos", [{"$scoreFusion": {"input": {"pipelines": SON([("text", [{"$match": {"$text": {"$search": words}, "state": "ready"}}, {"$score": {"score": {"$meta": "textScore"}, "normalization": "none"}}, {"$limit": 1000}]),
                                                                                    ("like", [{"$match": {"cat": v["cat"]}}, {"$score": {"score": {"$similarityCosine": [q, "$vec"]}, "normalization": "none"}}])]), "normalization": r.choice(["none", "sigmoid", "minMaxScaler"])},
                                                               "combination": {"weights": {"text": r.choice([1, .5, 2]), "like": r.choice([1, 3])}, "method": "avg"}, "scoreDetails": r.random() < .5}},
                                          {"$set": {"score": {"$round": [{"$meta": "score"}, 8]}}}, *top, {"$project": {"score": 1, "title": 1}}]),
        "search with ranks": ("videos", [{"$rankFusion": {"input": {"pipelines": SON([("text", [{"$match": {"$text": {"$search": words}}}, {"$sort": SON([("score", {"$meta": "textScore"}), ("_id", 1)])}, {"$limit": 30}]),
                                                                                   ("new", [{"$match": {"cat": v["cat"]}}, {"$sort": SON([("published", -1), ("_id", 1)])}, {"$limit": 30}])])}, "combination": {"weights": {"text": 2}}}},
                                         {"$set": {"score": {"$round": [{"$meta": "score"}, 10]}}}, *top, {"$project": {"score": 1}}]),
        "text search": ("videos", [{"$match": {"$text": {"$search": words + r.choice(["", " -light", ' "city"'])}, **may}}, {"$set": {"score": {"$meta": "textScore"}}}, *top, {"$facet": {"rows": [{"$project": {"score": 1, "title": 1}}], "cats": [{"$sortByCount": "$cat"}, {"$sort": SON([("count", -1), ("_id", 1)])}], "len": [{"$bucket": {"groupBy": "$dur", "boundaries": [0, 600, 3600], "default": "long"}}]}}]),
        "binge": ("views", [{"$match": {"u": {"$in": [x["_id"] for x in r.sample(w.users, 25)]}}}, {"$setWindowFields": {"partitionBy": SON([("u", "$u"), ("p", "$p")]), "sortBy": {"start": 1}, "output": {"before": {"$shift": {"output": {"$dateAdd": {"startDate": "$start", "unit": "second", "amount": "$seconds"}}, "by": -1}}}}},
                            {"$set": {"new": {"$cond": [{"$gt": [{"$dateDiff": {"startDate": {"$ifNull": ["$before", dt.datetime(2000, 1, 1)]}, "endDate": "$start", "unit": "hour"}}, 12]}, 1, 0]}}},
                            {"$setWindowFields": {"partitionBy": SON([("u", "$u"), ("p", "$p")]), "sortBy": SON([("start", 1), ("_id", 1)]), "output": {"sitting": {"$sum": "$new", "window": {"documents": ["unbounded", "current"]}}}}},
                            {"$group": {"_id": SON([("u", "$u"), ("p", "$p"), ("n", "$sitting")]), "videos": {"$push": "$v"}, "s": {"$sum": "$seconds"}, "from": {"$min": "$start"}}}, {"$match": {"videos.2": {"$exists": True}}}, {"$sort": {"_id": 1}}]),
        "who follows whom": ("creators", [{"$match": {"_id": c["_id"]}}, {"$graphLookup": {"from": "fans", "startWith": "$_id", "connectFromField": "also", "connectToField": "_id", "as": "near", "maxDepth": r.randint(0, 3), "depthField": "d", "restrictSearchWithMatch": {"n": {"$gt": r.randint(0, 5)}}}},
                                          {"$project": {"near": {"$sortArray": {"input": {"$map": {"input": "$near", "in": ["$$this.d", "$$this._id"]}}, "sortBy": 1}}}}]),
        "series, next episode": ("progress", [{"$match": {"_id.u": u["_id"]}}, {"$lookup": {"from": "videos", "localField": "_id.v", "foreignField": "_id", "as": "v"}}, {"$set": {"s": {"$first": "$v.series"}}}, {"$match": {"s": {"$ne": None}}},
                                              {"$lookup": {"from": "videos", "let": {"id": "$s.id", "n": {"$add": [{"$multiply": ["$s.season", 100]}, "$s.episode"]}}, "as": "next", "pipeline": [
                                                  {"$match": {"$expr": {"$and": [{"$eq": ["$series.id", "$$id"]}, {"$gt": [{"$add": [{"$multiply": ["$series.season", 100]}, "$series.episode"]}, "$$n"]}]}}}, {"$sort": SON([("series.season", 1), ("series.episode", 1), ("_id", 1)])}, {"$limit": 1}, {"$project": {"series": 1}}]}},
                                              {"$sort": {"_id": 1}}, {"$project": {"s": 1, "next": 1, "pos": 1}}]),
        "creator's month": ("views", [{"$match": {"c": c["_id"]}}, {"$group": {"_id": {"$dateTrunc": {"date": "$start", "unit": "month", "timezone": zone}}, "views": {"$sum": 1}, "ads": {"$sum": "$ad"}, "avg": {"$avg": "$ad"}, "min": {"$min": "$ad"}, "max": {"$max": "$ad"}, "s": {"$sum": "$seconds"}}},
                                      {"$lookup": {"from": "creators", "pipeline": [{"$match": {"_id": c["_id"]}}], "as": "c"}}, {"$set": {"c": {"$first": "$c"}}}, {"$set": {"due": {"$sum": {"$map": {"input": {"$range": [0, {"$size": "$c.tiers"}]}, "as": "i", "in": {"$let": {
                                          "vars": {"t": {"$arrayElemAt": ["$c.tiers", "$$i"]}, "to": {"$ifNull": [{"$getField": {"field": "from", "input": {"$arrayElemAt": ["$c.tiers", {"$add": ["$$i", 1]}]}}}, Int64(2**60)]}},
                                          "in": {"$multiply": ["$$t.rate", {"$max": [0, {"$subtract": [{"$min": ["$views", "$$to"]}, "$$t.from"]}]}]}}}}}}}},
                                      {"$set": {"total": {"$round": [{"$add": ["$due", "$ads"]}, 2]}, "even": {"$mod": [{"$toLong": "$s"}, 7]}}}, {"$unset": "c"}, {"$sort": {"_id": 1}}]),
        "trending": ("views", [{"$match": {"start": {"$gte": a - dt.timedelta(days=7), "$lt": b}}}, {"$group": {"_id": "$v", "new": {"$sum": {"$cond": [{"$gte": ["$start", a]}, 1, 0]}}, "old": {"$sum": {"$cond": [{"$lt": ["$start", a]}, 1, 0]}}}},
                               {"$set": {"score": {"$round": [{"$divide": [{"$subtract": ["$new", "$old"]}, {"$sqrt": {"$add": ["$old", 1]}}]}, 6]}}}, *top, {"$setWindowFields": {"sortBy": {"score": -1}, "output": {"rank": {"$denseRank": {}}, "scaled": {"$minMaxScaler": {"input": "$score"}}, "ema": {"$expMovingAvg": {"input": "$score", "N": 3}}}}}]),
        "people at once": ("views", [{"$match": span}, {"$project": {"e": [SON([("t", "$start"), ("d", 1)]), SON([("t", {"$dateAdd": {"startDate": "$start", "unit": "second", "amount": "$seconds"}}), ("d", -1)])], "region": 1}}, {"$unwind": "$e"},
                                     {"$setWindowFields": {"partitionBy": "$region", "sortBy": SON([("e.t", 1), ("e.d", 1), ("_id", 1)]), "output": {"now": {"$sum": "$e.d", "window": {"documents": ["unbounded", "current"]}}}}}, {"$group": {"_id": "$region", "peak": {"$max": "$now"}, "when": {"$top": {"sortBy": SON([("now", -1), ("e.t", 1)]), "output": "$e.t"}}}}, {"$sort": {"_id": 1}}]),
        "catalogue by subtitles": ("videos", [{"$project": {"s": {"$objectToArray": "$subs"}, "cat": 1}}, {"$unwind": "$s"}, {"$group": {"_id": SON([("l", "$s.k"), ("cat", "$cat")]), "n": {"$sum": 1}, "auto": {"$avg": {"$cond": ["$s.v.auto", 1, 0]}}, "words": {"$stdDevPop": "$s.v.words"}}}, {"$sort": {"_id": 1}},
                                              {"$group": {"_id": "$_id.l", "cats": {"$push": {"k": "$_id.cat", "v": ["$n", "$auto"]}}}}, {"$project": {"cats": {"$arrayToObject": "$cats"}}}, {"$sort": {"_id": 1}}]),
        "lengths": ("videos", [{"$bucketAuto": {"groupBy": "$dur", "buckets": r.randint(2, 6), "granularity": r.choice(["R5", "1-2-5", "POWERSOF2", "E6"]), "output": {"n": {"$sum": 1}, "ids": {"$minN": {"input": "$_id", "n": 3}}}}}]),
        "views by day and region": ("views", [{"$match": span}, {"$group": {"_id": SON([("d", {"$dateTrunc": {"date": "$start", "unit": "day", "timezone": zone}}), ("r", "$region")]), "n": {"$sum": 1}}}, {"$replaceWith": {"$mergeObjects": ["$_id", {"n": "$n"}]}},
                                              {"$densify": {"field": "d", "partitionByFields": ["r"], "range": {"step": 1, "unit": "day", "bounds": "partition"}}}, {"$fill": {"partitionByFields": ["r"], "sortBy": {"d": 1}, "output": {"n": {"method": r.choice(["linear", "locf"])}}}}, {"$sort": SON([("r", 1), ("d", 1)])}]),
        "missing index vector search": ("videos", [{"$vectorSearch": {"index": "vec", "path": "vec", "queryVector": q, "numCandidates": 50, "limit": 5}}]),
        "atlas search": ("videos", [{"$search": {"index": "default", "text": {"query": words, "path": "title"}}}]),
    }
    return out
