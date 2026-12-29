"""Expressions on arrays, sets and documents: every type as every argument, constants and fields, wrong shapes and names."""
import datetime
from bson import SON, Binary, Code, Decimal128, Int64, MaxKey, MinKey, ObjectId, Regex, Timestamp

NAN, INF, D, L = float("nan"), float("inf"), Decimal128, Int64
VALUES = [None, 1, 0, -1, 2, 5, 1.0, 1.5, -0.0, L(1), L(2**40), D("1"), D("2.50"), D("NaN"), NAN, INF, 1e10, "x", "", "a.b", "$i", True, False, [], [1], [1, 2, 3], [3, 1.0, L(1), D("1"), None, "x", [1], {"x": 1}], [[1, 2], [3]], [None],
          [["k", 1], ["j", 2]], [{"k": "a", "v": 1}, {"k": "b", "v": 2}], {}, {"x": 1, "y": 2}, {"a.b": 1, "$i": 2, "": 3}, ObjectId("65e08a5a0000000000000000"), datetime.datetime(2024, 2, 29), Timestamp(5, 6), Binary(b"ab", 128), Regex("a", "i"), Code("x"), MinKey(), MaxKey()]
ROW = {"i": 5, "z": 0, "n": None, "s": "x", "a": [3, 1, 2], "e": [], "m": [1, "a", None, 2.5, 1.0, L(1), True], "d": {"x": 1, "y": 2}, "o": [{"k": "p", "v": 1}, {"k": "q", "v": 5}, {"k": "p"}], "aa": [[1, 2], [3]]}
DATA = {"c": [{"_id": i, "v": v, **ROW} for i, v in enumerate(VALUES)] + [{"_id": 99, **ROW}], "one": [{"_id": 1, **ROW}]}
lit = lambda x: {"$literal": x}
def one(e): return ("one", [{"$project": {"r": e}}])
def each(e): return [("c", [{"$match": {"_id": i}}, {"$project": {"r": e}}]) for i in [*range(len(VALUES)), 99]]
def both(f): return [c for c in each(f("$v"))] + [one(f(lit(x))) for x in VALUES]
CASES = []

ONE = ["$size", "$isArray", "$first", "$last", "$reverseArray", "$arrayToObject", "$objectToArray", "$anyElementTrue", "$allElementsTrue", "$mergeObjects", "$concatArrays", "$setUnion", "$setIntersection", "$setEquals", "$setDifference", "$setIsSubset", "$in", "$range", "$slice", "$arrayElemAt", "$indexOfArray", "$getField"]
for op in ONE: CASES += both(lambda x: {op: x}) + both(lambda x: {op: [x]}) + [one({op: x}) for x in ([], ["$a", "$a", "$a", "$a", "$a"], "$nope", ["$nope"], {"$foo": 1}, ["$a", {"$foo": 1}])]
TWO = {"$arrayElemAt": ["$a", 1], "$slice": ["$a", 1], "$in": [1, "$a"], "$indexOfArray": ["$m", 1], "$range": [0, 3], "$setDifference": ["$m", ["a"]], "$setEquals": ["$a", [1, 2, 3]], "$setIsSubset": ["$a", [1, 2, 3, 4]], "$setUnion": ["$m", [1, 7]], "$setIntersection": ["$m", [1, 7]], "$concatArrays": ["$a", [1]], "$mergeObjects": ["$d", {"x": 5}]}
for op, (a, b) in TWO.items(): CASES += both(lambda x: {op: [a, x]}) + both(lambda x: {op: [x, b]}) + [one({op: [lit(x), lit(y)]}) for x in ([1, 2, 1.0], None, 5, {"a": 1}) for y in ([1, 2, 1.0], None, 1, "x", {"a": 2, "b": 1})]
FAIL = {"$divide": [1, "$z"]}
for op in TWO: CASES += [one({op: x}) for x in ([FAIL, "$a"], ["$a", FAIL], ["$n", FAIL], [FAIL, "$n"], ["$i", FAIL], ["$a", 5, FAIL], ["$i", 5, FAIL], ["$a", 5, 6], ["$a", "$n", 5], ["$a", 5, "$n"], [5, "$n"], ["$n", 5], ["$a", "$a", 5], ["$a", 1, "$s"], ["$a", [1], "$a", [2]], [[1], [2], "$a"], ["$a", {op: ["$a", [1]]}, [2]], ["$a", {op: ["$a", 5]}, 6], [[1], [2]], [[1.0], "$a"], ["$a", [1.0]], ["$a", [1.0], [L(1)]])]
for op in ("$slice", "$range", "$indexOfArray"): CASES += both(lambda x: {op: ["$a" if op != "$range" else 0, 1 if op != "$range" else 7, x]})
CASES += both(lambda x: {"$indexOfArray": ["$a", 1, 0, x]}) + both(lambda x: {"$indexOfArray": [lit([3, 1, 2]), x]})
CASES += [one({"$slice": ["$m", *x]}) for x in ([0], [-3], [-99], [99], [2, 2], [-2, 1], [-99, 3], [99, 3], [-2, 99])] + [one({"$arrayElemAt": ["$m", n]}) for n in (0, 6, 7, -7, -8, 1.0, L(2), D("3"))]
CASES += [one({"$range": x}) for x in ([0, 5, 2], [0, 6, 2], [5, 0, -2], [6, 0, -2], [5, 5], [0, 5, -1], [2147483640, 2147483647, 5], [-2147483648, 2147483647, 1073741824], [0, 7000000], [0, 2000000000], [1.0, D("3")])]
CASES += [one({"$arrayToObject": lit(x)}) for x in ([["a"]], [["a", 1, 2]], [[1, 2]], [["a\0", 2]], [{"k": 1, "v": 2}], [{"k": "a", "v": 2, "z": 1}], [{"k": "a", "z": 2}], [{"k": "a"}], [{"z": "a", "v": 1}], [{"k": "a\0", "v": 2}], [["a", 1], {"k": "a", "v": 2}], [{"k": "a", "v": 2}, ["a", 1]], [["a", 1], 5], [{"k": "a", "v": 2}, 5], [["a", 1], ["b", 2], ["a", 3]], [["", 1], ["a.b", 1], ["$x", 1]], [{"v": 1, "k": "b"}], [[str(i % 40), i] for i in range(80)])]
CASES += [one({"$mergeObjects": x}) for x in (["$d", {"y": 9, "q": 1}, "$n", {"x": 0}], "$o", ["$o"], [["$d", {"z": 1}]], [["$d", "$i"]], ["$d", ["$d"]], [], ["$d", {"$mergeObjects": ["$d", {"y": 7}]}], [{str(i): i for i in range(40)}, {str(i): -i for i in range(20, 60)}], ["$i", "$s"])]

# A set of many values, of all types, as a constant and as a field.
# (After a $group MongoDB keeps another one of equal values, so there are none.)
MANY = [x for x in VALUES if not isinstance(x, (MinKey, MaxKey)) and repr(x) not in ("1.0", "nan")]
CASES += both(lambda x: {"$in": [x, lit(MANY)]}) + both(lambda x: {"$indexOfArray": [lit(MANY), x]}) + [one({op: [lit(MANY), lit(MANY[::-1])]}) for op in ("$setUnion", "$setIntersection", "$setEquals", "$setIsSubset", "$setDifference")] + [("c", [{"$group": {"_id": None, "s": {"$push": "$v"}}}, {"$project": {"r": {"$sortArray": {"input": {op: x}, "sortBy": 1}} if op in ("$setUnion", "$setIntersection", "$setDifference") else {op: x}}}]) for op in ("$setUnion", "$setIntersection", "$setEquals", "$setIsSubset", "$setDifference") for x in (["$s", lit(MANY[::2])], [lit(MANY[::2]), "$s"], ["$s", "$s"], ["$s", "$s", lit([1])])]

# Arguments with names.
NAMED = {"$map": {"input": "$a", "in": "$$this"}, "$filter": {"input": "$a", "cond": {"$gt": ["$$this", 1]}, "limit": 2}, "$reduce": {"input": "$a", "initialValue": 0, "in": {"$add": ["$$value", "$$this"]}}, "$sortArray": {"input": "$a", "sortBy": 1}, "$zip": {"inputs": ["$a", "$m"], "useLongestLength": True, "defaults": [1, 2]}, "$firstN": {"input": "$a", "n": 2}, "$lastN": {"input": "$a", "n": 2},
         "$getField": {"field": "x", "input": "$d"}, "$setField": {"field": "x", "input": "$d", "value": 5}, "$unsetField": {"field": "x", "input": "$d"}, "$top": {"input": "$a", "sortBy": -1}, "$topN": {"input": "$a", "sortBy": -1, "n": 2}, "$bottom": {"input": "$a", "sortBy": -1}, "$bottomN": {"input": "$a", "sortBy": -1, "n": 2},
         "$let": {"vars": {"q": "$i"}, "in": "$$q"}, "$cond": {"if": "$i", "then": 1, "else": 2}, "$switch": {"branches": [{"case": "$z", "then": 1}, {"case": "$i", "then": 2}], "default": 3}}
for op, a in NAMED.items():
    CASES += both(lambda x: {op: x}) + [one({op: x}) for x in (a, {}, [a], {**a, "x": 1}, {"x": 1, **a}, {"x": {"$foo": 1}, **a}, {**a, "input": {"$foo": 1}, "x": 1})]
    for k in a:
        CASES += both(lambda x: {op: {**a, k: x}}) + [one({op: {i: j for i, j in a.items() if i != k}}), one({op: {k: a[k]}}), one({op: {k: {"$foo": 1}}}), one({op: {**a, k: {"$foo": 1}}}), one({op: {**a, k: FAIL}}), one({op: {**a, k: "$nope"}})]
for op in ("$map", "$filter", "$reduce"):
    body = "cond" if op == "$filter" else "in"
    for names in ({}, {"as": "x"}, {"arrayIndexAs": "x"}, {"as": "x", "arrayIndexAs": "x"}, {"as": "IDX"}, {"arrayIndexAs": "IDX"}, {"arrayIndexAs": "this"}, {"as": "CURRENT"}, {"arrayIndexAs": "CURRENT"}, {"valueAs": "x"}, {"valueAs": "x", "as": "x"}, {"valueAs": "x", "arrayIndexAs": "x"}, {"valueAs": "X", "as": "Y"}, {"arrayIndexAs": "value"}, {"as": "value"}, {"as": "x.y"}, {"as": "é"}, {"as": "x1_Z"}, {"as": "_x"}, {"as": "1x"}):
        CASES += [one({op: {**NAMED[op], **names, body: e}}) for e in ("$$this", "$$x", "$$IDX", "$$value", "$$CURRENT", "$i", "$x", "$$ROOT.i", {"$let": {"vars": {"w": "$$IDX"}, "in": "$$w"}}, {"$size": {"$map": {"input": "$aa", "in": "$$IDX"}}}, {"$map": {"input": "$aa", "arrayIndexAs": "k", "in": ["$$k", "$$IDX"]}})]
    for n in ("as", "arrayIndexAs", "valueAs"): CASES += [one({op: {**NAMED[op], n: x}}) for x in VALUES + ["", "a b", "x\0y"]]
CASES += [one({"$map": {"input": "$o", "in": x}}) for x in ("$$this.v", {"k": "$$this.v"}, ["$$this.v"], "$$REMOVE", {"a": "$$REMOVE"}, {"$mergeObjects": ["$$this", {"i": "$$IDX"}]}, "$nope", {"$getField": {"field": "v", "input": "$$this"}}, {"$getField": "i"})]
CASES += [one({"$filter": {"input": x, "cond": 1, "limit": n}}) for x in ("$a", "$e", "$n", "$i") for n in (0, -1, 1, 2.0, 1.5, "$n", "$nope", "$s", L(2**40), FAIL)]
CASES += [one({"$reduce": x}) for x in ({"input": "$a", "initialValue": "$nope", "in": "$$value"}, {"input": "$e", "initialValue": "$nope", "in": 1}, {"input": "$a", "initialValue": [], "in": {"$concatArrays": [["$$this"], "$$value"]}}, {"input": "$aa", "initialValue": [], "in": {"$concatArrays": ["$$value", "$$this"]}}, {"input": "$o", "initialValue": {}, "in": {"$mergeObjects": ["$$value", {"$arrayToObject": [[["$$this.k", "$$this.v"]]]}]}}, {"input": "$o", "initialValue": {}, "in": {"n": "$$this.v", "p": "$$value.n"}})]
CASES += [one({"$zip": x}) for x in ({"inputs": ["$a", "$e"]}, {"inputs": ["$a", "$e"], "useLongestLength": True}, {"inputs": ["$a", "$e"], "useLongestLength": True, "defaults": ["$nope", "$i"]}, {"inputs": ["$e", "$a"], "useLongestLength": True, "defaults": ["$nope", "$i"]}, {"inputs": ["$a", "$n", FAIL]}, {"inputs": ["$i", "$n"]}, {"inputs": ["$a", 5]}, {"inputs": [[1], 5]}, {"inputs": [[1], [2]]}, {"inputs": [lit([[1]]), "$aa"]}, {"inputs": []}, {"inputs": ["$a"], "defaults": []}, {"inputs": ["$a"], "defaults": [1]}, {"inputs": ["$a", "$a"], "useLongestLength": True, "defaults": [FAIL, 1]}, {"inputs": ["$a"], "useLongestLength": True, "defaults": [1, 2]})]
CASES += [one({"$getField": x}) for x in ("x", "i", "nope", ["x"], {"$concat": ["i", ""]}, lit("$i"), lit("i"), "$s", "$i", {"field": lit("$x"), "input": {"$literal": {"$x": 1}}}, {"field": "a.b", "input": {"$setField": {"field": "a.b", "input": "$d", "value": 7}}}, {"field": "x\0", "input": "$d"}, {"$foo": 1, "$bar": 1}, {"field": "x", "$literal": 1}, {"$literal": 1, "field": 1})]
CASES += [one({"$let": {"vars": {"CURRENT": v}, "in": {"$getField": f}}}) for v in ("$d", "$o", "$i", "$n") for f in ("x", "v", "nope")]
CASES += [one({op: {"field": f, "input": i, "value": v}} if op == "$setField" else {op: {"field": f, "input": i}}) for op in ("$setField", "$unsetField") for f in ("x", "q", "", "a.b", "a\0b", "$s", "$$ROOT", "$$ROOT.x", "$$NOW", "$$REMOVE", "$$q", "$a.b", lit("$x"), {"$const": "$x"}, lit(5), {}, {"a": 1}, [], ["x"], {"$concat": ["a", "b"]}, None, 5, Regex("a")) for i in ("$d", "$$ROOT.d", {"x": 1}) for v in ((1, "$$REMOVE") if op == "$setField" else (1,))]
CASES += [one({"$getField": {"field": "q", "input": {"$setField": {"field": "q", "input": "$d", "value": v}}}}) for v in (None, "$n", "$nope", [1], {"$literal": {"$x": 1}})]

# Order.
ROWS = [{"g": i * 7 % 5, "h": {"i": i * 3 % 4, "l": [i % 3, i % 2]}, "z": i} for i in range(61)] + [{}, 5, None, "x", [1], {"g": None}, {"g": [2]}, {"g": "x"}, {"h": 5}, {"h": [{"i": 0}, {"i": 9}]}, {"h.i": 1}]
DATA["r"] = [{"_id": n, "a": ROWS[-n:]} for n in (1, 5, 11, 16, 17, 18, 30, 72)] + [{"_id": 100, "a": [i % 3 for i in range(50)]}, {"_id": 101, "a": [x for x in MANY]}, {"_id": 102, "a": [L(1), 1, D("1.0"), 1.0, True, 1, 1.0, D("1")] * 5}]
ORDERS = [1, -1, 1.0, L(-1), D("1"), D("-1.0"), {"g": 1}, {"g": -1}, {"g": 1, "h.i": -1}, {"h.i": 1}, {"h.l": 1}, {"h.l.0": 1, "z": -1}, {"h.0.i": 1}, {"nope": 1}, {"g.0": 1}, {"$g": 1}, {"g": L(1)}, {"g": 1.0}]
WRONG = [0, 2, 1.5, NAN, "x", "$i", None, True, [], [1], {}, {"g": 2}, {"g": 0}, {"g": "x"}, {"g": None}, {"g": True}, {"": 1}, {"g.": 1}, {".g": 1}, {"g..h": 1}, {"g": {"$meta": "textScore"}}, {"g": {"$foo": 1}}, {"g": 1, "": 1}]
def ordered(op, by, **k): return ("r", [{"$sort": {"_id": 1}}, {"$project": {"r": {op: {"input": "$a", "sortBy": by, **k}}}}])
CASES += [ordered("$sortArray", s) for s in ORDERS + WRONG] + [ordered(op, s) for op in ("$top", "$bottom") for s in ORDERS + WRONG] + [ordered(op, s, n=n) for op in ("$topN", "$bottomN") for s in ORDERS for n in (0, 1, 2, 7, 40, 100)]
CASES += [one({op: {"input": x, "n": n}}) for op in ("$topN", "$bottomN", "$firstN", "$lastN") for x in ("$a", "$n", "$i", "$e", FAIL) for n in (0, -1, 1, 2.0, D("2"), 1.5, NAN, INF, 1e20, D("1e30"), L(2**62), "$n", "$s", "$nope", FAIL)]

# Collation.
W = ["b", "A", "a", "B", "é", "e", {"x": "b"}, {"x": "A"}, {"x": "a"}, ["a"], ["A"]]
DATA["w"] = [{"_id": 1, "a": W, "b": ["B", "c", "a", "C"], "s": "A", "l": W * 3}]
STRONG = [{"$in": ["$s", ["a", "z"]]}, {"$in": ["$s", list("abcdefghijklmnop")]}, {"$in": ["a", "$a"]}, {"$indexOfArray": ["$a", "B"]}, {"$indexOfArray": [list("abcdefghijklmnop"), "$s"]}, {"$setUnion": ["$a", "$b"]}, {"$setIntersection": ["$a", "$b"]}, {"$setDifference": ["$a", "$b"]}, {"$setDifference": ["$a", ["B"]]}, {"$setEquals": ["$b", ["A", "b", "c"]]}, {"$setIsSubset": ["$b", "$l"]}, {"$setIsSubset": ["$b", ["A", "B", "C"]]}, {"$sortArray": {"input": "$a", "sortBy": 1}}, {"$sortArray": {"input": "$l", "sortBy": {"x": 1}}}, {"$sortArray": {"input": "$l", "sortBy": -1}},
          {"$topN": {"input": "$l", "n": 5}}, {"$bottomN": {"input": "$l", "n": 5, "sortBy": {"x": -1}}}, {"$top": {"input": "$a"}}, {"$bottom": {"input": "$a"}}, {"$eq": ["$s", "a"]}, {"$cmp": ["$a", "$b"]}, {"$lt": ["$s", "B"]}, {"$filter": {"input": "$l", "cond": {"$eq": ["$$this", "$s"]}}}, {"$switch": {"branches": [{"case": {"$eq": ["$s", "a"]}, "then": 1}], "default": 2}}, {"$arrayToObject": [[["a", 1], ["A", 2]]]}, {"$mergeObjects": [{"a": 1}, {"A": 2}]}, {"$getField": "S"}]
CASES += [("w", {"aggregate": "w", "pipeline": [{"$project": {"r": e}}], "cursor": {}, "collation": {"locale": "en", "strength": s}}) for e in STRONG for s in (1, 2, 3)]
CASES = [{"command": c[1]} if isinstance(c, tuple) and isinstance(c[1], dict) and "aggregate" in c[1] else c for c in CASES]
