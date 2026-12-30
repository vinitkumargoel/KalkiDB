"""An electricity supplier: meters, half-hourly readings, tariffs, bills, corrections and outages. It gets a database and does not know which server it is.
Times are stored in UTC. A day, a month and a price band are those of the customer's own time zone."""
import datetime as dt, decimal, random, zoneinfo
import pymongo
from bson import Decimal128, Int64
from pymongo import DeleteMany, InsertOne, UpdateOne

UTC = dt.timezone.utc
D = lambda x: Decimal128(str(x))
ZONES = ["Europe/Berlin", "America/New_York", "Australia/Lord_Howe", "America/St_Johns", "Asia/Kathmandu", "Africa/Casablanca", "America/Santiago", "Pacific/Chatham"]
HALF = dt.timedelta(minutes=30)
ZERO = D(0)


# ---- what is there at the start

def schema(db):
    db.create_collection("readings", timeseries={"timeField": "t", "metaField": "m", "granularity": "minutes"})
    db.readings.create_index([("m.meter", 1), ("m.ch", 1), ("t", 1)])
    db.create_collection("intervals", clusteredIndex={"key": {"_id": 1}, "unique": True})
    db.intervals.create_index([("customer", 1), ("day", 1)])
    db.create_collection("invoices", validator={"$and": [
        {"$jsonSchema": {"bsonType": "object", "title": "invoice", "required": ["customer", "period", "version", "status", "total", "lines"], "properties": {
            "total": {"bsonType": "decimal"}, "status": {"enum": ["draft", "issued", "paid", "cancelled"]}, "version": {"bsonType": "int", "minimum": 1},
            "lines": {"bsonType": "array", "minItems": 1, "items": {"bsonType": "object", "required": ["kind", "amount"], "properties": {"amount": {"bsonType": "decimal"}}}}}}},
        {"$expr": {"$eq": ["$total", {"$round": [{"$sum": "$lines.amount"}, 2]}]}}]})
    db.invoices.create_indexes([pymongo.IndexModel([("customer", 1), ("period", 1), ("version", 1)], unique=True),
        pymongo.IndexModel([("customer", 1), ("period", 1)], unique=True, name="one_current", partialFilterExpression={"status": {"$in": ["draft", "issued", "paid"]}}),
        pymongo.IndexModel([("number", 1)], unique=True, sparse=True), pymongo.IndexModel([("status", 1), ("due", 1)]), pymongo.IndexModel([("lines.kind", 1), ("total", -1)])])
    db.tariffs.create_index([("code", 1), ("from", -1)], unique=True)
    db.contracts.create_index([("customer", 1), ("from", 1)])
    db.ledger.create_index([("customer", 1), ("at", 1)]); db.ledger.create_index([("ref", 1), ("account", 1)], unique=True)
    db.meters.create_index([("customer", 1)]); db.meters.create_index([("serial", 1)], unique=True, collation={"locale": "en", "strength": 2})
    db.grid.create_index("parent")
    db.create_collection("current_invoices", viewOn="invoices", pipeline=[{"$match": {"status": {"$ne": "cancelled"}}}, {"$set": {"net": {"$subtract": ["$total", {"$ifNull": ["$paid", ZERO]}]}}}, {"$unset": "lines"}])


def tariffs():
    """Two codes with three versions each. Night and peak bands are in minutes of the local day, tiers in kWh a month."""
    out = []
    for code, base in (("HOME", "0.2871"), ("SOLAR", "0.3015")):
        for n, (day, up) in enumerate(((dt.datetime(2025, 1, 1), "1"), (dt.datetime(2026, 10, 1), "1.0375"), (dt.datetime(2026, 10, 19), "1.0912345"))):
            p = decimal.Decimal(base) * decimal.Decimal(up)
            out.append({"_id": f"{code}-{n + 1}", "code": code, "version": n + 1, "from": day, "standing": D(decimal.Decimal("0.4137") + n * decimal.Decimal("0.01")), "feedIn": D("0.0811") if code == "SOLAR" else ZERO,
                "vat": [D("0.19"), D("0.07"), D("0.2")][n % 3], "bands": [{"name": "night", "from": 0, "to": 360, "x": D("0.65")}, {"name": "day", "from": 360, "to": 1020, "x": D(1)}, {"name": "peak", "from": 1020, "to": 1260, "x": D("1.425")}, {"name": "day", "from": 1260, "to": 1440, "x": D(1)}],
                "tiers": [{"upTo": D(100), "price": D(p)}, {"upTo": D(250), "price": D(p * decimal.Decimal("1.1"))}, {"upTo": None, "price": D(p * decimal.Decimal("1.3"))}]})
    return out


def customers(r, n):
    cs, ms, ks, grid = [], [], [], [{"_id": "S0", "kind": "substation"}]
    grid += [{"_id": f"F{i}", "kind": "feeder", "parent": "S0"} for i in range(3)] + [{"_id": f"T{i}", "kind": "transformer", "parent": f"F{i % 3}"} for i in range(9)]
    for i in range(n):
        solar = r.random() < .4; z = ZONES[i % len(ZONES)]
        cs.append({"_id": i, "name": f"Customer {i}", "tz": z, "solar": solar, "region": r.choice(["north", "south", "Süd", "éast"]), "credit": ZERO, "seq": 0})
        ms.append({"_id": f"M{i}", "customer": i, "serial": f"sn-{i:05x}", "node": f"T{r.randrange(9)}", "installed": dt.datetime(2026, 9, 28, tzinfo=UTC)})
        ks.append({"_id": i * 10, "customer": i, "code": "SOLAR" if solar else "HOME", "from": dt.datetime(2025, 1, 1)})
        if r.random() < .3: ks.append({"_id": i * 10 + 1, "customer": i, "code": "HOME", "from": dt.datetime(2026, 10, r.randrange(2, 28))})
    grid += [{"_id": m["_id"], "kind": "meter", "parent": m["node"]} for m in ms]
    return cs, ms, ks, grid


def readings(r, meters, solar, first, days):
    """Half-hourly energy, with holes, late ones, ones sent twice and outages. Whole numbers and decimals are mixed, as real meters do."""
    quarter = {i: dt.timedelta(minutes=15) for i, z in enumerate(ZONES) if z in ("Asia/Kathmandu", "Pacific/Chatham")}      # their days begin at a quarter past or to
    out = []; down = {f"T{r.randrange(9)}": (first + dt.timedelta(days=r.randrange(1, days - 1), minutes=30 * r.randrange(48)), r.randrange(3, 30)) for _ in range(3)}
    for m in meters:
        t = first + quarter.get(m["customer"] % len(ZONES), HALF * 0); hole = 0; cut = down.get(m["node"])
        while t < first + dt.timedelta(days=days):
            if hole: hole -= 1
            elif r.random() < .004: hole = r.randrange(1, 9)
            elif cut and cut[0] <= t < cut[0] + cut[1] * HALF: pass
            else:
                kwh = D(decimal.Decimal(r.randrange(2, 1400)).scaleb(-3)); q = "A" if r.random() > .02 else "S"
                out.append({"t": t, "m": {"meter": m["_id"], "ch": "import"}, "kwh": kwh, "q": q, "v": 1})
                if m["customer"] in solar and 8 <= t.hour <= 17: out.append({"t": t, "m": {"meter": m["_id"], "ch": "export"}, "kwh": D(decimal.Decimal(r.randrange(0, 900)).scaleb(-3)), "q": "A", "v": 1})
                if r.random() < .01: out.append({**out[-1], "v": 2, "kwh": D("0.5")})
            t += HALF
    for i in range(0, len(out) - 50, 50):
        if r.random() < .3: j = r.randrange(len(out)); out[i], out[j] = out[j], out[i]
    return out


# ---- from readings to intervals

def period(tz, month):
    z = zoneinfo.ZoneInfo(tz); y, m = map(int, month.split("-"))
    return dt.datetime(y, m, 1, tzinfo=z).astimezone(UTC), dt.datetime(y + m // 12, m % 12 + 1, 1, tzinfo=z).astimezone(UTC)


def rollup(db, customer, month):
    """The newest version of each reading, holes filled by a straight line and marked E, each priced band and local day of its own. Goes into intervals."""
    c = db.customers.find_one({"_id": customer}); a, b = period(c["tz"], month); meters = [m["_id"] for m in db.meters.find({"customer": customer}).sort("_id", 1)]
    db.intervals.delete_many({"customer": customer, "month": month})
    db.readings.aggregate([
        {"$match": {"m.meter": {"$in": meters}, "m.ch": "import", "t": {"$gte": a, "$lt": b}}},
        {"$group": {"_id": {"meter": "$m.meter", "t": "$t"}, "r": {"$top": {"sortBy": {"v": -1, "kwh": 1}, "output": {"kwh": "$kwh", "q": "$q"}}}}},
        {"$project": {"_id": 0, "meter": "$_id.meter", "t": "$_id.t", "kwh": "$r.kwh", "q": "$r.q"}},
        {"$densify": {"field": "t", "partitionByFields": ["meter"], "range": {"step": 30, "unit": "minute", "bounds": [a, b]}}},
        {"$fill": {"partitionByFields": ["meter"], "sortBy": {"t": 1}, "output": {"kwh": {"method": "linear"}, "q": {"value": "E"}}}},
        {"$set": {"p": {"$dateToParts": {"date": "$t", "timezone": c["tz"]}}, "kwh": {"$round": [{"$ifNull": ["$kwh", D("0.25")]}, 3]}}},
        {"$group": {"_id": {"c": {"$literal": customer}, "day": {"$dateToString": {"date": "$t", "timezone": c["tz"], "format": "%Y-%m-%d"}},
                            "band": {"$let": {"vars": {"m": {"$add": [{"$multiply": ["$p.hour", 60]}, "$p.minute"]}}, "in": {"$switch": {"branches": [{"case": {"$lt": ["$$m", 360]}, "then": "night"}, {"case": {"$and": [{"$gte": ["$$m", 1020]}, {"$lt": ["$$m", 1260]}]}, "then": "peak"}], "default": "day"}}}}},
                    "kwh": {"$sum": "$kwh"}, "n": {"$sum": 1}, "estimated": {"$sum": {"$cond": [{"$eq": ["$q", "E"]}, 1, 0]}}, "first": {"$min": "$t"}, "last": {"$max": "$t"}}},
        {"$set": {"customer": {"$literal": customer}, "month": month, "day": {"$dateFromString": {"dateString": "$_id.day", "timezone": c["tz"]}}}},
        {"$merge": {"into": "intervals", "on": "_id", "whenMatched": "replace"}}])
    return list(db.intervals.find({"customer": customer, "month": month}).sort("_id", 1))


# ---- bills

def bill_lines(customer, month):
    """The bill of one month as one pipeline: the contract and tariff in force on each day, bands, tiers that a month fills up and that start anew with
    another tariff in proportion to its days, feed-in, standing charge, tax."""
    round2 = lambda x: {"$round": [x, 2]}
    return [
        {"$match": {"customer": customer, "month": month}},
        {"$set": {"local": {"$dateFromString": {"dateString": "$_id.day", "format": "%Y-%m-%d"}}}},
        {"$lookup": {"from": "contracts", "let": {"c": "$customer", "d": "$local"}, "as": "contract", "pipeline": [
            {"$match": {"$expr": {"$and": [{"$eq": ["$customer", "$$c"]}, {"$lte": ["$from", "$$d"]}]}}}, {"$sort": {"from": -1}}, {"$limit": 1}]}},
        {"$lookup": {"from": "tariffs", "localField": "contract.code", "foreignField": "code", "let": {"d": "$local"}, "as": "tariff", "pipeline": [
            {"$match": {"$expr": {"$lte": ["$from", "$$d"]}}}, {"$sort": {"from": -1}}, {"$limit": 1}]}},
        {"$unwind": "$tariff"},
        {"$set": {"weighted": {"$multiply": ["$kwh", {"$first": {"$map": {"input": {"$filter": {"input": "$tariff.bands", "as": "b", "cond": {"$eq": ["$$b.name", "$_id.band"]}}}, "as": "b", "in": "$$b.x"}}}]}}},
        {"$group": {"_id": "$tariff._id", "tariff": {"$first": "$tariff"}, "kwh": {"$sum": "$kwh"}, "weighted": {"$sum": "$weighted"}, "days": {"$addToSet": "$_id.day"}, "estimated": {"$sum": "$estimated"},
                    "bands": {"$push": {"k": "$_id.band", "v": "$kwh"}}}},
        {"$sort": {"_id": 1}},
        {"$set": {"share": {"$divide": [{"$toDecimal": {"$size": "$days"}}, {"$dayOfMonth": {"$dateSubtract": {"startDate": {"$dateAdd": {"startDate": {"$dateFromString": {"dateString": month + "-01"}}, "unit": "month", "amount": 1}}, "unit": "day", "amount": 1}}}]},
                  "factor": {"$cond": [{"$eq": ["$kwh", ZERO]}, D(1), {"$divide": ["$weighted", "$kwh"]}]}}},
        {"$set": {"tiers": {"$reduce": {"input": "$tariff.tiers", "initialValue": {"left": "$kwh", "from": ZERO, "out": []}, "in": {"$let": {
            "vars": {"take": {"$cond": [{"$eq": ["$$this.upTo", None]}, "$$value.left", {"$min": ["$$value.left", {"$multiply": [{"$subtract": ["$$this.upTo", "$$value.from"]}, "$share"]}]}]}},
            "in": {"left": {"$subtract": ["$$value.left", "$$take"]}, "from": {"$ifNull": ["$$this.upTo", "$$value.from"]}, "out": {"$concatArrays": ["$$value.out", {"$cond": [{"$gt": ["$$take", 0]}, [
                {"kind": "energy", "tariff": "$_id", "kwh": "$$take", "price": "$$this.price", "amount": round2({"$multiply": ["$$take", "$$this.price", "$factor"]})}], []]}]}}}}}}}},
        {"$set": {"lines": {"$concatArrays": ["$tiers.out", [{"kind": "standing", "tariff": "$_id", "days": {"$size": "$days"}, "amount": round2({"$multiply": [{"$size": "$days"}, "$tariff.standing"]})}]]}}},
        {"$set": {"lines": {"$concatArrays": ["$lines", [{"kind": "tax", "tariff": "$_id", "rate": "$tariff.vat", "amount": round2({"$multiply": [{"$sum": "$lines.amount"}, "$tariff.vat"]})}]]},
                  "bands": {"$arrayToObject": {"$map": {"input": ["night", "day", "peak"], "as": "b", "in": {"k": "$$b", "v": {"$sum": {"$map": {"input": {"$filter": {"input": "$bands", "as": "x", "cond": {"$eq": ["$$x.k", "$$b"]}}}, "as": "x", "in": "$$x.v"}}}}}}}}},
        {"$group": {"_id": None, "lines": {"$concatArrays": "$lines"}, "kwh": {"$sum": "$kwh"}, "estimated": {"$sum": "$estimated"}, "bands": {"$push": {"tariff": "$_id", "kwh": "$bands"}}}},
    ]


def feed_in(db, customer, month, session=None):
    c = db.customers.find_one({"_id": customer}, session=session); a, b = period(c["tz"], month); meters = [m["_id"] for m in db.meters.find({"customer": customer}, session=session)]
    return list(db.readings.aggregate([
        {"$match": {"m.meter": {"$in": meters}, "m.ch": "export", "t": {"$gte": a, "$lt": b}}},
        {"$group": {"_id": {"meter": "$m.meter", "t": "$t"}, "kwh": {"$max": "$kwh"}}},
        {"$group": {"_id": {"$dateTrunc": {"date": "$_id.t", "unit": "day", "timezone": c["tz"]}}, "kwh": {"$sum": "$kwh"}}},
        {"$lookup": {"from": "tariffs", "let": {"d": "$_id"}, "as": "t", "pipeline": [{"$match": {"code": "SOLAR", "$expr": {"$lte": ["$from", "$$d"]}}}, {"$sort": {"from": -1}}, {"$limit": 1}, {"$project": {"_id": 0, "feedIn": 1}}]}},
        {"$group": {"_id": None, "kwh": {"$sum": "$kwh"}, "amount": {"$sum": {"$multiply": ["$kwh", {"$first": "$t.feedIn"}]}}, "days": {"$sum": 1}}},
        {"$set": {"amount": {"$round": ["$amount", 2]}}}], session=session))


def bill(db, customer, month, now, reason=None):
    """Bills or bills again in one transaction: cancels the current invoice, writes the next version, books both, and carries credit over."""
    def work(s):
        lines = list(db.intervals.aggregate(bill_lines(customer, month), session=s))
        if not lines: return {"nothing": customer}
        x = lines[0]; made = feed_in(db, customer, month, s)
        ls = x["lines"] + ([{"kind": "feed-in", "kwh": made[0]["kwh"], "amount": Decimal128(-made[0]["amount"].to_decimal())}] if made else [])
        old = db.invoices.find_one_and_update({"customer": customer, "period": month, "status": {"$ne": "cancelled"}}, {"$set": {"status": "cancelled", "cancelled": now, "reason": reason}}, session=s)
        total = sum(l["amount"].to_decimal() for l in ls)
        if old:
            db.ledger.insert_one({"_id": f"{old['number']}x", "customer": customer, "account": "receivable", "ref": old["number"] + "x", "at": now, "amount": Decimal128(-old["total"].to_decimal())}, session=s)
        c = db.customers.find_one_and_update({"_id": customer}, [{"$set": {"seq": {"$add": ["$seq", 1]}, "credit": {"$add": ["$credit", {"$cond": [{"$lt": [D(total), 0]}, {"$abs": D(total)}, ZERO]}]}}}], return_document=True, session=s)
        inv = {"_id": f"{customer}/{month}/{old['version'] + 1 if old else 1}", "customer": customer, "period": month, "version": old["version"] + 1 if old else 1, "status": "draft", "number": f"R{customer:04d}-{c['seq']:03d}",
               "due": now + dt.timedelta(days=14), "lines": ls, "total": D(round(total, 2)), "kwh": x["kwh"], "bands": x["bands"], "estimated": x["estimated"], "paid": ZERO}
        db.invoices.insert_one(inv, session=s)
        db.ledger.insert_one({"_id": inv["number"], "customer": customer, "account": "receivable", "ref": inv["number"], "at": now, "amount": inv["total"]}, session=s)
        return inv
    with db.client.start_session() as s: return s.with_transaction(work)


def pay(db, number, amount, key, now):
    def work(s):
        db.ledger.insert_one({"_id": key, "customer": None, "account": "bank", "ref": key, "at": now, "amount": Decimal128(-amount)}, session=s)
        inv = db.invoices.find_one_and_update({"number": number, "status": {"$in": ["issued", "draft"]}}, [{"$set": {"paid": {"$add": ["$paid", D(amount)]}}}, {"$set": {"status": {"$cond": [{"$gte": ["$paid", "$total"]}, "paid", "issued"]}}}], return_document=True, projection={"lines": 0}, session=s)
        db.ledger.update_one({"_id": key}, {"$set": {"customer": inv and inv["customer"]}}, session=s)
        return inv
    try:
        with db.client.start_session() as s: return s.with_transaction(work)
    except pymongo.errors.DuplicateKeyError as e: return {"again": e.details["keyValue"]}


def correct(db, meter, t, kwh, now):
    """A true reading in the place of an estimate. Readings can't be changed, so it is taken out and put in again with the next version."""
    old = list(db.readings.find({"m.meter": meter, "m.ch": "import", "t": t}, {"_id": 0}).sort("v", -1))
    n = db.readings.delete_many({"m": {"meter": meter, "ch": "import"}, "t": t}).deleted_count
    db.readings.insert_one({"t": t, "m": {"meter": meter, "ch": "import"}, "kwh": D(kwh), "q": "C", "v": old[0]["v"] + 1 if old else 1})
    db.corrections.insert_one({"_id": f"{meter}@{t.isoformat()}@{now.isoformat()}", "meter": meter, "t": t, "was": old, "kwh": D(kwh), "at": now})
    return {"old": old, "deleted": n}


# ---- outages and reports

def outages(db, a, b, least=90):
    """Holes of an hour and a half or more, joined where they overlap on the same transformer."""
    return [
        {"$match": {"m.ch": "import", "t": {"$gte": a, "$lt": b}}},
        {"$setWindowFields": {"partitionBy": "$m.meter", "sortBy": {"t": 1}, "output": {"before": {"$shift": {"output": "$t", "by": -1}}, "usual": {"$avg": "$kwh", "window": {"range": [-1, 0], "unit": "day"}}}}},
        {"$match": {"$expr": {"$gt": [{"$dateDiff": {"startDate": "$before", "endDate": "$t", "unit": "minute"}}, least]}, "before": {"$ne": None}}},
        {"$lookup": {"from": "meters", "localField": "m.meter", "foreignField": "_id", "as": "meter"}},
        {"$graphLookup": {"from": "grid", "startWith": {"$first": "$meter.node"}, "connectFromField": "parent", "connectToField": "_id", "as": "path", "depthField": "up"}},
        {"$set": {"node": {"$first": "$meter.node"}, "path": {"$map": {"input": {"$sortArray": {"input": "$path", "sortBy": {"up": 1}}}, "as": "p", "in": "$$p._id"}}, "lost": {"$round": [{"$multiply": ["$usual", {"$divide": [{"$subtract": ["$t", "$before"]}, 1800000]}]}, 3]}}},
        {"$group": {"_id": {"node": "$node", "began": {"$dateTrunc": {"date": "$before", "unit": "hour", "binSize": 2}}}, "path": {"$first": "$path"}, "meters": {"$addToSet": "$m.meter"}, "began": {"$min": "$before"}, "ended": {"$max": "$t"}, "lost": {"$sum": "$lost"}}},
        {"$set": {"meters": {"$sortArray": {"input": "$meters", "sortBy": 1}}, "minutes": {"$dateDiff": {"startDate": "$began", "endDate": "$ended", "unit": "minute"}}}},
        {"$sort": {"lost": -1, "_id": 1}}]


def reports(a, b, z):
    day = {"$dateTrunc": {"date": "$t", "unit": "day", "timezone": z}}
    imp = {"$match": {"m.ch": "import", "t": {"$gte": a, "$lt": b}}}
    return {
        "load curve": ("readings", [imp, {"$group": {"_id": {"$dateToString": {"date": "$t", "timezone": z, "format": "%u %H:%M %z"}}, "kwh": {"$sum": "$kwh"}, "avg": {"$avg": "$kwh"}, "sd": {"$stdDevPop": "$kwh"}, "n": {"$count": {}}}}, {"$sort": {"_id": 1}}]),
        "length of days": ("readings", [imp, {"$group": {"_id": {"m": "$m.meter", "d": day}, "n": {"$addToSet": "$t"}}}, {"$group": {"_id": {"d": "$_id.d", "n": {"$size": "$n"}}, "meters": {"$sum": 1}}}, {"$sort": {"_id.d": 1, "_id.n": 1}}]),
        "peak half hour of each day": ("readings", [imp, {"$group": {"_id": "$t", "kwh": {"$sum": "$kwh"}}}, {"$group": {"_id": {"$dateTrunc": {"date": "$_id", "unit": "day", "timezone": z}}, "peak": {"$top": {"sortBy": {"kwh": -1, "_id": 1}, "output": {"t": "$_id", "kwh": "$kwh"}}}, "low": {"$bottomN": {"n": 2, "sortBy": {"kwh": -1, "_id": 1}, "output": "$kwh"}}}}, {"$sort": {"_id": 1}}]),
        "week over week": ("readings", [imp, {"$group": {"_id": {"$dateTrunc": {"date": "$t", "unit": "week", "timezone": z, "startOfWeek": "monday"}}, "kwh": {"$sum": "$kwh"}}}, {"$setWindowFields": {"sortBy": {"_id": 1}, "output": {"last": {"$shift": {"output": "$kwh", "by": -1}}, "sofar": {"$sum": "$kwh", "window": {"documents": ["unbounded", "current"]}}}}}, {"$set": {"change": {"$divide": [{"$subtract": ["$kwh", "$last"]}, "$last"]}}}]),
        "rolling day by meter": ("readings", [imp, {"$match": {"v": 1}}, {"$setWindowFields": {"partitionBy": "$m.meter", "sortBy": {"t": 1}, "output": {"day": {"$sum": "$kwh", "window": {"range": [-1410, 0], "unit": "minute"}}, "e": {"$expMovingAvg": {"input": "$kwh", "N": 48}}, "i": {"$integral": {"input": "$kwh", "unit": "hour"}, "window": {"range": [-6, 0], "unit": "hour"}}}}}, {"$group": {"_id": "$m.meter", "most": {"$max": "$day"}, "e": {"$last": "$e"}, "i": {"$max": "$i"}}}, {"$sort": {"_id": 1}}]),
        "net of the sun": ("readings", [{"$match": {"t": {"$gte": a, "$lt": b}}}, {"$group": {"_id": {"m": "$m.meter", "h": {"$hour": {"date": "$t", "timezone": z}}}, "net": {"$sum": {"$cond": [{"$eq": ["$m.ch", "export"]}, {"$multiply": ["$kwh", -1]}, "$kwh"]}}}}, {"$group": {"_id": "$_id.m", "h": {"$push": {"k": {"$toString": "$_id.h"}, "v": "$net"}}}}, {"$set": {"h": {"$arrayToObject": {"$sortArray": {"input": "$h", "sortBy": {"k": 1}}}}}}, {"$sort": {"_id": 1}}]),
        "money": ("invoices", [{"$facet": {"kinds": [{"$unwind": "$lines"}, {"$group": {"_id": {"s": "$status", "k": "$lines.kind"}, "sum": {"$sum": "$lines.amount"}, "n": {"$sum": 1}, "avg": {"$avg": "$lines.amount"}}}, {"$sort": {"_id": 1}}],
            "sizes": [{"$sort": {"total": 1, "_id": 1}}, {"$bucketAuto": {"groupBy": "$total", "buckets": 5, "output": {"n": {"$sum": 1}, "sum": {"$sum": "$total"}}}}], "bands": [{"$bucket": {"groupBy": "$total", "boundaries": [D(-1000), ZERO, D(50), D(150), D(1000000)], "default": "other", "output": {"ids": {"$push": "$_id"}}}}, {"$set": {"ids": {"$sortArray": {"input": "$ids", "sortBy": 1}}}}],
            "spread": [{"$group": {"_id": None, "p": {"$percentile": {"input": "$total", "p": [.1, .5, .9], "method": "approximate"}}, "m": {"$median": {"input": "$kwh", "method": "approximate"}}}}]}}]),
        "aged": ("current_invoices", [{"$lookup": {"from": "customers", "localField": "customer", "foreignField": "_id", "as": "c", "pipeline": [{"$project": {"region": 1, "tz": 1}}]}}, {"$unwind": "$c"}, {"$group": {"_id": "$c.region", "net": {"$sum": "$net"}, "worst": {"$maxN": {"input": {"net": "$net", "id": "$_id"}, "n": 3}}}}, {"$sort": {"_id": 1}}]),
        "books": ("ledger", [{"$group": {"_id": "$customer", "balance": {"$sum": "$amount"}, "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}, {"$setWindowFields": {"sortBy": {"balance": -1}, "output": {"rank": {"$denseRank": {}}, "share": {"$minMaxScaler": {"input": "$balance"}}}}}, {"$sort": {"_id": 1}}]),
    }
