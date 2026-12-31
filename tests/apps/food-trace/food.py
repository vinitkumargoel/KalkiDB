"""Food from farm to shop. Nothing here knows which server it talks to: `do(name, command, **options)` sends a command and gives the documents or the reply.

lots      a batch of food: what it was made from, where it is, how much is left
links     one edge for each time that food went from one lot into another. Rework leads back into earlier lots, so there are cycles
ledger    a chain of events for each site. Each holds the hash of the one before, over the bytes of the document as stored
scans     what the hand scanners send, often late, twice or out of order
readings  temperatures, a time series
certs     certificates that expire, each with a TTL date
recalls   a recall, with all lots it reaches and how far each site has got"""
import datetime, hashlib, random
import bson
from bson import Binary, Code, Decimal128 as Dec, Int64, ObjectId, Regex, Timestamp

UTC = datetime.timezone.utc
T0 = datetime.datetime(2026, 3, 1, 5, tzinfo=UTC)
KINDS = ["farm", "dairy", "mill", "plant", "depot", "shop"]
GOODS = {"farm": ["wheat", "milk", "tomato", "basil", "Käse", "crème"], "dairy": ["butter", "cheese", "Käse", "crème"], "mill": ["flour", "bran"], "plant": ["pizza", "sauce", "soup", "Pesto"]}
ALLERGENS = ["gluten", "milk", "nuts", "soy", "egg", "sulphite"]
def lim(n): return Dec(str(n))
def at(minutes): return T0 + datetime.timedelta(minutes=minutes)

INDEXES = {
    "lots": [{"key": {"from.lot": 1}, "name": "from"}, {"key": {"site": 1, "status": 1, "best": 1}, "name": "shelf"}, {"key": {"gtin": 1, "batch": 1}, "name": "gtin", "unique": True, "partialFilterExpression": {"gtin": {"$exists": True}}},
             {"key": {"attrs.$**": 1}, "name": "attrs"}, {"key": {"tags": 1}, "name": "tags"}, {"key": {"held": 1}, "name": "held", "sparse": True}],
    "links": [{"key": {"f": 1, "t": 1}, "name": "ft"}, {"key": {"t": 1, "f": 1}, "name": "tf"}, {"key": {"at": 1}, "name": "at"}],
    "ledger": [{"key": {"site": 1, "seq": 1}, "name": "chain", "unique": True}, {"key": {"body.lots": 1}, "name": "lots"}, {"key": {"hash": "hashed"}, "name": "hash"}],
    "scans": [{"key": {"dev": 1, "n": 1}, "name": "once", "unique": True}, {"key": {"lot": 1, "at": -1}, "name": "lot"}],
    "certs": [{"key": {"gone": 1}, "name": "ttl", "expireAfterSeconds": 0}, {"key": {"site": 1, "until": -1}, "name": "site"}],
    "recalls": [{"key": {"open": 1, "reach.lot": 1}, "name": "open", "partialFilterExpression": {"open": True}}],
}
LOT = {"$jsonSchema": {"bsonType": "object", "required": ["_id", "site", "qty", "status", "made"], "properties": {
    "qty": {"bsonType": "decimal", "minimum": 0, "description": "what is left"}, "status": {"enum": ["open", "used", "shipped", "held", "destroyed", "sold"]},
    "from": {"bsonType": "array", "items": {"bsonType": "object", "required": ["lot", "qty"], "properties": {"lot": {"bsonType": "string", "pattern": "^L"}, "qty": {"bsonType": "decimal"}}}}}}}

def digest(prev, body): return hashlib.sha256(prev.encode() + bson.encode(body)).hexdigest()

class Trace:
    def __init__(self, do, seed=1, sites=24):
        self.do, self.r = do, random.Random(seed)
        self.sites = [{"_id": f"S{i:03}", "kind": KINDS[i % 6], "zone": ["Europe/Berlin", "America/New_York", "Asia/Kolkata", "Australia/Lord_Howe"][i % 4], "pos": {"type": "Point", "coordinates": [self.r.uniform(-20, 40), self.r.uniform(35, 65)]}, "name": self.r.choice(["Hof", "Älpli", "mill", "Ölmühle", "zebra", "Zoo"]) + f" {i}"} for i in range(sites)]
        self.t, self.nl, self.lots, self.where, self.head, self.dev, self.nr, self.nc = 0, 0, [], {}, {}, {}, 0, 0
        self.lost = []
    def setup(self, schema=True):
        do = self.do
        do("create", {"create": "lots", **({"validator": LOT} if schema else {})}); do("create", {"create": "readings", "timeseries": {"timeField": "at", "metaField": "m", "granularity": "minutes"}})
        do("create", {"create": "certs", "changeStreamPreAndPostImages": {"enabled": True}})
        for c, ix in INDEXES.items(): do("index", {"createIndexes": c, "indexes": ix})
        do("insert", {"insert": "sites", "documents": self.sites}); do("index", {"createIndexes": "sites", "indexes": [{"key": {"pos": "2dsphere"}, "name": "pos"}]})
        do("view", {"create": "chain", "viewOn": "links", "pipeline": [{"$lookup": {"from": "lots", "localField": "t", "foreignField": "_id", "as": "l", "pipeline": [{"$project": {"site": 1, "status": 1, "product": 1}}]}}, {"$set": {"l": {"$first": "$l"}}}, {"$match": {"l.status": {"$ne": "destroyed"}}}]})
        do("view", {"create": "onhand", "viewOn": "lots", "pipeline": [{"$match": {"status": {"$in": ["open", "held"]}}}, {"$project": {"from": 0, "attrs": 0}}]})

    # ---- the chain of events
    def body(self, kind, lots, more):
        """A body with fields in an order of its own, and values of odd types. All of it must come back to the byte."""
        r = self.r
        odd = [("n", lambda: r.choice([1, 1.0, Int64(1), Dec("1.0"), Dec("1.00"), -0.0, Dec("-0"), Dec("1E+3"), float("inf"), Int64(2**53 + 1)])), ("10", lambda: "ten"), ("2", lambda: "two"), ("", lambda: "no name"), ("ünï", lambda: "e\u0301 é \U0001F9C0"),
               ("sig", lambda: Binary(r.randbytes(r.choice([0, 1, 32])), r.choice([0, 0, 5, 128]))), ("ts", lambda: Timestamp(r.randrange(1 << 31), r.randrange(9))), ("re", lambda: Regex("^L[0-9]+", "i")), ("js", lambda: Code("x+1", {"x": 1})), ("nul", lambda: None),
               ("nest", lambda: {"z": 1, "a": [[], {}, [None, {"b": 1, "a": 2}]], "m": {"y": 1.5, "b": True}}), ("oid", lambda: ObjectId(r.randbytes(12))), ("when", lambda: at(r.randrange(10**6)).replace(microsecond=r.randrange(1000) * 1000))]
        b = [("kind", kind), ("lots", lots), ("at", at(self.t)), *more.items(), *((k, f()) for k, f in r.sample(odd, r.randint(0, 4)))]
        r.shuffle(b); return dict(b)
    def log(self, site, kind, lots, **more):
        seq, prev = self.head.get(site, (0, "0" * 64)); b = self.body(kind, lots, more); h = digest(prev, b); self.head[site] = (seq + 1, h)
        self.do("ledger", {"insert": "ledger", "documents": [{"_id": {"site": site, "seq": seq}, "site": site, "seq": seq, "prev": prev, "hash": h, "body": b}]})

    # ---- what happens to food
    def tick(self): self.t += self.r.randint(1, 40)
    def new_lot(self, site, product, qty, sources, **more):
        r = self.r; self.nl += 1; id = f"L{self.nl:06}"
        d = {"_id": id, "product": product, "site": site, "qty": lim(qty), "status": "open", "made": at(self.t), "best": at(self.t + r.randint(2000, 60000)), "tags": r.sample(ALLERGENS, r.randint(0, 3)), "v": 0,
             "attrs": {k: r.choice([1, 2.5, "A", "a", None, True, [1, 2], {"x": 1}]) for k in r.sample(["grade", "ph", "fat", "origin", "organic"], r.randint(0, 3))}, "from": [{"lot": s, "qty": lim(q)} for s, q in sources], **more}
        if r.random() < .5: d["gtin"] = f"{r.randrange(40):014}"; d["batch"] = r.choice([f"B{r.randrange(500)}", self.nl])
        x = self.do("new lot", {"insert": "lots", "documents": [d]})
        if x and x.get("n") == 1:
            self.lots.append(id); self.where[id] = site
            if sources: self.do("link", {"insert": "links", "documents": [{"_id": {"f": s, "t": id, "n": i}, "f": s, "t": id, "qty": lim(q), "at": at(self.t), "step": self.t} for i, (s, q) in enumerate(sources)]})
            return id
        return None
    def site(self, kind): return self.r.choice([s["_id"] for s in self.sites if s["kind"] == kind])
    def harvest(self):
        self.tick(); s = self.site("farm"); id = self.new_lot(s, self.r.choice(GOODS["farm"]), self.r.choice(["100", "250.50", "1E+3", "75.000"]), [], pos={"type": "Point", "coordinates": [self.r.uniform(-20, 40), self.r.uniform(35, 65)]})
        if id: self.log(s, "harvest", [id])
    def take(self, id, qty):
        """Takes some of a lot, unless too little is left."""
        q = lim(qty)
        return self.do("take", {"findAndModify": "lots", "query": {"_id": id, "status": "open", "qty": {"$gte": q}}, "new": True, "fields": {"qty": 1, "status": 1, "v": 1},
            "update": [{"$set": {"qty": {"$subtract": ["$qty", q]}, "v": {"$add": ["$v", 1]}}}, {"$set": {"status": {"$cond": [{"$eq": ["$qty", 0]}, "used", "$status"]}}}]})
    def recent(self, n, back=60): return self.r.sample(self.lots[-back:], min(n, len(self.lots[-back:])))
    def mix(self):
        self.tick(); r = self.r; kind = r.choice(["dairy", "mill", "plant", "plant"]); src = []
        for id in self.recent(r.randint(1, 6)):
            q = r.choice(["1", "2.5", "10", "0.125"]); x = self.take(id, q)
            if x and x.get("value"): src.append((id, q))
        if src:
            s = self.site(kind); id = self.new_lot(s, r.choice(GOODS[kind]), r.choice(["20", "33.3", "50.0"]), src)
            if id: self.log(s, "mix", [id] + [x for x, _ in src], recipe={"steps": r.randint(1, 9), "temp": r.uniform(4, 90)})
    def split(self):
        self.tick(); r = self.r
        if not self.lots: return
        id = self.recent(1)[0]
        for _ in range(r.randint(2, 5)):
            q = r.choice(["0.5", "3", "1.25"]); x = self.take(id, q)
            if x and x.get("value"): self.new_lot(self.where[id], "repack", q, [(id, q)])
    def rework(self):
        """What was left over goes back into an older lot: a cycle in the graph."""
        self.tick(); r = self.r
        if len(self.lots) < 5: return
        old, new = r.choice(self.lots[-200:]), r.choice(self.lots[-30:]); q = lim(r.choice(["0.1", "2"]))
        self.do("rework", {"update": "lots", "updates": [{"q": {"_id": old, "status": {"$ne": "destroyed"}}, "u": {"$push": {"from": {"$each": [{"lot": new, "qty": q}], "$position": r.choice([0, -1, 99])}}, "$inc": {"qty": q, "v": 1}, "$set": {"attrs.reworked": True}, "$addToSet": {"tags": {"$each": ["rework", r.choice(ALLERGENS)]}}}}]})
        self.do("link", {"update": "links", "updates": [{"q": {"_id": {"f": new, "t": old, "n": 0}}, "u": {"$setOnInsert": {"f": new, "t": old, "at": at(self.t)}, "$inc": {"qty": q}, "$max": {"step": self.t}}, "upsert": True}]}); self.log(self.where[old], "rework", [old, new])
    def ship(self):
        self.tick(); r = self.r
        if not self.lots: return
        s = self.site(r.choice(["depot", "shop"])); ids = self.recent(r.randint(1, 8))
        self.do("ship", {"update": "lots", "updates": [{"q": {"_id": {"$in": ids}, "status": "open"}, "u": [{"$set": {"trail": {"$concatArrays": [{"$ifNull": ["$trail", []]}, [{"site": "$site", "until": at(self.t)}]]}, "site": s, "v": {"$add": ["$v", 1]}}}], "multi": True}]})
        for i in ids: self.where[i] = s
        self.log(s, "receive", ids)
    # ---- scanners that were offline
    def upload(self):
        """Some devices send what they have kept: not in order, and partly for the second time."""
        r = self.r
        if not self.lots: return
        for _ in range(r.randint(1, 3)):
            dev = f"D{r.randrange(12)}"; kept = self.dev.setdefault(dev, [])
            for _ in range(r.randint(1, 12)): kept.append({"_id": ObjectId(r.randbytes(12)), "dev": dev, "n": len(kept), "lot": r.choice(self.lots[-150:]), "at": at(self.t - r.randrange(5000)), "what": r.choice(["in", "out", "check"]), "t": round(r.uniform(-3, 14), 1)})
            send = kept[-20:]; send = [dict(x) for x in send if r.random() < .7]
            if r.random() < .5: r.shuffle(send)
            for x in send:
                if r.random() < .3: x["_id"] = ObjectId(r.randbytes(12))          # sent again under another _id: the unique index must refuse it
            if not send: continue
            self.do("upload", {"insert": "scans", "documents": send, "ordered": r.random() < .2})
            self.do("last seen", {"bulkWrite": 1, "ops": [{"update": 0, "filter": {"_id": x["lot"]}, "updateMods": [{"$set": {"seen": {"$let": {"vars": {"was": "$seen", "now": {"at": x["at"], "dev": dev, "n": x["n"], "what": x["what"]}}, "in": {"$cond": [{"$gt": [{"$ifNull": ["$$was.at", at(-10**6)]}, "$$now.at"]}, "$$was", "$$now"]}}},
                "scans": {"$slice": [{"$sortArray": {"input": {"$setUnion": [{"$ifNull": ["$scans", []]}, [{"dev": dev, "n": x["n"], "at": x["at"]}]]}, "sortBy": {"at": -1, "dev": 1, "n": 1}}}, 5]}}}]} for x in send], "nsInfo": [{"ns": "$DB.lots"}], "ordered": False}, db="admin")
    def temperatures(self):
        r = self.r
        if not self.lots: return
        docs = []
        for id in self.recent(4):
            t = r.uniform(1, 5)
            for k in range(r.randint(5, 25)):
                t += r.uniform(-1, 1.3); docs.append({"_id": ObjectId(r.randbytes(12)), "at": at(self.t + 7 * k + r.randrange(3)), "m": {"lot": id, "dev": f"D{r.randrange(12)}"}, "t": round(t, 2), **({"door": True} if r.random() < .1 else {})})
        if r.random() < .5: r.shuffle(docs)
        self.do("readings", {"insert": "readings", "documents": docs, "ordered": False})
    def certify(self):
        r = self.r; self.nc += 1; s = r.choice(self.sites)["_id"]; far = datetime.datetime(2090, 1, 1, tzinfo=UTC); u = at(self.t + r.randint(-9000, 30000))
        self.do("certify", {"insert": "certs", "documents": [{"_id": self.nc, "site": s, "kind": r.choice(["organic", "halal", "ifs", "IFS"]), "from": at(self.t - r.randrange(50000)), "until": u, "goods": r.sample(["milk", "cheese", "flour", "pizza"], r.randint(1, 3)), "gone": far}]})
        self.do("renew", {"update": "certs", "updates": [{"q": {"site": s, "until": {"$lt": u}}, "u": {"$push": {"history": {"$each": [{"until": u, "by": self.nc}], "$sort": {"until": -1}, "$slice": 3}}, "$max": {"until": u}, "$currentDate": {}} if r.random() < .1 else {"$push": {"history": {"$each": [{"until": u, "by": self.nc}], "$sort": {"until": -1}, "$slice": 3}}, "$max": {"until": u}}, "multi": True}]})

    # ---- recalls
    def walk(self, start, forward=True, depth=None, only=None, over="links", **more):
        out, to = ("t", "f") if forward else ("f", "t")
        return {"$graphLookup": {"from": over, "startWith": start, "connectFromField": out, "connectToField": to, "as": "reach", "depthField": "d", **({"maxDepth": depth} if depth is not None else {}), **({"restrictSearchWithMatch": only} if only else {}), **more}}
    def recall_pipeline(self, id, forward=True, depth=None, only=None, over="links"):
        end = "t" if forward else "f"
        return [{"$match": {"_id": id}}, self.walk("$_id", forward, depth, only, over), {"$unwind": "$reach"}, {"$group": {"_id": f"$reach.{end}", "d": {"$min": "$reach.d"}, "n": {"$sum": 1}, "qty": {"$sum": "$reach.qty"}}},
                {"$lookup": {"from": "lots", "localField": "_id", "foreignField": "_id", "as": "lot"}}, {"$unwind": {"path": "$lot", "preserveNullAndEmptyArrays": True}}, {"$project": {"d": 1, "n": 1, "qty": 1, "site": "$lot.site", "status": "$lot.status", "product": "$lot.product"}}, {"$sort": {"d": 1, "_id": 1}}]
    def recall(self):
        self.tick(); r = self.r
        if len(self.lots) < 20: return
        id = r.choice(self.lots[-300:]); self.nr += 1; depth = r.choice([None, None, 2, 5, Int64(3), 4.0])
        found = self.do("recall forward", {"aggregate": "lots", "pipeline": self.recall_pipeline(id, True, depth), "cursor": {}})
        self.do("recall back", {"aggregate": "lots", "pipeline": self.recall_pipeline(id, False), "cursor": {}})
        self.do("recall over view", {"aggregate": "lots", "pipeline": self.recall_pipeline(id, True, 3, {"l.product": {"$ne": "soup"}}, "chain"), "cursor": {}})
        ids = [d["_id"] for d in found or []][:200]
        self.do("open recall", {"insert": "recalls", "documents": [{"_id": self.nr, "open": True, "root": id, "at": at(self.t), "reach": [{"lot": x["_id"], "d": x["d"], "site": x.get("site"), "state": "told"} for x in (found or [])[:200]]}]})
        self.do("hold", {"update": "lots", "updates": [{"q": {"_id": {"$in": ids}, "status": {"$in": ["open", "shipped"]}}, "u": {"$set": {"status": "held", "held": {"by": self.nr, "at": at(self.t)}}, "$inc": {"v": 1}}, "multi": True}]})
        for _ in range(3):
            self.do("answer recall", {"findAndModify": "recalls", "query": {"_id": self.nr}, "new": True, "update": {"$set": {"reach.$[a].state": "blocked", "reach.$[b].seen": at(self.t)}, "$inc": {"answers": 1}}, "arrayFilters": [{"a.site": r.choice(self.sites)["_id"]}, {"b.d": {"$gte": Int64(r.randrange(4))}, "b.state": "told"}]})
        if r.random() < .6:
            self.do("release", {"update": "lots", "updates": [{"q": {"held.by": self.nr, "tags": {"$nin": ["milk"]}}, "u": {"$set": {"status": "open"}, "$unset": {"held": ""}, "$rename": {"seen": "last.seen"}}, "multi": True}, {"q": {"held.by": self.nr}, "u": [{"$set": {"status": "destroyed", "qty": Dec("0")}}, {"$unset": ["held", "attrs"]}], "multi": True}]})
            self.do("close recall", {"update": "recalls", "updates": [{"q": {"_id": self.nr}, "u": [{"$set": {"open": "$$REMOVE", "sum": {"$arrayToObject": {"$map": {"input": {"$setUnion": "$reach.state"}, "as": "s", "in": {"k": "$$s", "v": {"$size": {"$filter": {"input": "$reach", "cond": {"$eq": ["$$this.state", "$$s"]}}}}}}}}}}]}]})
        self.log(self.where[id], "recall", ids[:20], nr=self.nr)

    # ---- reports: (name, command, whether the order is fixed)
    def reports(self):
        r = self.r; A = lambda c, p, **k: {"aggregate": c, "pipeline": p, "cursor": {}, **k}; id = r.choice(self.lots); s = r.choice(self.sites)["_id"]; ds = {"$sort": {"_id": 1}}
        return [
            ("where from", A("lots", [{"$match": {"_id": id}}, {"$graphLookup": {"from": "lots", "startWith": "$from.lot", "connectFromField": "from.lot", "connectToField": "_id", "as": "up", "depthField": "d", "maxDepth": r.randrange(8)}}, {"$set": {"up": {"$sortArray": {"input": "$up", "sortBy": {"d": 1, "_id": 1}}}}}, {"$project": {"up._id": 1, "up.d": 1, "up.from": 1, "up.site": 1}}]), True),
            ("mass balance", A("links", [{"$group": {"_id": "$f", "out": {"$sum": "$qty"}, "n": {"$sum": 1}, "to": {"$push": "$t"}}}, {"$lookup": {"from": "lots", "localField": "_id", "foreignField": "_id", "as": "l"}}, {"$set": {"left": {"$first": "$l.qty"}, "made": {"$sum": ["$out", {"$first": "$l.qty"}]}, "to": {"$sortArray": {"input": "$to", "sortBy": 1}}, "l": "$$REMOVE"}}, ds]), True),
            ("common source", A("lots", [{"$match": {"_id": {"$in": r.sample(self.lots, min(4, len(self.lots)))}}}, self.walk("$_id", False), {"$group": {"_id": None, "sets": {"$push": {"$map": {"input": "$reach", "in": "$$this.f"}}}}}, {"$project": {"_id": 0, "all": {"$sortArray": {"input": {"$reduce": {"input": "$sets", "initialValue": {"$first": "$sets"}, "in": {"$setIntersection": ["$$value", "$$this"]}}}, "sortBy": 1}}}}]), True),
            ("cycles", A("links", [{"$match": {"step": {"$gte": self.t - 2500}}}, self.walk("$t", True, 6), {"$match": {"$expr": {"$in": ["$f", "$reach.t"]}}}, {"$project": {"f": 1, "t": 1, "n": {"$size": "$reach"}, "len": {"$min": {"$map": {"input": {"$filter": {"input": "$reach", "cond": {"$eq": ["$$this.t", "$f"]}}}, "in": "$$this.d"}}}}}, ds]), True),
            ("too warm", A("readings", [{"$setWindowFields": {"partitionBy": "$m.lot", "sortBy": {"at": 1}, "output": {"prev": {"$shift": {"output": "$at", "by": -1}}, "avg": {"$avg": "$t", "window": {"range": [-30, 0], "unit": "minute"}}}}}, {"$match": {"avg": {"$gt": 4.5}}}, {"$group": {"_id": "$m.lot", "min": {"$sum": {"$min": [{"$dateDiff": {"startDate": "$prev", "endDate": "$at", "unit": "minute"}}, 30]}}, "max": {"$max": "$t"}, "first": {"$min": "$at"}}}, {"$sort": {"min": -1, "_id": 1}}, {"$limit": 50}]), True),
            ("gaps", A("readings", [{"$match": {"m.lot": id}}, {"$project": {"_id": 0, "at": {"$dateTrunc": {"date": "$at", "unit": "minute", "binSize": 10}}, "t": 1}}, {"$group": {"_id": "$at", "t": {"$max": "$t"}}}, {"$densify": {"field": "_id", "range": {"step": 10, "unit": "minute", "bounds": "full"}}}, {"$fill": {"sortBy": {"_id": 1}, "output": {"t": {"method": "linear"}}}}, ds]), True),
            ("chain check", A("ledger", [{"$match": {"site": s}}, {"$setWindowFields": {"partitionBy": "$site", "sortBy": {"seq": 1}, "output": {"before": {"$shift": {"output": "$hash", "by": -1, "default": "0" * 64}}, "last": {"$shift": {"output": "$seq", "by": -1}}}}}, {"$match": {"$expr": {"$or": [{"$ne": ["$before", "$prev"]}, {"$ne": [{"$subtract": ["$seq", "$last"]}, {"$cond": [{"$eq": ["$seq", 0]}, None, 1]}]}]}}}]), True),
            ("server side hash", A("ledger", [{"$match": {"site": s}}, {"$sort": {"seq": 1}}, {"$project": {"n": {"$bsonSize": "$body"}, "k": {"$map": {"input": {"$objectToArray": "$body"}, "in": "$$this.k"}}, "h": {"$toHashedIndexKey": "$body"}, "hh": {"$hexHash": {"input": {"$concat": ["$prev", {"$toString": {"$bsonSize": "$body"}}]}, "algorithm": "sha256"}}, "back": {"$arrayToObject": {"$objectToArray": "$body"}}, "e": {"$serializeEJSON": {"input": "$body", "onError": "no"}}}}]), True),
            ("stock", A("lots", [{"$match": {"status": {"$in": ["OPEN", "held"]}}}, {"$group": {"_id": {"site": "$site", "product": "$product"}, "qty": {"$sum": "$qty"}, "lots": {"$sum": 1}, "best": {"$min": "$best"}}}, ds], collation={"locale": r.choice(["de", "fr", "en"]), "strength": 2}), True),
            ("first out", {"find": "lots", "filter": {"site": s, "status": "open", "best": {"$gt": at(self.t)}}, "sort": {"best": 1, "_id": 1}, "limit": 10, "projection": {"from": {"$slice": 2}, "best": 1, "attrs": 1}}, True),
            ("attributes", {"find": "lots", "filter": {f"attrs.{r.choice(['grade', 'ph', 'origin'])}": r.choice([1, "A", None, {"$gt": 1}, {"$exists": True}, {"$in": [True, 2.5]}, {"x": 1}])}, "sort": {"_id": 1}}, True),
            ("no valid papers", A("sites", [{"$lookup": {"from": "certs", "let": {"s": "$_id"}, "pipeline": [{"$match": {"$expr": {"$and": [{"$eq": ["$site", "$$s"]}, {"$gte": ["$until", at(self.t)]}, {"$lte": ["$from", at(self.t)]}]}}}, {"$sort": {"until": -1, "_id": 1}}, {"$limit": 2}], "as": "c"}}, {"$match": {"c.0": {"$exists": False}}}, {"$lookup": {"from": "lots", "localField": "_id", "foreignField": "site", "as": "at_risk", "pipeline": [{"$match": {"status": "open"}}, {"$count": "n"}]}}, ds]), True),
            ("near", A("lots", [{"$match": {"pos": {"$exists": True}}}, {"$lookup": {"from": "sites", "let": {"p": "$pos"}, "pipeline": [{"$match": {"pos": {"$geoWithin": {"$centerSphere": [[10, 50], .1]}}}}, ds, {"$project": {"name": 1}}], "as": "s"}}, {"$project": {"s": 1}}, ds, {"$limit": 20}]), True),
            ("month", A("links", [{"$lookup": {"from": "lots", "localField": "t", "foreignField": "_id", "as": "l"}}, {"$unwind": "$l"}, {"$lookup": {"from": "sites", "localField": "l.site", "foreignField": "_id", "as": "s"}}, {"$unwind": "$s"}, {"$group": {"_id": {"day": {"$dateToString": {"date": "$at", "format": "%G-W%V-%u", "timezone": "$s.zone"}}, "kind": "$s.kind"}, "qty": {"$sum": "$qty"}, "n": {"$sum": 1}}}, {"$merge": {"into": "days", "whenMatched": [{"$set": {"was": "$qty", "qty": "$$new.qty", "n": {"$max": ["$n", "$$new.n"]}}}], "whenNotMatched": "insert"}}]), True),
            ("scanned twice", A("scans", [{"$group": {"_id": {"d": "$dev", "m": {"$dateTrunc": {"date": "$at", "unit": "hour"}}}, "n": {"$sum": 1}, "l": {"$addToSet": "$lot"}}}, {"$set": {"l": {"$size": "$l"}}}, {"$sort": {"n": -1, "_id": 1}}, {"$limit": 20}]), True),
            ("open recalls", {"find": "recalls", "filter": {"open": True, "reach.lot": id}, "sort": {"_id": 1}, "projection": {"reach.$": 1, "at": 1}}, True),
            ("overview", A("lots", [{"$facet": {"status": [{"$sortByCount": "$status"}, {"$sort": {"count": -1, "_id": 1}}], "tags": [{"$unwind": "$tags"}, {"$group": {"_id": "$tags", "n": {"$sum": 1}, "q": {"$avg": "$qty"}}}, ds], "deep": [{"$sort": {"_id": -1}}, {"$limit": 3}, self.walk("$_id", False, 4), {"$project": {"n": {"$size": "$reach"}, "d": {"$max": "$reach.d"}}}]}}]), True),
            ("history of a lot", {"find": "ledger", "filter": {"body.lots": id}, "sort": {"site": 1, "seq": 1}}, True),
        ]
    def step(self):
        f = self.r.choices([self.harvest, self.mix, self.split, self.rework, self.ship, self.upload, self.temperatures, self.certify, self.recall, self.report], [10, 18, 10, 5, 6, 6, 5, 4, 2, 10])[0]; f()
    def report(self):
        if self.lots:
            name, cmd, _ = self.r.choice(self.reports()); self.do(name, cmd)
    def check_chain(self, docs):
        """The first broken place of a chain, from what a server gave back. None if all is well."""
        prev, seq = "0" * 64, 0
        for d in docs:
            if d["seq"] != seq or d["prev"] != prev or hashlib.sha256(prev.encode() + d["body"].raw).hexdigest() != d["hash"]: return d["_id"]
            prev, seq = d["hash"], seq + 1
        return None
