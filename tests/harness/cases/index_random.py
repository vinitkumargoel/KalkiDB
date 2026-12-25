"""Random collections, indexes, writes and questions. Each question is asked by a full scan and through every index that
can answer it, in the middle of random writes, so an entry that is lost, left behind or misplaced shows up as a difference."""
import datetime, random
from bson import Binary, Decimal128, Int64, MaxKey, MinKey, ObjectId, Regex, Timestamp

A = "Index types and options"
NATURAL = {"$natural": 1}

class Maker:
    def __init__(self, R):
        self.R = R; self.n = 0
        self.wild = R.random() < .3        # every BSON type, or a few values that meet often
        self.arrays = R.random() < .6
        self.top = R.choice([3, 12, 200])
    def scalar(self):
        R = self.R; k = R.random()
        if k < .55 or not self.wild and k < .7: n = R.randrange(self.top); return R.choice([n, n, n, float(n), Int64(n), n + .5, -n])
        if k < .75: return R.choice(["", "a", "ab", "abc", "b", "B", "a\0", "é", "zz"]) + R.choice(["", "", str(R.randrange(self.top))])
        if k < .82 or not self.wild: return R.choice([None, True, False])
        return R.choice([Decimal128(str(R.randrange(self.top))), Decimal128("0.5"), float("nan"), float("inf"), -0.0, Int64(2**60), datetime.datetime(2000, 1, 1 + R.randrange(9)), Timestamp(R.randrange(3), 1), ObjectId(b"%012d" % R.randrange(5)), Binary(bytes([R.randrange(3)])), MinKey(), MaxKey(), {}, {"x": R.randrange(3)}, {"x": 1, "y": R.randrange(3)}])
    def value(self):
        R = self.R
        if self.arrays and R.random() < .25: return [self.scalar() if R.random() < .9 else [self.scalar()] for _ in range(R.choice([0, 1, 2, 3, 3, 8]))]
        return self.scalar()
    def part(self):
        R = self.R; d = {}
        if R.random() < .8: d["x"] = self.value()
        if R.random() < .6: d["y"] = self.scalar()
        return d
    def doc(self, id=None):
        R = self.R; self.n += 1; d = {"_id": self.n if id is None else id}
        if R.random() < .85: d["a"] = self.value()
        if R.random() < .85: d["b"] = self.scalar()
        if R.random() < .6: d["c"] = self.scalar()
        if R.random() < .6: d["d"] = [self.part() for _ in range(R.randrange(4))] if self.arrays and R.random() < .5 else self.part() if R.random() < .9 else self.scalar()
        return d
    # ---------------------------------------------------------------- questions
    def test(self):
        R = self.R; v = self.scalar; k = R.random()
        if k < .3: return v()
        if k < .55: return {R.choice(["$gt", "$gte", "$lt", "$lte"]): v()}
        if k < .7: return {R.choice(["$gt", "$gte"]): v(), R.choice(["$lt", "$lte"]): v()}
        if k < .8: return {R.choice(["$in", "$in", "$nin"]): [v() for _ in range(R.randrange(5))]}
        if k < .85: return {"$ne": v()}
        if k < .9: return {"$exists": R.random() < .5}
        if k < .94: return {"$not": {R.choice(["$gt", "$lt"]): v()}}
        if k < .97: return {"$elemMatch": {"$gte": v(), "$lte": v()}}
        return R.choice([Regex("^a"), Regex("b"), {"$type": "number"}, {"$type": "string"}, {"$size": 2}, {"$all": [v(), v()]}, [v(), v()]])
    def filter(self, deep=0):
        R = self.R; k = R.random()
        if k < .1 and deep < 2: return {"$or": [self.filter(deep + 1) for _ in range(R.randrange(1, 4))]}
        if k < .15 and deep < 2: return {"$and": [self.filter(deep + 1), self.filter(deep + 1)]}
        if k < .2: return {"d": {"$elemMatch": {"x": self.test(), **({"y": self.test()} if R.random() < .6 else {})}}}
        return {f: self.test() for f in R.sample(["a", "b", "c", "d.x", "d.y", "d", "_id"], R.choice([1, 1, 2, 2, 3]))}
    # ---------------------------------------------------------------- indexes
    def index(self, n):
        R = self.R; k = R.random(); o = {}
        if k < .1: key = {R.choice(["b", "c"]): "hashed"}
        else:
            fields = R.sample(["a", "b", "c", "d.x", "d.y", "d", "_id"], R.choice([1, 1, 2, 2, 3])); key = {f: R.choice([1, -1]) for f in fields}
            if list(key) == ["_id"]: key["b"] = 1
        if R.random() < .12: o["sparse"] = True
        elif R.random() < .15: o["partialFilterExpression"] = R.choice([{"b": {"$gt": 1}}, {"c": {"$exists": True}}, {"a": {"$lte": 5}}, {"b": {"$type": "number"}}])
        elif R.random() < .1 and "hashed" not in key.values(): o["unique"] = True
        return {"key": key, "name": f"i{n}", **o}
    # ---------------------------------------------------------------- changes
    def change(self):
        R = self.R; f = R.choice(["a", "b", "c", "d.x", "d.y", "d"]); k = R.random(); v = self.value() if f in ("a", "d.x") else self.scalar()
        if k < .4: return {"$set": {f: v}}
        if k < .5: return {"$unset": {f: ""}}
        if k < .6: return {"$inc": {R.choice(["b", "c", "n"]): R.choice([1, -1, 100, .5])}}
        if k < .68: return {R.choice(["$push", "$addToSet"]): {"a": self.scalar()}}
        if k < .73: return {"$pull": {"a": R.choice([self.scalar(), {"$gte": self.scalar()}])}}
        if k < .77: return {"$rename": R.choice([{"b": "c"}, {"a": "b"}, {"c": "a"}])}
        if k < .81: return {"$pop": {"a": R.choice([1, -1])}}
        if k < .86: return {"$min" if R.random() < .5 else "$max": {"b": self.scalar()}}
        if k < .9: return {"$set": {"d": [self.part(), self.part()] if self.arrays else self.part()}}
        if k < .95: return [{"$set": {R.choice(["b", "c"]): R.choice(["$b", "$c", "$a", {"$type": "$b"}])}}]
        d = self.doc(0); del d["_id"]; return d
    def write(self):
        """Its answer may be a refusal (a duplicate, two arrays), which must then be the same on both servers. A write to
        several documents that can be refused half way would depend on their order, so those go by _id."""
        R = self.R; k = R.random(); one = {"_id": R.randrange(1, self.n + 2)}
        if k < .35: return {"insert": "c", "documents": [self.doc() for _ in range(R.choice([1, 2, 10, 60]))], "ordered": False}
        if k < .6: return {"update": "c", "updates": [{"q": {"_id": R.randrange(1, self.n + 2)}, "u": self.change(), "upsert": R.random() < .1} for _ in range(R.choice([1, 5, 30]))], "ordered": False}
        if k < .75: return {"update": "c", "updates": [{"q": {"$and": [{"_id": {"$gte": 0}}, self.filter()]}, "u": R.choice([{"$inc": {"n": 1}}, {"$unset": {"c": 1}}, {"$unset": {"d": 1}}, {"$set": {"b": self.scalar()}}]), "multi": True, "hint": {"_id": 1}}]}
        if k < .87: return {"delete": "c", "deletes": [{"q": self.filter(), "limit": 0}]}
        if k < .93: return {"delete": "c", "deletes": [{"q": {"_id": {"$gte": one["_id"], "$lt": one["_id"] + R.choice([5, 100])}}, "limit": 0}]}
        return {"findAndModify": "c", "query": one, **({"remove": True} if R.random() < .4 else {"update": self.change(), "new": True})}

def full(spec): return not any(k in spec for k in ("sparse", "partialFilterExpression"))
def case(seed, name):
    R = random.Random(seed); m = Maker(R)
    specs = list({str(s["key"]): s for s in (m.index(i) for i in range(R.choice([1, 2, 4])))}.values())   # one name for each key
    late = [s for s in specs if R.random() < .3]
    have = [s for s in specs if s not in late]
    docs = [m.doc() for _ in range(R.choice([0, 5, 60, 400]))]
    steps, q, sure = [], 0, {s["name"] for s in have}
    for s in have: steps.append({"createIndexes": "c", "indexes": [s]})
    if docs: steps.append({"run": {"insert": "c", "documents": docs, "ordered": False}, "ignore": ["writeErrors.*.keyValue"]})
    def ask():
        nonlocal q
        f = m.filter(); q += 1; sort = R.choice([None, None, {"b": R.choice([1, -1]), "_id": 1}, {"a": 1, "_id": -1}, {"d.x": -1, "_id": 1}])
        extra = {**({"sort": sort} if sort else {}), **({"limit": R.randrange(1, 9)} if sort and R.random() < .4 else {}), **({"skip": 2} if sort and R.random() < .2 else {})}
        run = {"find": "c", "filter": f, **extra}; opts = {"all": True, "unordered": not sort, "same": f"q{q}"}
        steps.append({"run": {**run, "hint": NATURAL}, **opts}); steps.append({"run": run, **opts})
        for s in have:
            # an index made over documents may have been refused, and then its hint is refused too
            if full(s) and R.random() < .7: steps.append({"run": {**run, "hint": s["name"]}, **{k: v for k, v in opts.items() if k != "same" or s["name"] in sure}})
    for _ in range(R.choice([2, 6, 12])):
        for _ in range(R.randrange(4)): steps.append({"run": m.write(), "ignore": ["writeErrors.*.keyValue"]})   # with several clashes, either value may be named
        if late and R.random() < .3: s = late.pop(); steps.append({"createIndexes": "c", "indexes": [s]}); have.append(s)
        elif len(have) > 1 and R.random() < .08: s = have.pop(); steps.append({"dropIndexes": "c", "index": s["name"]})
        for _ in range(R.randrange(1, 4)): ask()
    return {"area": A, "feature": R.choice(["Compound", "Multikey (arrays)"]) if m.arrays else "Compound", "name": name, "setup": {"c": []}, "steps": steps}

def generate(seed):
    n = 0
    while True: yield case(f"{seed}/{n}", f"random {seed}/{n}"); n += 1
