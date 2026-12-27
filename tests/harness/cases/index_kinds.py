"""Single field, compound, multikey and hashed indexes; unique, sparse, partial and hidden ones; covered queries and $or.
Most cases ask the same questions with a full scan and through each index, on values of every BSON type."""
import datetime, itertools
from bson import Binary, Code, Decimal128, Int64, MaxKey, MinKey, ObjectId, Regex, Timestamp
from lib import Ref

A = "Index types and options"
D = lambda *a: datetime.datetime(*a)
O = lambda n: ObjectId(b"%012d" % n)
NAN, INF = float("nan"), float("inf")
CASES = []

def case(feature, name, setup, steps, **k): CASES.append({"area": A, "feature": feature, "name": name, "setup": setup, "steps": steps, **k})
def ix(key, **o): return {"key": key, "name": o.pop("name", None) or "_".join(f"{k}_{v}" for k, v in key.items()), **o}
def coll(docs, *indexes, **options): return {"c": {"docs": docs, "indexes": list(indexes), **({"options": options} if options else {})}}
def find(f, hint=None, **k):
    """One query as a step. With a hint, its documents must equal those of the same query through every other hint."""
    group = k.pop("group", None); st = {"run": {"find": "c", "filter": f, **k}, "all": True, "unordered": "sort" not in k}
    if hint is not None: st["run"]["hint"] = hint
    if group: st["same"] = group
    return st
NATURAL = {"$natural": 1}
def agree(filters, hints, apart=(), **k):
    """Every filter by a full scan and through each index; all must give the same documents, except for the filters in
    `apart`: for those MongoDB itself answers differently through an index, and each answer is only compared with its own."""
    out = []
    for n, f in enumerate(filters):
        for h in [NATURAL, *hints]: out.append(find(f, h, group=None if f in apart else f"q{n}", **k))
    return out
def chunks(xs, n):
    for i in range(0, len(xs), n): yield i // n, xs[i:i + n]

# one document for each kind of value, and the neighbours that order wrongly if types or numbers are mixed up
VALUES = [
    MinKey(), None, 0, -0.0, 1, Int64(1), 1.0, Decimal128("1"), Decimal128("1.0"), 1.5, Decimal128("1.5"), -1, Int64(-1), 2, 3, 10, 0.1, Decimal128("0.1"),
    NAN, Decimal128("NaN"), INF, -INF, Decimal128("Infinity"), Decimal128("-Infinity"), Decimal128("-0"), Decimal128("0E+3"),
    2**31 - 1, -(2**31), Int64(2**31), Int64(2**53), Int64(2**53 + 1), float(2**53), Int64(2**63 - 1), Int64(-(2**63)), float(2**63), 1e300, 5e-324, Decimal128("9223372036854775807"), Decimal128("9223372036854775807.5"), Decimal128("1E+6000"),
    "", "a", "A", "aa", "ab", "b", "1", "a\0b", "a\0", "é", "e\u0301", "日本", "\U0001f600", "\uffff", "z" * 300,
    {}, {"a": 1}, {"a": 1.0}, {"a": 2}, {"b": 1}, {"a": 1, "b": 1}, {"b": 1, "a": 1}, {"a": {"b": 1}}, {"a": None}, {"a": [1, 2]},
    [], [1], [1, 2], [2, 1], [None], [[]], [[1, 2]], [[1], [2]], [{"a": 1}], [{"a": 1}, {"a": 2}], [1, "a", None, {"a": 1}], ["a", "b"], [NAN], [1, 1, 1],
    Binary(b""), Binary(b"a"), Binary(b"ab"), Binary(b"b"), Binary(b"a", 5), Binary(bytes(16), 4), Binary(b"a", 128),
    O(1), O(2), False, True, D(1970, 1, 1), D(1969, 12, 31, 23, 59, 59, 999000), D(2024, 2, 29), D(1, 1, 1), Timestamp(0, 1), Timestamp(1, 0), Timestamp(4294967295, 4294967295),
    Regex("a"), Regex("a", "i"), Regex("b"), Code("f()"), Code("g()"), MaxKey()]
ZOO = [{"_id": i, "v": v} for i, v in enumerate(VALUES)] + [{"_id": 900}, {"_id": 901, "w": 1}]
SCALARS = [v for v in VALUES if not isinstance(v, (list, Regex))]

# ---------------------------------------------------------------- single field: every type, every comparison, both directions

for direction in (1, -1):
    idx = ix({"v": direction}); nm = "up" if direction == 1 else "down"
    for op in ("$eq", "$gt", "$gte", "$lt", "$lte", "$ne"):
        for n, vs in chunks(SCALARS if op != "$eq" else [v for v in VALUES if not isinstance(v, Regex)], 12):
            case("Single field", f"{nm}: {op} on every type, part {n}", coll(ZOO, idx), agree([{"v": {op: v}} for v in vs], ["v_%d" % direction]))
    for op in ("$gt", "$gte", "$lt", "$lte", "$ne"):
        case("Multikey (arrays)", f"{nm}: {op} with an array", coll(ZOO, idx), agree([{"v": {op: v}} for v in VALUES if isinstance(v, list)], ["v_%d" % direction]))
    case("Single field", f"{nm}: $in and $nin with mixed types", coll(ZOO, idx), agree([{"v": {o: vs}} for o in ("$in", "$nin") for vs in
        ([], [1, "a", None], [1, Int64(1), 1.0, Decimal128("1")], [NAN], [[], [1, 2]], [None, {}, True], [Regex("^a"), 2], [Regex("a", "i"), Regex("b")], [MinKey(), MaxKey()], [{"a": 1}, {"b": 1, "a": 1}], list(range(50)), [D(1970, 1, 1), Timestamp(1, 0), O(1)])], ["v_%d" % direction]))
    case("Single field", f"{nm}: regular expressions", coll(ZOO, idx), agree([{"v": Regex(*r)} if not isinstance(r, str) else {"v": Regex(r)} for r in
        ("^a", "a$", "^", "", "^a$", "^a.*", "^(a|b)", "^a|b", "^\\Qa\\E", "^\\.", "^a+", "^a*", "^a?b", "\\Aa", "^日", "^z{300}$", ("^a", "i"), ("^ a", "x"), ("^b", "m"), ("a.b", "s"))], ["v_%d" % direction]))
    case("Single field", f"{nm}: $exists, $type, $mod, $size, $all, $elemMatch, $not", coll(ZOO, idx), agree([
        {"v": {"$exists": True}}, {"v": {"$exists": False}}, {"v": None}, {"v": {"$ne": None}}, {"v": {"$not": {"$gt": 1}}}, {"v": {"$not": {"$exists": True}}}, {"v": {"$not": Regex("^a")}}, {"v": {"$type": "number"}}, {"v": {"$type": "array"}}, {"v": {"$type": ["null", "string"]}}, {"v": {"$type": -1}}, {"v": {"$type": 127}},
        {"v": {"$mod": [2, 1]}}, {"v": {"$mod": [3, 0]}}, {"v": {"$size": 0}}, {"v": {"$size": 2}}, {"v": {"$all": [1, 2]}}, {"v": {"$all": [[1, 2]]}}, {"v": {"$all": [1, "a", None]}}, {"v": {"$all": []}}, {"v": {"$elemMatch": {"$gt": 1}}}, {"v": {"$elemMatch": {"a": 1}}}, {"v": {"$elemMatch": {"$gte": 1, "$lt": 2}}}, {"v": {"$elemMatch": {"$elemMatch": {"$gt": 1}}}}, {"v": {"$bitsAllSet": 1}}, {"v": {"$bitsAnyClear": [0, 1]}}], ["v_%d" % direction]))
    case("Single field", f"{nm}: ranges that are empty, crossed or span types", coll(ZOO, idx), agree([
        {"v": {"$gt": 1, "$lt": 1}}, {"v": {"$gte": 1, "$lte": 1}}, {"v": {"$gt": 3, "$lt": 1}}, {"v": {"$gt": 1, "$lt": "b"}}, {"v": {"$gte": "a", "$lt": "b"}}, {"v": {"$gt": MinKey(), "$lt": MaxKey()}}, {"v": {"$gte": MinKey(), "$lte": MaxKey()}}, {"v": {"$gte": NAN}}, {"v": {"$gt": NAN}}, {"v": {"$lte": NAN}}, {"v": {"$lt": NAN}}, {"v": {"$gte": -INF, "$lte": INF}}, {"v": {"$gte": Int64(2**53), "$lte": Int64(2**53 + 1)}},
        {"v": {"$gt": float(2**53)}}, {"v": {"$gte": Decimal128("9223372036854775807")}}, {"v": {"$gt": Decimal128("9223372036854775807")}}, {"v": {"$gt": 0, "$ne": 1}}, {"v": {"$gt": 0, "$nin": [1, 2, 10]}}, {"v": {"$in": [1, 2, 3], "$gt": 1}}, {"v": {"$gte": {}, "$lt": []}}, {"v": {"$gte": False, "$lte": True}}, {"$and": [{"v": {"$gt": 0}}, {"v": {"$lt": 2}}]}, {"$and": [{"v": 1}, {"v": 2}]}], ["v_%d" % direction]))
    for s in (1, -1):
        case("Single field", f"{nm}: sort by it {s}, every type in order", coll([d for d in ZOO if not isinstance(d.get("v"), list)], idx),
             [find({}, NATURAL, sort={"v": s, "_id": 1}, group="all"), find({}, "v_%d" % direction, sort={"v": s, "_id": 1}, group="all"), find({"v": {"$gte": MinKey()}}, sort={"v": s, "_id": 1}), find({"v": {"$type": "number"}}, sort={"v": s, "_id": -1}, skip=3, limit=9)])
        case("Multikey (arrays)", f"{nm}: sort {s} by smallest or largest element", coll(ZOO, idx), [find({}, NATURAL, sort={"v": s, "_id": 1}, group="all"), find({}, "v_%d" % direction, sort={"v": s, "_id": 1}, group="all"), find({"v": {"$gt": 0}}, NATURAL, sort={"v": s, "_id": 1}, group="some"), find({"v": {"$gt": 0}}, "v_%d" % direction, sort={"v": s, "_id": 1}, group="some")])

NEST = [{"_id": 1, "a": {"b": 1}}, {"_id": 2, "a": {"b": [1, 2]}}, {"_id": 3, "a": [{"b": 1}, {"b": 2}]}, {"_id": 4, "a": [{"b": [1, 5]}, {"c": 1}]}, {"_id": 5, "a": 1}, {"_id": 6, "a": [1, 2]}, {"_id": 7, "a": []}, {"_id": 8, "a": {"b": None}}, {"_id": 9, "a": {}}, {"_id": 10}, {"_id": 11, "a": None},
        {"_id": 12, "a": [[{"b": 1}]]}, {"_id": 13, "a": [{"b": {"c": 1}}, {"b": {"c": [3, 4]}}]}, {"_id": 14, "a": {"0": 1}}, {"_id": 15, "a": [{"0": 7}]}, {"_id": 16, "a": [[1, 2], [3]]}, {"_id": 17, "a": [{}]}, {"_id": 18, "a": [None]}, {"_id": 19, "a": {"b": []}}, {"_id": 20, "a": [{"b": []}, {"b": 9}]}, {"_id": 21, "a": {"b": {"c": {"d": 1}}}}, {"_id": 22, "a.b": 1}]
NEST = NEST[:-1]
for path in ("a", "a.b", "a.b.c", "a.0", "a.0.b", "a.1", "a.b.0"):
    docs = [d for d in NEST if d["_id"] != 15 or path in ("a", "a.b", "a.b.c")]   # an array of documents with a field "0" can't be under a.0
    fs = [{path: v} for v in (1, 2, 3, 5, 7, None, [], {}, [1, 2], {"b": 1}, {"c": 1})] + [{path: {"$exists": False}}, {path: {"$exists": True}}, {path: {"$ne": 1}}, {path: {"$ne": None}}, {path: {"$gt": 1}}, {path: {"$gt": 1, "$lt": 5}}, {path: {"$elemMatch": {"$gt": 1, "$lt": 5}}}, {path: {"$in": [None, 2]}}, {path: {"$nin": [None, 1]}}, {path: {"$gte": None}}, {path: {"$size": 0}}, {path: {"$type": "object"}}, {path: {"$not": {"$lt": 3}}}]
    if path == "a": fs += [{"a": {"$elemMatch": q}} for q in ({"b": 1}, {"b": {"$gt": 1}}, {"b": None}, {"b": {"$exists": False}}, {"$gt": 1}, {"b": {"$elemMatch": {"$gt": 1}}})]
    case("Multikey (arrays)", f"path {path} through documents and arrays", coll(docs, ix({path: 1})), agree(fs, [f"{path}_1"], [{path: None}, {path: {"$in": [None, 2]}}, {path: {"$gte": None}}, {path: {"$ne": None}}, {path: {"$nin": [None, 1]}}] if "0" in path or "1" in path else ()))
    case("Multikey (arrays)", f"path {path}, both directions as sort", coll(docs, ix({path: 1})), [find({}, h, sort={path: s, "_id": 1}, group=str(s)) for s in (1, -1) for h in (NATURAL, f"{path}_1")])

case("Multikey (arrays)", "positional path over an array that also has that field is refused", coll([], ix({"a.0": 1})), [{"insert": "c", "documents": [{"_id": 1, "a": [{"0": 5}, 3]}]}, find({})], fails=True)
case("Multikey (arrays)", "every element, duplicates within one document count once", coll([{"_id": 1, "v": [1, 1, 2, 2, 3]}, {"_id": 2, "v": [2, 2]}, {"_id": 3, "v": 2}], ix({"v": 1})),
     [find({"v": {"$gte": 1}}, "v_1", sort={"v": 1, "_id": 1}), find({"v": {"$in": [1, 2, 3]}}, "v_1"), {"count": "c", "query": {"v": {"$gte": 1}}, "hint": "v_1"}, {"distinct": "c", "key": "v"}, {"update": "c", "updates": [{"q": {"v": {"$gte": 1}}, "u": {"$inc": {"n": 1}}, "multi": True, "hint": "v_1"}]}])
case("Multikey (arrays)", "two ranges on one array may be met by different elements", coll([{"_id": 1, "v": [1, 10]}, {"_id": 2, "v": [5]}, {"_id": 3, "v": [1, 5, 10]}, {"_id": 4, "v": 5}, {"_id": 5, "v": [[5]]}], ix({"v": 1})),
     agree([{"v": {"$gt": 3, "$lt": 7}}, {"v": {"$elemMatch": {"$gt": 3, "$lt": 7}}}, {"v": {"$gt": 8, "$lt": 3}}, {"$and": [{"v": 1}, {"v": 10}]}, {"v": {"$all": [1, 10]}}, {"v": {"$not": {"$elemMatch": {"$gt": 3}}}}], ["v_1"]))
case("Multikey (arrays)", "becomes multikey after the index was made, and stays right when arrays go", coll([{"_id": i, "v": i} for i in range(20)], ix({"v": 1})),
     [{"update": "c", "updates": [{"q": {"_id": 3}, "u": {"$set": {"v": [3, 15, 30]}}}]}, *agree([{"v": {"$gt": 10, "$lt": 16}}, {"v": 3}, {"v": 30}, {"v": {"$gte": 0, "$lte": 100}}], ["v_1"]),
      {"update": "c", "updates": [{"q": {"_id": 3}, "u": {"$pull": {"v": 15}}}]}, find({"v": 15}, "v_1"), {"update": "c", "updates": [{"q": {"_id": 3}, "u": {"$set": {"v": 3}}}]}, find({"v": {"$gt": 2, "$lt": 5}}, "v_1"), find({"v": 30}, "v_1")])
case("Multikey (arrays)", "a thousand elements in one document", coll([{"_id": 1, "v": list(range(1000))}, {"_id": 2, "v": list(range(500, 1500))}], ix({"v": 1})),
     [*agree([{"v": 0}, {"v": 700}, {"v": 1499}, {"v": {"$gt": 990, "$lt": 995}}, {"v": {"$gte": 1000}}], ["v_1"]), {"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$pull": {"v": {"$gte": 10}}}}]}, find({"v": {"$gte": 0}}, "v_1"), find({"v": 700}, "v_1"), {"delete": "c", "deletes": [{"q": {"v": 700}, "limit": 0}]}, find({"v": {"$gte": 0}}, "v_1")])

# ---------------------------------------------------------------- compound

GRID = [{"_id": n, "a": a, "b": b, "c": c} for n, (a, b, c) in enumerate(itertools.product((None, 1, 2, "x", [1, 3]), (0, 1, 2.0, "y"), (True, 5, {"k": 1})))]
GRID += [{"_id": 100, "a": 1}, {"_id": 101, "b": 1}, {"_id": 102, "c": 5}, {"_id": 103, "a": [], "b": 1, "c": 5}, {"_id": 104, "a": {"z": 1}, "b": None, "c": NAN}, {"_id": 105, "a": 1, "b": 1, "c": 5}, {"_id": 106, "a": 1, "b": 1, "c": 5}]
CF = [{"a": 1}, {"a": 1, "b": 1}, {"a": 1, "b": 1, "c": 5}, {"a": 1, "c": 5}, {"b": 1}, {"b": 1, "c": 5}, {"a": {"$gt": 0}, "b": 1}, {"a": 1, "b": {"$gt": 0}}, {"a": {"$gte": 1}, "b": {"$lt": 2}, "c": 5}, {"a": {"$in": [1, "x"]}, "b": {"$in": [0, 2]}}, {"a": None}, {"a": None, "b": None}, {"a": {"$ne": 1}, "b": 1}, {"a": {"$exists": False}}, {"a": 1, "b": {"$exists": False}},
      {"a": 1, "b": {"$gte": 1, "$lte": 2}, "c": {"$ne": 5}}, {"a": 3, "b": "y"}, {"a": {"$all": [1, 3]}, "b": 2}, {"$or": [{"a": 1, "b": 0}, {"a": 2, "b": 1}]}, {"$or": [{"a": 1}, {"b": 1}], "c": 5}, {"a": {"$nin": [1, None]}, "b": {"$nin": [0]}}, {"$expr": {"$eq": ["$a", 1]}}, {"$expr": {"$and": [{"$eq": ["$b", 1]}, {"$gt": ["$c", 1]}]}}, {"a": [1, 3]}, {"c": {"k": 1}, "a": 2}]
for key in ({"a": 1, "b": 1}, {"a": 1, "b": -1}, {"a": -1, "b": 1, "c": 1}, {"c": 1, "b": -1, "a": 1}, {"b": 1, "a": -1, "c": -1}, {"a": 1, "_id": -1}, {"_id": 1, "a": 1}):
    i = ix(key); case("Compound", f"{i['name']}: filters", coll(GRID, i), agree(CF, [i["name"]]))
for n, sort in enumerate([{"a": 1, "b": 1, "_id": 1}, {"a": -1, "b": -1, "_id": 1}, {"a": 1, "b": -1, "_id": 1}, {"b": 1, "a": 1, "_id": 1}, {"c": 1, "b": 1, "a": -1, "_id": -1}, {"b": -1, "_id": 1}]):
    hs = [NATURAL, "a_1_b_1", "a_1_b_-1", "b_1_a_1_c_1"]
    case("Compound", f"sort {'_'.join(f'{k}{v}' for k, v in sort.items())} with and without index", coll(GRID, ix({"a": 1, "b": 1}), ix({"a": 1, "b": -1}), ix({"b": 1, "a": 1, "c": 1})),
         [find(f, h, sort=sort, group=f"{m}", **lim) for m, (f, lim) in enumerate([({}, {}), ({"a": 1}, {}), ({"b": {"$gt": 0}}, {}), ({"a": {"$in": [1, 2, "x"]}}, {"limit": 7}), ({"b": 1}, {"skip": 2, "limit": 5})]) for h in hs])
case("Compound", "equality before the sort field gives order for each value of $in", coll([{"_id": i, "a": i % 5, "b": (i * 37) % 101, "c": i % 3} for i in range(300)], ix({"a": 1, "b": 1}), ix({"a": 1, "c": 1, "b": -1})),
     [find({"a": {"$in": [0, 2, 4]}}, h, sort={"b": s, "_id": 1}, limit=20, group=f"{s}") for s in (1, -1) for h in (NATURAL, "a_1_b_1", "a_1_c_1_b_-1")])
case("Compound", "two arrays in one document are refused, on insert, update and build", coll([{"_id": 1, "a": [1], "b": 1}], ix({"a": 1, "b": 1})),
     [{"insert": "c", "documents": [{"_id": 2, "a": [1], "b": [1]}]}, {"insert": "c", "documents": [{"_id": 3, "a": 1, "b": [1, 2]}, {"_id": 4, "a": [], "b": []}, {"_id": 5, "a": [], "b": 1}]}, {"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$set": {"b": [2]}}}]},
      {"insert": "d", "documents": [{"_id": 1, "x": [1], "y": [2]}]}, {"createIndexes": "d", "indexes": [ix({"x": 1, "y": 1})]}, *agree([{"a": 1}, {"a": 1, "b": 2}, {"b": 1}], ["a_1_b_1"])], fails=True)
PAIR = [{"_id": 1, "o": [{"x": 1, "y": 1}, {"x": 2, "y": 2}]}, {"_id": 2, "o": [{"x": 1, "y": 2}]}, {"_id": 3, "o": {"x": 1, "y": 2}}, {"_id": 4, "o": [{"x": 1}, {"y": 2}]}, {"_id": 5, "o": []}, {"_id": 6, "o": [1]}, {"_id": 7}, {"_id": 8, "o": [{"x": [1, 2], "y": 5}, {"x": 7, "y": 2}]}, {"_id": 9, "o": [{"x": 3, "y": 3}, {"x": None, "y": 2}]}]
case("Compound", "two fields of the same array: $elemMatch and separate conditions", coll(PAIR, ix({"o.x": 1, "o.y": 1}), ix({"o.y": -1, "o.x": 1})),
     agree([{"o.x": 1, "o.y": 2}, {"o": {"$elemMatch": {"x": 1, "y": 2}}}, {"o": {"$elemMatch": {"x": {"$gte": 1}, "y": {"$lt": 2}}}}, {"o.x": {"$gt": 1}, "o.y": {"$gt": 1}}, {"o.x": None}, {"o.x": None, "o.y": 2}, {"o": {"$elemMatch": {"x": None, "y": 2}}}, {"o": {"x": 1, "y": 2}}, {"o.x": {"$exists": False}}, {"o.0.x": 1, "o.y": 2}, {"o": {"$elemMatch": {"x": {"$in": [1, 7]}, "y": 2}}}, {"o": {"$not": {"$elemMatch": {"x": 1, "y": 2}}}}], ["o.x_1_o.y_1", "o.y_-1_o.x_1"]))
case("Compound", "32 fields fit, 33 do not", coll([{f"f{i}": i for i in range(33)}]), [{"createIndexes": "c", "indexes": [ix({f"f{i}": 1 for i in range(32)}, name="full")]}, {"createIndexes": "c", "indexes": [ix({f"f{i}": 1 for i in range(33)}, name="over")]}, find({f"f{i}": i for i in range(32)}, "full", projection={"_id": 0})], fails=True, state=False)
BOUND = [{"_id": n, "a": a, "b": b, "c": c} for n, (a, b, c) in enumerate(itertools.product(range(4), range(4), range(4)))]
case("Compound", "min and max bound the index", coll(BOUND, ix({"a": 1, "b": 1}), ix({"a": 1, "b": -1, "c": 1})),
     [find({}, {"a": 1, "b": 1}, min={"a": 1, "b": 2}, max={"a": 2, "b": 1}), find({}, {"a": 1, "b": 1}, min={"a": 3, "b": 0}), find({}, {"a": 1, "b": 1}, max={"a": 0, "b": 2}), find({"c": 1}, {"a": 1, "b": 1}, min={"a": 1, "b": 2}, max={"a": 2, "b": 1}, sort={"a": -1, "b": -1, "_id": 1}), find({}, {"a": 1, "b": -1, "c": 1}, min={"a": 1, "b": 2, "c": 1}, max={"a": 1, "b": 0, "c": 2}), find({}, {"a": 1, "b": 1}, min={"a": MinKey(), "b": MinKey()}, max={"a": 1, "b": MaxKey()})])
case("Compound", "min and max refused: no hint, other fields, wrong order", coll(BOUND, ix({"a": 1, "b": 1})),
     [find({}, min={"a": 1, "b": 2}), find({}, {"a": 1, "b": 1}, min={"a": 1}), find({}, {"a": 1, "b": 1}, min={"b": 1, "a": 1}), find({}, {"a": 1, "b": 1}, min={"a": 2, "b": 0}, max={"a": 1, "b": 0}), find({}, {"a": 1, "b": 1}, min={"a": 1, "b": 0}, max={"a": 1, "b": 0}), find({}, NATURAL, min={"a": 1, "b": 1}), find({}, {"a": 1, "b": 1}, min={"a": 1, "b": 1}, max={"a": 1, "c": 1})], fails=True)

# ---------------------------------------------------------------- hashed

HZ = [d for d in ZOO if not isinstance(d.get("v"), list) and d["_id"] not in (VALUES.index(1.5) + 1, VALUES.index(0.1) + 1)]   # MongoDB hashes 1.5 and Decimal128("1.5") differently
for n, vs in chunks([v for v in SCALARS if v not in (Decimal128("1.5"), Decimal128("0.1"))], 25):
    case("Hashed", f"equality on every type, part {n}", coll(HZ, ix({"v": "hashed"})), agree([{"v": v} for v in vs], ["v_hashed"]))
case("Hashed", "other questions still get the right answer", coll(HZ, ix({"v": "hashed"})), agree([{"v": {"$gt": 1}}, {"v": {"$in": [1, "a", None]}}, {"v": {"$ne": 1}}, {"v": {"$exists": False}}, {"v": None}, {"v": Regex("^a")}, {}], ["v_hashed"]) + [find({}, "v_hashed", sort={"v": 1, "_id": 1})])
case("Hashed", "numbers that are equal, and those that only share their whole part", coll([{"_id": i, "v": v} for i, v in enumerate([1, 1.0, Int64(1), Decimal128("1"), Decimal128("1.0"), 1.1, 1.9, 0, -0.0, 0.5, Int64(2**53), float(2**53), Int64(2**53 + 1), 1e300, NAN, Decimal128("NaN")])], ix({"v": "hashed"})),
     agree([{"v": v} for v in (1, 1.1, 1.9, Decimal128("1"), 0, 0.5, Int64(2**53), Int64(2**53 + 1), 1e300, NAN)], ["v_hashed"]))
case("Hashed", "compound with a hashed field first, in the middle and last", coll([{"_id": i, "a": i % 3, "b": i % 5, "h": f"k{i % 7}"} for i in range(105)], ix({"h": "hashed", "a": 1}), ix({"a": 1, "h": "hashed", "b": -1}), ix({"b": 1, "h": "hashed"})),
     agree([{"h": "k1"}, {"h": "k1", "a": 1}, {"a": 1, "h": "k2", "b": {"$gt": 2}}, {"a": 1}, {"b": {"$gte": 3}, "h": "k3"}, {"a": {"$in": [0, 1]}, "h": {"$in": ["k1", "k2"]}}, {"h": {"$gt": "k3"}, "a": 1}], ["h_hashed_a_1", "a_1_h_hashed_b_-1", "b_1_h_hashed"]))
case("Hashed", "arrays are refused on insert, update and build", coll([{"_id": 1, "v": 1}], ix({"v": "hashed"})), [{"insert": "c", "documents": [{"_id": 2, "v": [1]}]}, {"insert": "c", "documents": [{"_id": 3, "v": []}]}, {"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$set": {"v": [1]}}}]}, {"insert": "d", "documents": [{"v": [1, 2]}]}, {"createIndexes": "d", "indexes": [ix({"v": "hashed"})]}, {"insert": "c", "documents": [{"_id": 4, "v": {"a": [1]}}]}, find({"v": {"a": [1]}}, "v_hashed")], fails=True, state=False)
case("Hashed", "refused: unique, two hashed fields, multikey next to it", coll([]), [{"createIndexes": "c", "indexes": [ix({"v": "hashed"}, unique=True)]}, {"createIndexes": "c", "indexes": [ix({"v": "hashed", "w": "hashed"})]}, {"createIndexes": "c", "indexes": [ix({"v": "hashed", "w": 1})]}, {"insert": "c", "documents": [{"_id": 1, "v": 1, "w": [1]}]}, {"insert": "c", "documents": [{"_id": 2, "v": 1, "w": 1}]}], fails=True)
case("Hashed", "sparse and partial", coll(HZ, ix({"v": "hashed"}, sparse=True), ix({"v": "hashed", "w": 1}, partialFilterExpression={"_id": {"$lt": 40}})), [find({"v": 1}, "v_hashed"), find({"v": None}, "v_hashed"), find({"v": 1, "_id": {"$lt": 20}}, "v_hashed_w_1"), find({"v": None}), find({"v": "a"})])

# ---------------------------------------------------------------- unique

def ins(*docs, **k): return {"insert": "c", "documents": list(docs), **k}
def upd(q, u, **k): return {"update": "c", "updates": [{"q": q, "u": u, **k}]}
dup = lambda name, setup, *steps, **k: case("Unique", name, setup, list(steps), **{"fails": True, **k})
dup("numbers of different types are one value", coll([{"_id": 1, "v": 1}], ix({"v": 1}, unique=True)), *[ins({"_id": 10 + i, "v": v}) for i, v in enumerate([1.0, Int64(1), Decimal128("1"), Decimal128("1.000"), 1.0000001, True, "1", [1], [2, 1], {"v": 1}])])
dup("zero, NaN and very large numbers", coll([{"_id": 1, "v": 0}, {"_id": 2, "v": NAN}, {"_id": 3, "v": Int64(2**53)}], ix({"v": 1}, unique=True)), *[ins({"_id": 10 + i, "v": v}) for i, v in enumerate([-0.0, Decimal128("-0"), Decimal128("0E+10"), Decimal128("NaN"), float(2**53), Int64(2**53 + 1), Decimal128("9007199254740992")])])
dup("missing and null are one value", coll([{"_id": 1}], ix({"v": 1}, unique=True)), ins({"_id": 2}), ins({"_id": 3, "v": None}), ins({"_id": 4, "v": []}), ins({"_id": 5, "v": [None]}), ins({"_id": 6, "v": {}}))
dup("missing, null and undefined elements inside a path", coll([{"_id": 1, "a": {"b": None}}], ix({"a.b": 1}, unique=True)), ins({"_id": 2}), ins({"_id": 3, "a": 1}), ins({"_id": 4, "a": []}), ins({"_id": 5, "a": [{"b": 1}, {}]}), ins({"_id": 6, "a": [{"b": 1}]}))
dup("one document may repeat a value, two may not share one", coll([{"_id": 1, "v": [1, 1, 2]}], ix({"v": 1}, unique=True)), ins({"_id": 2, "v": [3, 3]}), ins({"_id": 3, "v": [4, 2]}), ins({"_id": 4, "v": 3}), upd({"_id": 2}, {"$push": {"v": 1}}), upd({"_id": 2}, {"$push": {"v": 5}}), ins({"_id": 5, "v": 5}))
dup("strings are compared by bytes", coll([{"_id": 1, "v": "é"}, {"_id": 2, "v": "a"}], ix({"v": 1}, unique=True)), ins({"_id": 3, "v": "e\u0301"}), ins({"_id": 4, "v": "A"}), ins({"_id": 5, "v": "a\0"}), ins({"_id": 6, "v": "a"}), ins({"_id": 7, "v": "é"}))
dup("documents are compared with their field order", coll([{"_id": 1, "v": {"a": 1, "b": 2}}], ix({"v": 1}, unique=True)), ins({"_id": 2, "v": {"b": 2, "a": 1}}), ins({"_id": 3, "v": {"a": 1.0, "b": Int64(2)}}), ins({"_id": 4, "v": {"a": 1}}))
dup("compound: all fields together", coll([{"_id": 1, "a": 1, "b": 1}], ix({"a": 1, "b": -1}, unique=True)), ins({"_id": 2, "a": 1, "b": 2}), ins({"_id": 3, "a": 1, "b": 1}), ins({"_id": 4, "a": 1}), ins({"_id": 5, "a": 1, "b": None}), ins({"_id": 6, "b": 1}), ins({"_id": 7}), ins({"_id": 8}), ins({"_id": 9, "a": [1, 2], "b": 2}), ins({"_id": 10, "a": [2, 3], "b": 2}))
dup("update, replace, upsert and findAndModify into a taken value", coll([{"_id": i, "v": i} for i in range(1, 5)], ix({"v": 1}, unique=True)),
    upd({"_id": 1}, {"$set": {"v": 2}}), upd({"_id": 1}, {"v": 3}), upd({"_id": 9}, {"$set": {"v": 4}}, upsert=True), upd({"v": 1}, {"$set": {"v": 1, "x": 1}}), {"findAndModify": "c", "query": {"_id": 1}, "update": {"$inc": {"v": 1}}}, {"findAndModify": "c", "query": {"_id": 8}, "update": {"v": 2}, "upsert": True}, upd({"_id": 2}, [{"$set": {"v": {"$add": ["$v", 1]}}}]), find({"v": {"$gte": 0}}, "v_1", sort={"v": 1}))
dup("a multi update stops at the first clash and keeps what it did", coll([{"_id": i, "v": i} for i in range(1, 6)], ix({"v": 1}, unique=True)), upd({}, {"$inc": {"v": 1}}, multi=True, hint={"_id": 1}), find({"v": {"$gte": 0}}, "v_1", sort={"v": 1}))
case("Unique", "values freed by a delete or an update can be taken again", coll([{"_id": i, "v": i} for i in range(1, 6)], ix({"v": 1}, unique=True)),
     [{"delete": "c", "deletes": [{"q": {"v": 3}, "limit": 1}]}, ins({"_id": 13, "v": 3}), upd({"_id": 1}, {"$set": {"v": 100}}), ins({"_id": 11, "v": 1}), upd({"_id": 2}, {"$unset": {"v": ""}}), ins({"_id": 12, "v": 2}), upd({"v": {"$gt": 50}}, {"$set": {"v": 7}}), find({"v": {"$gte": 0}}, "v_1", sort={"v": 1})])
dup("bulk insert: ordered stops, unordered goes on", coll([{"_id": 1, "v": 1}], ix({"v": 1}, unique=True)), ins({"_id": 2, "v": 2}, {"_id": 3, "v": 1}, {"_id": 4, "v": 4}), ins({"_id": 5, "v": 2}, {"_id": 6, "v": 6}, {"_id": 7, "v": 6}, {"_id": 8, "v": 8}, {"_id": 8, "v": 9}, ordered=False), find({"v": {"$gte": 0}}, "v_1"))
dup("cannot be built over duplicates, and leaves nothing behind", coll([{"_id": 1, "v": 1}, {"_id": 2, "v": 1.0}, {"_id": 3}]), {"createIndexes": "c", "indexes": [ix({"v": 1}, unique=True)]}, {"createIndexes": "c", "indexes": [ix({"w": 1}), ix({"v": 1}, unique=True)]}, {"listIndexes": "c"}, {"delete": "c", "deletes": [{"q": {"_id": 2}, "limit": 1}]}, {"createIndexes": "c", "indexes": [ix({"v": 1}, unique=True)]}, ins({"_id": 4, "v": 1}))
dup("two unique indexes: which one is reported", coll([{"_id": 1, "a": 1, "b": 1}, {"_id": 2, "a": 2, "b": 2}], ix({"b": 1}, unique=True), ix({"a": 1}, unique=True)), ins({"_id": 3, "a": 1, "b": 3}), ins({"_id": 3, "a": 3, "b": 2}), ins({"_id": 1, "a": 9, "b": 9}))
dup("unique and sparse", coll([{"_id": 1, "v": 1}, {"_id": 2}, {"_id": 3}], ix({"v": 1}, unique=True, sparse=True)), ins({"_id": 4}), ins({"_id": 5, "v": None}), ins({"_id": 6, "v": None}), ins({"_id": 7, "v": 1}), upd({"_id": 1}, {"$unset": {"v": 1}}), ins({"_id": 8, "v": 1}))
dup("unique and partial", coll([{"_id": 1, "v": 1, "on": True}, {"_id": 2, "v": 1, "on": False}], ix({"v": 1}, unique=True, partialFilterExpression={"on": True})), ins({"_id": 3, "v": 1}), ins({"_id": 4, "v": 1, "on": True}), upd({"_id": 2}, {"$set": {"on": True}}), upd({"_id": 1}, {"$set": {"on": False}}), upd({"_id": 2}, {"$set": {"on": True}}), upd({"_id": 1}, {"$set": {"on": True}}))
dup("the error names the key", coll([{"_id": 1, "a": {"b": "x"}, "c": 5}], ix({"a.b": 1, "c": -1}, unique=True)), ins({"_id": 2, "a": {"b": "x"}, "c": 5.0}), {"findAndModify": "c", "query": {"_id": 7}, "update": {"$set": {"a.b": "x", "c": 5}}, "upsert": True}, {"insert": "c", "documents": [{"_id": 1}]})
dup("_id: numbers of different types, documents, no arrays or regular expressions", coll([{"_id": 1}, {"_id": {"a": 1}}]), *[ins({"_id": v}) for v in (1.0, Int64(1), Decimal128("1"), {"a": 1.0}, {"b": 1}, [1], Regex("a"), None, None, NAN, Decimal128("NaN"), "", MinKey(), {"$a": 1})])

# ---------------------------------------------------------------- sparse, partial, hidden

SP = [{"_id": 1, "v": 1}, {"_id": 2}, {"_id": 3, "v": None}, {"_id": 4, "v": []}, {"_id": 5, "v": [None, 2]}, {"_id": 6, "w": 1}, {"_id": 7, "v": 1, "w": 1}, {"_id": 8, "v": {"x": 1}}]
case("Sparse", "forced, it leaves out documents without the field", coll(SP, ix({"v": 1}, sparse=True)), [find(f, "v_1") for f in ({}, {"v": None}, {"v": 1}, {"v": {"$exists": True}}, {"v": {"$exists": False}}, {"v": {"$ne": 1}}, {"v": {"$gt": 0}}, {"w": 1})])
case("Sparse", "not forced, answers are complete", coll(SP, ix({"v": 1}, sparse=True)), [find(f, **k) for f, k in (({}, {"sort": {"v": 1, "_id": 1}}), ({"v": None}, {}), ({"v": {"$exists": False}}, {}), ({"v": {"$ne": 1}}, {}), ({"v": {"$in": [None, 1]}}, {}), ({"v": {"$nin": [1]}}, {}), ({"v": {"$not": {"$gt": 0}}}, {}), ({"v": {"$gte": None}}, {}), ({"v": {"$type": "null"}}, {}))])
case("Sparse", "compound: kept when any field exists", coll(SP, ix({"v": 1, "w": 1}, sparse=True)), [find({}, "v_1_w_1"), find({"w": 1}, "v_1_w_1"), find({"v": 1}, "v_1_w_1"), {"count": "c", "hint": "v_1_w_1"}, {"count": "c", "query": {}, "hint": "v_1_w_1"}, {"count": "c", "query": {"v": None}}])
case("Sparse", "follows $set, $unset and $rename", coll(SP, ix({"v": 1}, sparse=True)), [upd({"_id": 2}, {"$set": {"v": 5}}), upd({"_id": 1}, {"$unset": {"v": 1}}), upd({"_id": 6}, {"$rename": {"w": "v"}}), upd({"_id": 7}, {"$rename": {"v": "q"}}), find({}, "v_1", sort={"v": 1, "_id": 1})])

PD = [{"_id": i, "a": i % 10, "b": ["x", "y", None][i % 3], "c": [i % 4, i % 7]} for i in range(60)] + [{"_id": 100, "a": "s"}, {"_id": 101, "b": "x"}, {"_id": 102, "a": 5.0, "b": "x"}, {"_id": 103, "a": NAN}]
PF = [{"a": {"$gt": 5}}, {"a": {"$gte": 5, "$lt": 8}}, {"b": "x"}, {"b": {"$exists": True}}, {"a": {"$type": "number"}}, {"a": {"$lte": 3}, "b": "y"}, {"$and": [{"a": {"$gt": 2}}, {"b": {"$eq": "x"}}]}, {"$or": [{"a": 1}, {"b": "x"}]}, {"a": {"$in": [1, 2, 3]}}, {"b": None}, {"b": {"$type": ["string", "null"]}}, {"c": 1}]
for n, pf in enumerate(PF):
    fs = [{"a": 6}, {"a": 5}, {"a": {"$gt": 6}}, {"a": {"$gt": 5}}, {"a": {"$gte": 5}}, {"a": {"$gte": 5, "$lt": 8}}, {"a": {"$gte": 6, "$lt": 7}}, {"a": {"$gt": 5}, "b": "x"}, {"b": "x"}, {"a": 1, "b": "x"}, {"a": {"$in": [1, 2]}}, {"a": {"$in": [1, 9]}}, {"a": 3, "b": "y"}, {"a": {"$type": "number"}}, {"$or": [{"a": 1}, {"a": 7}]}, {"b": None}, {"a": 1, "b": None}, {"a": {"$exists": True}}, {"a": {"$gt": Decimal128("5")}}, {"a": 1, "c": 1}]
    case("Partial", f"filter {n}: never forced, always complete", coll(PD, ix({"a": 1}, partialFilterExpression=pf)), [st for m, f in enumerate(fs) for st in (find(f, NATURAL, group=f"q{m}"), find(f, group=f"q{m}"))])
    case("Partial", f"filter {n}: forced, holds just the matching documents", coll(PD, ix({"a": 1}, partialFilterExpression=pf)), [find({}, "a_1"), find(pf, "a_1"), {"count": "c", "query": {}, "hint": "a_1"}])
case("Partial", "documents move in and out as they change", coll(PD, ix({"a": 1}, partialFilterExpression={"b": "x", "a": {"$gt": 3}})),
     [upd({"b": "y"}, {"$set": {"b": "x"}}, multi=True), find({}, "a_1"), upd({"a": {"$gt": 7}}, {"$set": {"a": 0}}, multi=True), find({}, "a_1"), upd({"a": 0}, {"$unset": {"b": 1}, "$inc": {"a": 9}}, multi=True), find({}, "a_1"), {"delete": "c", "deletes": [{"q": {"a": {"$gt": 3}, "b": "x"}, "limit": 0}]}, find({}, "a_1"), upd({}, {"$set": {"b": "x", "a": 4}}, multi=True), {"count": "c", "query": {}, "hint": "a_1"}])
for bad in ({"a": {"$ne": 1}}, {"a": {"$nin": [1]}}, {"a": {"$exists": False}}, {"$nor": [{"a": 1}]}, {"a": {"$not": {"$gt": 1}}}, {"a": {"$mod": [2, 0]}}, {"a": Regex("^x")}, {"$expr": {"$gt": ["$a", 1]}}, {"a": {"$elemMatch": {"b": 1}}}, {"a": {"$size": 1}}, {"$where": "true"}, 5, "x", {"a": {"$bogus": 1}}, {"$and": [{"a": {"$ne": 1}}]}, {"a": {"$type": "bogus"}}):
    case("Partial", f"filter refused or taken as MongoDB does: {str(bad)[:60]}", coll([]), [{"createIndexes": "c", "indexes": [ix({"a": 1}, partialFilterExpression=bad)]}], fails=True)
case("Partial", "filter with $all of one value is taken", coll(PD), [{"createIndexes": "c", "indexes": [ix({"a": 1}, partialFilterExpression={"c": {"$all": [1]}})]}, find({}, "a_1")])
case("Partial", "refused: with sparse, on _id", coll([]), [{"createIndexes": "c", "indexes": [ix({"a": 1}, partialFilterExpression={"a": 1}, sparse=True)]}, {"createIndexes": "c", "indexes": [ix({"_id": 1}, name="_id_", partialFilterExpression={"a": 1})]}], fails=True)

case("Hidden", "not chosen, cannot be forced, still maintained and unique", coll([{"_id": i, "v": i} for i in range(20)], ix({"v": 1}, unique=True, hidden=True)),
     [find({"v": 3}), find({"v": 3}, "v_1"), ins({"_id": 50, "v": 3}), ins({"_id": 51, "v": 51}), {"delete": "c", "deletes": [{"q": {"v": 4}, "limit": 1}]}, {"collMod": "c", "index": {"name": "v_1", "hidden": False}}, find({"v": {"$gt": 1}}, "v_1"), {"collMod": "c", "index": {"keyPattern": {"v": 1}, "hidden": True}}, {"listIndexes": "c"}, {"collMod": "c", "index": {"name": "v_1", "hidden": True}}], fails=True)
case("Hidden", "refused: _id, unknown index, wrong type", coll([], ix({"v": 1})), [{"collMod": "c", "index": {"name": "_id_", "hidden": True}}, {"collMod": "c", "index": {"name": "nope", "hidden": True}}, {"collMod": "c", "index": {"keyPattern": {"x": 1}, "hidden": True}}, {"collMod": "c", "index": {"hidden": True}}, {"collMod": "c", "index": {"name": "v_1"}}, {"collMod": "c", "index": {"name": "v_1", "hidden": "yes"}}, {"createIndexes": "c", "indexes": [{"key": {"_id": 1}, "name": "_id_", "hidden": True}]}], fails=True)

# ---------------------------------------------------------------- covered queries and $or

CV = [{"_id": i, "a": [1, 1.0, Int64(1), Decimal128("1.00"), -0.0, None, "x", {"k": 1.0}, NAN, True][i % 10], "b": i} for i in range(40)] + [{"_id": 90, "b": 1}, {"_id": 91, "a": 1}]
case("Covered queries", "the answer keeps each value's own type and digits", coll(CV, ix({"a": 1, "b": 1}), ix({"b": -1, "a": -1})), [find(f, h, projection=p) for n, f in enumerate([{"a": 1}, {"a": {"$gte": MinKey()}}, {"a": None}, {"a": "x"}, {"a": 0}, {"b": {"$lt": 9}}, {"a": {"$type": "number"}, "b": {"$gt": 30}}]) for m, p in enumerate([{"_id": 0, "a": 1, "b": 1}, {"_id": 0, "b": 1}, {"_id": 0, "b": 1, "a": 1}]) for h in (NATURAL, "a_1_b_1", "b_-1_a_-1")])
case("Covered queries", "a missing field: null when the index alone answers", coll([{"_id": 1, "a": 1}, {"_id": 2, "a": 1, "b": None}, {"_id": 3, "b": 1}, {"_id": 4}], ix({"a": 1, "b": 1})), [find({"a": 1}, "a_1_b_1", projection={"_id": 0, "a": 1, "b": 1}), find({"a": None}, "a_1_b_1", projection={"_id": 0, "a": 1, "b": 1}), find({}, "a_1_b_1", projection={"_id": 0, "b": 1})])
case("Covered queries", "arrays and paths into arrays come back whole", coll(NEST, ix({"a.b": 1}), ix({"a": 1})), [find({p: {"$gte": MinKey()}}, h, projection={"_id": 0, p: 1}) for p, h2 in (("a.b", "a.b_1"), ("a", "a_1")) for h in (NATURAL, h2)])
case("Covered queries", "nested fields are put back into documents", coll([{"_id": 1, "a": {"b": 1, "c": 2}, "d": 3}, {"_id": 2, "a": {"c": 1}}, {"_id": 3, "a": {}}, {"_id": 4, "a": 5}, {"_id": 5, "a": {"b": {"x": 1}, "c": None}}], ix({"a.b": 1, "a.c": 1, "d": 1})), [find({"a.b": {"$gte": MinKey()}}, h, projection={"_id": 0, "a.b": 1, "a.c": 1, "d": 1}) for h in (NATURAL, {"a.b": 1, "a.c": 1, "d": 1})] + [find({"a.b": 1}, projection={"_id": 0, "a": {"c": 1}})])
case("Covered queries", "count and distinct from the index alone", coll(CV, ix({"a": 1, "b": 1})), [{"count": "c", "query": f, "hint": h} for f in ({"a": 1}, {"a": {"$gte": 0}}, {"a": None}, {"a": 1, "b": {"$lt": 20}}, {"a": {"$ne": 1}}) for h in (NATURAL, "a_1_b_1")] + [{"distinct": "c", "key": "a"}, {"distinct": "c", "key": "a", "query": {"a": {"$gt": 0}}}])
case("Covered queries", "$group and $sort from the index alone", coll(CV, ix({"a": 1, "b": 1})), [{"run": {"aggregate": "c", "pipeline": [{"$match": {"a": {"$gte": 0}}}, {"$group": {"_id": "$a", "n": {"$sum": 1}, "m": {"$max": "$b"}}}, {"$sort": {"_id": 1}}], "cursor": {}, "hint": h}, "same": "g"} for h in ({"$natural": 1}, "a_1_b_1")])

PARTS = [{"_id": i, "s": "xy"[i % 2], "t": Int64(1000 + i * 7 % 60), "n": [1, Int64(1), 2.5, None, NAN, -3, "q"][i % 7], "v": Int64(i % 5), "o": {"p": i % 3, "q": -i}} for i in range(120)] + [{"_id": 200, "s": "x", "t": Int64(1010)}, {"_id": 201, "s": "x", "t": Int64(2**53 + 1), "v": Int64(2**63 - 1)}]
PM = [{"s": "x", "t": {"$gte": 1005, "$lt": 1050}}, {"s": "x", "t": {"$gte": 1005}, "v": 0}, {"s": "x", "n": {"$lt": 2}}, {"s": "x", "n": {"$ne": 1}, "v": {"$in": [1, 2]}}, {"s": {"$gt": "w"}, "v": {"$gt": 3}}, {"s": "x", "n": {"$not": {"$gt": 1}}}, {"s": "x", "$or": [{"v": 1}, {"n": 1}]}]
PH = {"s": 1, "t": -1, "n": 1, "v": 1, "o.p": 1, "o.q": 1}
case("Covered queries", "conditions on fields behind the first, and only some of the fields read", coll(PARTS, ix(PH)), [{"run": {"aggregate": "c", "pipeline": [{"$match": m}, *p], "cursor": {}, "hint": h}, "same": f"{n} {k}", "unordered": True} for n, m in enumerate(PM) for k, p in enumerate([[{"$count": "c"}], [{"$group": {"_id": "$v", "n": {"$sum": 1}, "t": {"$max": "$t"}}}], [{"$group": {"_id": None, "q": {"$min": "$o.q"}, "n": {"$sum": "$n"}}}]]) for h in (NATURAL, PH)])
case("Compound", "an index gives the first sort fields, and the others are sorted", coll(PARTS, ix({"s": 1, "t": 1}), ix({"v": -1, "s": 1})), [find(f, h, sort=s, **k, group=f"{n} {m} {i}") for n, f in enumerate([{"s": "x"}, {"s": "x", "t": {"$lt": 1050}, "v": {"$gt": 0}}, {"s": {"$in": ["x", "y"]}}]) for m, s in enumerate([{"t": -1, "_id": 1}, {"t": 1, "v": -1, "_id": -1}, {"v": -1, "o.p": 1, "_id": 1}, {"v": 1, "s": -1, "t": 1, "_id": 1}]) for i, k in enumerate([{"limit": 1}, {"limit": 7, "skip": 3}, {"limit": 500}, {}]) for h in (NATURAL, {"s": 1, "t": 1})])

SKIP = [{"_id": i, "a": ["x", "y", None][i % 3], "b": i * 7 % 500, "c": i % 10} for i in range(3000)] + [{"_id": 9000, "b": 3}, {"_id": 9001, "a": "z", "b": None}]
case("Compound", "only a later field of the index is in the filter", coll(SKIP, ix({"a": 1, "b": -1, "c": 1})), [st for n, f in enumerate([{"b": 3}, {"b": {"$in": [4, 9]}, "c": {"$gt": 4}}, {"b": {"$gte": 495}}, {"b": None}]) for m, k in enumerate([{}, {"sort": {"a": 1, "b": -1, "_id": 1}}, {"sort": {"a": -1, "_id": 1}, "limit": 4}]) for st in (find(f, NATURAL, **k, group=f"{n} {m}"), find(f, **k, group=f"{n} {m}"))]
     + [{"count": "c", "query": {"b": {"$lt": 6}}}, upd({"b": 7}, {"$set": {"a": "zz"}}, multi=True), {"delete": "c", "deletes": [{"q": {"b": 8}, "limit": 0}]}, find({"b": {"$lt": 9}})], unordered=True)

OR = [{"_id": i, "a": i % 7, "b": i % 11, "c": [i % 3, i % 5]} for i in range(200)]
case("One index for each part of $or", "same documents, none twice", coll(OR, ix({"a": 1}), ix({"b": 1}), ix({"c": 1, "a": 1})), [st for n, f in enumerate([{"$or": [{"a": 1}, {"b": 1}]}, {"$or": [{"a": {"$lt": 3}}, {"a": {"$gt": 1}}]}, {"$or": [{"a": 1}, {"c": 2}, {"b": {"$gte": 9}}]}, {"$or": [{"a": 1, "b": 2}, {"b": 2, "a": 1}]}, {"$or": [{"a": 1}, {"$or": [{"b": 3}, {"c": 4}]}]}, {"a": 1, "$or": [{"b": 1}, {"b": 2}]}, {"$or": [{"a": 1}, {"x": 1}]}, {"$or": [{"a": 1}, {"x": None}]}, {"$or": [{"a": 99}, {"b": 99}]}, {"$or": [{"a": 1}, {"_id": {"$lt": 5}}]}, {"$or": [{"a": 1}]}, {"$or": [{"a": 1}, {}]}, {"$or": [{"c": 1}, {"c": 2}], "a": {"$gt": 2}}]) for st in (find(f, NATURAL, group=f"{n}"), find(f, group=f"{n}"))])
case("One index for each part of $or", "sorted, merged, skipped and limited", coll(OR, ix({"a": 1, "b": 1}), ix({"b": 1}), ix({"c": 1, "b": 1})), [find({"$or": [{"a": 1}, {"c": 4}]}, h, sort={"b": s, "_id": 1}, **k, group=f"{s}{n}") for s in (1, -1) for n, k in enumerate([{}, {"limit": 10}, {"skip": 5, "limit": 10}]) for h in (NATURAL, None)])
case("One index for each part of $or", "delete and update through it", coll(OR, ix({"a": 1}), ix({"b": 1})), [upd({"$or": [{"a": 1}, {"b": 1}]}, {"$inc": {"a": 1, "n": 1}}, multi=True), {"delete": "c", "deletes": [{"q": {"$or": [{"a": 3}, {"b": 4}]}, "limit": 0}]}, *[find({"a": v}, h, group=f"a{v}") for v in range(8) for h in (NATURAL, "a_1")]])

# ---------------------------------------------------------------- writes that change the field they are found by

for u, n in (({"$inc": {"v": 5}}, "$inc"), ({"$mul": {"v": 2}}, "$mul"), ({"$set": {"v": 1000}}, "$set"), ([{"$set": {"v": {"$add": ["$v", 3]}}}], "pipeline")):
    case("Single field", f"a multi update that moves entries ahead of itself changes each document once: {n}", coll([{"_id": i, "v": i} for i in range(500)], ix({"v": 1})), [upd({"v": {"$gte": 10}}, u, multi=True, hint="v_1"), find({"v": {"$gte": 0}}, "v_1", sort={"v": 1, "_id": 1}, group="x"), find({"v": {"$gte": 0}}, NATURAL, sort={"v": 1, "_id": 1}, group="x")])
case("Single field", "delete and findAndModify in index order", coll([{"_id": i, "v": (i * 7) % 50} for i in range(50)], ix({"v": 1})), [{"findAndModify": "c", "query": {"v": {"$gt": 5}}, "sort": {"v": 1}, "remove": True}, {"findAndModify": "c", "query": {"v": {"$gt": 5}}, "sort": {"v": -1}, "update": {"$set": {"v": 0}}}, {"delete": "c", "deletes": [{"q": {"v": {"$gte": 20, "$lt": 30}}, "limit": 0, "hint": "v_1"}]}, find({"v": {"$gte": 0}}, "v_1", sort={"v": 1, "_id": 1})])
case("Single field", "index made before, after and between the data are the same", {"c": [{"_id": i, "v": VALUES[i % len(VALUES)]} for i in range(250)]}, [{"createIndexes": "c", "indexes": [ix({"v": 1})]}, ins(*[{"_id": 1000 + i, "v": VALUES[-i % len(VALUES)]} for i in range(250)]), {"createIndexes": "c", "indexes": [ix({"v": -1})]}, *[find(f, h, group=f"{n}") for n, f in enumerate([{"v": {"$gt": 0}}, {"v": "a"}, {"v": None}, {"v": {"$type": "array"}}]) for h in (NATURAL, "v_1", "v_-1")]])
case("Single field", "long keys that differ only at the end", coll([{"_id": i, "v": "k" * 2000 + f"{i:03}"} for i in range(200)] + [{"_id": 900, "v": "k" * 100_000}, {"_id": 901, "v": "k" * 100_000 + "a"}], ix({"v": 1})), [*agree([{"v": "k" * 2000 + "007"}, {"v": {"$gt": "k" * 2000 + "190"}}, {"v": {"$lt": "k" * 2000 + "003"}}, {"v": "k" * 100_000}, {"v": Regex("^k{2000}05")}], ["v_1"], projection={"_id": 1}), {"delete": "c", "deletes": [{"q": {"v": {"$gte": "k" * 2000 + "100"}}, "limit": 0}]}, find({"v": {"$gte": ""}}, "v_1", projection={"_id": 1}, sort={"v": 1})], state=False)
