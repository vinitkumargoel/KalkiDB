"""Random expressions and pipelines. Every document keeps a place in a total order, so that both servers have one right answer:
`Pipe.key` holds the fields that make it, and every sort ends with them."""
import random
from oplib import *
from randlib import *

CASES = []
def query(r):
    f = r.choice(["n", "m", "g", "s", "b", "l", "o.p", "x.k", "d", "none"]); k = FIELDS.get(f, "num")
    v = value(r, {"nums": "num", "objs": "num"}.get(k, k))
    return r.choice([{f: v}, {f: {r.choice(["$gt", "$gte", "$lt", "$lte", "$ne"]): v}}, {f: {"$in": [v, None, value(r)]}}, {f: {"$exists": r.random() < .5}}, {f: {"$type": r.choice(["number", "string", "array", "null"])}}, {"$or": [{f: v}, {"g": r.randrange(4)}]}, {"$expr": Expr(r)("bool", 2)}, {f: {"$not": {"$gt": v}}}])

class Pipe:
    def __init__(self, r): self.r, self.key, self.stages, self.used = r, ["_id"], [], []
    def e(self, kind, depth=2): return Expr(self.r)(kind, depth)
    def add(self, *stages): self.stages += stages; self.used += [next(iter(s)) for s in stages]
    def total(self, by=None): return {**(by or {}), **{k: 1 for k in self.key if k not in (by or {})}}
    def sort(self): self.add({"$sort": self.total({f: self.r.choice([1, -1]) for f in self.r.sample(["n", "s", "g", "d", "l", "o.p", "z"], self.r.randint(0, 2))})})
    def grouped(self): self.key = ["_id"]; self.add({"$sort": {"_id": 1}})
    def accumulator(self):
        r = self.r; k = r.choice(["num", "num", "str", "date"]); by = {r.choice(["n", "s", "g", "d"]): r.choice([1, -1]), "_id": 1}
        return r.choice([lambda: {r.choice(["$sum", "$avg", "$min", "$max", "$stdDevPop", "$stdDevSamp"]): self.e("num")}, lambda: {r.choice(["$min", "$max", "$first", "$last", "$push"]): self.e(k)}, lambda: {"$sum": 1}, lambda: {"$count": {}}, lambda: {"$mergeObjects": {"$cond": [{"$eq": [{"$type": "$o"}, "object"]}, "$o", None]}}, lambda: {r.choice(["$firstN", "$lastN", "$minN", "$maxN"]): {"input": self.e(k), "n": r.randint(1, 4)}}, lambda: {r.choice(["$top", "$bottom"]): {"output": self.e(k), "sortBy": by}}, lambda: {r.choice(["$topN", "$bottomN"]): {"output": self.e(k), "sortBy": by, "n": r.randint(1, 3)}}, lambda: {"$push": {"n": "$n", "s": self.e("str")}}])()
    def step(self):
        r = self.r
        def match(): self.add({"$match": query(r) if r.random() < .8 else {"$and": [query(r), query(r)]}})
        def compute(): self.add({r.choice(["$addFields", "$set"]): {f: self.e(k) for f, k in r.sample([("z", "num"), ("n", "num"), ("s", "str"), ("o.p", "num"), ("l", "nums"), ("y", "bool"), ("d", "date")], r.randint(1, 3))}})
        def project():
            keep = {f: 1 for f in ["g", *r.sample(["n", "m", "s", "l", "w", "o", "x", "d", "o.p", "b"], r.randint(2, 6))]}
            if "o" in keep: keep.pop("o.p", None)
            self.add({"$project": {**keep, **{k: 1 for k in self.key if k != "_id"}, **({"z": self.e("num")} if r.random() < .5 else {})}} if r.random() < .7 else {"$project": {f: 0 for f in r.sample(["m", "s", "w", "o.p", "x.k", "e"], 2)}})
        def unwind():
            ix = f"i{len(self.key)}"; self.add({"$unwind": {"path": "$" + r.choice(["l", "w", "x", "n", "o"]), "includeArrayIndex": ix, "preserveNullAndEmptyArrays": r.random() < .5}}); self.key = self.key + [ix]
        def group():
            by = r.choice([lambda: "$g", lambda: None, lambda: "$b", lambda: {"g": "$g", "t": {"$type": "$n"}}, lambda: self.e("num", 1), lambda: self.e("str", 1), lambda: {"$year": {"$cond": [{"$eq": [{"$type": "$d"}, "date"]}, "$d", None]}}])()
            self.sort()
            # projections right in front of a $group are run together with it
            for _ in range(r.choice([0, 0, 1, 1, 2])): r.choice([compute, project])()
            self.add({"$group": {"_id": by, **{f: self.accumulator() for f in r.sample(["n", "m", "s", "l", "z"], r.randint(1, 4))}}}); self.grouped()
        def count(): self.add({"$sortByCount": self.e(r.choice(["num", "str"]), 1)}); self.grouped()
        def bucket():
            self.sort(); self.add({"$bucket": {"groupBy": {"$cond": [{"$isNumber": "$n"}, "$n", 0]}, "boundaries": sorted(r.sample([-100, -1, 0, 1, 2.5, 5, 50, 1000], r.randint(2, 5))), "default": lit("other"), "output": {"n": self.accumulator(), "c": {"$sum": 1}}}}); self.grouped()
        def windows():
            s = self.total({"n": r.choice([1, -1])} if r.random() < .5 else {}); lo, hi = sorted([r.randint(-3, 3), r.randint(-3, 3)])
            w = r.choice([{}, {"window": {"documents": [r.choice(["unbounded", "current" if hi >= 0 else "unbounded", lo]), r.choice(["unbounded", hi])] if hi >= 0 else [lo, hi]}}])
            f = r.choice([lambda: {r.choice(["$sum", "$avg", "$min", "$max", "$push", "$first", "$last", "$stdDevPop"]): self.e("num", 1), **w}, lambda: {"$documentNumber": {}}, lambda: {"$shift": {"output": "$s", "by": r.randint(-2, 2), "default": lit("none")}}, lambda: {"$count": {}, **w}, lambda: {"$expMovingAvg": {"input": {"$cond": [{"$isNumber": "$n"}, "$n", 1]}, "N": r.randint(1, 5)}}, lambda: {"$locf": "$n"}])()
            self.add({"$setWindowFields": {**({"partitionBy": r.choice(["$g", "$b"])} if r.random() < .6 else {}), "sortBy": s, "output": {r.choice(["z", "n", "o.w"]): f}}}); self.sort()
        def lookup():
            inner = [{"$match": query(r)}] if r.random() < .5 else []
            spec = {"from": "d", "localField": r.choice(["g", "n", "l", "s", "x.k", "none"]), "foreignField": r.choice(["g", "n", "l", "s"]), "pipeline": inner + [{"$sort": {"_id": 1}}, {"$limit": r.randint(1, 4)}, {"$project": {"n": 1, "s": 1}}], "as": r.choice(["j", "x", "o.j"])}
            if r.random() < .4: spec = {"from": "d", "let": {"v": "$g"}, "pipeline": [{"$match": {"$expr": {r.choice(["$eq", "$gt"]): ["$g", "$$v"]}}}, {"$sort": {"_id": 1}}, {"$project": {"n": 1}}], "as": "j"}
            self.add({"$lookup": spec})
        def union(): self.add({"$unionWith": {"coll": "d", "pipeline": [{"$match": query(r)}, {"$addFields": {"_id": {"$add": ["$_id", 1000]}}}]}}); self.sort()
        def facet():
            if r.random() < .5: compute()
            self.add({"$facet": {k: p.stages for k in "uv"[:r.randint(1, 2)] for p in [sub(self)]}})
        def replace(): self.add({"$replaceWith": {"$mergeObjects": [{"z": self.e("num")}, "$$ROOT", {"y": self.e("str")}]}})
        def fill(): self.sort(); self.add({"$fill": {"sortBy": {k: 1 for k in self.key}, "output": {r.choice(["n", "s", "z"]): r.choice([{"value": self.e("num", 1)}, {"method": "locf"}])}}}); self.sort()
        def redact(): self.add({"$redact": {"$cond": [self.e("bool", 1), r.choice(["$$KEEP", "$$DESCEND"]), r.choice(["$$PRUNE", "$$KEEP"])]}})
        def cut(): self.sort(); self.add({r.choice(["$limit", "$skip"]): r.randint(1, 8)})
        r.choice([match, match, compute, compute, project, unwind, group, group, count, bucket, windows, windows, lookup, union, replace, fill, cut, cut, redact, lambda: self.add({"$unset": r.sample(["n", "m", "o.p", "x", "w"], r.randint(1, 3))}), *([facet] if len(self.stages) > 2 and not isinstance(self, Sub) else [])])()
class Sub(Pipe): pass
def sub(p):
    s = Sub(p.r); s.key = p.key
    for _ in range(p.r.randint(1, 3)): s.step()
    s.sort(); return s

def generate(seed):
    r = random.Random(seed)
    while True:
        docs = {"c": documents(r, r.choice([3, 8, 20])), "d": documents(r, 6)}
        if r.random() < .5:
            e = Expr(r, r.choice([0, .03, .15])); kind = r.choice(["num", "num", "str", "bool", "date", "nums", "strs", "obj", "objs"]); x = e(kind, r.randint(1, 4))
            if not e.ops: continue
            yield nameless(case("Expression operators", e.ops[-1], "random", {"c": docs["c"]}, [maybe(agg([{"$sort": {"_id": 1}}, {"$project": {"r": x}}]))], state=False))
        else:
            p = Pipe(r); p.add({"$sort": {"_id": 1}})
            for _ in range(r.randint(1, 5)): p.step()
            if "$facet" not in p.used: p.sort()
            yield nameless(case("Aggregation stages", next(s for s in reversed(p.used) if s != "$sort") if set(p.used) != {"$sort"} else "$sort", "random", docs, [maybe(agg(p.stages))], state=False))
