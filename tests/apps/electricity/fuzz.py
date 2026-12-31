"""Random reports, corrections and mass changes over readings (time series), a plain copy of them, and invoices with exact decimals.
usage: fuzz.py [--seed 1] [--seconds 60] [--only N] [--txn]"""
import argparse, decimal, random, sys
from base import *
ap = argparse.ArgumentParser(); ap.add_argument("--seed", type=int, default=1); ap.add_argument("--seconds", type=float, default=60); ap.add_argument("--only", type=int, default=-1); ap.add_argument("--txn", action="store_true"); ap.add_argument("--keep", help="a file for the full answers that differ"); o = ap.parse_args()
r = random.Random(o.seed); p = Pair(f"pfuzz{o.seed}"); Z = ["Europe/Berlin", "America/New_York", "Australia/Lord_Howe", "America/St_Johns", "Asia/Kathmandu", "Africa/Casablanca", "UTC", "+0530", "-03:30"]
B = dt.datetime(2026, 10, 23, tzinfo=UTC); N = 1500


def dec():
    x = r.random()
    if x < .6: return D(f"{r.randrange(-200, 4000)}E-3")
    if x < .75: return D(f"{r.randrange(100)}.{r.randrange(10):0<{r.randrange(1, 20)}}")
    if x < .85: return r.randrange(-3, 9)
    if x < .9: return Int64(r.randrange(-3, 9))
    if x < .95: return round(r.gauss(1, 2), 3)
    return r.choice([None, D("NaN"), D("Infinity"), D("-0"), D("0E+3"), D("1E-6100"), D("9.999999999999999999999999999999999E+6144"), D("1234567890.123456789012345678901234"), "n/a", 2**31 - 1, Int64(2**63 - 1), -0.0, 1e300])


def reading(i):
    t = B + dt.timedelta(minutes=30 * r.randrange(300)) if r.random() < .8 else B + dt.timedelta(milliseconds=r.randrange(6 * 86400000))
    d = {"_id": i, "t": t + dt.timedelta(milliseconds=i % 1000), "m": {"meter": f"M{r.randrange(8)}", "ch": r.choice(["import", "export"])}, "kwh": dec(), "q": r.choice("AAAESC"), "v": r.randrange(1, 4)}
    if r.random() < .1: d["m"] = r.choice([{"meter": "M1"}, {"ch": "import", "meter": "M1"}, {"meter": ["M1", "M2"], "ch": None}])
    if r.random() < .05: del d["m"]
    if r.random() < .1: del d["kwh"]
    if r.random() < .2: d["ph"] = [round(r.random() * 240, 1) for _ in range(3)]
    if r.random() < .1: d["ev"] = [{"c": r.randrange(5), "at": t} for _ in range(r.randrange(3))]
    return d


def invoice(i): return {"_id": i, "c": r.randrange(60), "p": f"2026-{r.randrange(1, 13):02d}", "st": r.choice(["draft", "issued", "paid", None]), "total": dec(), "lines": [{"k": r.choice(["energy", "tax", "standing", "feed"]), "kwh": dec(), "price": D(f"0.{r.randrange(10**4, 10**8)}"), "am": dec()} for _ in range(r.randrange(5))], "due": B + dt.timedelta(days=r.randrange(-90, 90)), "tz": r.choice(Z)}


rs = [reading(i) for i in range(N)]; iv = [invoice(i) for i in range(N)]


def setup(d):
    d.create_collection("ts", timeseries={"timeField": "t", "metaField": "m", "granularity": r2.choice(["seconds", "minutes", "hours"])}); d.ts.insert_many(rs); d.plain.insert_many(rs); d.inv.insert_many(iv)
    for c in (d.ts, d.plain): c.create_index([("m.meter", 1), ("t", -1)]); c.create_index([("t", 1), ("m.ch", 1)])
    d.plain.create_index([("kwh", 1), ("q", 1)]); d.plain.create_index([("q", 1)], partialFilterExpression={"v": {"$gte": 2}})
    d.inv.create_index([("c", 1), ("p", 1)]); d.inv.create_index([("lines.k", 1), ("lines.am", -1)]); d.inv.create_index([("total", -1)]); d.inv.create_index([("st", 1), ("due", 1)], partialFilterExpression={"st": {"$in": ["issued", "paid"]}})
r2 = random.Random(o.seed)
g = r2.choice(["seconds", "minutes", "hours"]); r2 = type("X", (), {"choice": staticmethod(lambda _: g)}); p.do("setup", setup)

def distinct_key(v):
    if isinstance(v, Decimal128): v = v.to_decimal()
    return ("n", 0, str(v)) if isinstance(v, (int, float, decimal.Decimal)) and v != v else ("a", decimal.Decimal(v), "") if isinstance(v, (int, float, decimal.Decimal)) else ("z", 0, repr(v))


UN = ["minute", "hour", "day", "week", "month"]
when = lambda: B + dt.timedelta(minutes=30 * r.randrange(-10, 310), milliseconds=r.choice([0, 0, r.randrange(1000)]))
tz = lambda: r.choice(Z)


def num(c, n=2):
    leaf = {"ts": ["$kwh", "$v", "$kwh"], "plain": ["$kwh", "$v", "$kwh"], "inv": ["$total", "$c", {"$first": "$lines.am"}, {"$sum": "$lines.am"}, {"$sum": "$lines.kwh"}]}[c]
    if n == 0 or r.random() < .25: return r.choice(leaf + [D("0.19"), D("1.0375"), 3, D("100")])
    e = lambda: num(c, n - 1)
    return r.choice([lambda: {"$add": [e(), e()]}, lambda: {"$subtract": [e(), e()]}, lambda: {"$multiply": [e(), e()]}, lambda: {"$round": [e(), r.randrange(-2, 5)]}, lambda: {"$trunc": [e(), r.randrange(-1, 4)]}, lambda: {"$abs": e()}, lambda: {"$ceil": e()}, lambda: {"$floor": e()},
        lambda: {"$max": [e(), e()]}, lambda: {"$min": [e(), e(), 100]}, lambda: {"$ifNull": [e(), D("0")]}, lambda: {"$cond": [{"$gt": [e(), 0]}, e(), {"$multiply": [e(), -1]}]}, lambda: {"$divide": [e(), r.choice([3, D("7"), D("0.07"), 1.5])]}, lambda: {"$mod": [e(), r.choice([7, D("0.3"), 2.5])]},
        lambda: {"$toDecimal": e()}, lambda: {"$convert": {"input": e(), "to": r.choice(["int", "long", "double", "decimal"]), "onError": D("-1"), "onNull": 0}}, lambda: {"$avg": [e(), e(), "$nope"]}, lambda: {"$sum": [e(), e()]},
        lambda: {"$reduce": {"input": {"$ifNull": ["$lines" if c == "inv" else "$ph", []]}, "initialValue": D("0"), "in": {"$add": ["$$value", "$$this.kwh" if c == "inv" else "$$this"]}}}])()


SAFE = {"ts": {"kwh": {"$type": "number"}}, "plain": {"kwh": {"$type": "number"}}, "inv": {"total": {"$type": "number"}, "lines.am": {"$not": {"$type": "string"}}, "lines.kwh": {"$not": {"$type": "string"}}}}


def cond(c):
    v = lambda: r.choice([dec(), dec(), D(f"{r.randrange(4000)}E-3")])
    rng = lambda f, x: {f: {r.choice(["$gt", "$gte", "$lt", "$lte", "$eq", "$ne"]): x()}}
    if c == "inv": l = [lambda: {"c": r.randrange(60)}, lambda: {"c": {"$in": [r.randrange(60) for _ in range(9)]}}, lambda: rng("total", v), lambda: rng("lines.am", v), lambda: {"lines": {"$elemMatch": {"k": r.choice(["tax", "energy"]), **rng("am", v)}}}, lambda: rng("due", when), lambda: {"st": r.choice(["issued", "paid", None, {"$in": ["paid", "issued"]}, {"$ne": "paid"}])},
        lambda: {"p": {"$gte": f"2026-{r.randrange(1, 13):02d}"}}, lambda: {"lines": {"$size": r.randrange(4)}}, lambda: {"$expr": {"$gt": ["$total", {"$sum": "$lines.am"}]}}, lambda: {"$expr": {"$eq": [{"$month": {"date": "$due", "timezone": "$tz"}}, r.randrange(8, 13)]}}, lambda: {"lines.0.k": "tax"}]
    else: l = [lambda: {"m.meter": f"M{r.randrange(9)}"}, lambda: {"m.meter": {"$in": ["M1", "M2", "M5"]}}, lambda: {"m.ch": r.choice(["import", "export", None])}, lambda: rng("t", when), lambda: {"t": {"$gte": when(), "$lt": when()}}, lambda: rng("kwh", v), lambda: {"q": r.choice(["A", {"$in": ["E", "S"]}, {"$ne": "A"}])}, lambda: {"v": {"$gte": 2}}, lambda: {"kwh": {"$exists": r.random() < .5}}, lambda: {"kwh": None},
        lambda: {"m": {"meter": "M3", "ch": "import"}}, lambda: {"m": None}, lambda: {"m.meter": {"$ne": "M1"}}, lambda: {"ph": {"$elemMatch": {"$gt": 200}}}, lambda: {"ph.1": {"$lt": 100}}, lambda: {"ev.c": r.randrange(5)}, lambda: {"$expr": {"$lt": [{"$hour": {"date": "$t", "timezone": tz()}}, 6]}}, lambda: {"$expr": {"$eq": ["$m.meter", "M4"]}}, lambda: {"kwh": {"$type": r.choice(["decimal", "double", "number", "string"])}}]
    one = lambda: r.choice(l)()
    x = r.random()
    if x < .1: return {}
    if x < .4: return one()
    if x < .75: return {"$and": [one() for _ in range(r.randrange(2, 4))]}
    if x < .9: return {"$or": [one(), one()]}
    return {r.choice(["$nor"]): [one(), one()]}


def key(c):
    if c == "inv": return r.choice(["$c", "$p", "$st", {"$month": {"date": "$due", "timezone": tz()}}, {"$dateTrunc": {"date": "$due", "unit": r.choice(UN), "timezone": tz(), "binSize": r.randrange(1, 4)}}, None, {"p": "$p", "s": "$st"}, {"$dateToString": {"date": "$due", "timezone": "$tz", "format": "%G-%V %z"}}])
    return r.choice(["$m.meter", "$m", "$m.ch", "$q", None, {"$dateTrunc": {"date": "$t", "unit": r.choice(UN), "timezone": tz(), "binSize": r.randrange(1, 9)}}, {"m": "$m.meter", "d": {"$dateToString": {"date": "$t", "timezone": tz(), "format": "%Y-%m-%d"}}}, {"$hour": {"date": "$t", "timezone": tz()}}, {"h": {"$dayOfWeek": {"date": "$t", "timezone": tz()}}, "q": "$q"}])


def acc(c, w=False):
    n = lambda: num(c, 1); s = {"t": 1, "_id": 1} if c != "inv" else {"due": -1, "_id": 1}
    return r.choice([lambda: {"$sum": n()}, lambda: {"$sum": n()}, lambda: {"$avg": n()}, lambda: {"$min": n()}, lambda: {"$max": n()}, lambda: {"$count": {}}, lambda: {"$top": {"sortBy": s, "output": ["$_id", n()]}}, lambda: {"$bottomN": {"n": 3, "sortBy": s, "output": n()}},
        lambda: {"$maxN": {"n": 2, "input": n()}}, lambda: {"$minN": {"n": 4, "input": n()}}, lambda: {"$median": {"input": n(), "method": "approximate"}}, lambda: {"$percentile": {"input": n(), "p": [.05, .5, .95], "method": "approximate"}}])()


def window(c):
    f = "t" if c != "inv" else "due"; pb = {"ts": ["$m.meter", "$m", "$q"], "plain": ["$m.meter", "$q"], "inv": ["$c", "$p", "$st"]}[c]; x = r.random(); out = {}
    if x < .45: by, w = {f: r.choice([1, -1]), "_id": 1}, {"documents": sorted([r.choice([-3, -1, 0, "unbounded"]), r.choice([0, 2, 5])], key=lambda v: -99 if v == "unbounded" else v)}
    elif x < .85: by, w = {f: 1}, {"range": [r.choice(["unbounded", -r.randrange(1, 40)]), r.choice([0, "current", r.randrange(9)])], "unit": r.choice(["minute", "hour", "day", "week", "month"])}
    else: by, w = {"v" if c != "inv" else "c": 1}, {"range": [-1, r.choice([0, 1])]}
    rg = "range" in w
    for i in range(r.randrange(1, 4)):
        a = acc(c, True)
        if rg and r.random() < .3: a = {r.choice(["$stdDevPop", "$stdDevSamp"]): num(c, 0)}
        if "unit" in w and r.random() < .25: a = {r.choice(["$integral", "$derivative"]): {"input": num(c, 0), "unit": r.choice(["hour", "minute", "day"])}}
        if not rg and r.random() < .3: out[f"w{i}"] = r.choice([{"$shift": {"output": num(c, 0), "by": r.choice([-1, -2, 1, 48]), "default": r.choice([None, 0])}}, {"$documentNumber": {}}, {"$expMovingAvg": {"input": num(c, 0), "alpha": .25}}, {"$locf": num(c, 0)}]); continue
        if rg and c != "inv" and r.random() < .1 and len(by) == 1 and f in by: out[f"w{i}"] = {"$linearFill": "$kwh"}; continue
        out[f"w{i}"] = {**a, "window": w}
    return {"$setWindowFields": {**({"partitionBy": r.choice(pb)} if r.random() < .8 else {}), "sortBy": by, "output": out}}


def report(c):
    q = [{"$match": SAFE[c]}] if r.random() < .8 else []
    if r.random() < .8: q.append({"$match": cond(c)})
    t = "t" if c != "inv" else "due"; k = r.random()
    if r.random() < .3: q.append({"$set": {"z": num(c)}})
    if r.random() < .15: q.append({"$sort": {t: r.choice([1, -1]), "_id": 1}}); q.append({"$limit": r.choice([1, 10, 400])})
    if k < .35: q.append({"$group": {"_id": key(c), **{f"a{i}": acc(c) for i in range(r.randrange(1, 4))}}}); q.append({"$sort": {"_id": 1}})
    elif k < .6:      # a sum that moves along loses its small digits once a huge number has gone through it, on both servers, so no huge ones here
        q.append({"$match": {f: {"$lt": 10**9} for f in (["total"] if c == "inv" else ["kwh"])}}); c == "inv" and q.append({"$match": {"lines.am": {"$not": {"$gt": 10**9}}, "lines.kwh": {"$not": {"$gt": 10**9}}}})
        q.append(window(c)); q += [{"$sort": {"_id": 1}}]
    elif k < .68: q += [{"$match": {"m.meter": {"$not": {"$type": "array"}}}}, {"$group": {"_id": {"m": "$m.meter" if c != "inv" else "$c", "t": {"$dateTrunc": {"date": f"${t}", "unit": "hour" if c != "inv" else "day", "binSize": r.choice([1, 3])}}}, "x": {"$sum": num(c, 1)}}}, {"$project": {"_id": 0, "m": "$_id.m", "t": "$_id.t", "x": 1}}, {"$densify": {"field": "t", "partitionByFields": ["m"], "range": {"step": r.choice([1, 3]), "unit": "hour" if c != "inv" else "week", "bounds": r.choice(["full", "partition", [B, B + dt.timedelta(days=2)]])}}}, {"$fill": {"partitionBy": "$m", "sortBy": {"t": 1}, "output": {"x": r.choice([{"method": "linear"}, {"method": "locf"}, {"value": D("0")}])}}}, {"$sort": {"m": 1, "t": 1, "x": 1}}]
    elif k < .75: q += [{"$bucketAuto": {"groupBy": num(c, 1), "buckets": r.randrange(1, 7), "output": {"n": {"$sum": 1}, "s": acc(c)}, **({"granularity": r.choice(["R5", "1-2-5", "E12", "POWERSOF2"])} if r.random() < .2 else {})}}]
    elif k < .82 and c == "inv": q += [{"$unwind": {"path": "$lines", "includeArrayIndex": "i", "preserveNullAndEmptyArrays": r.random() < .5}}, {"$group": {"_id": "$lines.k", "s": {"$sum": {"$multiply": ["$lines.kwh", "$lines.price"]}}, "a": {"$avg": "$lines.am"}, "n": {"$sum": "$i"}}}, {"$sort": {"_id": 1}}]
    elif k < .9: q += [{"$sort": {t: 1, "_id": 1}}, {"$limit": 30}, {"$lookup": {"from": r.choice(["inv", "ts", "plain"]), "let": {"v": "$v" if c != "inv" else "$c", "t": f"${t}"}, "as": "j", "pipeline": [{"$match": {"$expr": {"$and": [{"$lt": [{"$ifNull": ["$t", "$due"]}, "$$t"]}, {"$eq": [{"$ifNull": ["$v", "$c"]}, "$$v"]}]}}}, {"$group": {"_id": None, "n": {"$sum": 1}, "s": {"$sum": {"$ifNull": ["$kwh", "$total"]}}}}]}}]
    else: q += [{"$project": {"n": num(c), "k": key(c), "d": {"$dateDiff": {"startDate": f"${t}", "endDate": when(), "unit": r.choice(UN), "timezone": tz()}}}}, {"$sort": {"_id": 1}}]
    if r.random() < .1: q.append({"$count": "n"})
    return q


def change(c):
    global DESC
    DESC = ''
    if c == "ts":
        x = r.random()
        if x < .35: f = r.choice([cond(c), {"m.meter": f"M{r.randrange(8)}", "t": {"$gte": when(), "$lt": when()}}, {"t": when()}]); g = {"$and": [f, {"_id": {"$mod": [7, r3]}}]}; DESC = str(g); return lambda s, d: [sorted(x["_id"] for x in d.ts.find(g)), d.ts.delete_many(g, session=s).deleted_count]
        if x < .55: f = r.choice([{"m.meter": f"M{r.randrange(8)}"}, {"m.ch": "import", "m.meter": "M2"}, {"m": {"$exists": False}}]); u = r.choice([{"$set": {"m.site": r.randrange(3)}}, {"$unset": {"m.site": ""}}, {"$rename": {"m.site": "m.place"}}, {"$set": {"m.ch": "export"}}, {"$inc": {"m.n": 1}}]); return lambda s, d: d.ts.update_many(f, u, session=s).raw_result["n"]
        new = [reading(10**6 + r.randrange(10**8)) for _ in range(r.randrange(1, 20))]; return lambda s, d: len(d.ts.insert_many(new).inserted_ids)
    f = cond(c); fld = "kwh" if c == "plain" else "total"; n = num(c)
    u = r.choice([{"$inc": {fld: r.choice([D("0.001"), 1, D("-3.50"), 0.1])}}, {"$mul": {fld: r.choice([D("1.19"), 2, D("0.333333333333333333")])}}, {"$min": {fld: dec()}}, {"$max": {fld: dec()}}, [{"$set": {fld: {"$ifNull": [n, 0]}, "hist": {"$slice": [{"$concatArrays": [{"$ifNull": ["$hist", []]}, [f"${fld}"]]}, -3]}}}], {"$set": {"q": "C"}, "$inc": {"v": 1}},
        *([{"$inc": {"lines.$[l].am": D("0.01")}}, {"$mul": {"lines.$[].price": D("1.02")}}, {"$push": {"lines": {"$each": [{"k": "tax", "kwh": dec(), "price": D("0.1"), "am": dec()}], "$sort": {"am": -1}, "$slice": 5}}}, {"$pull": {"lines": {"am": {"$lt": dec()}}}}] if c == "inv" else [])])
    af = {"array_filters": [{"l.k": "tax"}]} if "$[l]" in str(u) else {}
    lim = {"$and": [f, {"_id": {"$mod": [3, r.randrange(3)]}}, SAFE[c]]}
    DESC = f"{lim} {u}"
    if r.random() < .3: DESC = "one " + DESC; srt = [(r.choice(["_id", "t" if c == "plain" else "due"]), 1), ("_id", 1)][-1:]; return lambda s, d: d[c].find_one_and_update(lim, u, sort=srt, return_document=True, session=s, **af)
    return lambda s, d: (lambda x: [x["n"], x["nModified"]])(d[c].update_many(lim, u, session=s, **af).raw_result)


odd = 0      # times that MongoDB deleted more readings than the same filter finds
end = time.time() + o.seconds; i = 0
while time.time() < end:
    i += 1; r = random.Random(o.seed * 10**6 + i); c = r.choice(["ts", "ts", "plain", "inv"]); x = r.random(); r3 = r.randrange(7)
    if x < .15 and c == "ts" and o.txn: c = "plain"
    if x < .15:
        f = change(c); what = f"{i} change {c} {DESC}"
        def go(d):
            if not o.txn: return f(None, d)
            with d.client.start_session() as s, s.start_transaction(): return [f(s, d), list(d[c].find({}, session=s).sort("_id", 1))]
    elif x < .35:
        q, srt, lim = cond(c), r.choice([[("_id", 1)], [("t" if c != "inv" else "due", r.choice([1, -1])), ("_id", 1)], [("kwh" if c != "inv" else "total", 1), ("_id", -1)]]), r.choice([0, 0, 5, 50]); pr = r.choice([None, {"kwh": 1, "total": 1}, {"m": 0}, {"x": num(c)}]); what = f"{i} find {c} {q} {srt} {lim} {pr}"
        go = lambda d: list(d[c].find(q, pr).sort(srt).limit(lim))
    elif x < .4: q, f = cond(c), r.choice(["m.meter", "q", "kwh", "m", "t"] if c != "inv" else ["c", "st", "lines.k", "total", "p"]); what = f"{i} distinct {c} {f} {q}"; go = lambda d: sorted(d[c].distinct(f, q), key=distinct_key)
    elif x < .45: q = cond(c); what = f"{i} count {c} {q}"; go = lambda d: [d[c].count_documents(q), d.command("count", c, query=q)["n"]]
    else:
        q = report(c); what = f"{i} report {c} {q}"
        def go(d):
            if not o.txn or c == "ts" and "$lookup" in str(q): return list(d[c].aggregate(q))
            with d.client.start_session(snapshot=True) as s: return list(d[c].aggregate(q, session=s))
    if o.only in (-1, i) or "change" in what: got = p.do(what, go)
    if x < .15 and not o.txn:
        n = len(p.found); failed = isinstance(got, dict)      # how far a change got before its error is up to the order of reading
        if isinstance(got, list) and got and isinstance(got[0], list) and len(got[0]) != got[1] and p.found[-1:] and p.found[-1][2][1][1] == len(got[0]) == len(p.found[-1][2][1][0]): p.found.pop(); odd += 1; failed = True; kept = p.found; p.found = []
        if failed: p.found, kept = [], p.found
        p.do(f"  what {what} left in {c}", lambda d: list(d[c].find().sort("_id", 1)))
        if failed: broken = bool(p.found); p.found = kept
        if len(p.found) > n or failed and broken or i % 700 == 0:      # begin anew, so that one difference is told once
            for d in p.dbs: d.client.drop_database(d.name); setup(d)
print('MongoDB deleted more than it found', odd, 'times')
if o.keep:
    import pickle; pickle.dump(p.found, open(o.keep, "wb"))
sys.exit(p.report(25) > 0)
