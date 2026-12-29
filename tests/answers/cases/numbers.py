"""Operators on numbers: each type in each argument, limits, wrong counts, constants and fields."""
import datetime, random
from bson import Binary, Code, Decimal128, Int64, MaxKey, MinKey, ObjectId, Regex, Timestamp
from bson.raw_bson import RawBSONDocument

D, L, INF, NAN = Decimal128, Int64, float("inf"), float("nan")
MAXI, MAXL = 2**31 - 1, 2**63 - 1
DAY = datetime.datetime(2020, 2, 3, 4, 5, 6, 789000)
UNDEF = RawBSONDocument(bytes.fromhex("0900000006762000" "00")[:0] + (8).to_bytes(4, "little") + b"\x06v\x00\x00")
NUMS = [0, 1, -1, 2, 3, -7, 100, MAXI, -MAXI - 1, L(0), L(1), L(-1), L(5), L(MAXI + 1), L(MAXL), L(-MAXL - 1), 0.0, -0.0, 0.5, -0.5, 1.0, 1.5, 2.5, -2.5, 0.1, 3.7, 1e10, 1e19, 2.0**53, 1e300, -1e300, 5e-324, INF, -INF, NAN]
DECS = [D(x) for x in ("0", "-0", "0E+3", "0E-20", "1", "-1", "1.0", "0.5", "-0.5", "0.1", "2.50", "-3.7", "1E+3", "1E+33", "1E+34", "12345678901234567890.12345678901234", "9.999999999999999999999999999999999E+6144", "1E-6176", "Infinity", "-Infinity", "NaN")]
ODD = [None, "a", "5", "", True, False, DAY, datetime.datetime(1969, 1, 1), [], [1], [1, 2.5, None, "a", D("3")], [[1, 2]], {}, {"x": 1}, ObjectId("5f0000000000000000000001"), Timestamp(5, 6), Binary(b"ab"), Regex("a"), Code("x"), MinKey(), MaxKey()]
ALL = NUMS + DECS + ODD
SOME = [0, 1, -3, L(4), L(MAXL), 0.1, -2.5, 1e300, INF, NAN, D("1.10"), D("-3"), D("1E+6000"), D("0"), DAY, None, "a", [1], {"x": 1}, True]
rows = [{"v": v} for v in ALL] + [{}] + [{"v": a, "w": b} for a in ALL for b in SOME]
rnd = random.Random(5)
def some(): return rnd.choice([rnd.randrange(-50, 50), L(rnd.randrange(-2**60, 2**60)), rnd.uniform(-10, 10), rnd.uniform(-1, 1) * 10.0 ** rnd.randrange(-20, 20), D(str(rnd.randrange(-10**9, 10**9)) + "E-" + str(rnd.randrange(12)))])
DATA = {"c": [{"_id": i, **r} for i, r in enumerate(rows)],
    "n": [{"_id": i, "a": some(), "b": some(), "c": some(), "l": [some() for _ in range(i % 9)]} for i in range(300)],
    "one": [{"_id": 1, "i": 5, "n": None, "d": 2.5, "s": "x", "z": 0, "t": DAY, "l": [3, 1, 2], "o": {"x": 1}, "u": 1, "r": D("2.5")}]}

ONE = "$abs $ceil $floor $sqrt $exp $ln $log10 $sin $cos $tan $asin $acos $atan $sinh $cosh $tanh $asinh $acosh $atanh $degreesToRadians $radiansToDegrees $bitNot $isNumber".split()
TWO = "$subtract $divide $mod $pow $log $atan2".split()
MANY = "$add $multiply $min $max $sum $avg $stdDevPop $stdDevSamp $bitAnd $bitOr $bitXor".split()
PLACES = "$round $trunc".split()
def each(e, m=None, c="c"): return (c, [*([{"$match": m}] if m else []), {"$sort": {"_id": 1}}, {"$project": {"r": e}}])
def at(i): return {"_id": i}
def lit(v): return {"$literal": v}

# one value of each type, in a field and as a constant
CASES = [each({op: f}, at(i)) for op in ONE + PLACES + MANY + ["$sigmoid"] for i in range(len(ALL) + 1) for f in (["$v"] if op != "$sigmoid" else "$v",)]
CASES += [("one", [{"$project": {"r": {op: [lit(v)]}}}]) for op in ONE + PLACES + MANY for v in ALL]
CASES += [("one", [{"$project": {"r": {"$sigmoid": v}}}]) for v in ALL + ["$i", "$n", "$nope", ["$i"], {"$add": [1, "$d"]}, {"$literal": "a"}, {"$literal": [1]}]]
# two values: all pairs
PAIRS = [i for i, r in enumerate(rows) if "w" in r]
CASES += [each({op: ["$v", "$w"]}, at(i)) for op in TWO + MANY + PLACES for i in PAIRS]
CASES += [each({op: ["$w", "$v"]}, at(i)) for op in TWO + MANY + PLACES for i in PAIRS]
CASES += [("one", [{"$project": {"r": {op: [lit(a), lit(b)]}}}]) for op in TWO + MANY + PLACES for a in SOME for b in SOME]
# rounding
CASES += [("one", [{"$project": {"r": {op: [lit(v), p]}}}]) for op in PLACES for v in [15, 25, -15, -25, 1.005, 8.27, 2.675, 1234.5678, -0.05, 1e-300, 1e300, MAXI, -MAXI - 1, L(MAXL), L(-MAXL - 1), L(1250), D("2.345"), D("-2.345"), D("1E+30"), D("1E-30"), D("1234567890123456789012345678901234"), 0.5, 1.5, 2.5, 4.35] for p in [-21, -20, -19, -18, -10, -9, -3, -2, -1, 0, 1, 2, 3, 5, 10, 20, 30, 99, 100, 101, L(1), 1.0, 1.5, D("2"), D("2.5"), D("1E+30"), NAN, INF, None, "a", [1], {}, True]]
# numbers of arguments, and arguments in odd forms
SHAPES = [[], ["$i"], ["$i", "$d"], ["$i", "$d", 2], ["$i", "$d", 2, 3], "$i", "$nope", "$l", ["$l"], {}, {"x": 1}, {"$literal": 5}, 5, None, "x", True, ["$n", "$s"], ["$s", "$n"], ["$nope", "$i"], [["$i", 1]], [[1, 2, 3]], [["$i", "$d"], 1], {"$foo": 1}, ["$$x"], "$$nope", ["$i", {"$add": 1, "x": 2}]]
CASES += [("one", [{"$project": {"r": {op: s}}}]) for op in ONE + TWO + MANY + PLACES + ["$rand", "$sigmoid"] if op != "$rand" or True for s in SHAPES if (op, repr(s)) != ("$rand", "[]") and (op, repr(s)) != ("$rand", "{}")]
CASES += [("one", [{"$project": {"r": {"$and": [{"$gte": [{"$rand": a}, 0]}, {"$lt": [{"$rand": a}, 1]}]}}}]) for a in ({}, [])]
# many arguments, mixed types, in each order
MIX = ["$i", 1, 2.5, "$d", D("1.1"), "$r", L(7), None, "$n", "$s", "x", "$t", DAY, 0.1, 0.2, 0.3, -0.0, L(MAXL), 1e300, INF, -INF, NAN]
CASES += [("one", [{"$project": {"r": {op: rnd.sample(MIX, rnd.randrange(2, 6))}}}]) for op in MANY for _ in range(60)]
CASES += [("one", [{"$project": {"r": {op: [rnd.choice([1, 5, L(9), "$i", "$u", "$z", {op: [rnd.choice([3, "$i", 2.5, D("4")]), rnd.choice([12, "$u", None])]}]) for _ in range(rnd.randrange(1, 5))]}}}]) for op in MANY for _ in range(40)]
CASES += [("one", [{"$project": {"r": {op: a}}}]) for op in MANY for a in ([0.1] * 10, [0.1] * 10 + ["$n"], [1e16, 1, 1, -1e16], [L(MAXL), 1], [L(MAXL), 1.5, L(-MAXL)], [MAXI, 1], [MAXI, MAXI, "$i"], [1e308, 1e308], [1e308, 1e308, -1e308], [D("0.1"), 0.1, 0.2], [D("1E+30"), 1, 0.1], [2, 1.0, 1, L(1)], [1, 1.0, D("1.00"), L(1)], [1.0, True, "a", DAY], [-0.0, 0], [0, -0.0], [-0.0, -0.0], [[1, 2], [3]], [None, None], ["$nope"], ["$nope", "$n"], [{"x": 1}, {"x": 2}])]
CASES += [("one", [{"$project": {"r": {"$add": a}}}]) for a in ([DAY, 1.5], [DAY, 2.5, 1.5], [DAY, D("2.5")], [DAY, D("3.5"), 1], [DAY, L(MAXL)], [L(MAXL), DAY], [DAY, -1e300], [DAY, INF], [DAY, NAN], [DAY, D("NaN")], [DAY, DAY], ["$t", "$t"], ["$t", "$n", "$t"], ["$t", 1, "x"], ["$t", -0.5], ["$t", 0.4, 0.4], ["$t", D("1E+40")], [L(MAXL), 1, "$t"], [L(MAXL), L(MAXL), "$t"])]
CASES += [("one", [{"$project": {"r": {"$subtract": a}}}]) for a in (["$t", 1.5], ["$t", 2.5], ["$t", -2.5], ["$t", D("2.5")], ["$t", L(MAXL)], ["$t", L(-MAXL - 1)], ["$t", NAN], ["$t", 1e300], ["$t", D("1E+40")], ["$t", "$t"], ["$t", "$n"], ["$i", "$t"], ["$t", "x"], [L(-MAXL - 1), 1], [-MAXI - 1, 1])]
CASES += [each({op: e}, c="n") for op in MANY[:8] for e in (["$a", "$b", "$c"], ["$a", 1, "$b", 2], "$l")]
CASES += [each({op: ["$a", "$b"]}, c="n") for op in ("$subtract", "$multiply", "$atan2")] + [each({op: ["$a", p]}, c="n") for op in PLACES for p in range(-3, 9)]
CASES += [each({op: {"$abs": "$a"}}, c="n") for op in ("$sqrt", "$exp", "$sinh", "$cosh", "$tanh", "$asinh", "$sigmoid", "$sin", "$cos", "$tan", "$atan", "$degreesToRadians", "$radiansToDegrees")]
# numbers whose results have the type of the larger one
CASES += [("one", [{"$project": {"r": {"$pow": [a, b]}}}]) for a in (0, 1, -1, 2, -2, 10, L(2), L(-3), 2.0, 0.0, -0.0, D("2"), D("-2"), D("0"), D("10")) for b in (0, 1, 2, 3, 30, 31, 32, 62, 63, 64, 1000, -1, -2, L(2), L(63), L(MAXL), 0.5, -0.5, D("2"), D("3"), D("0.5"), D("-1"))]
CASES += [("one", [{"$project": {"r": {"$mod": [a, b]}}}]) for a in (7, -7, L(7), 7.5, -7.5, D("7.5"), 1e300, INF, L(-MAXL - 1), -MAXI - 1) for b in (3, -3, L(3), 2.5, -2.5, D("2.5"), 0, 0.0, D("0"), L(0), -1, L(-1), INF, 1e-5, 0.3)]
CASES += [("one", [{"$project": {"r": {"$log": [a, b]}}}]) for a in (8, 1000, 1, 0, -1, 0.5, D("8"), D("0"), D("-1"), D("1000"), INF, NAN, D("NaN")) for b in (2, 10, 1, 0, -2, 1.0, 0.5, D("2"), D("1"), D("0"), D("-3"), INF, NAN, D("NaN"))]
