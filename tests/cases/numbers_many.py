"""$minN, $maxN, $median and $percentile of an array, and the similarity of vectors."""
import random, struct
from bson import Binary, Decimal128, Int64
from bson.binary import BinaryVectorDtype as T

D, L, INF, NAN = Decimal128, Int64, float("inf"), float("nan")
rnd = random.Random(3)
def bits(n, unused=0): return Binary.from_vector([rnd.randrange(256) & (255 << unused if i == n - 1 else 255) & 255 for i in range(n)], T.PACKED_BIT, unused)
ARRAYS = [[], [1], [3, 1, 2], [2, 1.0, 1, L(1), None], [None, None], ["b", "a", 1, None, {"x": 1}, [2], True], [1.5, D("1.50"), L(7), NAN, INF, -INF], [[1, 2], [1]], list(range(50)), [i * 37 % 101 / 7 for i in range(101)], [5, 5.0, L(5), D("5"), 5], [True, False, 1], ["x"], [NAN], [NAN, 1], [D("NaN"), 2], [D("1E+400"), 1], [L(2**63 - 1), 2.0**63]]
REST = [None, 5, 2.5, D("2.5"), L(3), "a", {"x": 1}, True, NAN]
VECTORS = [[], [1, 2, 3], [0, 0, 0], [1.5, -2, L(3)], [D("1.5"), 2, 3], [True, False, True], [1, "a", 3], [1, None, 3], [[1], 2, 3], [1, 2], [INF, 1, 2], [NAN, 1, 2], [1e200, 1e200, 1],
    Binary.from_vector([1.5, 2.5, -1.0], T.FLOAT32), Binary.from_vector([0.1, 0.2], T.FLOAT32), Binary.from_vector([], T.FLOAT32), Binary.from_vector([1, -2, 127], T.INT8), Binary.from_vector([1, -128], T.INT8), bits(1), bits(1, 5), bits(2), bits(2, 3), Binary(b"abc"), Binary(b"", 9), "a", 5, {"x": 1}, None, True]
DATA = {"c": [{"_id": i, "a": a, "n": 2, "z": 0, "s": "x", "p": [0.5, 0.9], "m": "approximate", "nul": None} for i, a in enumerate(ARRAYS + REST)] + [{"_id": 99}],
    "v": [{"_id": i, "a": a, "b": b} for i, (a, b) in enumerate((a, b) for a in VECTORS for b in VECTORS)],
    "big": [{"_id": 1, "a": [rnd.uniform(-5, 5) for _ in range(7000)], "b": [rnd.randrange(10**6) for _ in range(9001)]}],
    "r": [{"_id": i, "a": [rnd.uniform(-1, 1) for _ in range(6)], "b": [rnd.uniform(-1, 1) for _ in range(6)]} for i in range(200)]}

def one(c, e, i=0, **k): return {"command": {"aggregate": c, "pipeline": [{"$match": {"_id": i}}, {"$project": {"r": e}}], "cursor": {}, **k}}
def all_of(c, e): return {"command": {"aggregate": c, "pipeline": [{"$sort": {"_id": 1}}, {"$project": {"r": e}}], "cursor": {"batchSize": 1000}}}
IDS = [d["_id"] for d in DATA["c"]]
FEW, RANKS, NEAR = ["$minN", "$maxN"], ["$median", "$percentile"], ["$similarityCosine", "$similarityDotProduct", "$similarityEuclidean"]

CASES = [one("c", {op: {"input": "$a", "n": n}}, i) for op in FEW for i in IDS for n in (1, 3, 100)]
CASES += [one("c", {op: {"input": "$a", "n": n}}, i) for op in FEW for i in (2, 18) for n in (0, -1, 1.5, 2.0, L(2), D("2"), D("2.5"), "a", None, NAN, INF, 1e30, D("1E+30"), L(2**63 - 1), "$n", "$nope", "$s", "$nul", "$p", {"$add": [1, "$n"]}, True, [1], {})]
CASES += [one("c", {op: a}, 2) for op in FEW for a in (1, "$a", None, [], ["$a", 1], {}, {"input": "$a"}, {"n": 1}, {"input": "$a", "n": 1, "x": 1}, {"x": 1}, {"n": 0, "input": 1}, {"input": [3, 1, 2], "n": 2}, {"input": {"$literal": [3, 1, "a"]}, "n": 2}, {"input": [["$n", 1], 5, "$nope"], "n": 2}, {"n": {"$foo": 1}, "input": 1})]
CASES += [one("c", {"$median": {"input": "$a", "method": m}}, i) for i in IDS for m in ("approximate",)]
CASES += [one("c", {"$percentile": {"input": "$a", "p": p, "method": "approximate"}}, i) for i in IDS for p in ([0.5], [0, 0.1, 0.25, 0.5, 0.9, 0.99, 1])]
CASES += [one("c", {"$percentile": {"input": "$a", "p": p, "method": "approximate"}}, 2) for p in ([], 0.5, None, "$p", "$nope", "a", [2], [-0.1], ["a"], [None], [D("0.5"), 1, L(0)], {"$literal": [0.3]}, [NAN], ["$n"], [{"$add": [0.1, 0.2]}], {"$concatArrays": [[0.1], [0.2]]}, [0.5, 0.5, 0.1])]
CASES += [one("c", {op: {"input": "$a", "method": m, **({"p": [0.5]} if op == "$percentile" else {})}}, 2) for op in RANKS for m in ("discrete", "continuous", "x", 1, None, "$m", ["approximate"])]
CASES += [one("c", {op: a}, 2) for op in RANKS for a in (1, "$a", None, [], ["$a"], {}, {"input": "$a"}, {"method": "approximate"}, {"p": [0.5]}, {"input": "$a", "p": [0.5]}, {"input": "$a", "p": [0.5], "method": "approximate"}, {"input": "$a", "method": "approximate", "x": 1}, {"input": "$a", "p": [0.5], "method": "approximate", "x": 1}, {"input": [3, 1, 2.5, "a"], "method": "approximate", "p": [0.5]}, {"input": 7, "method": "approximate"}, {"input": ["$n", "$z", 5], "method": "approximate"}, {"input": {"$foo": 1}, "method": "approximate"})]
CASES += [one("c", {"$percentile": {"input": "$a", "p": p, "method": "approximate"}}, 9, let={"p": [0.25, 0.75], "q": 5, "r": [2]}) for p in ("$$p", "$$q", "$$r", ["$$q"])]
CASES += [one("big", {"$percentile": {"input": f, "p": [0, 0.001, 0.01, 0.1, 0.333, 0.5, 0.75, 0.9, 0.99, 0.999, 1], "method": "approximate"}}, 1) for f in ("$a", "$b")] + [one("big", {op: {"input": f, "n": n}}, 1) for op in FEW for f in ("$a", "$b") for n in (5, 200)]

CASES += [one("v", {op: a}, i) for op in NEAR for i in range(len(DATA["v"])) for a in (["$a", "$b"], {"vectors": ["$a", "$b"], "score": True})]
CASES += [all_of("r", {op: {"vectors": ["$a", "$b"], "score": s}}) for op in NEAR for s in (True, False)]
CASES += [one("v", {op: a}, 30) for op in NEAR for a in (1, "$a", None, True, [], ["$a"], ["$a", "$b", "$a"], {}, {"x": 1}, {"vectors": 1}, {"vectors": "$a"}, {"vectors": ["$a"]}, {"vectors": ["$a", "$b"], "x": 1}, {"vectors": ["$a", "$b"], "score": 1}, {"vectors": ["$a", "$b"], "score": None}, {"vectors": ["$a", "$b"], "score": "$z"}, {"score": True}, {"score": 1}, {"score": 1, "x": 1}, {"vectors": ["$a"], "score": 1}, {"vectors": ["$a", "$b"], "score": False}, [[1, 2], [3, 4]], [[1, 2], [3]], [[1, "a"], [3, 1]], ["$nope", "$a"], ["$nope", "x"], ["x", "$a"], [[], []], [{"$foo": 1}, 1])]
