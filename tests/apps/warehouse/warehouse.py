"""An analytics warehouse: staging, slowly changing dimensions, facts, roll-ups, views on views, reports.
Nothing here knows which server it talks to. All data comes from a seed, so two servers get the same."""
import datetime as dt, random
from bson import Decimal128, Int64
from bson.codec_options import CodecOptions
from pymongo import ASCENDING as A, DESCENDING as D

UTC = dt.timezone.utc
DAY0 = dt.datetime(2025, 1, 1, tzinfo=UTC)
FOREVER = dt.datetime(9999, 12, 31, tzinfo=UTC)
day = lambda n: DAY0 + dt.timedelta(days=n)
REGIONS = {"EU": ["DE", "FR", "ES"], "NA": ["US", "CA"], "APAC": ["IN", "JP", "AU"]}
TIERS = ["bronze", "silver", "gold", "platinum"]
STEPS = ["visit", "search", "view", "cart", "checkout", "purchase"]


class Source:
    """The systems that the warehouse is loaded from."""
    def __init__(self, seed=1, customers=400, products=120, stores=12):
        self.r = random.Random(seed); self.nc, self.np, self.ns = customers, products, stores
        self.order = self.event = 0
        self.cust = {}; self.prod = {}

    def customer(self, k):
        r = self.r; reg = r.choice(list(REGIONS))
        return {"ck": k, "name": f"Customer {k}", "region": reg, "country": r.choice(REGIONS[reg]), "tier": r.choice(TIERS[:2]),
                "tags": r.sample(["news", "vip", "beta", "b2b", "app"], r.randrange(4)), "limit": Decimal128(str(r.randrange(1, 90) * 100) + ".50")}

    def customer_changes(self, d):
        """What changed on day d, with rows sent twice, rows that say nothing new, and several changes of one customer."""
        r = self.r; out = []
        new = range(self.nc) if d == 0 else range(self.nc, self.nc + r.randrange(6))
        for k in new: self.cust[k] = self.customer(k); out.append(self.cust[k])
        if d: self.nc = max(self.cust) + 1
        if d:
            for k in r.sample(sorted(self.cust), max(3, len(self.cust) // 40)):
                c = dict(self.cust[k]); w = r.random()
                if w < .3: c["tier"] = TIERS[min(3, TIERS.index(c["tier"] or "bronze") + 1)]
                elif w < .5: c["region"] = r.choice(list(REGIONS)); c["country"] = r.choice(REGIONS[c["region"]])
                elif w < .6: c["tags"] = r.sample(["news", "vip", "beta", "b2b", "app"], r.randrange(4))
                elif w < .7: c["limit"] = Decimal128(str(r.randrange(1, 90) * 100) + ".25")
                elif w < .75: c["tier"] = None
                elif w < .8: c.pop("country", None)
                self.cust[k] = c; out.append(c)
        rows = [{**c, "_id": f"{d}-{i}", "day": day(d), "seq": i} for i, c in enumerate(out)]
        return rows + [{**x, "_id": x["_id"] + "-again"} for x in rows if r.random() < .05]

    def product_changes(self, d):
        r = self.r; out = []
        ks = range(self.np) if d == 0 else r.sample(range(self.np), 3)
        for k in ks:
            p = self.prod.get(k) or {"pk": k, "sku": f"SKU{k:05}", "cat": k % 20, "cost": Decimal128(f"{r.randrange(100, 9000) / 100:.2f}")}
            p = {**p, "price": Decimal128(f"{r.randrange(200, 20000) / 100:.2f}"), "attrs": [{"k": "color", "v": r.choice(["red", "blue", "green"])}, {"k": "kg", "v": r.choice([1, 2.5, Int64(3), None])}][:r.randrange(3)]}
            self.prod[k] = p; out.append({**p, "_id": f"{d}-{k}", "day": day(d)})
        return out

    def orders(self, d, n):
        r = self.r; out = []
        for _ in range(n):
            late = r.random() < .06 and d > 3
            od = d - r.randrange(1, 4) if late else d
            t = day(od) + dt.timedelta(milliseconds=int(min(.999999, max(0, r.gauss(.6, .18))) * 86400000))
            lines = []
            for i in range(min(8, int(r.expovariate(.5)) + 1)):
                k = min(self.np - 1, int(r.paretovariate(1.1)) - 1) if r.random() < .5 else r.randrange(self.np); p = self.prod[k]
                q = r.randrange(1, 6)
                lines.append({"pk": k, "qty": q if r.random() < .97 else Int64(q), "price": p["price"], "disc": r.choice([0, 0, 0, .05, .1, .25])})
            o = {"_id": self.order, "ck": min(self.nc - 1, int(r.paretovariate(.7)) - 1) if r.random() < .4 else r.randrange(self.nc), "store": r.randrange(self.ns), "t": t, "lines": lines, "status": r.choice(["ok"] * 9 + ["cancelled"])}
            if r.random() < .3: o["promo"] = r.choice(["SPRING", "vip10", "Vip10", None])
            if r.random() < .01: o["ck"] = 10**6 + r.randrange(5)           # nobody knows this customer
            self.order += 1; out.append(o)
        return out

    def events(self, d, sessions):
        r = self.r; out = []
        for _ in range(sessions):
            u = r.randrange(self.nc) if r.random() < .8 else f"anon{r.randrange(500)}"
            t = day(d) + dt.timedelta(seconds=r.randrange(80000)); dev = r.choice(["ios", "android", "web"])
            for i in range(1 + int(r.expovariate(.25))):
                deep = min(5, int(r.expovariate(.8)))
                e = {"_id": self.event, "u": u, "t": t, "e": STEPS[deep], "dev": dev, "ms": r.randrange(20, 4000)}
                if e["e"] in ("view", "cart"): e["pk"] = r.randrange(self.np)
                if r.random() < .02: e["ms"] = None
                self.event += 1; out.append(e)
                t += dt.timedelta(seconds=r.choice([r.randrange(5, 200)] * 9 + [r.randrange(1801, 6000)]), milliseconds=self.event % 1000)
        return out


def create(db):
    db.dim_customer.create_index([("ck", A), ("from", A)], unique=True)
    db.dim_customer.create_index([("ck", A)], unique=True, partialFilterExpression={"current": True}, name="one_current")
    db.dim_product.create_index([("pk", A), ("from", A)], unique=True)
    db.fact_sales.create_index([("day", A), ("store", A)])
    db.fact_sales.create_index([("c.ck", A), ("t", A)])
    db.fact_sales.create_index([("pk", A)])
    db.fact_events.create_index([("u", A), ("t", A)])
    db.fact_events.create_index([("t", A)])
    db.agg_daily.create_index([("day", A), ("store", A), ("cat", A)], unique=True)
    db.agg_month.create_index([("ck", A), ("month", A)], unique=True)
    db.stg_orders.create_index([("t", A)])
    db.dim_category.insert_many([{"_id": i, "name": f"cat{i}", "parent": None if i == 0 else (i - 1) // 3} for i in range(20)])
    db.dim_store.insert_many([{"_id": i, "name": f"Store {i}", "region": list(REGIONS)[i % 3], "tz": ["Europe/Berlin", "America/New_York", "Asia/Kolkata"][i % 3], "size": [50, 120, 400][i % 3] + i, "opened": day(-i * 100)} for i in range(12)])
    # views on views: five deep
    db.create_collection("v_customer", viewOn="dim_customer", pipeline=[{"$match": {"current": True}}, {"$unset": ["current", "to"]}])
    db.create_collection("v_sales", viewOn="fact_sales", pipeline=[{"$match": {"status": "ok"}}, {"$lookup": {"from": "dim_store", "localField": "store", "foreignField": "_id", "as": "s"}}, {"$unwind": "$s"},
        {"$set": {"margin": {"$subtract": ["$net", "$cost"]}, "local": {"$dateToString": {"date": "$t", "format": "%Y-%m-%d", "timezone": "$s.tz"}}}}])
    db.create_collection("v_sales_now", viewOn="v_sales", pipeline=[{"$lookup": {"from": "v_customer", "localField": "c.ck", "foreignField": "ck", "as": "now"}}, {"$unwind": {"path": "$now", "preserveNullAndEmptyArrays": True}},
        {"$set": {"moved": {"$ne": [{"$ifNull": ["$now.tier", None]}, {"$ifNull": ["$c.tier", None]}]}}}])
    db.create_collection("v_region_day", viewOn="v_sales_now", pipeline=[{"$group": {"_id": {"r": "$s.region", "d": "$local"}, "net": {"$sum": "$net"}, "margin": {"$sum": "$margin"}, "qty": {"$sum": "$qty"}, "moved": {"$sum": {"$cond": ["$moved", 1, 0]}}, "who": {"$addToSet": "$c.ck"}}},
        {"$project": {"_id": 0, "region": "$_id.r", "date": "$_id.d", "net": 1, "margin": 1, "qty": 1, "moved": 1, "buyers": {"$size": "$who"}}}])
    db.create_collection("v_region_trend", viewOn="v_region_day", pipeline=[{"$setWindowFields": {"partitionBy": "$region", "sortBy": {"date": 1}, "output": {"net7": {"$avg": "$net", "window": {"documents": [-6, 0]}}, "sofar": {"$sum": "$net", "window": {"documents": ["unbounded", "current"]}}, "prev": {"$shift": {"output": "$net", "by": -1}}}}},
        {"$set": {"up": {"$gt": ["$net", "$prev"]}}}])
    db.create_collection("v_best_days", viewOn="v_region_trend", pipeline=[{"$setWindowFields": {"partitionBy": "$region", "sortBy": {"net": -1}, "output": {"rank": {"$rank": {}}}}}, {"$match": {"rank": {"$lte": 5}}}])


# ---- loading: each step runs inside the database
def scd2(db, stage, dim, key, tracked, d):
    """Slowly changing dimension, type 2: closes the version that was current and adds the new one, in one $merge."""
    now = day(d)
    db[stage].aggregate([
        {"$match": {"day": now}}, {"$sort": {key: 1, "seq": -1, "_id": 1}}, {"$group": {"_id": "$" + key, "n": {"$first": "$$ROOT"}}},
        {"$lookup": {"from": dim, "let": {"k": "$_id"}, "pipeline": [{"$match": {"$expr": {"$and": [{"$eq": ["$" + key, "$$k"]}, {"$eq": ["$current", True]}]}}}], "as": "old"}},
        {"$set": {"old": {"$first": "$old"}}},
        {"$set": {"differs": {"$or": [{"$eq": [{"$type": "$old"}, "missing"]}, *[{"$ne": [{"$ifNull": [f"$n.{f}", None]}, {"$ifNull": [f"$old.{f}", None]}]} for f in tracked]]}}},
        {"$match": {"differs": True}},
        {"$project": {"rows": {"$concatArrays": [
            {"$cond": [{"$eq": [{"$type": "$old"}, "missing"]}, [], [{"$mergeObjects": ["$old", {"to": now, "current": False}]}]]},
            [{"$mergeObjects": [{"$unsetField": {"field": "seq", "input": {"$unsetField": {"field": "day", "input": {"$unsetField": {"field": "_id", "input": "$n"}}}}}},
                {"_id": {"$concat": [{"$toString": "$_id"}, "@", {"$dateToString": {"date": now, "format": "%Y%m%d"}}]}, "from": now, "to": FOREVER, "current": True, "version": {"$add": [{"$ifNull": ["$old.version", 0]}, 1]}}]}]]}}},
        {"$unwind": "$rows"}, {"$replaceWith": "$rows"}, {"$sort": {"current": 1, "_id": 1}},
        {"$merge": {"into": dim, "on": "_id", "whenMatched": "replace", "whenNotMatched": "insert"}}])


def load_sales(db, lo, hi):
    """Orders to lines, each with the customer and product as they were at that moment. Safe to repeat."""
    asof = lambda frm, key, local, keep: {"$lookup": {"from": frm, "let": {"k": local, "t": "$t"}, "pipeline": [{"$match": {"$expr": {"$and": [{"$eq": ["$" + key, "$$k"]}, {"$lte": ["$from", "$$t"]}, {"$gt": ["$to", "$$t"]}]}}}, {"$project": keep}], "as": "x"}}
    db.stg_orders.aggregate([
        {"$match": {"_id": {"$gte": lo, "$lt": hi}}},
        asof("dim_customer", "ck", "$ck", {"_id": 0, "sk": "$_id", "ck": 1, "tier": 1, "region": 1}), {"$set": {"c": {"$ifNull": [{"$first": "$x"}, {"ck": "$ck", "sk": "unknown", "tier": "unknown"}]}}},
        {"$unwind": {"path": "$lines", "includeArrayIndex": "line"}},
        asof("dim_product", "pk", "$lines.pk", {"_id": 0, "sk": "$_id", "cat": 1, "cost": 1}), {"$set": {"p": {"$first": "$x"}}},
        {"$set": {"gross": {"$multiply": ["$lines.qty", "$lines.price"]}}},
        {"$project": {"_id": {"o": "$_id", "l": "$line"}, "t": 1, "day": {"$dateTrunc": {"date": "$t", "unit": "day"}}, "store": 1, "status": 1, "promo": 1, "c": 1, "pk": "$lines.pk", "cat": "$p.cat", "qty": "$lines.qty",
            "net": {"$round": [{"$multiply": ["$gross", {"$subtract": [1, {"$toDecimal": "$lines.disc"}]}]}, 2]}, "cost": {"$multiply": ["$lines.qty", "$p.cost"]}, "f": {"$toDouble": "$gross"}}},
        {"$merge": {"into": "fact_sales", "on": "_id", "whenMatched": "replace", "whenNotMatched": "insert"}}])


def roll_up(db, lo, hi):
    """The days that got something, new or late, are computed again."""
    days = db.stg_orders.distinct("t", {"_id": {"$gte": lo, "$lt": hi}})
    days = sorted({t.replace(hour=0, minute=0, second=0, microsecond=0) for t in days})
    db.fact_sales.aggregate(
        [{"$match": {"day": {"$in": days}, "status": "ok"}}, {"$group": {"_id": {"day": "$day", "store": "$store", "cat": "$cat"}, "n": {"$sum": 1}, "qty": {"$sum": "$qty"}, "net": {"$sum": "$net"}, "cost": {"$sum": "$cost"}, "hi": {"$max": "$net"}}},
        {"$replaceWith": {"$mergeObjects": ["$_id", {"_id": {"$concat": [{"$dateToString": {"date": "$_id.day", "format": "%Y%m%d"}}, "/", {"$toString": "$_id.store"}, "/", {"$toString": "$_id.cat"}]}, "n": "$n", "qty": "$qty", "net": "$net", "cost": "$cost", "hi": "$hi"}]}},
        {"$merge": {"into": "agg_daily", "on": ["cat", "day", "store"], "whenMatched": [{"$set": {"n": "$$new.n", "qty": "$$new.qty", "net": "$$new.net", "cost": "$$new.cost", "hi": "$$new.hi", "runs": {"$add": [{"$ifNull": ["$runs", 0]}, 1]}, "was": {"$cond": [{"$ne": ["$net", "$$new.net"]}, "$net", "$was"]}}}], "whenNotMatched": "insert"}}])
    months = sorted({t.replace(day=1) for t in days})
    db.fact_sales.aggregate([{"$match": {"status": "ok", "$expr": {"$in": [{"$dateTrunc": {"date": "$t", "unit": "month"}}, months]}}},
        {"$group": {"_id": {"ck": "$c.ck", "month": {"$dateTrunc": {"date": "$t", "unit": "month"}}}, "net": {"$sum": "$net"}, "orders": {"$addToSet": "$_id.o"}, "cats": {"$addToSet": "$cat"}}},
        {"$project": {"_id": {"$concat": [{"$toString": "$_id.ck"}, "-", {"$dateToString": {"date": "$_id.month", "format": "%Y%m"}}]}, "ck": "$_id.ck", "month": "$_id.month", "net": 1, "orders": {"$size": "$orders"}, "cats": {"$sortArray": {"input": "$cats", "sortBy": 1}}}},
        {"$merge": {"into": "agg_month", "on": ["ck", "month"], "whenMatched": "merge", "whenNotMatched": "insert"}}])


def snapshot_tables(db):
    """Tables that are built again as a whole with $out while others read the old ones."""
    db.agg_daily.aggregate([{"$group": {"_id": "$cat", "net": {"$sum": "$net"}, "days": {"$addToSet": "$day"}}}, {"$set": {"days": {"$size": "$days"}}}, {"$sort": {"net": -1}}, {"$group": {"_id": None, "x": {"$push": "$$ROOT"}, "all": {"$sum": "$net"}}},
        {"$unwind": {"path": "$x", "includeArrayIndex": "rank"}}, {"$replaceWith": {"$mergeObjects": ["$x", {"rank": "$rank", "share": {"$round": [{"$divide": ["$x.net", "$all"]}, 6]}}]}}, {"$out": "agg_category"}])
    db.fact_events.aggregate(sessions() + [{"$out": "fact_sessions"}])


# ---- reports
def sessions(gap=1800, first=()):
    return [*first, {"$setWindowFields": {"partitionBy": "$u", "sortBy": {"t": 1, "_id": 1}, "output": {"before": {"$shift": {"output": "$t", "by": -1}}}}},
        {"$set": {"new": {"$cond": [{"$gt": [{"$dateDiff": {"startDate": {"$ifNull": ["$before", dt.datetime(1970, 1, 1, tzinfo=UTC)]}, "endDate": "$t", "unit": "second"}}, gap]}, 1, 0]}}},
        {"$setWindowFields": {"partitionBy": "$u", "sortBy": {"t": 1, "_id": 1}, "output": {"s": {"$sum": "$new", "window": {"documents": ["unbounded", "current"]}}}}},
        {"$sort": {"u": 1, "t": 1, "_id": 1}},
        {"$group": {"_id": {"u": "$u", "s": "$s"}, "start": {"$first": "$t"}, "end": {"$last": "$t"}, "n": {"$sum": 1}, "path": {"$push": "$e"}, "dev": {"$first": "$dev"}, "slow": {"$max": "$ms"}}},
        {"$set": {"sec": {"$dateDiff": {"startDate": "$start", "endDate": "$end", "unit": "second"}}}}]


def funnel(steps=("visit", "view", "cart", "purchase")):
    """How many people got how far, each step after the one before."""
    return [{"$sort": {"u": 1, "t": 1, "_id": 1}}, {"$group": {"_id": "$u", "es": {"$push": {"e": "$e", "t": "$t"}}}},
        {"$set": {"got": {"$reduce": {"input": "$es", "initialValue": {"at": 0, "ts": []}, "in": {"$cond": [{"$and": [{"$lt": ["$$value.at", len(steps)]}, {"$eq": ["$$this.e", {"$arrayElemAt": [list(steps), "$$value.at"]}]}]},
            {"at": {"$add": ["$$value.at", 1]}, "ts": {"$concatArrays": ["$$value.ts", ["$$this.t"]]}}, "$$value"]}}}}},
        {"$group": {"_id": "$got.at", "n": {"$sum": 1}, "sec": {"$avg": {"$dateDiff": {"startDate": {"$first": "$got.ts"}, "endDate": {"$last": "$got.ts"}, "unit": "second"}}}}},
        {"$sort": {"_id": -1}}, {"$setWindowFields": {"sortBy": {"_id": -1}, "output": {"reached": {"$sum": "$n", "window": {"documents": ["unbounded", "current"]}}}}},
        {"$set": {"step": {"$ifNull": [{"$arrayElemAt": [["none", *steps], "$_id"]}, "?"]}}}]


def deep(n):
    """A report as a tool generates it: hundreds of stages, each on top of the last."""
    p = [{"$match": {"status": {"$ne": "x"}}}, {"$project": {"q": "$qty", "store": 1, "cat": 1, "v": "$f"}}]
    for i in range(n):
        p += [{"$set": {f"a{i % 7}": {"$add": [{"$ifNull": [f"$a{(i + 3) % 7}", 0]}, "$q", i]}}}, {"$match": {f"a{i % 7}": {"$gte": 0}}}]
        if i % 10 == 9: p += [{"$set": {"v": {"$cond": [{"$gt": ["$v", 1e6]}, 1, {"$multiply": ["$v", 1.0625]}]}}}, {"$unset": f"a{(i + 1) % 7}"}]
    return p + [{"$group": {"_id": "$store", "v": {"$sum": "$v"}, "a": {"$sum": f"$a{(n - 1) % 7}"}, "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}]


def nested(n):
    e = "$qty"
    for i in range(n): e = {"$cond": [{"$gt": [e, i]}, {"$add": [e if i < 6 else "$qty", 1]}, {"$let": {"vars": {f"x{i}": "$store"}, "in": {"$subtract": [f"$$x{i}", i]}}}]}
    return e


def reports(d):
    """Every report: name -> (collection, pipeline, is its order certain?)"""
    lo, hi = day(max(0, d - 20)), day(d + 1)
    ok = {"$match": {"status": "ok"}}
    R = {}
    def add(name, c, p, order=False): R[name] = (c, p, order)
    add("revenue_day_store", "fact_sales", [{"$match": {"status": "ok", "day": {"$gte": lo, "$lt": hi}}}, {"$group": {"_id": {"d": "$day", "s": "$store"}, "net": {"$sum": "$net"}, "n": {"$sum": 1}, "f": {"$sum": "$f"}}}])
    add("cube", "fact_sales", [ok, {"$facet": {"all": [{"$group": {"_id": None, "net": {"$sum": "$net"}}}], "store": [{"$group": {"_id": "$store", "net": {"$sum": "$net"}}}, {"$sort": {"_id": 1}}], "cat": [{"$group": {"_id": "$cat", "net": {"$sum": "$net"}, "q": {"$avg": "$qty"}}}, {"$sort": {"_id": 1}}],
        "both": [{"$group": {"_id": {"s": "$store", "c": "$cat"}, "net": {"$sum": "$net"}}}, {"$sort": {"net": -1, "_id": 1}}, {"$limit": 40}], "top": [{"$sort": {"net": -1, "_id": 1}}, {"$limit": 10}, {"$project": {"net": 1, "pk": 1}}]}}], True)
    add("rollup_union", "fact_sales", [ok, {"$group": {"_id": {"r": "$c.region", "t": "$c.tier"}, "net": {"$sum": "$net"}}}, {"$unionWith": {"coll": "fact_sales", "pipeline": [ok, {"$group": {"_id": {"r": "$c.region", "t": "ALL"}, "net": {"$sum": "$net"}}}]}}, {"$unionWith": {"coll": "fact_sales", "pipeline": [ok, {"$group": {"_id": {"r": "ALL", "t": "ALL"}, "net": {"$sum": "$net"}}}]}}, {"$sort": {"_id": 1}}], True)
    add("sessions", "fact_events", sessions() + [{"$group": {"_id": "$dev", "n": {"$sum": 1}, "len": {"$avg": "$sec"}, "p": {"$percentile": {"input": "$sec", "p": [.5, .9, .99], "method": "approximate"}}, "bounce": {"$avg": {"$cond": [{"$eq": ["$n", 1]}, 1, 0]}}, "slow": {"$max": "$slow"}}}])
    add("funnel", "fact_events", funnel(), True)
    add("funnel_dev", "fact_events", [{"$match": {"t": {"$gte": lo, "$lt": hi}}}, {"$facet": {x: [{"$match": {"dev": x}}] + funnel(("search", "view", "cart", "checkout", "purchase")) for x in ("ios", "android", "web")}}], True)
    add("cohorts", "fact_sales", [ok, {"$group": {"_id": "$c.ck", "first": {"$min": "$day"}, "days": {"$addToSet": "$day"}}}, {"$unwind": "$days"}, {"$group": {"_id": {"c": {"$dateTrunc": {"date": "$first", "unit": "week", "startOfWeek": "monday"}}, "w": {"$dateDiff": {"startDate": "$first", "endDate": "$days", "unit": "week", "startOfWeek": "monday"}}}, "who": {"$addToSet": "$_id"}}},
        {"$group": {"_id": "$_id.c", "weeks": {"$push": {"k": {"$concat": ["w", {"$toString": "$_id.w"}]}, "v": {"$size": "$who"}}}}}, {"$set": {"weeks": {"$arrayToObject": {"$sortArray": {"input": "$weeks", "sortBy": {"k": 1}}}}}}, {"$set": {"kept": {"$divide": [{"$ifNull": ["$weeks.w1", 0]}, "$weeks.w0"]}}}, {"$sort": {"_id": 1}}], True)
    add("active_users", "fact_events", [{"$group": {"_id": {"$dateTrunc": {"date": "$t", "unit": "day"}}, "u": {"$addToSet": "$u"}}}, {"$setWindowFields": {"sortBy": {"_id": 1}, "output": {"w": {"$push": "$u", "window": {"range": [-6, 0], "unit": "day"}}, "m": {"$push": "$u", "window": {"range": [-27, "current"], "unit": "day"}}}}},
        {"$project": {"dau": {"$size": "$u"}, "wau": {"$size": {"$reduce": {"input": "$w", "initialValue": [], "in": {"$setUnion": ["$$value", "$$this"]}}}}, "mau": {"$size": {"$reduce": {"input": "$m", "initialValue": [], "in": {"$setUnion": ["$$value", "$$this"]}}}}}}, {"$set": {"stick": {"$divide": ["$dau", "$mau"]}}}, {"$sort": {"_id": 1}}], True)
    add("rfm", "fact_sales", [ok, {"$group": {"_id": "$c.ck", "last": {"$max": "$day"}, "o": {"$addToSet": "$_id.o"}, "m": {"$sum": "$net"}}}, {"$project": {"r": {"$dateDiff": {"startDate": "$last", "endDate": hi, "unit": "day"}}, "f": {"$size": "$o"}, "m": 1}},
        {"$setWindowFields": {"sortBy": {"m": -1}, "output": {"rank": {"$rank": {}}}}}, {"$setWindowFields": {"output": {"n": {"$count": {}}}}}, {"$set": {"q": {"$ceil": {"$divide": [{"$multiply": ["$rank", 5]}, "$n"]}}}}, {"$group": {"_id": {"q": "$q", "f": {"$min": ["$f", 4]}}, "n": {"$sum": 1}, "m": {"$sum": "$m"}, "r": {"$avg": "$r"}}}, {"$sort": {"_id": 1}}], True)
    add("pareto", "fact_sales", [ok, {"$group": {"_id": "$pk", "net": {"$sum": "$net"}}}, {"$setWindowFields": {"sortBy": {"net": -1, "_id": 1}, "output": {"run": {"$sum": "$net", "window": {"documents": ["unbounded", "current"]}}, "all": {"$sum": "$net"}}}}, {"$set": {"abc": {"$switch": {"branches": [{"case": {"$lte": [{"$divide": ["$run", "$all"]}, .8]}, "then": "A"}, {"case": {"$lte": [{"$divide": ["$run", "$all"]}, .95]}, "then": "B"}], "default": "C"}}}}, {"$group": {"_id": "$abc", "n": {"$sum": 1}, "net": {"$sum": "$net"}, "best": {"$firstN": {"input": "$_id", "n": 3}}}}, {"$sort": {"_id": 1}}], True)
    add("basket", "fact_sales", [ok, {"$group": {"_id": "$_id.o", "ps": {"$addToSet": "$pk"}}}, {"$match": {"ps.1": {"$exists": True}}}, {"$project": {"a": "$ps", "b": "$ps"}}, {"$unwind": "$a"}, {"$unwind": "$b"}, {"$match": {"$expr": {"$lt": ["$a", "$b"]}}}, {"$group": {"_id": {"a": "$a", "b": "$b"}, "n": {"$sum": 1}}}, {"$sort": {"n": -1, "_id": 1}}, {"$limit": 50}], True)
    add("top_per_group", "fact_sales", [ok, {"$group": {"_id": {"c": "$cat", "p": "$pk"}, "net": {"$sum": "$net"}}}, {"$group": {"_id": "$_id.c", "top": {"$topN": {"n": 3, "sortBy": {"net": -1, "_id.p": 1}, "output": {"p": "$_id.p", "net": "$net"}}}, "low": {"$bottom": {"sortBy": {"net": -1, "_id.p": 1}, "output": "$_id.p"}}, "med": {"$median": {"input": "$net", "method": "approximate"}}}}])
    add("percentiles", "fact_sales", [ok, {"$group": {"_id": "$c.tier", "n": {"$sum": 1}, "p": {"$percentile": {"input": "$f", "p": [.01, .25, .5, .75, .95, .999], "method": "approximate"}}, "sd": {"$stdDevSamp": "$f"}, "a": {"$avg": "$f"}}}])
    add("gaps_filled", "agg_daily", [{"$match": {"store": {"$lt": 4}}}, {"$group": {"_id": {"d": "$day", "s": "$store"}, "net": {"$sum": "$net"}}}, {"$project": {"_id": 0, "d": "$_id.d", "s": "$_id.s", "net": 1}}, {"$match": {"$expr": {"$ne": [{"$mod": [{"$dayOfYear": "$d"}, 5]}, "$s"]}}}, {"$densify": {"field": "d", "partitionByFields": ["s"], "range": {"step": 1, "unit": "day", "bounds": "full"}}},
        {"$fill": {"partitionByFields": ["s"], "sortBy": {"d": 1}, "output": {"net": {"method": "linear"}}}}, {"$setWindowFields": {"partitionBy": "$s", "sortBy": {"d": 1}, "output": {"ma": {"$avg": "$net", "window": {"range": [-6, 0], "unit": "day"}}, "slope": {"$derivative": {"input": {"$toDouble": "$net"}, "unit": "day"}, "window": {"range": [-1, 0], "unit": "day"}}, "ema": {"$expMovingAvg": {"input": "$net", "N": 5}}}}}, {"$sort": {"s": 1, "d": 1}}], True)
    add("as_of", "dim_customer", [{"$match": {"from": {"$lte": day(d // 2)}, "to": {"$gt": day(d // 2)}}}, {"$group": {"_id": {"r": "$region", "t": "$tier"}, "n": {"$sum": 1}, "limit": {"$sum": "$limit"}, "v": {"$max": "$version"}}}, {"$sort": {"_id": 1}}], True)
    add("tier_moves", "dim_customer", [{"$setWindowFields": {"partitionBy": "$ck", "sortBy": {"from": 1}, "output": {"was": {"$shift": {"output": "$tier", "by": -1, "default": "new"}}, "days": {"$max": "$version"}}}}, {"$match": {"$expr": {"$ne": ["$was", "$tier"]}}}, {"$group": {"_id": {"a": "$was", "b": "$tier"}, "n": {"$sum": 1}, "ks": {"$minN": {"input": "$ck", "n": 4}}}}, {"$sort": {"_id": 1}}], True)
    add("categories", "dim_category", [{"$graphLookup": {"from": "dim_category", "startWith": "$_id", "connectFromField": "_id", "connectToField": "parent", "as": "sub", "depthField": "deep"}}, {"$set": {"ids": {"$concatArrays": [["$_id"], "$sub._id"]}}}, {"$lookup": {"from": "agg_daily", "localField": "ids", "foreignField": "cat", "pipeline": [{"$group": {"_id": None, "net": {"$sum": "$net"}, "n": {"$sum": "$n"}}}], "as": "s"}}, {"$project": {"name": 1, "net": {"$first": "$s.net"}, "n": {"$first": "$s.n"}, "deep": {"$max": "$sub.deep"}}}, {"$sort": {"_id": 1}}], True)
    add("pivot", "v_sales", [{"$group": {"_id": {"r": "$s.region", "m": {"$dateToString": {"date": "$t", "format": "%Y-%m"}}}, "net": {"$sum": "$net"}}}, {"$sort": {"_id.m": 1}}, {"$group": {"_id": "$_id.r", "m": {"$push": {"k": "$_id.m", "v": "$net"}}}}, {"$replaceWith": {"$mergeObjects": [{"region": "$_id"}, {"$arrayToObject": "$m"}]}}])
    add("view_now", "v_sales_now", [{"$match": {"moved": True, "s.region": "EU"}}, {"$group": {"_id": {"from": "$c.tier", "to": "$now.tier"}, "n": {"$sum": 1}, "net": {"$sum": "$net"}}}])
    add("view_day", "v_region_day", [{"$sort": {"region": 1, "date": 1}}, {"$limit": 60}], True)
    add("view_trend", "v_region_trend", [{"$match": {"region": {"$in": ["EU", "NA"]}, "up": True}}, {"$sort": {"region": 1, "date": 1}}], True)
    add("view_best", "v_best_days", [{"$lookup": {"from": "v_region_day", "localField": "date", "foreignField": "date", "as": "others", "pipeline": [{"$project": {"region": 1, "net": 1}}, {"$sort": {"region": 1}}]}}, {"$sort": {"region": 1, "rank": 1, "date": 1}}], True)
    add("promo", "fact_sales", [ok, {"$group": {"_id": {"$toLower": {"$ifNull": ["$promo", "none"]}}, "o": {"$addToSet": "$_id.o"}, "net": {"$sum": "$net"}, "t": {"$addToSet": {"$type": "$promo"}}}}, {"$project": {"net": 1, "o": {"$size": "$o"}, "t": {"$sortArray": {"input": "$t", "sortBy": 1}}, "per": {"$round": [{"$divide": ["$net", {"$size": "$o"}]}, 4]}}}, {"$sort": {"_id": 1}}], True)
    add("two_groups", "fact_sales", [{"$group": {"_id": {"d": "$day", "p": "$pk"}}}, {"$group": {"_id": "$_id.d", "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}], True)
    add("top_products", "fact_sales", [{"$group": {"_id": "$pk", "q": {"$sum": "$qty"}, "a": {"$avg": "$qty"}}}, {"$sort": {"q": -1, "_id": 1}}, {"$limit": 10}], True)
    add("bought_again", "fact_sales", [ok, {"$group": {"_id": {"c": "$c.ck", "o": "$_id.o"}, "t": {"$min": "$t"}}}, {"$setWindowFields": {"partitionBy": "$_id.c", "sortBy": {"t": 1}, "output": {"next": {"$shift": {"output": "$t", "by": 1}}, "nr": {"$documentNumber": {}}}}}, {"$set": {"h": {"$dateDiff": {"startDate": "$t", "endDate": "$next", "unit": "hour"}}}},
        {"$group": {"_id": {"$min": ["$nr", 6]}, "n": {"$sum": 1}, "again": {"$sum": {"$cond": [{"$eq": ["$h", None]}, 0, 1]}}, "h": {"$avg": "$h"}}}, {"$sort": {"_id": 1}}], True)
    add("correlation", "fact_sales", [ok, {"$group": {"_id": "$day", "x": {"$sum": "$qty"}, "y": {"$sum": "$f"}}}, {"$setWindowFields": {"sortBy": {"_id": 1}, "output": {"cov": {"$covariancePop": ["$x", "$y"], "window": {"documents": [-9, 0]}}, "sx": {"$stdDevPop": "$x", "window": {"documents": [-9, 0]}}, "sy": {"$stdDevPop": "$y", "window": {"documents": [-9, 0]}}}}}, {"$project": {"cov": {"$round": ["$cov", 4]}, "sx": {"$round": ["$sx", 6]}}}, {"$sort": {"_id": 1}}], True)
    add("histogram", "fact_sales", [{"$bucketAuto": {"groupBy": "$net", "buckets": 12, "output": {"n": {"$sum": 1}, "q": {"$sum": "$qty"}}}}], True)
    add("bucket", "fact_sales", [{"$bucket": {"groupBy": "$f", "boundaries": [0, 10, 50, 100, 500, 1000], "default": "more", "output": {"n": {"$sum": 1}, "s": {"$sum": "$net"}}}}], True)
    add("checks", "fact_sales", [{"$group": {"_id": None, "n": {"$sum": 1}, "unknown": {"$sum": {"$cond": [{"$eq": ["$c.sk", "unknown"]}, 1, 0]}}, "nocat": {"$sum": {"$cond": [{"$eq": [{"$type": "$cat"}, "missing"]}, 1, 0]}}, "low": {"$min": "$net"}, "types": {"$addToSet": {"$type": "$qty"}}}}, {"$set": {"types": {"$sortArray": {"input": "$types", "sortBy": 1}}}}], True)
    add("unsold", "dim_product", [{"$match": {"current": True}}, {"$lookup": {"from": "fact_sales", "localField": "pk", "foreignField": "pk", "pipeline": [{"$match": {"day": day(d)}}, {"$limit": 1}, {"$project": {"_id": 1}}], "as": "s"}}, {"$match": {"s": []}}, {"$group": {"_id": "$cat", "sku": {"$push": "$sku"}}}, {"$set": {"sku": {"$sortArray": {"input": "$sku", "sortBy": 1}}}}, {"$sort": {"_id": 1}}], True)
    add("deep", "fact_sales", deep(120), True)
    add("nested", "fact_sales", [{"$group": {"_id": nested(14), "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}], True)
    add("ledger", "fact_sales", [{"$match": {"day": day(d), "status": "ok"}}, {"$group": {"_id": {"store": "$store", "cat": "$cat"}, "net": {"$sum": "$net"}}}, {"$lookup": {"from": "agg_daily", "let": {"s": "$_id.store", "c": "$_id.cat"}, "pipeline": [{"$match": {"$expr": {"$and": [{"$eq": ["$day", day(d)]}, {"$eq": ["$store", "$$s"]}, {"$eq": ["$cat", "$$c"]}]}}}], "as": "a"}}, {"$match": {"$expr": {"$ne": ["$net", {"$first": "$a.net"}]}}}], True)
    return R
