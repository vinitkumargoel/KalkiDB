"""Accumulators in $group and $bucket: odd values, ties, sums to the last digit, wrong arguments, variables."""
from bson import Decimal128, Int64

D, INF, NAN = Decimal128, float("inf"), float("nan")
VALUES = [1, 2.5, None, "a", 0.1, 0.2, 0.3, Int64(2**62), Int64(2**62), D("1.10"), D("NaN"), [1, 2, [2]], [], {"x": 1}, {"x": 2, "y": None}, True, NAN, INF, -INF, -0.0, 0, D("0"), 1.0, Int64(1), 1e300, -1e300, 1e-9]
DATA = {"c": [{"_id": i, "g": i % 4, "v": v, "k": i % 3} for i, v in enumerate(VALUES)] + [{"_id": 90, "g": 1, "k": 0}, {"_id": 91, "g": 9}]}
DATA["n"] = [{"_id": i, "g": i % 3, "v": (i * 37 % 101) / 10 - 3, "l": Int64(2**53 + i), "k": i % 5, "a": [i % 4, i % 7]} for i in range(60)]

def group(c, acc, first=(), key="$g", **k): return (c, {"aggregate": c, "pipeline": [{"$sort": {"_id": 1}}, *first, {"$group": {"_id": key, "r": acc}}, {"$sort": {"_id": 1}}], "cursor": {}, **k})
PLAIN = ["$sum", "$avg", "$min", "$max", "$first", "$last", "$push", "$stdDevPop", "$stdDevSamp", "$mergeObjects", "$setUnion", "$concatArrays"]
FEW = ["$firstN", "$lastN", "$minN", "$maxN"]
BEST = ["$top", "$bottom", "$topN", "$bottomN"]
CASES = [group("c", {op: a}) for op in PLAIN for a in ("$v", 1, None, "$nope", [], ["$v"], ["$v", 1], {"$foo": 1}, {}, "$v.x")]
CASES += [group("n", {op: a}) for op in PLAIN for a in ("$v", "$l", "$a", {"$add": ["$v", "$l"]})]
CASES += [group("c", {"$count": a}) for a in ({}, 1, None, {"x": 1}, [])]
CASES += [group(c, {op: {"input": "$v", "n": n}}) for op in FEW for c in "cn" for n in (1, 3, 100, 0, -1, 1.5, 2.0, Int64(2), D("2"), "a", None, NAN, "$k", {"$add": [1, 1]})]
CASES += [group("n", {op: a}) for op in FEW for a in ({}, 1, {"input": "$v"}, {"n": 1}, {"input": "$v", "n": 1, "x": 1})]
CASES += [group("n", {op: {"output": "$_id", "sortBy": s, **({"n": 3} if op[-1] == "N" else {})}}) for op in BEST for s in ({"k": 1}, {"k": -1}, {"k": 1, "_id": -1}, {"a": 1}, {"a": -1, "_id": 1})]
CASES += [group("n", {op: a}) for op in BEST for a in ({}, 1, {"output": 1}, {"sortBy": {"k": 1}}, {"output": 1, "sortBy": {"k": 1}, "x": 1}, {"output": 1, "sortBy": 1, "n": 1})]
CASES += [group(c, {"$median": {"input": "$v", "method": m}}) for c in "cn" for m in ("approximate", "discrete", "x", 1)]
CASES += [group(c, {"$percentile": {"input": "$v", "method": "approximate", "p": p}}) for c in "cn" for p in ([0.5], [0, 0.1, 0.5, 0.99, 1], [], 0.5, [2], ["a"], "$v", [D("0.5"), 1], {"$literal": [0.3]})]
CASES += [group("n", {"r": 1}), group("n", {}), group("n", {"$sum": 1, "$avg": 1}), group("n", {"$foo": 1}), group("n", 1)]
CASES += [group("n", {"$percentile": {"input": "$v", "method": "approximate", "p": "$$p"}}, let={"p": [0.25, 0.75]}), group("n", {"$firstN": {"input": "$v", "n": "$$n"}}, let={"n": 2})]
CASES += [group(c, {op: "$v"}, key=None) for op in PLAIN for c in "cn"]
CASES += [("n", {"aggregate": "n", "pipeline": [{"$sort": {"_id": 1}}, {"$bucket": {"groupBy": "$k", "boundaries": [0, 2, 4], "default": "x", "output": {"r": {op: "$v"}}}}], "cursor": {}}) for op in PLAIN]
