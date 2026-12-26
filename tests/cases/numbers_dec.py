"""Exponents, logarithms, angles and powers of decimals: all 34 digits have to be the same."""
import random
from bson import Decimal128 as D

rnd = random.Random(11)
def digits(n): return str(rnd.randrange(10 ** (n - 1), 10 ** n))
def sign(): return rnd.choice(["", "-"])
def wide(): n = rnd.choice([1, 2, 5, 17, 34, 34]); return D(f"{sign()}{digits(n)}E{rnd.choice([-n, -n + 1, -n + 2, -n + 3, -n - 4, -n - 30, -n + rnd.randrange(-6000, 6000)])}")
def near(): n = rnd.choice([1, 5, 17, 34]); return D(f"{sign()}{digits(n)}E{-n + rnd.choice([0, 0, 1, 1, 2])}")
def unit(): n = rnd.choice([1, 5, 17, 34]); return D(sign() + rnd.choice([f"{digits(n)}E{-n - rnd.choice([0, 0, 1, 5, 30])}", "0." + "9" * rnd.randrange(1, 30) + digits(1)]))
def one(): z = rnd.randrange(30); return D(rnd.choice(["1." + "0" * z + digits(3), "0." + "9" * (z + 1) + digits(3)]))
KNOWN = ["0", "-0", "1", "-1", "0.5", "-0.5", "0.7", "0.70000000000000000001", "2", "10", "100", "64", "64.1", "1E-40", "1E-41", "-1E-39", "3.141592653589793238462643383279503", "1.570796326794896619231321691639751", "11000", "11001", "-11001", "14149", "14150", "15001", "-14220", "-15001", "1E+34", "1E+35", "1E+100", "1E+4464", "1E+4465", "1E-4465", "1E+6111", "9.999999999999999999999999999999999E+6144", "1E-6176", "1E-6143", "Infinity", "-Infinity", "NaN", "0E+10", "0E-10"]
DATA = {"c": [{"_id": i, "k": D(k), "u": D(k) if i < 8 else D("0.25")} for i, k in enumerate(KNOWN)],
    "r": [{"_id": i, "w": wide(), "x": wide(), "n": near(), "m": near(), "u": unit(), "o": one()} for i in range(400)]}

def show(c, e): return {"command": {"aggregate": c, "pipeline": [{"$sort": {"_id": 1}}, {"$project": {"r": e}}], "cursor": {"batchSize": 1000}}}
def size(f): return {"$abs": f}
ANY, ABOVE, UNIT = "$exp $sin $cos $tan $atan $sinh $cosh $tanh $asinh $sigmoid $degreesToRadians $radiansToDegrees".split(), "$ln $log10 $sqrt".split(), "$asin $acos $atanh".split()
FIELDS = ["$w", "$n", "$u", "$o"]
CASES = [show("r", {op: f}) for op in ANY for f in FIELDS]
CASES += [show("r", {op: size(f)}) for op in ABOVE for f in FIELDS]
CASES += [show("r", {op: "$u"}) for op in UNIT] + [show("r", {"$acosh": {"$add": [1, size(f)]}}) for f in FIELDS]
CASES += [show("r", {"$atan2": p}) for p in (["$w", "$x"], ["$n", "$m"], ["$u", "$n"], ["$n", 1], [2, "$n"], ["$n", D("Infinity")], [D("-Infinity"), "$n"])]
CASES += [show("r", {"$pow": p}) for p in ([size("$n"), "$m"], ["$o", "$w"], [size("$w"), "$u"], [size("$u"), "$n"], ["$n", {"$round": "$m"}], [2, "$n"], [2, "$w"], [10, "$n"], [10, "$w"], [D("10"), {"$round": "$m"}], ["$n", 2], ["$n", 3], [size("$n"), 0.5])]
CASES += [show("r", {"$log": p}) for p in ([size("$w"), {"$add": [2, size("$n")]}], [size("$n"), 10], [size("$n"), 2], [size("$u"), size("$w")])]
CASES += [("c", [{"$match": {"_id": i}}, {"$project": {"r": {op: "$k"}}}]) for op in ANY + ABOVE + ["$acosh"] for i in range(len(KNOWN))]
CASES += [("c", [{"$match": {"_id": i}}, {"$project": {"r": {op: "$u"}}}]) for op in UNIT for i in range(9)]
CASES += [("c", [{"$match": {"_id": i}}, {"$project": {"r": {"$pow": p}}}]) for i in range(len(KNOWN)) for p in (["$k", D("1.5")], ["$k", D("-3")], ["$k", D("0")], ["$k", D("Infinity")], [D("1.5"), "$k"], [D("-1"), "$k"], [D("2"), "$k"], [D("10"), "$k"], [D("0"), "$k"], [D("Infinity"), "$k"], [D("NaN"), "$k"])]
CASES += [("c", [{"$match": {"_id": i}}, {"$project": {"r": {"$atan2": p}}}]) for i in range(len(KNOWN)) for p in (["$k", 1], ["$k", D("-1")], [D("1"), "$k"], [D("-0"), "$k"], ["$k", "$k"], ["$k", D("0")], ["$k", D("Infinity")], ["$k", D("-Infinity")], ["$k", D("NaN")])]
