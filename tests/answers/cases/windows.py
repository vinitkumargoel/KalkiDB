"""Window functions over every kind of window: documents, ranges and time, odd values, wrong arguments."""
import datetime
from bson import Decimal128, Int64

D, INF, NAN = Decimal128, float("inf"), float("nan")
DAY = datetime.datetime(2024, 1, 30)
ODD = [1, None, 2.5, D("1.10"), NAN, "a", INF, -3, [1, 2], -INF, Int64(2**62), 0.1, D("NaN"), -0.0, 7]
DATA = {"n": [{"_id": i, "g": i % 2, "x": i + i // 3, "v": (i * 37 % 101) / 10 - 3, "w": i * 7 % 11, "t": DAY + datetime.timedelta(hours=31 * i)} for i in range(24)]}
DATA["c"] = [{"_id": i, "g": i % 2, "x": i // 2, "v": v} for i, v in enumerate(ODD)] + [{"_id": 90, "g": 0, "x": 9}]
DATA["f"] = [{"_id": i, "x": i * i, "t": DAY + datetime.timedelta(days=i), "v": v} for i, v in enumerate([None, 1, None, None, 4.5, D("7"), None, 2, None])]
DATA["d"] = [{"_id": i, "x": x, "v": i} for i, x in enumerate([1, 2, "a", None, DAY])]

def win(c, out, sort={"x": 1}, by=None, **k): return (c, {"aggregate": c, "pipeline": [{"$sort": {"_id": 1}}, {"$setWindowFields": {**({"partitionBy": by} if by else {}), **({"sortBy": sort} if sort else {}), "output": {"r": out}}}, {"$project": {"r": 1}}, {"$sort": {"_id": 1}}], "cursor": {}, **k})
U = "unbounded"
ARGS = {op: "$v" for op in ["$sum", "$avg", "$min", "$max", "$first", "$last", "$push", "$addToSet", "$stdDevPop", "$stdDevSamp"]}
ARGS |= {"$count": {}, "$covariancePop": ["$w", "$v"], "$covarianceSamp": ["$x", "$v"], "$integral": {"input": "$v"}, "$derivative": {"input": "$v"}, "$minMaxScaler": {"input": "$v"}, "$concatArrays": ["$v"], "$setUnion": ["$v"]}
ARGS |= {"$median": {"input": "$v", "method": "approximate"}, "$percentile": {"input": "$v", "method": "approximate", "p": [0.1, 0.5, 1]}}
ARGS |= {op: {"input": "$v", "n": 2} for op in ("$firstN", "$lastN", "$minN", "$maxN")}
ARGS |= {op: {"output": "$_id", "sortBy": {"v": 1}, **({"n": 2} if op[-1] == "N" else {})} for op in ("$top", "$bottom", "$topN", "$bottomN")}
WINDOWS = [None, {"documents": [U, "current"]}, {"documents": [-2, 1]}, {"documents": [1, 3]}, {"documents": ["current", U]}, {"documents": [U, U]}, {"range": [-2, 0]}, {"range": [-3, -1]}, {"range": ["current", 2.5]}, {"range": [U, "current"]}]
CASES = [win(c, {op: a, **({"window": w} if w else {})}, by=by) for op, a in ARGS.items() for w in WINDOWS for c, by in (("n", None), ("n", "$g"), ("c", None))]
TIMES = [([-1, 0], "day"), ([-36, 12], "hour"), ([-1, "current"], "month"), ([0, 1], "week"), ([U, 0], "minute"), ([-1, 1], "x"), ([-1.5, 1], "day"), ([-1, 1], None)]
CASES += [win("n", {op: ARGS[op], "window": {"range": r, **({"unit": u} if u else {})}}, {"t": 1}) for op in ("$sum", "$push", "$covariancePop", "$max") for r, u in TIMES]
CASES += [win("n", {op: {"input": "$v", "unit": u}, "window": {"documents": [-1, 0]}}, {"t": 1}) for op in ("$integral", "$derivative") for u in ("millisecond", "second", "hour", "day", "week", "month", "x", 1)]
BAD = [1, None, {}, {"documents": 1}, {"documents": [1]}, {"documents": [1, 0]}, {"documents": [0.5, 1]}, {"documents": ["x", 1]}, {"range": [1, 0]}, {"range": ["a", 1]}, {"documents": [0, 1], "range": [0, 1]}, {"documents": [0, 1], "unit": "day"}, {"foo": 1}]
CASES += [win("n", {"$sum": "$v", "window": w}, s) for w in BAD for s in ({"x": 1}, {"x": 1, "_id": 1}, {"x": -1}, None)]
CASES += [win("d", {"$sum": "$v", "window": w}) for w in WINDOWS[6:]]
CASES += [win(c, {op: "$v"}, s) for op in ("$linearFill", "$locf") for c, s in (("f", {"x": 1}), ("f", {"t": 1}), ("f", {"x": -1}), ("f", None), ("n", {"x": 1, "_id": 1}), ("c", {"x": 1}), ("c", {"_id": 1}))]
CASES += [win(c, {op: {}}, s) for op in ("$rank", "$denseRank", "$documentNumber") for c in "ncd" for s in ({"x": 1}, {"x": -1}, {"x": 1, "_id": 1}, None)]
CASES += [win("n", {op: a}) for op in ("$rank", "$denseRank", "$documentNumber", "$locf", "$linearFill", "$shift", "$expMovingAvg", "$integral", "$derivative", "$covariancePop", "$minMaxScaler", "$foo") for a in (1, None, [], {"x": 1}, {"input": "$v", "x": 1})]
CASES += [win(c, {"$expMovingAvg": {"input": "$v", **a}}, by=by) for c in "nc" for by in (None, "$g") for a in ({"N": 3}, {"alpha": 0.5}, {"alpha": D("0.3")}, {"N": 0}, {"N": 1.5}, {"alpha": 1}, {"alpha": 0}, {"N": 1, "alpha": 0.1}, {}, {"N": "a"})]
CASES += [win("n", {"$shift": {"output": "$v", **a}}) for a in ({"by": 1}, {"by": -2, "default": "d"}, {"by": 1.5}, {"by": 2.0}, {"by": "a"}, {}, {"by": 1, "default": "$v"}, {"by": 100, "default": None})]
CASES += [win("n", {"$minMaxScaler": {"input": "$v", **a}}) for a in ({"min": 0, "max": 10}, {"min": 1}, {"min": 2, "max": 1}, {"min": D("0"), "max": 1}, {"min": "a", "max": 1}, {"min": "$v", "max": 9})]
