"""Random updates, several on the same documents, and the collection they leave behind."""
import random
from oplib import *
from randlib import *

CASES = []
NUMBER, LIST, ANY = ["n", "m", "g", "o.p", "l.0", "x.0.v", "new", "o.new"], ["l", "w", "x", "newl", "o.r"], ["n", "s", "b", "l", "o", "x", "d", "o.q", "x.1.s", "l.3", "new", "a.b.c", "o.z.y"]
class Update:
    def __init__(self, r): self.r, self.ops, self.filters = r, [], {}
    def path(self, paths):
        """A path, sometimes with every element of an array or those a filter picks."""
        r = self.r; p = r.random()
        if p > .3: return r.choice(paths)
        if p < .12: self.ops.append("$[] (all elements)"); return r.choice(["l.$[]", "x.$[].v", "x.$[]", "w.$[]"])
        if p < .24:
            self.ops.append("$[name] (filtered)"); e = r.choice(["e", "f"])
            if e == "e": self.filters[e] = {"e": {r.choice(["$gt", "$lt", "$eq", "$ne"]): number(r)}}; return "l.$[e]"
            self.filters[e] = {"f." + r.choice(["k", "v"]): {r.choice(["$gt", "$lt", "$eq"]): r.randrange(5)}}; return r.choice(["x.$[f].v", "x.$[f].new"])
        self.ops.append("$ (positional)"); return r.choice(["l.$", "x.$.v"])
    def push(self):
        r = self.r; m = {"$each": [value(r, r.choice(["num", "num", "str", "obj"])) for _ in range(r.randint(0, 3))]}
        if r.random() < .4: m["$position"] = r.randint(-3, 4)
        if r.random() < .4: m["$slice"] = r.randint(-4, 4)
        if r.random() < .4: m["$sort"] = r.choice([1, -1, {"k": 1}, {"v": -1, "k": 1}, {"p": 1}])
        self.ops += list(m); return m
    def one(self):
        r = self.r; op = r.choice(["$set", "$set", "$inc", "$inc", "$mul", "$min", "$max", "$unset", "$push", "$push", "$addToSet", "$pop", "$pull", "$pullAll", "$rename", "$bit", "$setOnInsert"]); self.ops.append(op)
        v = {"$set": lambda: (ANY, value(r)), "$setOnInsert": lambda: (ANY, value(r)), "$inc": lambda: (NUMBER, number(r)), "$mul": lambda: (NUMBER, number(r)), "$min": lambda: (NUMBER + ANY, value(r)), "$max": lambda: (NUMBER + ANY, value(r)), "$unset": lambda: (NUMBER + ANY, ""), "$push": lambda: (LIST, value(r) if r.random() < .4 else self.push()), "$addToSet": lambda: (LIST, value(r) if r.random() < .5 else {"$each": [value(r) for _ in range(r.randint(0, 4))]}),
             "$pop": lambda: (LIST, r.choice([1, -1])), "$pull": lambda: (LIST, r.choice([lambda: value(r), lambda: {"$gt": number(r)}, lambda: {"$in": [value(r), number(r)]}, lambda: {"k": r.randrange(4)}, lambda: {"k": {"$gte": 2}, "v": {"$lt": 5}}])()), "$pullAll": lambda: (LIST, [value(r) for _ in range(r.randint(0, 3))]), "$rename": lambda: (ANY, r.choice(["ren", "o.ren", "s", "m", "n"])), "$bit": lambda: (NUMBER, {r.choice(["and", "or", "xor"]): r.choice([1, 6, 255, L(2**33), -2])})}[op]()
        return op, self.path(v[0]) if op != "$rename" else r.choice(v[0]), v[1]
    def __call__(self):
        r = self.r; self.filters = {}
        if r.random() < .15:
            self.ops.append("Update with a pipeline"); return [r.choice([lambda: {"$set": {r.choice(["n", "s", "z", "o.p"]): Expr(r)(r.choice(["num", "str", "nums", "obj"]), 3)}}, lambda: {"$unset": r.sample(["n", "s", "o.p", "x.k"], 2)}, lambda: {"$replaceWith": {"$mergeObjects": ["$$ROOT", {"z": Expr(r)("num", 2)}]}}, lambda: {"$project": {"n": 1, "l": 1, "z": Expr(r)("str", 2)}}])() for _ in range(r.randint(1, 3))]
        u = {}
        for _ in range(r.choice([1, 1, 1, 2, 3])): op, p, v = self.one(); u.setdefault(op, {})[p] = v
        return u
def generate(seed):
    r = random.Random(seed)
    while True:
        docs = documents(r, r.choice([2, 5, 10]), r.choice([.05, .25])); up, steps = Update(r), []
        for i in range(r.randint(1, 5)):
            u = up(); q = r.choice([lambda: {}, lambda: {"_id": r.randrange(6)}, lambda: {"g": r.randrange(4)}, lambda: {"l": {"$gt": number(r)}}, lambda: {"x.k": r.randrange(4)}, lambda: Filter(r)(1)])()
            more = {"arrayFilters": list(up.filters.values())} if up.filters else {}
            # Only one document is upserted or found, and by its _id, so that the choice isn't left to the server.
            kind = r.random()
            if kind < .5: s = {"update": "c", "updates": [{"q": {"$and": [{"_id": n}, q]}, "u": u, **more} for n in range(len(docs))], "ordered": False}
            elif kind < .65 and "$expr" not in str(q): s = {"update": "c", "updates": [{"q": {**q, "_id": 100 + i}, "u": u, "upsert": True, **more}]}
            elif kind < .85: s = {"findAndModify": "c", "query": q, "sort": {"_id": r.choice([1, -1])}, "update": u, "new": r.random() < .6, **more}
            else: s = {"update": "c", "updates": [{"q": q, "u": u, "multi": True, **more}]}
            steps += [maybe(s), find({}, sort={"_id": 1})]
        yield nameless(case("Update operators", r.choice(up.ops), "random", {"c": {"docs": docs, "indexes": indexes(r)} if r.random() < .3 else docs}, steps))
