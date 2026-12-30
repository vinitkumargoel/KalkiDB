#!/usr/bin/env python3
"""Random reports over years of history, on both servers, compared to the byte. Fields, joins, windows and filters are drawn from the ERP's own schema.

    python3 fuzz.py mongodb://127.0.0.1:27101 mongodb://127.0.0.1:27102 --seconds 50 --seed 1 [--rows 30000] [--keep]
"""
import argparse, random, sys, time
from bson import SON, Decimal128, Int64
import setup, modules
from base import *
from lockstep import Pair, compare, raw

KINDS = ["receipt", "issue", "ship", "make", "count", "out", "in", "scrap"]

def history(e, rows):
    """Two years of stock ledger, journal and orders, with the odd things that real data has: missing cost centres, a number as text, old documents in another shape."""
    r = random.Random(5); items = [x["_id"] for x in e.db.items.find({}, {"_id": 1}).sort("_id", 1)]; wh = ["MAIN", "EAST", "PORT"]; accts = sorted(setup.ACCOUNTS); buf = []
    def q():
        x = r.random(); v = D(r.randrange(-50000, 50000)) / 1000
        return dec(v) if x < 0.985 else Int64(int(v)) if x < 0.99 else float(v) if x < 0.995 else int(v)
    for n in range(rows):
        at = T0 - dt.timedelta(minutes=r.randrange(0, 60 * 24 * 730)); at += dt.timedelta(milliseconds=n % 60000); d = {"_id": f"H{n:07}", "kind": r.choice(KINDS), "lot": f"L{r.randrange(rows // 5):06}", "item": r.choice(items), "wh": r.choice(wh), "qty": q(), "value": dec(D(r.randrange(-10 ** 7, 10 ** 7)) / 100),
            "ref": f"R{r.randrange(rows // 3)}", "at": at, "period": f"{at:%Y-%m}", "kg": r.random() * 100 - 50, "n": r.randrange(0, 1000), "shift": r.choice([1, 2, 3, 3.0, Int64(2)])}
        if r.random() < 0.03: del d["wh"]
        if r.random() < 0.02: d["wh"] = None
        if r.random() < 0.004: d["n"] = str(d["n"])
        if r.random() < 0.004: d["kg"] = r.choice([float("nan"), float("inf"), -0.0, None, 0, Int64(2 ** 60)])
        if r.random() < 0.3: d["who"] = {"name": r.choice(["ann", "Bob", "cy", "dee"]), "dept": r.randrange(5)}
        buf.append(d)
        if len(buf) == 5000: e.db.moves.insert_many(buf); buf = []
    if buf: e.db.moves.insert_many(buf); buf = []
    for n in range(rows // 2):
        at = T0 - dt.timedelta(hours=r.randrange(0, 24 * 730)); ls = []
        for i in range(r.randrange(1, 5)):
            v = dec(D(r.randrange(1, 10 ** 6)) / 100); ls.append({"ln": i, "acct": r.choice(accts), "cc": r.choice(["-", "PUR", "WC1", "WC2", "north"]), "dr": v, "cr": dec(0), "h": r.random() * 8}); ls.append({"ln": i + 50, "acct": r.choice(accts), "cc": "-", "dr": dec(0), "cr": v, **({"tax": r.choice([0.077, 0.025, 8])} if r.random() < 0.3 else {})})
        buf.append({"_id": f"H{n:07}", "period": f"{at:%Y-%m}", "date": at, "src": r.choice(["GR", "IV", "SH", "PA"]), "ref": f"R{r.randrange(rows // 3)}", "lane": n % LANES, "by": f"u{r.randrange(9)}", "lines": ls if r.random() > 0.002 else []})
        if len(buf) == 5000: e.db.journal.insert_many(buf); buf = []
    if buf: e.db.journal.insert_many(buf)
    e.db.moves.create_index([("n", 1), ("wh", 1)]); e.db.moves.create_index([("who.name", 1), ("at", -1)])

class Gen:
    def __init__(self, seed): self.r = random.Random(seed)
    def day(self): return T0 - dt.timedelta(days=self.r.randrange(0, 730))
    # -- filters on the stock ledger
    def cond(self):
        r = self.r
        return r.choice([lambda: {"kind": r.choice(KINDS)}, lambda: {"kind": {"$in": r.sample(KINDS, 3)}}, lambda: {"wh": r.choice(["MAIN", "EAST", None, {"$ne": "PORT"}, {"$exists": False}])}, lambda: {"at": {"$gte": self.day()}}, lambda: {"at": {"$lt": self.day(), "$gte": self.day()}},
            lambda: {"qty": {r.choice(["$gt", "$lte"]): r.choice([dec("0"), 0, 12.5, dec("-3.25")])}}, lambda: {"n": {"$gte": r.randrange(1000)}}, lambda: {"n": {"$mod": [7, r.randrange(7)]}}, lambda: {"n": {"$type": "string"}}, lambda: {"kg": {"$gt": r.random() * 100 - 50}}, lambda: {"who.dept": {"$lte": r.randrange(5)}},
            lambda: {"who.name": {"$nin": ["Bob", None]}}, lambda: {"item": {"$regex": r.choice(["^FG", "^SUB1", "0$"])}}, lambda: {"value": {"$not": {"$lt": r.randrange(-90000, 90000)}}}, lambda: {"$expr": {"$gt": ["$value", {"$multiply": ["$qty", r.randrange(1, 900)]}]}}, lambda: {"shift": r.choice([2, 3])}, lambda: {"item": f"RAW{r.randrange(60):03}"},
            lambda: {"period": {"$gte": f"2025-{r.randrange(1, 13):02}"}}, lambda: {"who": {"$exists": r.random() < .5}}, lambda: {"$or": [{"wh": "EAST", "n": {"$lt": r.randrange(500)}}, {"kind": "ship"}]}])()
    def match(self):
        r = self.r; k = r.randrange(0, 4)
        return {} if k == 0 else {"$and": [self.cond() for _ in range(k)]} if k > 1 else self.cond()
    # -- keys and accumulators
    def key(self):
        r = self.r
        return r.choice(["$kind", "$wh", "$item", "$period", "$shift", "$who.name", "$who.dept", "$who", "$n", {"$year": "$at"}, {"$month": "$at"}, {"$dateTrunc": {"date": "$at", "unit": r.choice(["week", "month", "quarter"])}}, {"$dateToString": {"date": "$at", "format": "%G-%V", "timezone": r.choice(["Europe/Zurich", "Asia/Kolkata", "+05:30"])}},
            {"$substrCP": ["$item", 0, 3]}, {"$cond": [{"$gt": ["$qty", 0]}, "in", "out"]}, {"$ifNull": ["$wh", "nowhere"]}, {"$type": "$n"}, {"$floor": {"$divide": ["$kg", 10]}}, {"$dayOfWeek": {"date": "$at", "timezone": "America/New_York"}}, {"$toUpper": "$who.name"}])
    def val(self):
        r = self.r
        return r.choice(["$qty", "$value", "$kg", "$n", "$shift", "$who.dept", {"$abs": "$value"}, {"$multiply": ["$qty", 2]}, {"$multiply": ["$kg", "$shift"]}, {"$cond": [{"$lt": ["$value", 0]}, {"$abs": "$value"}, 0]}, {"$subtract": ["$value", "$qty"]}, {"$round": ["$kg", 1]}, {"$dateDiff": {"startDate": "$at", "endDate": T0, "unit": r.choice(["day", "month", "week"])}}, {"$toDouble": "$value"}, {"$trunc": ["$value", -2]}, {"$min": ["$kg", "$qty"]}, {"$strLenCP": "$item"}])
    def acc(self, first=True):
        r = self.r; v = self.val()
        return r.choice([{"$sum": v}, {"$sum": v}, {"$sum": 1}, {"$avg": v}, {"$min": v}, {"$max": v}, {"$max": "$at"}, {"$stdDevPop": v}, {"$stdDevSamp": v}, {"$min": "$who"}, {"$minN": {"input": v, "n": 3}}, {"$maxN": {"input": "$ref", "n": 2}}, {"$count": {}},
            {"$top": {"sortBy": SON([("at", -1), ("_id", 1)]), "output": ["$_id", "$value"]}}, {"$bottomN": {"n": 2, "sortBy": SON([("value", 1), ("_id", 1)]), "output": "$ref"}}, {"$median": {"input": v, "method": "approximate"}} if False else {"$sum": {"$cond": [{"$eq": ["$kind", "ship"]}, v, 0]}}])
    def group(self):
        r = self.r; k = r.randrange(1, 4); key = self.key() if k == 1 else SON((x, self.key()) for x in "abc"[:k])
        return {"$group": {"_id": key, **{f"x{i}": self.acc() for i in range(r.randrange(1, 5))}}}
    def report(self):
        r = self.r; k = r.randrange(9); m = [{"$match": self.match()}]; tail = [{"$sort": {"_id": 1}}]
        if k <= 2:
            p = m + [self.group()]
            if r.random() < .3: p += [{"$match": {"x0": {"$gt": 0}}}]
            return "moves", p + tail + ([{"$limit": 40}] if r.random() < .3 else [])
        if k == 3:       # pairs, then how many
            a, b = r.sample(["$kind", "$wh", "$item", "$period", "$shift", "$n", "$who.name", "$lot", "$ref"], 2)
            return "moves", m + [{"$group": {"_id": {"a": a, "b": b}}}, {"$group": {"_id": "$_id.a", "n": {"$sum": 1}}}] + tail
        if k == 4:       # journal lines
            f = r.choice([{}, {"lines.acct": r.choice(["1300", "4000"])}, {"period": {"$gte": "2025-06"}}, {"src": {"$in": ["GR", "SH"]}}, {"lines": {"$elemMatch": {"acct": "1300", "dr": {"$gt": r.randrange(9000)}}}}, {"lines.tax": {"$exists": True}}, {"lines": {"$size": 2}}])
            g = r.choice([{}, {"lines.acct": {"$gte": "4"}}, {"lines.dr": {"$gt": 100}}, {"lines.cc": {"$ne": "-"}}, {"lines.tax": 8}, {"lines.h": {"$lt": 3}}])
            key = r.choice(["$lines.acct", "$lines.cc", {"p": "$period", "a": "$lines.acct"}, {"c": "$lines.cc", "s": "$src"}, "$lines.tax", {"$month": "$date"}, "$lines.ln", {"$substrCP": ["$lines.acct", 0, 1]}])
            v = r.choice(["$lines.dr", "$lines.cr", "$lines.h", "$lines.tax", {"$subtract": ["$lines.dr", "$lines.cr"]}, {"$multiply": ["$lines.dr", "$lines.tax"]}, {"$multiply": ["$lines.h", "$lines.ln"]}])
            return "journal", [{"$match": f}, {"$unwind": r.choice(["$lines", {"path": "$lines", "preserveNullAndEmptyArrays": True}])}, {"$match": g}, {"$group": {"_id": key, "s": {r.choice(["$sum", "$avg", "$max", "$min"]): v}, "n": {"$sum": 1}, "t": {"$sum": v}}}] + tail
        if k == 5:       # joined with items, then grouped
            return "moves", m + [{"$lookup": {"from": "items", "localField": "item", "foreignField": "_id", "as": "i"}}, {"$unwind": "$i"}] + ([{"$match": {"i.kind": r.choice(["raw", "fg"])}}] if r.random() < .5 else []) + [{"$group": {"_id": r.choice(["$i.kind", "$i.planner", {"l": "$i.level", "w": "$wh"}, "$i.attrs.colour", "$i.tags"]),
                "s": {"$sum": {"$multiply": ["$qty", "$i.std"]}}, "k": {"$sum": {"$multiply": ["$i.kg", {"$toDouble": "$qty"}]}}, "a": self.acc()}}] + tail
        if k == 6:       # windows
            out = {}
            for i in range(r.randrange(1, 4)):
                w = r.choice([{"documents": ["unbounded", "current"]}, {"documents": [-r.randrange(1, 9), r.randrange(0, 4)]}, {"range": [-r.randrange(1, 60), 0], "unit": "day"}, {"documents": ["current", "unbounded"]}, {"range": ["unbounded", "current"]}, {"range": [-2, 1], "unit": "month"}])
                out[f"w{i}"] = r.choice([{r.choice(["$sum", "$avg", "$max", "$min", "$stdDevPop", "$first", "$last"]): r.choice(["$qty", "$value", "$kg", "$n"]), "window": w}, {"$rank": {}}, {"$denseRank": {}}, {"$shift": {"output": "$_id", "by": r.choice([-2, 1])}}, {"$expMovingAvg": {"input": "$value", "N": 5}}, {"$locf": "$who.name"}, {"$derivative": {"input": "$value", "unit": "hour"}, "window": {"documents": [-1, 0]}}, {"$integral": {"input": "$value", "unit": "day"}, "window": w if w.get("documents") else {"documents": [-4, 0]}}])
            return "moves", [{"$match": {"$and": [self.match(), {"item": {"$in": [f"RAW{r.randrange(60):03}" for _ in range(3)]}}]}}, {"$setWindowFields": {"partitionBy": r.choice(["$item", "$wh", {"a": "$kind", "b": "$item"}]), "sortBy": {"at": 1}, "output": out}}, {"$sort": {"_id": 1}}, {"$project": {x: 1 for x in out}}, {"$limit": 300}]
        if k == 7:       # lists as screens show them
            s = SON([(r.choice(["at", "value", "n", "kg", "period", "wh", "who.dept"]), r.choice([1, -1])), ("_id", r.choice([1, -1]))])
            return "moves", m + [{"$sort": s}, {"$skip": r.choice([0, 0, 20, 5000])}, {"$limit": r.choice([5, 50, 200])}, {"$project": r.choice([{"value": 1, "at": 1}, {"who": 1, "n": 1, "x": self.val()}, {"kg": 0, "lot": 0}])}]
        return "moves", m + [{"$facet": {"a": [self.group()] + tail, "b": [{"$bucket": {"groupBy": "$at", "boundaries": sorted({self.day() for _ in range(5)}), "default": "else", "output": {"n": {"$sum": 1}, "v": self.acc()}}}], "c": [{"$sortByCount": self.key()}, {"$sort": {"count": -1, "_id": 1}}, {"$limit": 9}], "d": [{"$count": "n"}]}}]
    def write(self):
        """Changes of many documents, so that columns and indexes have to follow."""
        r = self.r; f = {"$and": [self.match(), {"n": {"$gte": 0, "$lt": 1000}}, {"n": {"$mod": [r.choice([5, 40, 200]), 1]}}]}
        u = r.choice([lambda: {"$inc": {"n": r.randrange(-5, 6)}}, lambda: {"$mul": {"qty": r.choice([2, dec("0.5"), 1.5])}}, lambda: {"$set": {"wh": r.choice(["EAST", None, "PORT"])}}, lambda: {"$unset": {"wh": 1}}, lambda: [{"$set": {"value": {"$add": ["$value", "$n"]}, "who": {"$cond": [{"$gt": ["$kg", 0]}, "$$REMOVE", {"name": "ann", "dept": "$n"}]}}}],
            lambda: {"$min": {"kg": 0.5}}, lambda: {"$rename": {"shift": "shift"}} if False else {"$set": {"shift": r.choice([1, 2.0, 3])}}, lambda: [{"$set": {"at": {"$dateSubtract": {"startDate": "$at", "unit": "day", "amount": r.randrange(1, 90)}}}}], lambda: {"$bit": {"n": {"xor": 5}}}])()
        return f, u

def near(a, b):
    """Equal but for what depends on the order of reading: the last digits of a sum of doubles, and which of 3 and 3.0 stands for both."""
    if isinstance(a, dict) and isinstance(b, dict): return a.keys() == b.keys() and all(near(a[k], b[k]) for k in a)
    if isinstance(a, list) and isinstance(b, list): return len(a) == len(b) and all(map(near, a, b))
    n = (int, float, Decimal128)
    if isinstance(a, n) and isinstance(b, n) and not isinstance(a, bool) and not isinstance(b, bool):
        x, y = (z.to_decimal() if isinstance(z, Decimal128) else z for z in (a, b))
        if x != x or y != y: return x != x and y != y
        if type(x) != type(y): x, y = float(x), float(y)
        return x == y or type(x) in (float, D) and abs(x) != float("inf") != abs(y) and abs(x - y) <= type(x)("1e-9") * max(abs(x), abs(y), 100)
    return a == b and type(a) == type(b)

def main():
    a = argparse.ArgumentParser(); a.add_argument("mongodb"); a.add_argument("kalkidb"); a.add_argument("--seconds", type=float, default=50); a.add_argument("--seed", type=int, default=1); a.add_argument("--rows", type=int, default=30000); a.add_argument("--out", default="/tmp/fuzz.jsonl"); a = a.parse_args()
    p = Pair([a.mongodb, a.kalkidb], 7, a.out, f"hist{a.seed}")
    def fill(e): e.client.drop_database(e.db.name); setup.schema(e.db); setup.master(e); history(e, a.rows)
    exact, slow = p.both, []
    def both(what, f, c=None):
        """The rows as the program gets them, and only what is not explained by the order of reading."""
        out = p.out; kinds = p.kinds.copy(); p.out = open("/dev/null", "w"); r = exact(what, f); p.out, p.kinds = out, kinds
        same = r[0].split(":")[0] == r[1].split(":")[0] if isinstance(r[0], str) and isinstance(r[1], str) else near(*r)
        if p.last[1] > 0.03 and p.last[1] > 2 * p.last[0]: slow.append((round(p.last[1] / p.last[0], 1), round(p.last[0] * 1000), round(p.last[1] * 1000), c))
        if not same: p.tell(what, "rows", *r, c)
        return r
    list(p.pool.map(fill, p.e)); g = Gen(a.seed); end = time.time() + a.seconds; n = 0; errors = 0
    while time.time() < end:
        n += 1; x = g.r.random()
        if x < 0.12:
            f, u = g.write(); r = both("updateMany", lambda e: [e.db.moves.update_many(f, u).modified_count, "x"], [f, u])
            if isinstance(r[0], str): errors += 1
            continue
        coll, q = g.report(); how = g.r.randrange(10)
        def go(e):
            if how == 0:
                with e.client.start_session() as s, s.start_transaction(): return list(e.db[coll].aggregate(q, session=s))
            if how == 1: return list(e.db[coll].aggregate(q, batchSize=7))
            if how == 2: return list(e.db[coll].aggregate(q, hint={"$natural": 1}))
            for _ in range(3 if how > 6 else 1): z = list(e.db[coll].aggregate(q))
            return z
        r = both(f"{coll} {'+'.join(next(iter(s))[1:] for s in q)} {'txn' if how == 0 else ''}", go, {'aggregate': coll, 'pipeline': q, 'how': how}); errors += isinstance(r[0], str)
    both("all documents", lambda e: list(e.db.moves.find().sort("_id", 1)))
    for x in sorted(slow, key=lambda x: -x[2])[:12]: print("slower:", *x)
    print(f"seed {a.seed}: {n:,} steps, {errors} refused by MongoDB, {p.n:,} replies compared; differences: {dict(p.kinds) or 'none'}"); sys.exit(bool(p.kinds))
if __name__ == "__main__": main()
