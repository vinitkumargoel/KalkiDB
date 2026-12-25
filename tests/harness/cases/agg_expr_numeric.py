"""Arithmetic, trigonometry, bits, comparison, logic and conditions."""
from oplib import *

CASES = []
def add(*lists):
    for l in lists: CASES.extend(l if isinstance(l, list) else [l])

ONE = ["$abs", "$ceil", "$floor", "$exp", "$ln", "$log10", "$sqrt", "$sigmoid", "$sin", "$cos", "$tan", "$asin", "$acos", "$atan", "$sinh", "$cosh", "$tanh", "$asinh", "$acosh", "$atanh",
       "$degreesToRadians", "$radiansToDegrees", "$bitNot", "$not"]
TWO = ["$subtract", "$divide", "$mod", "$pow", "$log", "$atan2"]
MANY = ["$add", "$multiply", "$bitAnd", "$bitOr", "$bitXor", "$and", "$or"]
COMPARE = ["$cmp", "$eq", "$ne", "$gt", "$gte", "$lt", "$lte"]
DOCS = [{"_id": 1, "a": 5, "b": 3, "f": 0.5, "l": L(9007199254740993), "d": Dec("1.10"), "n": None, "s": "x", "t": D(2024, 1, 31), "r": [1, 2, 3]},
        {"_id": 2, "a": -12, "b": 7, "f": -0.25, "l": L(-3), "d": Dec("-2.5"), "n": None, "s": "", "t": D(1960, 5, 5, 1, 2, 3, 4000), "r": []},
        {"_id": 3, "a": 1, "b": 1, "f": 1.0, "l": L(0), "d": Dec("0E-10"), "n": None, "t": D(1970, 1, 1), "r": [[1]]}]
NUM = [{"_id": i, "v": TYPES[k]} for i, k in enumerate(NUMBERS)]

for op in ONE + TWO + MANY + COMPARE + ["$round", "$trunc", "$cond", "$ifNull", "$switch", "$rand"]: add(arity(op))
for op in ONE: add(sweep(op), sweep(op, lambda x: {op: [x]}, "every type in a list"), contexts(op, {op: "$f"}, DOCS))
for op in TWO:
    add(pairs(op), sweep(op, lambda x: {op: [x, 3]}, "every type, then 3"), sweep(op, lambda x: {op: [3, x]}, "3, then every type"), contexts(op, {op: ["$l", "$b"]}, DOCS))
for op in MANY + COMPARE:
    add(pairs(op), sweep(op, lambda x: {op: [x, 1]}, "every type, then 1"), sweep(op, lambda x: {op: ["$v", x]}, "with itself"), contexts(op, {op: ["$a", "$b"]}, DOCS))
for op in ("$round", "$trunc"):
    add(sweep(op), pairs(op, left=NUMBERS, right=["missing", "null", "int", "int 0", "int -5", "long", "double", "decimal", "nan", "string", "array"], name="value and places"),
        contexts(op, {op: ["$f", 1]}, DOCS),
        [consts(op, f"places from -20 to 100: {v!r}", [{op: [v, p]} for p in (*range(-20, 21), 34, 35, 99, 100)]) for v in
         (0, 5, 15, 25, -25, 12345, 2147483647, L(9223372036854775807), L(-9223372036854775808), L(1234567890123456789), 0.5, 1.5, 2.5, -0.5, -2.5, 1.005, 2.675, 1234.5678, -1234.5678, 1e17, 1e300, 1e-300,
          Dec("0.5"), Dec("1.5"), Dec("2.5"), Dec("-2.5"), Dec("2.345"), Dec("1234.5678"), Dec("9.99999"), Dec("1E+30"), Dec("1E-30"), Dec("1234567890123456789012345678901234"))
         if not isinstance(v, (int, Int64)) or abs(v) < 2**60],
        case(EXPR, op, "whole numbers rounded past their range", {"c": [{"_id": 1}]}, [maybe(project({op: [v, p]})) for v in (2147483647, -2147483648, L(I64 - 1), L(-I64), L(I64 // 2)) for p in range(-20, 3)], state=False),
        refused(op, "places out of range", [{"_id": 1}], [{op: [1.5, 101]}]), refused(op, "places below range", [{"_id": 1}], [{op: [1.5, -21]}]), refused(op, "places with a fraction", [{"_id": 1}], [{op: [1.5, 1.5]}]))
add(exprs("$round", "halves go to the even neighbour", [{"_id": i, "v": i - 10 + 0.5, "d": Dec(f"{i - 10}.5")} for i in range(21)], [{"$round": "$v"}, {"$round": ["$v", 0]}, {"$round": "$d"}, {"$round": [{"$divide": ["$v", 10]}, 1]}]))

# Many operands, and where the result changes type.
EDGE = [0, 1, -1, 2, 3, I32 - 1, -I32, L(1), L(-1), L(I32), L(-I32 - 1), L(2**53), L(2**62), L(I64 - 1), L(-I64), 0.1, 0.5, -0.0, 1e16, 1e308, Dec("0.1"), Dec("1E-6176"), Dec("9.99E+6144"), Dec("1.00")]
for op in ("$add", "$subtract", "$multiply", "$divide", "$mod", "$pow", "$atan2", "$cmp", "$bitAnd", "$bitOr", "$bitXor"):
    add([case(EXPR, op, f"edges of the number types: {type(a).__name__} {a} first", {"c": [{"_id": 1, "a": a}]}, [maybe(project({op: ["$a", lit(b)]})) for b in EDGE] + [maybe(project({op: [lit(a), lit(b)]})) for b in EDGE], state=False) for a in EDGE])
for op in ("$add", "$multiply"):
    vals = [1, L(2), 0.5, Dec("0.1"), I32 - 1, L(I64 - 1), None, "$none", INF, NAN, Dec("Infinity"), D(2024, 1, 1), "x"]
    add(case(EXPR, op, "none, one and many operands", {"c": DOCS}, [maybe(project({op: x})) for x in
             ([], [1], 1, ["$a"], "$a", ["$a", "$b", "$f"], ["$a", "$l", "$d"], ["$a", "$b", "$n"], ["$a", "$none"], ["$n"], ["$none"], [1, 2, 3, "$a", 4, 5], ["$a", 1, 2, "$b", 3], ["$l", "$l"], ["$l", "$l", "$l"],
              [0.1] * 10, [0.1, 0.2, 0.3], [1e308, 1e308, -1e308], [1e16, 1.0, -1e16], [L(I64 - 1), 1, -1], [L(I64 - 1), 1, 0.0], [L(I64 - 1), 1, Dec("0")], ["$r"], ["$a", "$r"], ["$a", "$s"], ["$s"], [None, "x"], ["x", None],
              list(range(200)), [{op: [1, 2]}, {op: ["$a", {op: ["$b", 3]}]}])], state=False),
        triples(op, lambda a, b, c: {op: [a, b, c]}, ["int", "int max", "long max", "double", "decimal", "null", "nan", "date", "string"]))
add(exprs("$add", "dates", DOCS, [{"$add": ["$t", 1]}, {"$add": [1, "$t"]}, {"$add": ["$t", 1.5]}, {"$add": ["$t", 1.4999]}, {"$add": ["$t", -0.5]}, {"$add": ["$t", 2.5]}, {"$add": ["$t", Dec("1.5")]}, {"$add": ["$t", Dec("2.5")]}, {"$add": ["$t", L(86400000), 5]},
                                      {"$add": [1, 2, "$t", 3]}, {"$add": ["$t", "$n"]}, {"$add": ["$t", "$none"]}, {"$add": ["$t"]}, {"$add": [D(2024, 1, 1), 1000]}]),
    [case(EXPR, "$add", "dates that can't be added", {"c": DOCS}, [maybe(project({"$add": x})) for x in (["$t", "$t"], ["$t", "$s"], ["$t", L(I64 - 1)], ["$t", NAN], ["$t", INF], ["$t", 1e300], ["$t", Dec("NaN")], ["$t", None, "$t"], ["$t", True], ["$t", 9.3e18, -9.3e18])], state=False)],
    exprs("$subtract", "dates", DOCS, [{"$subtract": ["$t", 1]}, {"$subtract": ["$t", D(2000, 1, 1)]}, {"$subtract": [D(2000, 1, 1), "$t"]}, {"$subtract": ["$t", "$t"]}, {"$subtract": ["$t", 1.5]}, {"$subtract": ["$t", 2.5]}, {"$subtract": ["$t", Dec("2.5")]}, {"$subtract": ["$t", L(5)]}, {"$subtract": ["$t", None]}, {"$subtract": [None, "$t"]}]),
    [case(EXPR, "$subtract", "dates that can't be subtracted", {"c": DOCS}, [maybe(project({"$subtract": x})) for x in ([1, "$t"], ["$t", "$s"], ["$t", L(I64 - 1)], ["$t", L(-I64)], ["$t", NAN], ["$t", -INF], ["$t", 1e300], [Timestamp(5, 5), Timestamp(1, 1)], [Timestamp(5, 5), 1])], state=False)])
add(exprs("$pow", "whole and fractional exponents", DOCS, [{"$pow": x} for x in (["$a", 2], ["$a", 0], [0, 0], ["$a", 10], ["$a", 40], ["$a", 63], [2, 31], [2, 30], [2, 62], [2, 63], [-2, 63], [-2, 64], [2, 1023], [2, 1024], [2, 0.5], ["$b", -1], [2, -1], [L(3), 39], [L(3), 40],
                                                               [1, 1000000], [-1, 1000001], [Dec("2"), 100], [Dec("2"), Dec("0.5")], [Dec("1.1"), 10], [2.0, 3], [2, L(3)], [-8, {"$divide": [1, 3]}], ["$n", 2], [2, "$none"], [1.5, 2.5], [0, 5], [0.0, 5])]),
    [case(EXPR, "$pow", "zero to a negative power", {"c": DOCS}, [maybe(project({"$pow": x})) for x in ([0, -1], [0.0, -1], [L(0), -5], [Dec("0"), -1], [0, -0.5], [-0.0, -3])], state=False)],
    exprs("$divide", "always a double or a decimal", DOCS, [{"$divide": x} for x in (["$a", "$b"], [6, 3], [L(6), L(3)], [1, 3], [Dec("1"), 3], [1, Dec("3")], [Dec("6"), Dec("3")], ["$a", INF], [INF, INF], [NAN, 1], ["$n", 0], [0, "$n"], ["$none", 0], [-0.0, 5], [0, -5], ["$l", 1], [Dec("1.00"), Dec("2.0")])]),
    [case(EXPR, "$divide", "by zero", {"c": DOCS}, [bad(project({"$divide": x})) for x in (["$a", 0], [1, 0], [1.0, 0.0], [1, -0.0], [0, 0], [Dec("1"), 0], [1, Dec("0")], [L(1), L(0)])], state=False)],
    exprs("$mod", "signs and types", DOCS, [{"$mod": x} for x in ([7, 3], [-7, 3], [7, -3], [-7, -3], [7.5, 2], [-7.5, 2], [7, 2.5], [L(7), 3], [7, L(3)], [Dec("7.5"), 2], [7, Dec("-2.5")], [5, INF], [-I32, -1], [L(-I64), -1], [L(I64 - 1), 2.0], [1e300, 7], ["$l", 10], ["$n", 0], [0.3, 0.1], [NAN, 2], [6, 3], [-6, 3], [-6.0, 3])]),
    [case(EXPR, "$mod", "by zero", {"c": DOCS}, [maybe(project({"$mod": x})) for x in ([5, 0], [5.0, 0], [5, 0.0], [L(5), L(0)], [Dec("5"), 0], [5, Dec("0")], [INF, 2], [INF, INF], ["$n", 0])], state=False)],
    exprs("$log", "bases", DOCS, [{"$log": x} for x in ([8, 2], [100, 10], [1, 5], [0.5, 2], [Dec("8"), 2], [8, Dec("2")], [8, 0.5], [L(1024), L(2)], ["$n", 2], [8, "$none"], ["$b", 3], [INF, 2], [Dec("100"), Dec("10")])]),
    [case(EXPR, "$log", "numbers without a logarithm", {"c": DOCS}, [maybe(project({"$log": x})) for x in ([0, 2], [-1, 2], [8, 1], [8, 0], [8, -2], [8, 1.0], [NAN, 2], [8, NAN], [Dec("0"), 2], [Dec("NaN"), 2], [-0.0, 2], ["$n", 1], [0, "$n"], ["x", "$n"], [8, INF])], state=False)])
for op, vals in {"$ln": [1, 2.718281828459045, 10, 0.5, L(100), Dec("10"), Dec("1"), 5e-324, INF], "$log10": [1, 10, 1000, 0.001, L(10**18), Dec("1000"), Dec("0.001"), 5], "$exp": [0, 1, -1, 709, 710, -745, -746, L(2), 0.5, Dec("1"), Dec("-1"), Dec("100"), Dec("20000")],
                 "$sqrt": [0, 1, 2, 4, 25, L(I64 - 1), 0.25, Dec("2"), Dec("4"), Dec("0.0001"), 1e300, -0.0], "$abs": [0, -1, I32 - 1, -I32, L(-5), -0.0, -1.5, Dec("-1.50"), Dec("-0"), -INF, L(-I64 + 1)],
                 "$ceil": [1.1, -1.1, 0.0, -0.5, 1e300, 2, L(5), Dec("1.1"), Dec("-1.1"), Dec("-0.5"), Dec("1E+20"), INF], "$floor": [1.9, -1.1, 0.0, -0.5, 1e300, 2, L(5), Dec("1.1"), Dec("-1.1"), Dec("0.5"), Dec("1E+20"), -INF],
                 "$sigmoid": [0, 1, -1, 100, -1000, 1000, 0.5, L(2), Dec("0"), Dec("1"), Dec("-50")], "$bitNot": [0, 1, -1, I32 - 1, -I32, L(0), L(I64 - 1), L(-I64), L(5)]}.items():
    add(consts(op, "chosen numbers", [{op: v} for v in vals]), exprs(op, "chosen stored numbers", [{"_id": i, "v": v} for i, v in enumerate(vals)], [{op: "$v"}, {"$type": {op: "$v"}}] + ([{op: ["$v"]}] if op != "$sigmoid" else [])))
for op, vals in {"$ln": [0, -1, 0.0, Dec("0"), Dec("-1"), -INF], "$log10": [0, -5, -0.0, Dec("0")], "$sqrt": [-1, -0.1, Dec("-1"), L(-4), -INF], "$abs": [L(-I64)], "$asin": [1.1, -2, Dec("1.00001"), INF], "$acos": [1.1, -2, Dec("-1.1"), -INF], "$acosh": [0.99, 0, -1, Dec("0")],
                 "$atanh": [1.01, -2, Dec("1.5"), INF], "$sin": [INF, -INF, Dec("Infinity")], "$cos": [INF, Dec("-Infinity")], "$tan": [INF, -INF], "$bitNot": [1.0, Dec("1"), "x", True]}.items():
    add(case(EXPR, op, "outside of the domain", {"c": [{"_id": i, "v": v} for i, v in enumerate(vals)]}, [bad(project({op: v})) for v in vals] + [bad(project({op: "$v"}, {"_id": i})) for i in range(len(vals))], state=False))
ANGLES = [0, 1, -1, 0.5, -0.5, 0.1, 1.5707963267948966, 3.141592653589793, 6.283185307179586, 100, 1e10, -0.0, L(1), Dec("0"), Dec("0.5"), Dec("-0.5"), Dec("1"), Dec("3.141592653589793238462643383279503")]
for op in ONE[8:22]:
    vals = [a for a in ANGLES if not (op in ("$asin", "$acos", "$atanh") and abs(float(str(a))) > 1) and not (op == "$acosh" and float(str(a)) < 1)]
    add(exprs(op, "chosen angles", [{"_id": i, "v": v} for i, v in enumerate(vals)], [{op: "$v"}, {"$type": {op: "$v"}}, {op: {"$abs": "$v"}}] if op != "$acosh" else [{op: "$v"}]), consts(op, "chosen constants", [{op: v} for v in vals]))
add(consts("$atan2", "quadrants", [{"$atan2": [y, x]} for y in (0, 1, -1, -0.0, INF, Dec("1")) for x in (0, 1, -1, -0.0, -INF, Dec("-2"))]), consts("$atanh", "the ends", [{"$atanh": 1}, {"$atanh": -1}, {"$atanh": 1.0}, {"$atanh": Dec("1")}, {"$atanh": Dec("-1")}]),
    exprs("$rand", "a new number from 0 to 1 for each document", [{"_id": i} for i in range(50)], [{"$and": [{"$gte": [{"$rand": {}}, 0]}, {"$lt": [{"$rand": {}}, 1]}]}, {"$type": {"$rand": {}}}, {"$eq": [{"$rand": {}}, {"$rand": {}}]}, {"$rand": {}} and {"$type": {"$rand": []}}]),
    case(EXPR, "$rand", "differs between documents, and picks a part", {"c": [{"_id": i} for i in range(400)]}, [agg([{"$group": {"_id": {"$rand": {}}}}, {"$count": "n"}]), agg([{"$match": {"$expr": {"$lt": [{"$rand": {}}, 0.5]}}}, {"$count": "n"}, {"$project": {"ok": {"$and": [{"$gt": ["$n", 100]}, {"$lt": ["$n", 300]}]}}}])], state=False))

# Bits.
for op in ("$bitAnd", "$bitOr", "$bitXor"):
    add(case(EXPR, op, "none, one and many operands", {"c": DOCS}, [maybe(project({op: x})) for x in ([], [5], 5, "$a", ["$a"], ["$a", "$b", 12], ["$a", L(5)], ["$l", "$a", "$b"], ["$a", "$n"], ["$none", 1], [None], ["$n", 1.5], [1.5, "$n"], ["$f"], ["$d", 1], [1, 2, 4, 8, 16], [-1, L(255)], ["$r"], [["$a", "$b"]], "$r")], state=False))

# Truth, comparison across types, short cuts.
for op in ("$and", "$or"):
    add(case(EXPR, op, "none, one and many operands, and what is left out", {"c": DOCS}, [maybe(project({op: x})) for x in
             ([], [1], [0], "$a", ["$n"], ["$none"], [True, "$a", "$b"], [False, {"$divide": [1, 0]}], [True, {"$divide": [1, 0]}], ["$n", {"$divide": ["$a", 0]}], ["$a", {"$divide": ["$a", 0]}], [{"$divide": ["$a", 0]}, "$n"], [[]], [{}], [""], ["$r"], [NAN], [Dec("0.0")], [-0.0], [1, 1, 1, 0], [0, 0, 1])], state=False))
add(exprs("$not", "of comparisons", DOCS, [{"$not": [{"$gt": ["$a", 0]}]}, {"$not": {"$eq": ["$n", None]}}, {"$not": [[]]}, {"$not": [[False]]}, {"$not": ["$none"]}, {"$not": [{"$not": ["$a"]}]}]))
ORDER = list(TYPES)
for op in COMPARE:
    add(exprs(op, "missing, null and fields in arrays", [{"_id": 1, "a": None}, {"_id": 2}, {"_id": 3, "a": [1, 2]}, {"_id": 4, "a": {"b": [1]}}, {"_id": 5, "a": [{"b": 1}, {"b": 2}]}], [{op: ["$a", None]}, {op: ["$a", "$none"]}, {op: ["$none", None]}, {op: ["$a", [1, 2]]}, {op: ["$a.b", [1, 2]]}, {op: ["$a.b", 1]}, {op: ["$a", "$a"]}, {op: ["$$REMOVE", "$none"]}]),
        exprs(op, "documents and arrays compare part by part", [{"_id": 1}], [{op: [lit(a), lit(b)]} for a, b in (({"a": 1}, {"a": 1.0}), ({"a": 1}, {"b": 1}), ({"a": 1, "b": 2}, {"b": 2, "a": 1}), ({"a": 1}, {"a": 1, "b": 1}), ({"b": 1}, {"a": "x"}), ({"a": None}, {}), ([1, 2], [1, 3]), ([1, 2], [1]), ([], [None]), ([[1]], [1]), ([1], 1), ([L(1)], [Dec("1")]), ({}, []),
                                   ("a", "B"), ("a", "a\0"), ("é", "z"), ("😀", "\uffee"), (Bin(b"b"), Bin(b"aa")), (Bin(bytes(16), 5), Bin(b"b" * 16, 0)), (Re("a", "i"), Re("a", "m")), (True, 1), (False, None), (Timestamp(1, 2), Timestamp(2, 1)), (D(2024, 1, 1), Timestamp(1, 1)), (O(1), O(2)), (NAN, NAN), (NAN, -INF), (NAN, Dec("NaN")), (0.1, Dec("0.1")), (L(2**53 + 1), float(2**53)), (-0.0, 0), (Code("a"), Code("b")))]))
add(case(EXPR, "$cmp", "the order of all types", {"c": TYPE_DOCS}, [agg([{"$sort": {"_id": 1}}, {"$project": {"r": {"$cmp": ["$v", lit(TYPES[k])]}}}]) for k in ORDER if k != "missing"], state=False))

# Conditions.
add(sweep("$cond", lambda x: {"$cond": [x, "yes", "no"]}), sweep("$cond", lambda x: {"$cond": {"if": True, "then": x, "else": 0}}, "every type as result"), sweep("$ifNull", lambda x: {"$ifNull": [x, "none"]}), sweep("$ifNull", lambda x: {"$ifNull": ["$none", None, x, 5]}, "every type in the middle"),
    sweep("$switch", lambda x: {"$switch": {"branches": [{"case": x, "then": "yes"}], "default": "no"}}), broken_expr("$cond", DOCS, {"if": {"$gt": ["$a", 0]}, "then": "$b", "else": "$f"}), broken_expr("$cond", DOCS, [{"$gt": ["$a", 0]}, "$b", "$f"], "varied, as a list"),
    broken_expr("$switch", DOCS, {"branches": [{"case": {"$eq": ["$a", 5]}, "then": "five"}, {"case": {"$lt": ["$a", 0]}, "then": "$b"}], "default": "other"}), broken_expr("$ifNull", DOCS, ["$n", "$none", "$a"]),
    contexts("$cond", {"$cond": [{"$gt": ["$a", 0]}, "$a", "$none"]}, DOCS), contexts("$ifNull", {"$ifNull": ["$s", "none"]}, DOCS), contexts("$switch", {"$switch": {"branches": [{"case": {"$gt": ["$a", 2]}, "then": 1}], "default": "$b"}}, DOCS))
for op, args in {"$cond": [[1, {"$divide": [1, 1]}, {"$divide": ["$a", 0]}], ["$n", {"$divide": ["$a", 0]}, "ok"], {"else": 1, "then": 2, "if": "$n"}, [1, "$none", 5], [0, 5, "$$REMOVE"], [{"$cond": [1, 0, 1]}, 1, 2]],
                 "$ifNull": [["$a", {"$divide": ["$a", 0]}], ["$none", "$none"], ["$n", "$none", "$n"], [None, None], ["$none", "$$REMOVE"], ["$r", 1], ["$r.x", 1], ["$none.x", {"a": "$a"}], ["$n", [], 1]],
                 "$switch": [{"branches": [{"case": 1, "then": 1}, {"case": {"$divide": ["$a", 0]}, "then": 2}]}, {"branches": [{"case": 0, "then": 1}, {"case": "$a", "then": "$none"}], "default": 5}, {"branches": [{"case": "$n", "then": 1}], "default": None}, {"default": 1, "branches": [{"then": 1, "case": 0}]},
                             {"branches": [{"case": {"$eq": ["$a", k]}, "then": k} for k in range(50)], "default": -1}]}.items(): add(exprs(op, "only what is needed is worked out", DOCS, [{op: a} for a in args]))
add(refused("$switch", "no branch fits", DOCS, [{"$switch": {"branches": [{"case": "$n", "then": 1}]}}]), refused("$switch", "no branches", DOCS, [{"$switch": {"branches": []}}]), refused("$switch", "no branches, only a default", DOCS, [{"$switch": {"branches": [], "default": 1}}]))
