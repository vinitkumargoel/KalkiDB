"""$fill, and $locf and $linearFill in $setWindowFields: values, order, partitions and arguments."""
import datetime, itertools
from bson import Decimal128, Int64

NAN, INF = float("nan"), float("inf")
T = datetime.datetime(2024, 1, 1)
def rows(vals, keys=None):
    return [{"_id": i, "k": k, "p": i % 2, "d": T + datetime.timedelta(hours=i * i), **({} if v == "-" else {"v": v})} for i, (v, k) in enumerate(zip(vals, keys or range(len(vals))))]
DATA = {
    "a": rows([None, 1, None, "-", 7, None, 8, None]),
    "b": rows([1, None, None, 2, None, Int64(9), None, 2.5, None, Decimal128("4.0"), None]),
    "c": rows(["x", None, 3, None, True, None, T, "-"]),
    "e": rows([1, None, None, 5], [1, 2, 2, 5]),
    "f": rows([1, None, INF, None, NAN, None, 3], [0, 1.5, 2, Int64(3), Decimal128("3.5"), 4, 5]),
    "g": rows([1, None, 3], [1, "x", 3]),
    "h": rows([1, None, 3], [T, T + datetime.timedelta(days=1), T + datetime.timedelta(days=5)]),
    "i": rows([1, None, 3], [None, 2, 3]),
    "j": rows([None, None, None]),
    "k": rows([2147483647, None, Int64(2 ** 62), None, -(2.0 ** 70)]),
    "l": rows([5, None, 1], [3, 1, 2]),
    "m": rows([1, None, 3], [1, 1, 1]),
    "n": rows([1, None, 4], [NAN, 1, 2]),
}
METHODS = [{"method": "locf"}, {"method": "linear"}, {"value": 9}, {"value": "$k"}, {"value": None}, {"value": {"$add": ["$k", 1]}}]
OUT = {"$sort": {"_id": 1}}
CASES = [(c, [{"$fill": {**({"sortBy": s} if s else {}), **q, "output": {"v": m}}}, OUT]) for c in DATA for m in METHODS
         for s in (None, {"k": 1}, {"k": -1}, {"d": 1}) for q in ({}, {"partitionByFields": ["p"]}, {"partitionBy": {"q": "$p"}})]
CASES += [(c, [{"$setWindowFields": {"sortBy": s, "partitionBy": q, "output": {o: {f: x}}}}, OUT]) for c in DATA for f in ("$locf", "$linearFill")
          for s in ({"k": 1}, {"d": -1}) for q in (None, "$p") for o, x in (("v", "$v"), ("w.x", "$v"), ("r", "$nope"), ("r", 5), ("r", {"$add": ["$k", 1]}))]
# Arguments that are not right, and rare ones.
ODD = [None, 1, "x", [], ["p"], {}, {"x": 1}, "$p", True]
F = {"sortBy": {"k": 1}, "output": {"v": {"method": "locf"}}}
CASES += [("a", [{"$fill": x}, OUT]) for x in ODD + [{**F, k: x} for k in ("sortBy", "output", "partitionBy", "partitionByFields", "x") for x in ODD]]
CASES += [("a", [{"$fill": {**F, "output": {"v": x}}}, OUT]) for x in ODD + [{"method": x} for x in ODD + ["linear", "LOCF"]] + [{"value": x} for x in ODD] + [{"method": "locf", "value": 1}, {"value": "$$nope"}, {"value": {"$bad": 1}}, {"value": {"$divide": [1, 0]}}]]
CASES += [("a", [{"$fill": x}, OUT]) for x in (
    {**F, "partitionBy": "$p", "partitionByFields": ["p"]}, {**F, "partitionByFields": ["$p"]}, {**F, "partitionByFields": [1]}, {**F, "partitionByFields": ["p", "p"]}, {**F, "partitionByFields": ["p.q", "p"]},
    {**F, "partitionByFields": [""]}, {**F, "partitionByFields": ["a."]}, {**F, "partitionBy": {"$bad": 1}}, {**F, "partitionBy": {"$add": ["$p", 1]}}, {**F, "partitionBy": []}, {**F, "partitionBy": ["$p"]},
    {**F, "sortBy": {"k": 1, "p": 1}}, {**F, "sortBy": {"k": 2}}, {"sortBy": {"k": 1, "p": 1}, "output": {"v": {"method": "linear"}}}, {"output": {"v": {"method": "linear"}}}, {"output": {"v": {"method": "locf"}}},
    {**F, "output": {"v": {"method": "locf"}, "w": {"value": 3}, "k": {"value": 1}}}, {**F, "output": {"v": {"method": "linear"}, "w": {"method": "locf"}}}, {**F, "output": {"q.r": {"value": 1}}}, {**F, "output": {"q.r": {"method": "locf"}}},
    {**F, "output": {"$v": {"value": 1}}}, {**F, "output": {"": {"value": 1}}}, {**F, "output": {"a.": {"method": "locf"}}}, {**F, "output": {"v": {"value": 1}, "v.x": {"value": 2}}}, {**F, "output": {"_id": {"value": 2}}},
    {**F, "output": {"v": {"value": "$w"}, "w": {"value": "$v"}}})]
W = {"$setWindowFields": {"sortBy": {"k": 1}, "output": {"r": {"$locf": "$v"}}}}
CASES += [("a", [{"$setWindowFields": {**({"sortBy": s} if s is not None else {}), "output": {"r": {f: "$v", **w}}}}, OUT]) for f in ("$locf", "$linearFill") for s in (None, {}, {"k": 1}, {"k": 1, "d": 1})
          for w in ({}, {"window": {"documents": [-1, 0]}}, {"window": {}}, {"x": 1})]
