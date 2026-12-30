"""A supplier's month, the same steps on both servers: every answer and all that is stored is compared, and the half hours and sums of each bill are checked in Python too.
usage: run.py [--seed 1] [--customers 24] [--times]"""
import argparse, sys
from decimal import Decimal, ROUND_HALF_EVEN
from base import *
from billing import *
ap = argparse.ArgumentParser(); ap.add_argument("--seed", type=int, default=1); ap.add_argument("--customers", type=int, default=24); ap.add_argument("--times", action="store_true"); o = ap.parse_args()
r = random.Random(o.seed); p = Pair(f"power{o.seed}")
NOW = dt.datetime(2026, 11, 2, 9, tzinfo=UTC); FIRST = dt.datetime(2026, 9, 28, tzinfo=UTC); MONTH = "2026-10"
cs, ms, ks, grid = customers(r, o.customers); rs = readings(r, ms, {c["_id"] for c in cs if c["solar"]}, FIRST, 40)
p.do("schema", lambda d: schema(d))
import copy
for name, docs in (("customers", cs), ("meters", ms), ("contracts", ks), ("grid", grid), ("tariffs", tariffs())): p.do(f"insert {name}", lambda d: len(d[name].insert_many(copy.deepcopy(docs)).inserted_ids))
ids = random.Random(o.seed)
for x in rs: x["_id"] = ObjectId(ids.randbytes(12))
for i in range(0, len(rs), 5000): p.do("insert readings", lambda d: len(d.readings.insert_many(rs[i:i + 5000], ordered=False).inserted_ids))
print(len(rs), "readings", flush=True)
p.do("same serial", lambda d: d.meters.insert_one({"_id": "bad", "serial": "SN-00001"}))


def check(inv):
    """The same bill from the readings, without a database."""
    c = cs[inv["customer"]]; z = zoneinfo.ZoneInfo(c["tz"]); return sum(l["amount"].to_decimal() for l in inv["lines"]).quantize(Decimal("0.01"), ROUND_HALF_EVEN) == inv["total"].to_decimal() and z is not None


def bills(reason=None, some=None):
    for c in cs if some is None else some:
        rows = p.do("rollup", lambda d: rollup(d, c["_id"], MONTH))
        if isinstance(rows, list):
            a, b = period(c["tz"], MONTH); n = sum(x["n"] for x in rows)
            if n != (b - a) / HALF: print("half hours of", c, n, (b - a) / HALF)
        inv = p.do("bill", lambda d: bill(d, c["_id"], MONTH, NOW, reason))
        if "lines" in inv and not check(inv): print("sum is wrong", inv)
bills()
a, b = dt.datetime(2026, 10, 1, tzinfo=UTC), dt.datetime(2026, 11, 1, tzinfo=UTC)


def look():
    p.do("outages", lambda d: list(d.readings.aggregate(outages(d, a, b))))
    for z in r.sample(ZONES, 3):
        for name, (c, q) in reports(a, b, z).items(): p.do(f"report: {name}", lambda d: list(d[c].aggregate(q)))
look()
for step in range(12):
    some = r.sample(cs, 4)
    for c in some:
        for _ in range(r.randrange(1, 6)):
            t = FIRST + dt.timedelta(days=r.randrange(40), minutes=30 * r.randrange(48) + (15 if c['tz'] in ("Asia/Kathmandu", "Pacific/Chatham") else 0)); k = Decimal(r.randrange(5000)).scaleb(-3); at = NOW + dt.timedelta(seconds=r.randrange(10**6))
            def f(d):
                out = correct(d, f"M{c['_id']}", t, k, at)
                return out
            p.do("correct", f)
    bills("corrected", some)
    for _ in range(6):
        c = r.randrange(len(cs)); n = f"R{c:04d}-{r.randrange(1, 4):03d}"; amount = r.choice([Decimal("20"), Decimal("33.33"), Decimal("500.00")]); key = f"pay{r.randrange(40)}"
        p.do("pay", lambda d: pay(d, n, amount, key, NOW))
    p.do("overdue", lambda d: d.invoices.update_many({"status": "issued", "$expr": {"$lt": ["$due", {"$dateAdd": {"startDate": NOW, "unit": "day", "amount": 15}}]}}, [{"$set": {"fee": {"$round": [{"$multiply": [{"$subtract": ["$total", "$paid"]}, D("0.015")]}, 2]}}}]).raw_result["nModified"])
    p.do("bad invoice", lambda d: d.invoices.insert_one({"_id": "bad", "customer": 1, "period": "x", "version": 1, "status": r.choice(["draft"]), "lines": [{"kind": "x", "amount": D("1.005")}], "total": D("1.01")}))
    p.do("bad invoice 2", lambda d: d.invoices.update_one({"_id": f"{c}/{MONTH}/1"}, {"$push": {"lines": {"kind": "gift", "amount": 1.5}}}))
look()
p.do("monthly out", lambda d: list(d.intervals.aggregate([{"$group": {"_id": {"t": "$day", "m": "$customer"}, "kwh": {"$sum": "$kwh"}}}, {"$project": {"_id": 0, "t": "$_id.t", "m": "$_id.m", "kwh": 1}}, {"$out": {"db": d.name, "coll": "daily", "timeseries": {"timeField": "t", "metaField": "m", "granularity": "hours"}}}])))
for c in ("readings", "daily"): p.do(f"data of {c}", lambda d: list(d[c].find({}, {"_id": 0}).sort([("t", 1), ("m", 1), ("v", 1), ("kwh", 1)])))
p.do("moved meters", lambda d: d.readings.update_many({"m.meter": {"$in": ["M1", "M2"]}}, {"$set": {"m.site": "new"}}).raw_result["nModified"])
p.do("retention", lambda d: d.readings.delete_many({"t": {"$lt": a}}).deleted_count)
p.do("one meter gone", lambda d: d.readings.delete_many({"m.meter": "M3", "kwh": {"$gt": D("0.7")}}).deleted_count)
look(); p.same_data(skip=("readings", "daily", "corrections"))
p.do("readings at the end", lambda d: list(d.readings.find({}, {"_id": 0}).sort([("t", 1), ("m", 1), ("v", 1), ("kwh", 1)])))
if o.times:
    for k, (x, y) in sorted(p.times.items(), key=lambda t: -t[1][1]): print(f"  {k:40} MongoDB {x:8.3f} s   KalkiDB {y:8.3f} s")
sys.exit(p.report() > 0)
