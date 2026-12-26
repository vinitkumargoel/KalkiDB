"""Operators on dates in a $group, which MongoDB's newer engine runs: it words errors differently, and looks at the arguments in another order."""
import os, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from dates import A, FULL, ISO, PART, TYPES, D
from bson import Decimal128 as Dec, Int64 as L
MORE = [0, -1, L(2**40), 1e30, "monday", "%Y", "%q", "2024-01-31", "America/New_York", "+05:30"]
ALL = [*TYPES, *MORE]
DATA = {"t": [{"_id": i, "v": v, "n": None} for i, v in enumerate(ALL)] + [{"_id": 99, "n": None}], "f": [{"_id": 1, "v": A, "s": "x", "n": None, "u": "day", "z": "UTC", "one": 1}]}
def min_(e, i, c="t"): return (c, [{"$match": {"_id": {"$gte": i, "$lte": i}}}, {"$group": {"_id": None, "x": {"$min": e}}}])
def key(e, i, c="t"): return (c, [{"$match": {"_id": {"$gte": i, "$lte": i}}}, {"$group": {"_id": e}}])
CASES = []
for op, full in [*FULL.items(), ("$dateFromParts", ISO)]:
    for k in full: CASES += [g({op: {**full, k: "$v"}}, i) for i in [*range(len(ALL)), 99] for g in (min_, key)]
CASES += [g({op: "$v"}, i) for op in [*PART, "$tsSecond", "$tsIncrement"] for i in [*range(len(ALL)), 99] for g in (min_, key)]
# two wrong ones, or one that is null and one that is wrong: which counts?
for op, full in [*FULL.items(), ("$dateFromParts", ISO)]:
    names = list(full)
    CASES += [min_({op: {**full, a: x, b: y}}, 1, "f") for i, a in enumerate(names) for b in names[i + 1:] for x in ("$s", "$n", "$one", "$zz") for y in ("$s", "$n", "$one", "$zz")]
    CASES += [min_({op: {**{k: ("$v" if v == A else v) for k, v in full.items()}, a: x}}, 1, "f") for a in names for x in ("x", 5, None, "")]
