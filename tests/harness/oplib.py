"""Shared by the agg_, query_ and update_ cases: one value of every BSON type, and builders that turn a short line into
a case. Three of them do most of the work:

  sweep    one operator over a value of every type, and over none
  pairs    a two-operand operator over pairs of types
  broken   a valid argument with each of its parts, one at a time, removed or replaced by a value of another type

Their steps are marked "maybe": MongoDB decides which of them are refused, and with what."""
import copy, datetime
from bson import Binary, Code, DBRef, Decimal128, Int64, MaxKey, MinKey, ObjectId, Regex, Timestamp

Dec, L, Bin, Re = Decimal128, Int64, Binary, Regex
D = lambda *a: datetime.datetime(*a)
O = lambda n: ObjectId(b"%012d" % n)
INF, NAN = float("inf"), float("nan")
I32, I64 = 2**31, 2**63

TYPES = {
    "missing": None, "null": None, "true": True, "false": False,
    "int": 7, "int 0": 0, "int -5": -5, "int max": I32 - 1, "int min": -I32,
    "long": L(7), "long 0": L(0), "long big": L(2**53 + 1), "long max": L(I64 - 1), "long min": L(-I64),
    "double": 2.5, "double whole": 7.0, "double 0": 0.0, "double -0": -0.0, "double -1.5": -1.5, "double small": 0.1, "double huge": 1e300,
    "double tiny": 5e-324, "double int range": 2147483648.0, "double long range": 9.3e18, "infinity": INF, "-infinity": -INF, "nan": NAN,
    "decimal": Dec("2.5"), "decimal whole": Dec("7"), "decimal zeros": Dec("7.00"), "decimal 0": Dec("0"), "decimal -0": Dec("-0"), "decimal small": Dec("0.1"),
    "decimal long": Dec("1.234567890123456789012345678901234"), "decimal max": Dec("9.999999999999999999999999999999999E+6144"), "decimal infinity": Dec("Infinity"),
    "decimal -infinity": Dec("-Infinity"), "decimal nan": Dec("NaN"),
    "string": "abc", "string empty": "", "string number": "42", "string unicode": "crème 日本 😀", "string nul": "a\0b",
    "object": {"a": 1, "b": "x"}, "object empty": {}, "object nested": {"a": {"b": [1, {"c": 2}]}},
    "array": [3, 1, 2], "array empty": [], "array mixed": [1, "a", None, {"a": 1}, [2]], "array nested": [[1, 2], [3]], "array of objects": [{"a": 1, "b": 2}, {"a": 3}, {"b": 4}],
    "array of nulls": [None, None], "array of nan": [NAN, 1],
    "bindata": Bin(b"abc"), "bindata empty": Bin(b""), "uuid": Bin(bytes(range(16)), 4), "bindata md5": Bin(bytes(16), 5), "bindata user": Bin(b"\xff\x00", 128),
    "objectid": O(1), "date": D(2024, 2, 29, 13, 45, 30, 123000), "date before 1970": D(1969, 12, 31, 23, 59, 59, 999000), "date 0": D(1970, 1, 1),
    "regex": Re("^a.c$", "i"), "javascript": Code("function(){return 1}"), "timestamp": Timestamp(1700000000, 7), "timestamp 0": Timestamp(1, 0),
    "minkey": MinKey(), "maxkey": MaxKey(),
}
# Fewer, for tests that multiply: one value of each type, with the ones that behave apart.
CORE = ["missing", "null", "true", "int", "int 0", "int -5", "long", "long max", "double", "double -0", "infinity", "nan", "decimal", "decimal nan", "string", "string empty", "object",
        "object empty", "array", "array empty", "array nested", "bindata", "uuid", "objectid", "date", "regex", "javascript", "timestamp", "minkey", "maxkey"]
NUMBERS = [k for k in TYPES if k.split()[0] in ("int", "long", "double", "infinity", "-infinity", "nan", "decimal")]
# What `broken` puts in place of a part.
WRONG = ["null", "true", "int", "int 0", "int -5", "double", "nan", "decimal", "string", "string empty", "object", "object empty", "array", "array empty", "date", "regex"]
TYPE_DOCS = [{"_id": k} if k == "missing" else {"_id": k, "v": v} for k, v in TYPES.items()]
CORE_DOCS = [d for d in TYPE_DOCS if d["_id"] in CORE]

def case(area, feature, name, setup, steps, **more):
    return {"area": area, "feature": feature, "name": name, "setup": setup, "steps": steps, **more}
def agg(pipe, coll="c", **k): return {"aggregate": coll, "pipeline": pipe, "cursor": {"batchSize": 10000}, **k}
def find(q, coll="c", **k): return {"find": coll, "filter": q, **({"sort": {"_id": 1}} | k)}
def maybe(command, **k): return {"run": command, "fails": "maybe", **k}
def bad(command, **k): return {"run": command, "fails": True, **k}
def lit(v): return {"$literal": v}

# ------------------------------------------------------------ expressions

EXPR = "Expression operators"
def project(e, match=None): return agg(([{"$match": match}] if match is not None else []) + [{"$sort": {"_id": 1}}, {"$project": {"r": e}}])
def exprs(feature, name, docs, es, area=EXPR, **k):
    """Expressions that work on all the documents, one step each."""
    return case(area, feature, name, {"c": docs}, [project(e) for e in es], state=False, **k)
def refused(feature, name, docs, es, area=EXPR): return exprs(feature, name, docs, es, area, fails=True)
def consts(feature, name, es, **k): return exprs(feature, name, [{"_id": 1}], es, **k)

def sweep(feature, make=None, name="every type", types=TYPES, area=EXPR):
    """An operator over a stored value of every type, then over constants, which MongoDB works out beforehand."""
    make = make or (lambda x: {feature: x})
    return [case(area, feature, name, {"c": TYPE_DOCS}, [maybe(project(make("$v"), {"_id": k})) for k in types], state=False),
            case(area, feature, name + ", constants", {"c": [{"_id": 1}]}, [maybe(project(make(lit(TYPES[k])))) for k in types if k in CORE and k != "missing"], state=False)]
def pairs(feature, make=None, left=CORE, right=CORE, name="", area=EXPR):
    """A case for each type on the left, with every type on the right."""
    make = make or (lambda a, b: {feature: [a, b]})
    return [case(area, feature, f"{name or 'pairs'}: {a} on the left", {"c": TYPE_DOCS},
                 [maybe(project(make("$v", "$none" if b == "missing" else lit(TYPES[b])), {"_id": a})) for b in right], state=False) for a in left]
def triples(feature, make, values, name="combinations", area=EXPR):
    vs = [(k, "$none" if k == "missing" else lit(TYPES[k])) for k in values]
    return [case(area, feature, f"{name}: {a} first", {"c": [{"_id": 1}]}, [maybe(project(make(x, y, z))) for _, y in vs for _, z in vs], state=False) for a, x in vs]
def arity(feature, area=EXPR):
    """Arguments of a shape or number that few operators take."""
    shapes = [[], [1], [1, 2], [1, 2, 3], [1, 2, 3, 4, 5], {}, None, 1, "x", "$none", "$", "$$nope", "$a..b", [[]], [[1, 2]], {"nope": 1}, {"$literal": 1, "x": 1}, {"$nope": 1}]
    return [case(area, feature, "arguments of the wrong shape or number", {"c": [{"_id": 1}]},
                 [maybe(project({feature: s})) for s in shapes] + [maybe(project({feature: [1, 2], "x": 1})), maybe(project({"x": 1, feature: [1, 2]}))], state=False)]

def parts(v, at=()):
    """The path of every part of a value, outermost first."""
    if at: yield at
    if isinstance(v, dict) and not (len(v) == 1 and "$literal" in v):
        for k in v: yield from parts(v[k], at + (k,))
    elif isinstance(v, list):
        for i in range(len(v)): yield from parts(v[i], at + (i,))
def replaced(v, at, new=None, remove=False):
    v = copy.deepcopy(v); x = v
    for k in at[:-1]: x = x[k]
    if remove: del x[at[-1]]
    else: x[at[-1]] = new
    return v
def variants(spec, wrong=WRONG, fields=False):
    """(path, changed specs) for every part of a spec: without it, and with values of other types in its place."""
    for at in parts(spec):
        yield ".".join(map(str, at)), [replaced(spec, at, remove=True)] + [replaced(spec, at, copy.deepcopy(TYPES[w])) for w in wrong] + ([replaced(spec, at, "$none")] if fields else [])
    def inside(v, at=()):
        if isinstance(v, dict) and not any(k == "$literal" for k in v): yield at
        for k, x in (v.items() if isinstance(v, dict) else enumerate(v) if isinstance(v, list) else ()): yield from inside(x, at + (k,))
    def extra(at):
        n = copy.deepcopy(spec); x = n
        for k in at: x = x[k]
        x["unknownField"] = 1
        return n
    more = [extra(at) for at in inside(spec)]
    if more: yield "unknown fields", more
def broken(feature, setup, spec, command, area=EXPR, name="varied", wrong=WRONG, fields=False, **k):
    """command(spec) runs a spec. One case per part of it."""
    return [case(area, feature, f"{name}: {at}", setup, [maybe(command(s)) for s in specs], **k) for at, specs in variants(spec, wrong, fields)]
def broken_expr(feature, docs, args, name="varied"):
    return broken(feature, {"c": docs}, args, lambda s: project({feature: s}), name=name, fields=True, state=False)

def contexts(feature, e, docs, area=EXPR):
    """The same expression everywhere MongoDB takes one."""
    x = {"$let": {"vars": {"q": e}, "in": "$$q"}}
    return [case(area, feature, "in every place that takes an expression", {"c": docs, "d": [{"_id": 1}]}, [
        maybe(agg([{"$sort": {"_id": 1}}, {"$addFields": {"r": e, "o.p": e}}])),
        maybe(agg([{"$sort": {"_id": 1}}, {"$project": {"r": [e, {"x": e}], "s": {"t": e}}}])),
        maybe(agg([{"$match": {"$expr": e}}, {"$sort": {"_id": 1}}])),
        maybe(agg([{"$match": {"$expr": {"$eq": [e, e]}}}, {"$count": "n"}])),
        maybe(agg([{"$group": {"_id": e, "n": {"$sum": 1}}}]), unordered=True),
        maybe(agg([{"$sort": {"_id": 1}}, {"$group": {"_id": None, "all": {"$push": e}, "max": {"$max": e}}}])),
        maybe(agg([{"$sort": {"_id": 1}}, {"$replaceWith": {"r": x}}])),
        maybe(agg([{"$sort": {"_id": 1}}, {"$project": {"r": {"$map": {"input": [1, 2], "in": [("$$this"), e]}}}}])),
        maybe(agg([{"$sort": {"_id": 1}}, {"$project": {"r": {"$cond": [{"$gt": [e, None]}, e, "none"]}}}])),
        maybe(agg([{"$lookup": {"from": "c", "let": {"k": 1}, "pipeline": [{"$sort": {"_id": 1}}, {"$project": {"r": e}}], "as": "j"}}], "d")),
        maybe(agg([{"$setWindowFields": {"sortBy": {"_id": 1}, "output": {"r": {"$push": e, "window": {"documents": ["unbounded", "current"]}}}}}])),
        maybe(agg([{"$facet": {"a": [{"$sort": {"_id": 1}}, {"$project": {"r": e}}]}}])),
        maybe(find({}, projection={"r": e})), maybe(find({"$expr": e})),
        maybe({"update": "c", "updates": [{"q": {}, "u": [{"$set": {"r": e}}], "multi": True}]})])]

def missing_features(cases, area, path):
    """Features of an area that have no case."""
    import json
    have = {c["feature"] for c in cases if c["area"] == area}
    return [f["feature"] for f in json.load(open(path)) if f["area"] == area and f["feature"] not in have]
def adder(cases):
    """A function that adds cases, and lists of them however deep, to a module's CASES."""
    def add(*items):
        for i in items:
            if isinstance(i, list): add(*i)
            else: cases.append(i)
    return add
