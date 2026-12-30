"""Awkward values and names, as users of a CMS make them."""
import datetime as dt
from bson import Binary, Decimal128, Int64, MaxKey, MinKey, ObjectId, Regex, Timestamp

NAMES = ["price", "price.eur", "$ref", "größe", "gro\u0308ße", "名前", "a b", "", "0", "10", "__proto__", "constructor", "a.b.c", "$$x", "tags", "Price", ".", "a.", ".b", "$", "length", "🙂", "x\u200by", "_id", "type"]
ENDS = [MinKey(), MaxKey()]
SMALL = [0, 1, 2, 3, 7, -1]
def scalar(r):
    k = r.randrange(20)
    return [lambda: r.choice(SMALL), lambda: r.choice(SMALL), lambda: float(r.choice(SMALL)), lambda: r.choice([0.5, -0.0, float("nan"), float("inf"), float("-inf"), 1e300, 2.5]), lambda: Int64(r.choice([*SMALL, 2**53, 2**53 + 1, 2**63 - 1])), lambda: Decimal128(r.choice(["1", "1.0", "0.5", "2.50", "NaN", "Infinity", "-0", "9007199254740993", "7E+3"])),
        lambda: r.choice(["", "a", "b", "A", "ä", "a\u0308", "é", "e", "10", "2", "red", "Red", "日本", "$a", "a.b", "1"]), lambda: r.choice(["a", "b", "red"]), lambda: r.choice(["a", "b", "x y"]), lambda: None, lambda: None, lambda: r.random() < .5, lambda: r.random() < .5,
        lambda: dt.datetime(2026, r.randint(1, 12), 1), lambda: ObjectId(f"{r.randint(1, 3):024x}"), lambda: r.choice([Binary(bytes([r.randint(0, 2)])), Binary(bytes(15) + bytes([r.randint(0, 2)]), 4)]), lambda: Regex(r.choice(["a", "^b"]), r.choice(["", "i"])), lambda: Timestamp(r.randint(0, 2), 1), lambda: r.choice(ENDS), lambda: r.choice([[], {}])][k]()
def value(r, deep=0):
    k = r.random()
    if deep < 3 and k < .16: return [value(r, deep + 1) for _ in range(r.choice([0, 1, 2, 2, 3]))]
    if deep < 3 and k < .30: return {r.choice(["a", "b", "c", "a", "b", "0", "1", *(NAMES if r.random() < .3 else [])]): value(r, deep + 1) for _ in range(r.choice([0, 1, 1, 2, 3]))}
    return scalar(r)
