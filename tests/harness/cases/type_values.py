"""BSON types: how each value is stored, compared, sorted, matched, indexed, converted and counted on, right to its limits."""
import datetime, functools, itertools, random, struct
import bson
from bson import Binary, Code, Decimal128, Int64, MaxKey, MinKey, ObjectId, Regex, Timestamp
from bson.datetime_ms import DatetimeMS
from bson.raw_bson import RawBSONDocument

A = "BSON types"
CASES = []
def case(feature, name, setup, steps, **k): CASES.append({"area": A, "feature": feature, "name": name, "setup": setup, "steps": steps, **k})
def bad(run): return {"run": run, "fails": True}
def find(f, **k): return {"run": {"find": "c", "filter": f, **k}, "all": True, "unordered": "sort" not in k}
def agg(*p): return {"run": {"aggregate": "c", "pipeline": list(p), "cursor": {}}, "all": True, "unordered": not any("$sort" in s for s in p)}
def raw(kind, body, id=0):
    """A document {_id, v} whose v has a type that Python's driver can't write."""
    b = b"\x10_id\0" + struct.pack("<i", id) + bytes([kind]) + b"v\0" + body
    return RawBSONDocument(struct.pack("<i", len(b) + 5) + b + b"\0")
D = lambda *a: datetime.datetime(*a)
O = lambda n: ObjectId(b"%012d" % n)
NAN, INF = float("nan"), float("inf")
Dec = Decimal128
S1 = {"$sort": {"_id": 1}}

VALUES = {
    "double": [0.0, -0.0, 1.0, -1.5, 5e-324, 1.7976931348623157e308, NAN, INF, -INF, 0.1, 2.0**53, 1e-7, 123456789.123],
    "string": ["", "a", "A", "a\0b", "\0", "é", "e\u0301", "日本語", "🙂", "\uffff", "x" * 5000, "5", " a ", "$a", "a.b"],
    "object": [{}, {"a": 1}, {"a": 1.0}, {"a": 1, "b": 2}, {"b": 2, "a": 1}, {"": 1}, {"a": {"b": {"c": None}}}, {"$x": 1}, {"a.b": 1}, {"0": 1}, {"a": []}],
    "array": [[], [1], [1, 2], [2, 1], [[]], [[1, 2]], [None], [{}], [1, "a", None, True], [[[[1]]]], list(range(300))],
    "binData": [Binary(b""), Binary(b"a"), Binary(b"ab"), Binary(b"b"), Binary(b"a", 1), Binary(b"a", 2), Binary(bytes(16), 3), Binary(bytes(16), 4), Binary(b"a", 5), Binary(b"a", 6), Binary(b"\0", 7), Binary(b"\x03\0\x01\x02", 9), Binary(b"\x27\0\0\0\x80?", 9), Binary(b"a", 128), Binary(b"z", 255), Binary(bytes(range(256)))],
    "objectId": [ObjectId(bytes(12)), O(1), O(2), ObjectId(b"\xff" * 12)],
    "bool": [True, False],
    "date": [D(1970, 1, 1), D(1969, 12, 31, 23, 59, 59, 999000), D(1, 1, 1), D(9999, 12, 31, 23, 59, 59, 999000), D(2024, 2, 29, 12, 0, 0, 1000), DatetimeMS(-(2**63)), DatetimeMS(2**63 - 1), DatetimeMS(10**15), DatetimeMS(-1)],
    "null": [None],
    "regex": [Regex("a"), Regex("a", "i"), Regex("b"), Regex(""), Regex("a", "imsx"), Regex("^a.*é$"), Regex("a/b")],
    "javascript": [Code("f()"), Code("g()"), Code("")],
    "javascriptWithScope": [Code("f()", {}), Code("f()", {"x": 1}), Code("f()", {"x": 2}), Code("g()", {"a": {"b": [1]}})],
    "int": [0, 1, -1, 2**31 - 1, -(2**31), 42],
    "timestamp": [Timestamp(1, 0), Timestamp(0, 1), Timestamp(1, 1), Timestamp(2**32 - 1, 2**32 - 1), Timestamp(2**31, 5)],
    "long": [Int64(0), Int64(1), Int64(-1), Int64(2**31), Int64(2**53), Int64(2**53 + 1), Int64(2**63 - 1), Int64(-(2**63))],
    "minKey": [MinKey()], "maxKey": [MaxKey()],
    "decimal": [Dec(x) for x in ("0", "-0", "0E+3", "0E-10", "1", "1.0", "1.00", "-1.5", "0.1", "1E+3", "1000", "NaN", "Infinity", "-Infinity", "9.999999999999999999999999999999999E+6144", "1E-6176", "-1E-6176", "1234567890123456789012345678901234", "0.3333333333333333333333333333333333", "9007199254740993")]}
RAW = {"undefined": [raw(6, b"")], "symbol": [raw(14, struct.pack("<i", n + 1) + s + b"\0", i) for i, (n, s) in enumerate([(0, b""), (1, b"a"), (2, b"zz")])], "dbPointer": [raw(12, struct.pack("<i", 4) + b"x.y\0" + bytes([i] * 12), i) for i in range(2)]}
# A few of every type to stand next to. Code with a scope is only in its own cases: a server without it would refuse them all.
SOME = [v for t, vs in VALUES.items() if t != "javascriptWithScope" for v in vs[:4]]
OTHERS = [{"_id": 1000 + i, "v": v} for i, v in enumerate(SOME)] + [{"_id": 2000}]
ALIAS = {"double": 1, "string": 2, "object": 3, "array": 4, "binData": 5, "undefined": 6, "objectId": 7, "bool": 8, "date": 9, "null": 10, "regex": 11, "dbPointer": 12, "javascript": 13, "symbol": 14, "javascriptWithScope": 15, "int": 16, "timestamp": 17, "long": 18, "decimal": 19, "minKey": -1, "maxKey": 127}

for t in ALIAS:
    mine = RAW.get(t) or [{"_id": i, "v": v} for i, v in enumerate(VALUES[t])]; vals = VALUES.get(t, [])
    size = {"$project": {"t": {"$type": "$v"}, "n": {"$bsonSize": "$$ROOT"}}}
    case(t, "stored and read back exactly", {"c": []}, [{"insert": "c", "documents": mine}, find({}, sort={"_id": 1}), agg(size, S1)])
    case(t, "nested in documents and arrays", {"c": []}, [{"insert": "c", "documents": [{"_id": i, "o": {"d": d}, "a": [d, [d]]} for i, d in enumerate(mine)]}, agg({"$project": {"t": {"$type": "$o.d.v"}, "n": {"$bsonSize": "$$ROOT"}}}, S1), find({"o.d.v": {"$type": t}}, sort={"_id": 1}), find({"a.v": {"$exists": True}}, projection={"_id": 1})])
    case(t, "found by $type, by name and number", {"c": []}, [{"insert": "c", "documents": mine + OTHERS}, find({"v": {"$type": t}}, projection={"_id": 1}), find({"v": {"$type": ALIAS[t]}}, projection={"_id": 1}), find({"v": {"$not": {"$type": t}}}, projection={"_id": 1}), find({"v": {"$type": [t, "int"]}}, projection={"_id": 1})])
    case(t, "its place in the order of all types", {"c": []}, [{"insert": "c", "documents": mine + OTHERS}, *[agg({"$sort": {"v": s, "_id": 1}}, {"$project": {"t": {"$type": "$v"}}}) for s in (1, -1)], {"createIndexes": "c", "indexes": [{"key": {"v": 1}, "name": "v"}]}, *[{**find({}, sort={"v": s, "_id": 1}, projection={"_id": 1}, hint="v")} for s in (1, -1)]])
    case(t, "compared by expressions with every other type", {"c": []}, [{"insert": "c", "documents": mine}, *[agg({"$project": {"r": [{"$cmp": ["$v", {"$literal": v}]} for v in SOME[i:i + 20]]}}, S1) for i in range(0, len(SOME), 20)]])
    if vals:
        for op in ("$eq", "$gt", "$gte", "$lt", "$lte", "$ne", "$in", "$nin"):
            qs = [v for v in vals if not (isinstance(v, Regex) and op in ("$gt", "$gte", "$lt", "$lte", "$ne")) and not (v == {"$x": 1} and op in ("$in", "$nin"))]
            if qs: case(t, f"matched with {op}, by scan and by index", {"c": {"docs": mine + OTHERS, "indexes": [{"key": {"v": 1}, "name": "v"}]}}, [{**find({"v": {op: [v] if op in ("$in", "$nin") else v}}, hint=h, projection={"_id": 1}), "same": f"{n}"} for n, v in enumerate(qs) for h in ({"$natural": 1}, "v")])
        case(t, "grouped, counted as distinct, used as _id", {"c": mine + [{"_id": 100 + i, "v": v} for i, v in enumerate(vals)]}, [agg({"$group": {"_id": "$v", "n": {"$sum": 1}}}, {"$group": {"_id": "$n", "k": {"$sum": 1}}}), {"run": {"distinct": "c", "key": "v"}, "sets": ["values"]}, *[{"run": {"insert": "d", "documents": [{"_id": v}, {"_id": v}], "ordered": False}, "fails": True} for v in vals]])
        case(t, "changed in place to and from this type", {"c": [{"_id": i, "v": v} for i, v in enumerate(vals)]}, [{"update": "c", "updates": [{"q": {"_id": i}, "u": {"$set": {"v": vals[-1 - i], "w": v}}} for i, v in enumerate(vals)]}, find({}, sort={"_id": 1}), {"update": "c", "updates": [{"q": {"_id": i}, "u": {"$set": {"w": v}}} for i, v in enumerate(vals)]}, {"run": {"update": "c", "updates": [{"q": {"_id": i}, "u": {"$min": {"v": 5}, "$max": {"w": 5}}} for i in range(len(vals))]}}, find({}, sort={"_id": 1})])
        case(t, "converted to every other type, and as a truth value", {"c": mine}, [{**agg({"$project": {"r": {"$convert": {"input": "$v", "to": to, "onError": "failed", "onNull": "null"}}}}, S1), "fails": "maybe"} for to in ("double", "string", "objectId", "bool", "date", "int", "long", "decimal")] + [agg({"$project": {"r": [{"$cond": ["$v", 1, 0]}, {"$not": ["$v"]}, {"$ifNull": ["$v", "none"]}, {"$isNumber": "$v"}]}}, S1)])

# ---------------------------------------------------------------- old types that drivers no longer write
case("undefined", "matched like null in some places only", {"c": []}, [{"insert": "c", "documents": [raw(6, b""), {"_id": 1, "v": None}, {"_id": 2}, {"_id": 3, "v": 5}]}, *[find({"v": f}, projection={"_id": 1}) for f in (None, {"$ne": None}, {"$exists": True}, {"$type": "null"}, {"$type": 6}, {"$gte": None}, {"$in": [None]})], agg({"$project": {"r": [{"$ifNull": ["$v", "none"]}, {"$eq": ["$v", None]}, {"$add": ["$v", 1]}]}}, S1)])
case("undefined", "refused as a comparison", {"c": [{"_id": 1}]}, [bad({"find": "c", "filter": RawBSONDocument(raw(6, b"").raw)})])
case("symbol", "beside equal strings", {"c": []}, [{"insert": "c", "documents": RAW["symbol"] + [{"_id": 10, "v": "a"}, {"_id": 11, "v": "zz"}]}, *[find({"v": f}, projection={"_id": 1}) for f in ("a", {"$gt": "a"}, {"$in": ["zz", ""]}, Regex("^z"), {"$type": "string"}, {"$type": "symbol"})], agg({"$group": {"_id": "$v", "n": {"$sum": 1}}}, {"$group": {"_id": "$n", "k": {"$sum": 1}}}), bad(agg({"$project": {"r": {"$concat": ["$v", "!"]}}}, S1)["run"])])
case("binData", "a column (subtype 7) that is damaged is refused", {"c": []}, [bad({"insert": "c", "documents": [{"_id": 1, "v": Binary(b"a", 7)}]}), {"insert": "c", "documents": [{"_id": 1, "v": Binary(b"\0", 7)}]}])
case("dbPointer", "beside a DBRef", {"c": []}, [{"insert": "c", "documents": RAW["dbPointer"] + [{"_id": 10, "v": {"$ref": "x", "$id": 5}}]}, find({"v": {"$type": "dbPointer"}}, projection={"_id": 1}), find({"v.$id": 5}), find({"v.$ref": "x"}), agg({"$sort": {"v": 1}}, {"$project": {"_id": 1}})])

# ---------------------------------------------------------------- numbers
NUM = [1, 1.0, Int64(1), Dec("1"), Dec("1.0"), 1.5, Dec("1.5"), 0.1, Dec("0.1"), Dec("0.1000000000000000055511151231257827"), 0.3, Dec("0.3"), Int64(2**53), Int64(2**53 + 1), float(2**53), Dec("9007199254740992"), Dec("9007199254740993"), Dec("9007199254740992.5"), Int64(2**63 - 1), float(2**63), Dec("9223372036854775807"), Dec("9223372036854775808"), Dec("9223372036854775807.1"), Int64(-(2**63)), -float(2**63), Dec("-9223372036854775808"), 1e300, Dec("1E+300"), 1e-300, Dec("1E-300"), Dec("1E+6000"), Dec("-1E+6000"), Dec("1E-6000"), INF, Dec("Infinity"), NAN, Dec("NaN"), 0.0, -0.0, Dec("-0"), Dec("0E+100"), 0, 5e-324, Dec("4.940656458412465441765687928682214E-324"), Dec("4.940656458412465441765687928682213E-324")]
N = {"c": {"docs": [{"_id": i, "v": v} for i, v in enumerate(NUM)], "indexes": [{"key": {"v": 1}, "name": "v"}]}}
F = "decimal: exact comparison"
for i in range(0, len(NUM), 5):
    case(F, f"each number against all others, part {i // 5}", N, [{**find({"v": {op: v}}, hint=h, projection={"_id": 1}), "same": f"{n}{op}"} for n, v in enumerate(NUM[i:i + 5]) for op in ("$eq", "$gt", "$lte") for h in ({"$natural": 1}, "v")] + [agg({"$project": {"r": [{"$cmp": ["$v", {"$literal": v}]} for v in NUM[i:i + 5]]}}, S1)])
case(F, "sorted, grouped and made distinct", N, [find({}, sort={"v": 1, "_id": 1}, hint=h) for h in ({"$natural": 1}, "v")] + [agg({"$group": {"_id": "$v", "n": {"$sum": 1}}}, {"$group": {"_id": "$n", "k": {"$sum": 1}}}), agg({"$group": {"_id": None, "s": {"$addToSet": "$v"}}}, {"$project": {"n": {"$size": "$s"}}})])
case(F, "one value under a unique index", {"c": {"docs": [], "indexes": [{"key": {"v": 1}, "name": "v", "unique": True}]}}, [{"insert": "c", "documents": [{"_id": i, "v": v} for i, v in enumerate(NUM)], "ordered": False}], fails=True)
F = "decimal: arithmetic"
PAIRS = [("1", "3"), ("0.1", "0.2"), ("1E+6144", "9E+6144"), ("1E-6176", "2"), ("-1.50", "1.5"), ("9999999999999999999999999999999999", "1"), ("NaN", "1"), ("Infinity", "-Infinity"), ("0", "0"), ("1", "0"), ("-7", "3"), ("7.5", "-2"), ("1.00", "2.000"), ("1234567890.123456789", "0.000000001"), ("2", "0.5"), ("1E+3", "7")]
for a, b in PAIRS:
    case(F, f"{a} and {b}", {"c": [{"_id": 1, "a": Dec(a), "b": Dec(b)}]}, [agg({"$project": {"r": {op: ["$a", "$b"]}}}) for op in ("$add", "$subtract", "$multiply")] + [{"run": {"aggregate": "c", "pipeline": [{"$project": {"r": {op: ["$a", "$b"]}}}], "cursor": {}}, "fails": "maybe"} for op in ("$divide", "$mod", "$pow")] + [agg({"$project": {"r": {op: "$a"}}}) for op in ("$abs", "$ceil", "$floor", "$trunc", "$exp")] + [agg({"$project": {"r": [{"$round": ["$a", n]}, {"$trunc": ["$a", n]}]}}) for n in (0, 1, -1, 20)])
MIXED = [5, Int64(7), 2.5, Dec("1.10"), 2**31 - 1, Int64(2**63 - 1), 0.1, Dec("1E-30")]
for op in ("$add", "$subtract", "$multiply", "$divide", "$mod"):
    case(F, f"{op} between every two kinds of number", {"c": [{"_id": i, "a": a, "b": b} for i, (a, b) in enumerate(itertools.product(MIXED, MIXED))]}, [agg({"$project": {"r": {op: ["$a", "$b"]}}}, S1)])
case(F, "$sum, $avg, $inc and $mul keep every digit", {"c": [{"_id": i, "k": 1, "v": v} for i, v in enumerate([Dec("0.1"), Dec("0.2"), 0.3, 5, Int64(2**60), Dec("1E-20")])]}, [agg({"$group": {"_id": None, "s": {"$sum": "$v"}, "a": {"$avg": "$v"}, "lo": {"$min": "$v"}, "hi": {"$max": "$v"}, "d": {"$stdDevPop": "$v"}}}), *[{"update": "c", "updates": [{"q": {"k": 1}, "u": {o: {"v": x}}, "multi": True}]} for o, x in (("$inc", Dec("0.1")), ("$mul", Dec("3")), ("$inc", 1), ("$mul", 0.5))]])
case("int", "overflow into long, and long that overflows", {"c": [{"_id": 1, "i": 2**31 - 1, "l": Int64(2**63 - 1), "s": Int64(5)}]}, [{"update": "c", "updates": [{"q": {}, "u": {"$inc": {"i": 1}}}]}, {"update": "c", "updates": [{"q": {}, "u": {"$mul": {"i": 2}}}]}, bad({"update": "c", "updates": [{"q": {}, "u": {"$inc": {"l": 1}}}]}), bad({"update": "c", "updates": [{"q": {}, "u": {"$mul": {"l": 2}}}]}), {"update": "c", "updates": [{"q": {}, "u": {"$inc": {"s": -5}}}]}, {"update": "c", "updates": [{"q": {}, "u": {"$inc": {"s": 1.5}}}]}, agg({"$project": {"a": {"$add": ["$i", 1]}, "b": {"$add": ["$l", 1]}, "c": {"$multiply": ["$l", 2]}, "d": {"$subtract": [-2, "$l"]}, "e": {"$abs": {"$literal": -(2**31)}}}})])
case("timestamp", "an empty one is filled in at the top only, and grows", {"c": []}, [{"insert": "c", "documents": [{"_id": 1, "v": Timestamp(0, 0)}, {"_id": 2, "v": Timestamp(0, 0)}, {"_id": 3, "o": {"v": Timestamp(0, 0)}, "a": [Timestamp(0, 0)]}]}, find({"v": {"$gt": Timestamp(1000, 0)}}, projection={"_id": 1}), find({"o.v": Timestamp(0, 0)}), {"update": "c", "updates": [{"q": {"_id": 3}, "u": {"$set": {"v": Timestamp(0, 0)}}}]}, find({"v": Timestamp(0, 0)}, projection={"_id": 1}), {"update": "c", "updates": [{"q": {"_id": 3}, "u": {"_id": 3, "v": Timestamp(0, 0)}}]}, find({"v": Timestamp(0, 0)}, projection={"_id": 1})])

# ---------------------------------------------------------------- size and depth
F = "Documents up to 16 MB"
MAX = 16 * 1024 * 1024
FIX = len(bson.encode({"_id": 1, "p": ""}))
sized = lambda n, id=1: {"_id": id, "p": "x" * (n - FIX)}
SIZE = agg({"$project": {"n": {"$bsonSize": "$$ROOT"}}})
case(F, "exactly 16 MB is kept, read, copied", {"c": []}, [{"insert": "c", "documents": [sized(MAX)]}, SIZE, {"run": {"find": "c", "projection": {"p": {"$strLenBytes": "$p"}}}}, {"run": {"aggregate": "c", "pipeline": [{"$out": "d"}], "cursor": {}}}, {"count": "d", "query": {"_id": 1}}], state=False)
for over in (1, 1000, 16 * 1024 - 60, 16 * 1024 + 1):
    case(F, f"{over} bytes more is refused", {"c": []}, [bad({"insert": "c", "documents": [sized(MAX + over)]}), {"count": "c"}], state=False)
case(F, "growing over the limit by update, push and pipeline", {"c": [sized(MAX - 100)]}, [bad({"update": "c", "updates": [{"q": {}, "u": u}]}) for u in ({"$set": {"q": "y" * 200}}, {"$push": {"a": "y" * 200}}, [{"$set": {"q": "$p"}}])] + [{"update": "c", "updates": [{"q": {}, "u": {"$set": {"q": "y" * 50}}}]}, SIZE, bad({"findAndModify": "c", "query": {}, "update": {"$set": {"r": "y" * 100}}})], state=False)
case(F, "an answer over the limit in a pipeline", {"c": [{"_id": i, "p": "x" * 9_000_000} for i in range(3)]}, [bad(agg({"$group": {"_id": None, "a": {"$push": "$p"}}})["run"]), agg({"$group": {"_id": None, "a": {"$push": "$p"}}}, {"$project": {"n": {"$size": "$a"}}})], state=False)
case(F, "many large documents in one read, and in one insert", {"c": []}, [*[{"insert": "c", "documents": [{"_id": i + k, "p": "x" * 4_000_000} for i in range(6)]} for k in (0, 6)], {"run": {"find": "c", "projection": {"p": 0}}, "all": True}, {"run": {"find": "c", "sort": {"_id": 1}, "filter": {"_id": {"$lt": 5}}}, "all": True}], state=False)
F = "100 levels of nesting"
def deep(n, array=False, last=1):
    v = last
    for _ in range(n): v = [v] if array else {"a": v}
    return v
for n in (50, 99, 100, 150, 178, 179, 180, 181, 199, 200, 201, 250):
    for arr in (False, True):
        case(F, f"{n} {'arrays' if arr else 'documents'} deep", {"c": []}, [{"run": {"insert": "c", "documents": [{"_id": 1, "v": deep(n, arr)}]}, "fails": "maybe"}, {"run": {"find": "c"}, "fails": "maybe"}], state=False)
case(F, "found, updated and indexed far down", {"c": [{"_id": 1, "v": deep(90, last=5)}, {"_id": 2, "v": deep(90, last=6)}]}, [find({"v" + ".a" * 90: 5}, projection={"_id": 1}), {"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$inc": {"v" + ".a" * 90: 1}}}]}, {"createIndexes": "c", "indexes": [{"key": {"v" + ".a" * 90: 1}, "name": "deep"}]}, find({"v" + ".a" * 90: 6}, hint="deep", projection={"_id": 1}), find({"v": deep(90, last=6)}, projection={"_id": 1})])
case(F, "a filter that nests too deeply", {"c": [{"_id": 1}]}, [{"run": {"find": "c", "filter": f}, "fails": "maybe"} for f in (deep(150), {"$and": [deep(60)]}, *[functools.reduce(lambda x, _: {"$and": [x]}, range(n), {"_id": 1}) for n in (20, 50, 95, 120)])], state=False)

# ---------------------------------------------------------------- random numbers, and random values of every type
def number(R):
    k = R.randrange(9)
    if k == 0: return R.randrange(-5, 6)
    if k == 1: return R.randrange(-2**31, 2**31)
    if k == 2: return Int64(R.choice([1, -1]) * (2**R.randrange(63) + R.randrange(-1, 2)))
    if k == 3: return round(R.uniform(-100, 100), R.randrange(4))
    if k == 4: return struct.unpack("<d", R.randbytes(8))[0]
    if k == 5: return float(2**R.randrange(70) + R.randrange(3))
    digits = R.choice(["", "-"]) + str(R.randrange(10**R.choice([1, 3, 17, 34])))
    return Dec(digits if k == 6 else f"{digits}E{R.randrange(-40, 40)}" if k == 7 else f"{digits}E{R.randrange(-6176, 6000)}")
def value(R, depth=2):
    if depth and R.random() < .3: return [value(R, depth - 1) for _ in range(R.randrange(4))] if R.random() < .5 else {R.choice("abc"): value(R, depth - 1) for _ in range(R.randrange(3))}
    return number(R) if R.random() < .4 else R.choice(SOME)
def generate(seed):
    n = 0
    while True:
        R = random.Random(f"{seed}/{n}"); some = [number(R) for _ in range(12)]; vals = [value(R) for _ in range(40)]
        yield {"area": A, "feature": "decimal: arithmetic", "name": f"random numbers {seed}/{n}", "random": True, "setup": {"c": [{"_id": i, "a": a, "b": R.choice(some)} for i, a in enumerate(some)]}, "steps": [
            agg({"$project": {"r": [{op: ["$a", "$b"]} for op in ("$add", "$subtract", "$multiply", "$cmp", "$max", "$min")]}}, S1), *[agg({"$match": {"b": {"$nin": [0, NAN]}}}, {"$project": {"r": {op: ["$a", "$b"]}}}, S1) for op in ("$divide", "$mod")],
            *[agg({"$project": {"r": {"$convert": {"input": "$a", "to": to, "onError": "failed"}}}}, S1) for to in ("int", "long", "double", "decimal", "string", "bool")], agg({"$project": {"r": [{"$round": ["$a", R.randrange(-3, 6)]}, {"$trunc": ["$a", R.randrange(-3, 6)]}, {"$abs": "$b"}]}}, S1),
            *[{"update": "c", "updates": [{"q": {"_id": i}, "u": {R.choice(["$inc", "$mul", "$min", "$max"]): {"a": number(R)}}}]} for i in range(12)]]}
        q = [{"v": {R.choice(["$eq", "$gt", "$gte", "$lt", "$lte", "$ne"]): v}} for v in R.sample(vals, 8) if not isinstance(v, Regex)]
        yield {"area": A, "feature": "object" if n % 2 else "array", "name": f"random values {seed}/{n}", "random": True, "setup": {"c": {"docs": [{"_id": i, "v": v} for i, v in enumerate(vals)], "indexes": [{"key": {"v": 1}, "name": "v"}]}}, "steps": [
            *[find({}, sort={"v": s, "_id": 1}, projection={"_id": 1}, hint=h) for s in (1, -1) for h in ({"$natural": 1}, "v")], agg({"$project": {"r": [{"$cmp": ["$v", {"$literal": v}]} for v in R.sample(vals, 8)], "n": {"$bsonSize": "$$ROOT"}}}, S1),
            *[{**find(f, hint=h, projection={"_id": 1}), "same": str(f)} for f in q for h in ({"$natural": 1}, "v")], agg({"$group": {"_id": "$v", "n": {"$sum": 1}}}, {"$group": {"_id": "$n", "k": {"$sum": 1}}})]}
        n += 1
