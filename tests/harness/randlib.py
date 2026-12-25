"""Shared by the random cases: documents, and expressions and filters over their fields. Everything comes from the
random.Random given, so that a seed always makes the same cases."""
from oplib import *

WORDS = ["", "a", "b", "ab", "Abc", "x y", "héé", "日本", "42", "a,b,c", "zz"]
def number(r): return r.choice([0, 1, 2, 3, -1, 7, 10, 100, L(5), L(-3), L(2**40), 0.5, 2.5, -1.5, 3.0, 1e6, Dec("1.5"), Dec("2"), Dec("-0.25")])
def date(r): return D(r.randint(1995, 2030), r.randint(1, 12), r.randint(1, 28), r.randint(0, 23), r.randint(0, 59), r.randint(0, 59), r.randrange(1000) * 1000)
def value(r, kind=None):
    kind = kind or r.choice(["num"] * 4 + ["str"] * 3 + ["bool", "null", "date", "nums", "strs", "obj", "id"])
    return {"num": number, "str": lambda r: r.choice(WORDS), "bool": lambda r: r.random() < .5, "null": lambda r: None, "date": date, "nums": lambda r: [number(r) for _ in range(r.randint(0, 5))],
            "strs": lambda r: [r.choice(WORDS) for _ in range(r.randint(0, 4))], "obj": lambda r: {k: value(r, r.choice(["num", "str", "nums", "null"])) for k in r.sample("pqr", r.randint(0, 3))}, "id": lambda r: O(r.randrange(9)),
            "objs": lambda r: [{"k": r.randrange(4), "v": number(r), **({"s": r.choice(WORDS)} if r.random() < .5 else {})} for _ in range(r.randint(0, 4))]}[kind](r)
# The kind of value that a field mostly has: now and then it is missing, null or something else.
FIELDS = {"n": "num", "m": "num", "s": "str", "t": "str", "b": "bool", "d": "date", "e": "date", "l": "nums", "w": "strs", "o": "obj", "x": "objs"}
def documents(r, n, odd=.12):
    docs = []
    for i in range(n):
        d = {"_id": i, "g": r.randrange(4)}
        for f, k in FIELDS.items():
            p = r.random()
            if p < odd / 2: continue
            d[f] = None if p < odd * .75 else value(r) if p < odd else value(r, k)
        docs.append(d)
    return docs

def nameless(c):
    """The runner names a random case after its seed."""
    del c["name"]; return c
class Expr:
    """Expressions of a wanted kind. `ops` collects the operators used; `wrong` is the chance of an operand of another kind."""
    def __init__(self, r, wrong=.03): self.r, self.wrong, self.ops, self.vars = r, wrong, [], []
    def __call__(self, kind, depth=3):
        r = self.r
        if r.random() < self.wrong: kind = r.choice(["num", "str", "bool", "date", "nums", "strs", "obj", "objs"])
        if depth <= 0 or r.random() < .25: return self.leaf(kind)
        e = getattr(self, kind)(lambda k: self(k, depth - 1))
        self.ops += [k for k in e if k.startswith("$")] if isinstance(e, dict) else []
        return e
    def leaf(self, kind):
        r = self.r; mine = [n for n, k in self.vars if k == kind]
        if mine and r.random() < .6: return "$$" + r.choice(mine)
        if r.random() < .7:
            fields = [f for f, k in FIELDS.items() if k == kind] + {"num": ["g", "_id", "o.p"], "objs": ["x"], "nums": ["x.k", "x.v"]}.get(kind, [])
            return "$" + r.choice(fields)
        return lit(value(r, kind))
    def any(self, e): return e(self.r.choice(["num", "num", "str", "bool", "date", "nums", "strs", "obj"]))
    def generic(self, kind, e):
        """Operators that give back whatever they are given."""
        return self.r.choice([lambda: {"$cond": [e("bool"), e(kind), e(kind)]}, lambda: {"$cond": {"if": e("bool"), "then": e(kind), "else": e(kind)}}, lambda: {"$ifNull": [e(kind) for _ in range(self.r.randint(2, 3))]}, lambda: {"$switch": {"branches": [{"case": e("bool"), "then": e(kind)} for _ in range(self.r.randint(1, 3))], "default": e(kind)}}, lambda: self.let(kind, e)])()
    def let(self, kind, e):
        name = "v%d" % len(self.vars); k = self.r.choice(["num", "str", kind]); v = e(k); self.vars.append((name, k)); body = e(kind); self.vars.pop()
        return {"$let": {"vars": {name: v}, "in": body}}
    def each(self, kind, item, e, name=None):
        """An expression that also sees $$this, or the name given."""
        self.vars.append((name or "this", item)); body = e(kind); self.vars.pop(); return body
    def num(self, e):
        r = self.r; n, s, l = lambda: e("num"), lambda: e("str"), lambda: e("nums")
        return r.choice([lambda: {r.choice(["$add", "$multiply"]): [n() for _ in range(r.randint(1, 4))]}, lambda: {r.choice(["$subtract", "$divide", "$mod"]): [n(), n()]}, lambda: {r.choice(["$abs", "$ceil", "$floor", "$trunc", "$round"]): n()}, lambda: {r.choice(["$round", "$trunc"]): [n(), r.randint(-2, 4)]}, lambda: {"$sqrt": {"$abs": n()}}, lambda: {"$pow": [n(), r.choice([0, 1, 2, 3])]},
            lambda: {r.choice(["$sum", "$min", "$max", "$avg"]): l()}, lambda: {r.choice(["$sum", "$min", "$max", "$avg"]): [n(), n(), n()]}, lambda: {"$size": e(r.choice(["nums", "strs", "objs"]))}, lambda: {"$arrayElemAt": [l(), r.randint(-3, 3)]}, lambda: {r.choice(["$first", "$last"]): l()}, lambda: {r.choice(["$strLenCP", "$strLenBytes"]): s()}, lambda: {r.choice(["$indexOfCP", "$indexOfBytes"]): [s(), s()]}, lambda: {"$indexOfArray": [l(), n()]},
            lambda: {r.choice(["$year", "$month", "$dayOfMonth", "$hour", "$minute", "$second", "$millisecond", "$dayOfWeek", "$dayOfYear", "$week", "$isoWeek", "$isoWeekYear", "$isoDayOfWeek"]): e("date")}, lambda: {"$dateDiff": {"startDate": e("date"), "endDate": e("date"), "unit": r.choice(["year", "quarter", "month", "week", "day", "hour", "minute", "second"])}}, lambda: {"$subtract": [e("date"), e("date")]}, lambda: {"$cmp": [self.any(e), self.any(e)]}, lambda: {"$strcasecmp": [s(), s()]},
            lambda: {"$reduce": {"input": l(), "initialValue": n(), "in": self.reduce(e)}}, lambda: {r.choice(["$toInt", "$toLong", "$toDouble", "$toDecimal"]): e(r.choice(["num", "bool"]))}, lambda: {"$convert": {"input": self.any(e), "to": r.choice(["int", "long", "double", "decimal"]), "onError": n(), "onNull": n()}}, lambda: {r.choice(["$bitAnd", "$bitOr", "$bitXor"]): [{"$toInt": {"$ifNull": ["$g", 0]}}, r.randrange(16)]}, lambda: {r.choice(["$ln", "$log10", "$exp"]): {"$add": [{"$mod": [{"$abs": n()}, 5]}, 1]}}, lambda: self.generic("num", e)])()
    def reduce(self, e): self.vars.append(("value", "num")); body = self.each("num", "num", e); self.vars.pop(); return body
    def str(self, e):
        r = self.r; s, n = lambda: e("str"), lambda: e("num")
        return r.choice([lambda: {"$concat": [s() for _ in range(r.randint(1, 3))]}, lambda: {r.choice(["$toUpper", "$toLower"]): s()}, lambda: {r.choice(["$substrCP", "$substrBytes"]): [{"$toLower": s()}, r.randint(0, 3), r.choice([-1, 0, 1, 2, 9]) if r.random() < .2 else r.randint(0, 5)]}, lambda: {r.choice(["$trim", "$ltrim", "$rtrim"]): {"input": s(), **({"chars": "ab "} if r.random() < .5 else {})}}, lambda: {r.choice(["$replaceOne", "$replaceAll"]): {"input": s(), "find": r.choice(["a", "b", "é", ","]), "replacement": s()}}, lambda: {"$toString": e(r.choice(["num", "bool", "date"]))}, lambda: {"$type": self.any(e)}, lambda: {"$arrayElemAt": [e("strs"), r.randint(-2, 2)]}, lambda: {"$first": {"$split": [s(), ","]}},
            lambda: {"$dateToString": {"date": e("date"), **({"format": r.choice(["%Y-%m-%d", "%H:%M:%S.%L", "%G-W%V-%u", "%j %U %w %z %%", "%b %d %B"])} if r.random() < .7 else {}), **({"timezone": r.choice(["UTC", "+05:30", "America/New_York", "Asia/Kolkata"])} if r.random() < .4 else {}), **({"onNull": s()} if r.random() < .3 else {})}}, lambda: {"$getField": {"field": r.choice("pqr"), "input": e("obj")}}, lambda: self.generic("str", e)])()
    def bool(self, e):
        r = self.r; b = lambda: e("bool")
        def compare(): k = r.choice(["num", "str", "date", "nums", "bool"]); return {r.choice(["$eq", "$ne", "$gt", "$gte", "$lt", "$lte"]): [e(k), e(k if r.random() < .85 else "num")]}
        return r.choice([compare, compare, compare, lambda: {r.choice(["$and", "$or"]): [b() for _ in range(r.randint(0, 3))]}, lambda: {"$not": [b()]}, lambda: {"$in": [e("num"), e("nums")]}, lambda: {"$in": [e("str"), e("strs")]}, lambda: {r.choice(["$isArray", "$isNumber"]): [self.any(e)]}, lambda: {r.choice(["$anyElementTrue", "$allElementsTrue"]): [e("nums")]}, lambda: {r.choice(["$setEquals", "$setIsSubset"]): [e("nums"), e("nums")]}, lambda: {"$regexMatch": {"input": e("str"), "regex": r.choice(["a", "^b", "c$", "[a-c]+", "é", "\\d"])}}, lambda: {"$toBool": e("num")}, lambda: self.generic("bool", e)])()
    def date(self, e):
        r = self.r; zone = {"timezone": r.choice(["UTC", "+05:30", "America/New_York", "Europe/Paris"])} if r.random() < .4 else {}
        return r.choice([lambda: {r.choice(["$dateAdd", "$dateSubtract"]): {"startDate": e("date"), "unit": r.choice(["year", "quarter", "month", "week", "day", "hour", "minute"]), "amount": r.randint(-30, 30), **zone}}, lambda: {"$dateTrunc": {"date": e("date"), "unit": r.choice(["year", "quarter", "month", "week", "day", "hour", "minute", "second"]), **({"binSize": r.randint(1, 9)} if r.random() < .5 else {}), **zone}}, lambda: {"$add": [e("date"), r.randrange(10**9)]}, lambda: {"$dateFromParts": {"year": r.randint(1990, 2030), "month": r.randint(-3, 15), "day": r.randint(-9, 40), **zone}}, lambda: {"$dateFromString": {"dateString": {"$dateToString": {"date": e("date")}}}}, lambda: {r.choice(["$min", "$max"]): [e("date"), e("date")]}, lambda: self.generic("date", e)])()
    def list(self, kind, item, e):
        r = self.r; l = lambda: e(kind)
        return r.choice([lambda: {"$concatArrays": [l() for _ in range(r.randint(1, 3))]}, lambda: {"$slice": [l(), r.choice([-2, -1, 1, 2, 3])]}, lambda: {"$slice": [l(), r.randint(-3, 3), r.randint(1, 3)]}, lambda: {"$reverseArray": l()}, lambda: {"$sortArray": {"input": l(), "sortBy": r.choice([1, -1])}}, lambda: {"$filter": {"input": l(), "cond": self.each("bool", item, e), **({"limit": r.randint(1, 3)} if r.random() < .3 else {})}}, lambda: {"$filter": {"input": l(), "as": "i", "cond": self.each("bool", item, e, "i")}}, lambda: {"$sortArray": {"input": {r.choice(["$setUnion", "$setIntersection", "$setDifference"]): [l(), l()]}, "sortBy": 1}}, lambda: {"$ifNull": [l(), []]}, lambda: self.generic(kind, e)])()
    def nums(self, e):
        r = self.r
        return r.choice([lambda: self.list("nums", "num", e), lambda: self.list("nums", "num", e), lambda: {"$map": {"input": e("nums"), "in": self.each("num", "num", e)}}, lambda: {"$map": {"input": e("strs"), "as": "i", "in": self.each("num", "str", e, "i")}}, lambda: {"$range": [r.randint(-3, 3), r.randint(-3, 9), r.choice([1, 2, 3, -1])]}, lambda: {r.choice(["$minN", "$maxN", "$firstN", "$lastN"]): {"input": e("nums"), "n": r.randint(1, 4)}}, lambda: [e("num"), e("num")]])()
    def strs(self, e):
        r = self.r
        return r.choice([lambda: self.list("strs", "str", e), lambda: {"$split": [e("str"), r.choice([",", "b", " "])]}, lambda: {"$map": {"input": e("nums"), "in": self.each("str", "num", e)}}, lambda: [e("str"), e("str")], lambda: {"$map": {"input": {"$objectToArray": e("obj")}, "in": "$$this.k"}}])()
    def obj(self, e):
        r = self.r
        return r.choice([lambda: {"$mergeObjects": [e("obj"), e("obj")]}, lambda: {"p": e("num"), "q": e("str")}, lambda: {"$setField": {"field": r.choice("pqz"), "input": e("obj"), "value": self.any(e)}}, lambda: {"$unsetField": {"field": r.choice("pq"), "input": e("obj")}}, lambda: {"$arrayToObject": {"$objectToArray": e("obj")}}, lambda: {"$arrayToObject": [[[lit("p"), e("num")], [lit("q"), e("str")]]]}, lambda: self.generic("obj", e)])()
    def objs(self, e):
        return self.r.choice([lambda: self.list("objs", "obj", e), lambda: [e("obj"), {"k": e("num"), "v": e("num")}], lambda: {"$zip": {"inputs": [e("nums"), e("strs")]}}, lambda: {"$objectToArray": e("obj")}, lambda: {"$sortArray": {"input": e("objs"), "sortBy": {"k": 1, "v": -1}}}])()


PATHS = ["n", "m", "g", "s", "t", "b", "d", "l", "w", "o", "x", "o.p", "o.q", "x.k", "x.v", "x.s", "l.0", "x.0", "x.0.k", "x.1.v", "none", "o.p.0", "_id"]
class Filter:
    def __init__(self, r): self.r, self.ops = r, []
    def op(self, name, v): self.ops.append(name); return {name: v}
    def compare(self): return self.op(self.r.choice(["$eq", "$ne", "$gt", "$gte", "$lt", "$lte"]), value(self.r))
    def test(self, depth):
        """The operators on one field."""
        r = self.r
        return r.choice([self.compare, self.compare, self.compare, lambda: {**self.compare(), **self.compare()}, lambda: self.op(r.choice(["$in", "$nin"]), [value(r) for _ in range(r.randint(0, 4))]), lambda: self.op("$all", [value(r) for _ in range(r.randint(0, 2))]), lambda: self.op("$exists", r.random() < .5), lambda: self.op("$type", r.choice(["int", "long", "double", "decimal", "number", "string", "array", "object", "null", "bool", "date", ["int", "string"]])), lambda: self.op("$size", r.randint(0, 4)), lambda: self.op("$mod", [r.randint(1, 5), r.randint(0, 3)]),
            lambda: self.op("$regex", r.choice(["a", "^a", "b$", "^A", "é", "^$", "[a-c]{2}", "\\d+"])) | ({"$options": "i"} if r.random() < .4 else {}), lambda: self.op(r.choice(["$bitsAllClear", "$bitsAllSet", "$bitsAnyClear", "$bitsAnySet"]), r.choice([1, 5, [0, 2], 64])),
            *([lambda: self.op("$not", self.test(depth - 1)), lambda: self.op("$elemMatch", self.test(depth - 1)), lambda: self.op("$elemMatch", {r.choice(["k", "v", "s"]): self.test(depth - 1) for _ in range(r.randint(1, 2))}), lambda: self.op("$all", [{"$elemMatch": {"k": self.test(0)}} for _ in range(r.randint(1, 2))])] if depth else [])])()
    def __call__(self, depth=2):
        r = self.r
        if depth and r.random() < .35: return self.op(r.choice(["$and", "$or", "$nor"]), [self(depth - 1) for _ in range(r.randint(1, 3))])
        if r.random() < .08: return self.op("$expr", Expr(r)("bool", 2))
        return {p: value(r) if r.random() < .25 else self.test(depth) for p in r.sample(PATHS, 2 if r.random() < .2 else 1)}
def indexes(r):
    keys = [{"n": 1}, {"s": -1}, {"l": 1}, {"x.k": 1}, {"g": 1, "n": -1}, {"o.p": 1}, {"b": 1, "s": 1}, {"n": 1, "_id": -1}, {"d": 1}]
    return [{"key": k, "name": f"i{i}", **({"sparse": True} if r.random() < .2 else {})} for i, k in enumerate(r.sample(keys, r.randint(1, 3)))]
