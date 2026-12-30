"""Sensor monitoring platform: the application. It knows only a pymongo database, never which server is behind it."""
import datetime as dt, math, random
from bson import Decimal128, Int64, ObjectId
from pymongo import ASCENDING, DESCENDING, InsertOne, UpdateOne, UpdateMany, DeleteOne, DeleteMany, ReplaceOne
from pymongo.errors import BulkWriteError, OperationFailure

UTC = dt.timezone.utc
T0 = dt.datetime(2026, 3, 28, 0, 0, tzinfo=UTC)   # the clocks change in Europe on the 29th
MIN, HOUR, DAY = dt.timedelta(minutes=1), dt.timedelta(hours=1), dt.timedelta(days=1)
KINDS = {"temperature": (21, 6), "humidity": (55, 20), "vibration": (0.8, 0.7), "power": (420, 260), "co2": (650, 220)}
ZONES = ["Europe/Berlin", "America/New_York", "Asia/Kolkata", "Australia/Lord_Howe"]


class Fleet:
    """Simulated devices. The same seed gives the same readings, late ones, duplicates and gaps."""
    def __init__(self, seed=7, sites=6, per_site=20, step=60):
        self.r, self.step = random.Random(seed), step
        self.sites = [{"_id": f"site-{i}", "name": f"Plant {chr(65+i)}", "tz": ZONES[i % 4], "tier": ["gold", "silver", "bronze"][i % 3],
                       "loc": {"type": "Point", "coordinates": [round(8 + i * 1.7, 4), round(48 + i * .9, 4)]}} for i in range(sites)]
        self.devices = []
        for s in range(sites):
            for d in range(per_site):
                kind = list(KINDS)[d % len(KINDS)]
                self.devices.append({"_id": f"s{s}-d{d:03}", "site": f"site-{s}", "kind": kind, "fw": f"{1 + d % 3}.{d % 7}.0", "active": d % 13 != 0,
                                     "tags": sorted({kind[:3], f"line{d % 4}", "critical" if d % 5 == 0 else "normal"}),
                                     "calib": {"offset": round(self.r.uniform(-.5, .5), 3), "scale": Decimal128(str(round(self.r.uniform(.95, 1.05), 4)))},
                                     "parent": f"s{s}-d{d // 4:03}" if d else None})

    def readings(self, start, minutes, late=.03, dup=.02, gap=.05):
        """In the order they arrive, which is not the order they were measured in."""
        r, out, held = self.r, [], []
        off = {}
        for m in range(0, minutes * 60, self.step):
            t = start + dt.timedelta(seconds=m)
            for d in self.devices:
                k = d["_id"]
                if off.get(k, 0) > 0:
                    off[k] -= 1
                    continue
                if r.random() < gap / 8:
                    off[k] = r.randint(2, 40)
                    continue
                base, sw = KINDS[d["kind"]]
                v = base + sw * math.sin(m / 9000 + hash_(k)) + r.gauss(0, sw / 12)
                if r.random() < .004: v += sw * 5
                doc = {"_id": f"{k}:{int(t.timestamp())}", "ts": t + dt.timedelta(milliseconds=r.randrange(1000)),
                       "meta": {"device": k, "site": d["site"], "kind": d["kind"]}, "v": round(v, 3), "q": r.choice([0, 0, 0, 0, 1, 2]), "seq": Int64(m // self.step)}
                x = r.random()
                if x < .01: doc["v"] = None
                elif x < .015: del doc["v"]
                elif x < .018: doc["v"] = float("nan")
                elif x < .03: doc["v"] = int(v)
                elif x < .035: doc["v"] = Decimal128(str(round(v, 2)))
                if r.random() < .1: doc["diag"] = {"rssi": -r.randint(40, 110), "bat": round(r.random(), 2), "err": r.sample(["E1", "E2", "E7", "E9"], r.randint(0, 3))}
                y = r.random()
                if y < late: held.append((m + r.randint(300, 20000), doc))
                else: out.append(doc)
                if r.random() < dup: held.append((m + r.randint(0, 600), dict(doc)))
            if held:
                now = [h for h in held if h[0] <= m]
                if now:
                    held = [h for h in held if h[0] > m]
                    out += [h[1] for h in now]
        return out + [h[1] for h in held]


def hash_(s):
    return sum(ord(c) * (i + 1) for i, c in enumerate(s)) % 628 / 100


class Platform:
    def __init__(self, db):
        self.db = db

    # ---- schema
    def setup(self):
        db = self.db
        db.client.drop_database(db.name)
        db.create_collection("sites"); db.create_collection("devices", validator={"$jsonSchema": {"bsonType": "object", "required": ["site", "kind"],
            "properties": {"kind": {"enum": list(KINDS)}, "fw": {"bsonType": "string", "pattern": r"^\d+\.\d+\.\d+$"}}}})
        db.create_collection("readings", timeseries={"timeField": "ts", "metaField": "meta", "granularity": "minutes"})
        db.readings.create_index([("meta.device", 1), ("ts", -1)], name="dev_ts")
        db.readings.create_index([("meta.site", 1), ("meta.kind", 1), ("ts", 1)], name="site_kind_ts")
        db.raw.create_index([("meta.device", 1), ("ts", 1)])
        db.raw.create_index([("ts", 1)], name="recent_bad", partialFilterExpression={"q": {"$gt": 0}})
        db.raw.create_index([("diag.err", 1), ("ts", -1)], sparse=True)
        db.hourly.create_index([("device", 1), ("h", 1)], unique=True)
        db.hourly.create_index([("site", 1), ("kind", 1), ("h", -1)])
        db.daily.create_index([("site", 1), ("day", 1), ("kind", 1)])
        db.alerts.create_index([("rule", 1), ("device", 1), ("state", 1)])
        db.alerts.create_index([("device", 1)], unique=True, partialFilterExpression={"state": "open", "rule": "high"}, name="one_open")
        db.devices.create_index([("tags", 1), ("site", 1)])
        db.sites.create_index([("loc", "2dsphere")])
        db.latest.create_index([("site", 1), ("ts", -1)])
        db.create_collection("audit", capped=True, size=1 << 20, max=500)

    def register(self, fleet):
        self.db.sites.insert_many(fleet.sites)
        self.db.devices.insert_many(fleet.devices)

    # ---- ingestion
    def ingest(self, batch):
        """Duplicates are found by _id in raw; only what is new goes to the time series and the latest values."""
        db, dups = self.db, set()
        try:
            db.raw.insert_many(batch, ordered=False)
        except BulkWriteError as e:
            assert all(x["code"] == 11000 for x in e.details["writeErrors"]), e.details["writeErrors"][0]
            dups = {x["index"] for x in e.details["writeErrors"]}
        fresh = [d for i, d in enumerate(batch) if i not in dups]
        if fresh:
            db.readings.insert_many(fresh, ordered=False)
            ops = []
            for d in fresh:
                k = d["meta"]
                ops.append(UpdateOne({"_id": k["device"]}, [
                    {"$set": {"n": {"$add": [{"$ifNull": ["$n", 0]}, 1]}, "site": k["site"], "kind": k["kind"],
                              "newer": {"$gt": [d["ts"], {"$ifNull": ["$ts", dt.datetime(1970, 1, 1)]}]}}},
                    {"$set": {"ts": {"$cond": ["$newer", d["ts"], "$ts"]}, "v": {"$cond": ["$newer", {"$literal": d.get("v")}, "$v"]},
                              "recent": {"$slice": [{"$sortArray": {"input": {"$concatArrays": [{"$ifNull": ["$recent", []]}, [{"t": d["ts"], "v": {"$literal": d.get("v")}}]]}, "sortBy": {"t": -1}}}, 5]}}},
                    {"$unset": "newer"}], upsert=True))
            db.latest.bulk_write(ops, ordered=True)
        return {"sent": len(batch), "dups": len(dups)}

    # ---- rollups
    GOOD = {"$match": {"$expr": {"$and": [{"$isNumber": "$v"}, {"$ne": ["$v", float("nan")]}]}}}

    def roll_hours(self, a, b, src="readings"):
        self.db[src].aggregate([
            {"$match": {"ts": {"$gte": a, "$lt": b}}}, self.GOOD,
            {"$group": {"_id": {"d": "$meta.device", "h": {"$dateTrunc": {"date": "$ts", "unit": "hour"}}}, "site": {"$first": "$meta.site"}, "kind": {"$first": "$meta.kind"},
                        "n": {"$sum": 1}, "sum": {"$sum": {"$toDecimal": "$v"}}, "min": {"$min": "$v"}, "max": {"$max": "$v"}, "bad": {"$sum": {"$cond": [{"$gt": ["$q", 0]}, 1, 0]}},
                        "last": {"$top": {"sortBy": {"ts": -1, "_id": 1}, "output": {"ts": "$ts", "v": "$v"}}}}},
            {"$project": {"_id": {"$concat": ["$_id.d", "@", {"$dateToString": {"date": "$_id.h", "format": "%Y%m%d%H"}}]}, "device": "$_id.d", "h": "$_id.h",
                          "site": 1, "kind": 1, "n": 1, "sum": 1, "min": 1, "max": 1, "bad": 1, "last": 1, "avg": {"$round": [{"$divide": ["$sum", "$n"]}, 4]}}},
            {"$merge": {"into": "hourly", "on": ["device", "h"], "let": {"new": "$$ROOT"}, "whenNotMatched": "insert", "whenMatched": [
                {"$replaceWith": {"$mergeObjects": ["$$new", {"_id": "$_id", "rev": {"$add": [{"$ifNull": ["$rev", 0]}, {"$cond": [{"$eq": ["$n", "$$new.n"]}, 0, 1]}]}}]}}]}}])

    def roll_days(self):
        self.db.hourly.aggregate([
            {"$lookup": {"from": "sites", "localField": "site", "foreignField": "_id", "as": "s", "pipeline": [{"$project": {"tz": 1}}]}}, {"$set": {"tz": {"$first": "$s.tz"}}},
            {"$group": {"_id": {"site": "$site", "kind": "$kind", "day": {"$dateTrunc": {"date": "$h", "unit": "day", "timezone": "$tz"}}}, "hours": {"$addToSet": "$h"},
                        "n": {"$sum": "$n"}, "sum": {"$sum": "$sum"}, "min": {"$min": "$min"}, "max": {"$max": "$max"}, "devices": {"$addToSet": "$device"}}},
            {"$set": {"site": "$_id.site", "kind": "$_id.kind", "day": "$_id.day", "hours": {"$size": "$hours"}, "devices": {"$sortArray": {"input": "$devices", "sortBy": 1}}}},
            {"$merge": {"into": "daily", "whenMatched": "replace"}}], allowDiskUse=True)

    # ---- alert rules
    RULES = [{"_id": "high", "kind": "temperature", "op": "gt", "limit": 27, "for": 3, "sev": 2}, {"_id": "vib", "kind": "vibration", "op": "gt", "limit": 1.4, "for": 2, "sev": 3},
             {"_id": "dry", "kind": "humidity", "op": "lt", "limit": 36, "for": 4, "sev": 1}, {"_id": "co2", "kind": "co2", "op": "gt", "limit": 860, "for": 3, "sev": 3}]

    def check_alerts(self, a, b):
        """Runs of readings past the limit, found with window functions, open an alert, and quiet ones are closed."""
        db, res = self.db, []
        for rule in self.RULES:
            hit = {"$cond": [{"$" + rule["op"]: ["$v", rule["limit"]]}, 1, 0]}
            runs = list(db.readings.aggregate([
                {"$match": {"meta.kind": rule["kind"], "ts": {"$gte": a, "$lt": b}}}, self.GOOD, {"$set": {"hit": hit}},
                {"$setWindowFields": {"partitionBy": "$meta.device", "sortBy": {"ts": 1}, "output": {"prev": {"$shift": {"output": "$hit", "by": -1, "default": 0}}}}},
                {"$setWindowFields": {"partitionBy": "$meta.device", "sortBy": {"ts": 1}, "output": {
                    "grp": {"$sum": {"$cond": [{"$ne": ["$hit", "$prev"]}, 1, 0]}, "window": {"documents": ["unbounded", "current"]}}}}},
                {"$match": {"hit": 1}}, {"$group": {"_id": {"d": "$meta.device", "g": "$grp"}, "n": {"$sum": 1}, "from": {"$min": "$ts"}, "to": {"$max": "$ts"}, "peak": {"$max": "$v"}}},
                {"$match": {"n": {"$gte": rule["for"]}}}, {"$sort": {"_id.d": 1, "from": 1}}]))
            ops = []
            for x in runs:
                ops.append(UpdateOne({"rule": rule["_id"], "device": x["_id"]["d"], "state": "open"},
                                     {"$setOnInsert": {"_id": f"{rule['_id']}/{x['_id']['d']}/{x['from'].isoformat()}", "opened": x["from"], "sev": rule["sev"]}, "$max": {"seen": x["to"], "peak": x["peak"]},
                                      "$inc": {"hits": x["n"]}, "$push": {"runs": {"$each": [{"n": x["n"], "from": x["from"]}], "$slice": -4, "$sort": {"n": 1, "from": 1}}}}, upsert=True))
            if ops:
                r = db.alerts.bulk_write(ops)
                res.append([rule["_id"], r.upserted_count, r.matched_count, r.modified_count])
        r = db.alerts.update_many({"state": "open", "seen": {"$lt": b - 3 * HOUR}}, [{"$set": {"state": "closed", "closed": "$seen", "mins": {"$dateDiff": {"startDate": "$opened", "endDate": "$seen", "unit": "minute"}}}}])
        res.append(["closed", r.matched_count, r.modified_count])
        for x in db.alerts.find({"state": "closed", "audited": {"$exists": False}}).sort("_id", 1).limit(50):
            old = db.alerts.find_one_and_update({"_id": x["_id"], "audited": {"$exists": False}}, {"$currentDate": {"audited": True}, "$unset": {"runs": ""}}, projection={"runs": 1})
            db.audit.insert_one({"_id": x["_id"] + "#closed", "runs": len(old.get("runs", []))})
        return res

    # ---- reports: name -> (collection, pipeline, whether the order counts)
    def reports(self, a, b):
        rng = {"ts": {"$gte": a, "$lt": b}}
        num = self.GOOD
        yield "percentiles", "readings", [{"$match": rng}, num, {"$group": {"_id": "$meta.kind", "p": {"$percentile": {"input": "$v", "p": [.05, .5, .95, .99], "method": "approximate"}},
              "med": {"$median": {"input": "$v", "method": "approximate"}}, "sd": {"$stdDevPop": "$v"}, "ss": {"$stdDevSamp": "$v"}, "n": {"$count": {}}}}, {"$sort": {"_id": 1}}]
        yield "gapfill", "readings", [{"$match": {**rng, "meta.site": "site-1"}}, num,
              {"$group": {"_id": {"d": "$meta.device", "t": {"$dateTrunc": {"date": "$ts", "unit": "minute", "binSize": 10}}}, "v": {"$avg": "$v"}}},
              {"$project": {"_id": 0, "d": "$_id.d", "t": "$_id.t", "v": 1}},
              {"$densify": {"field": "t", "partitionByFields": ["d"], "range": {"step": 10, "unit": "minute", "bounds": "partition"}}},
              {"$fill": {"partitionByFields": ["d"], "sortBy": {"t": 1}, "output": {"v": {"method": "linear"}}}}, {"$sort": {"d": 1, "t": 1}}]
        yield "gapfill_locf", "hourly", [{"$densify": {"field": "h", "partitionByFields": ["device"], "range": {"step": 1, "unit": "hour", "bounds": "full"}}},
              {"$fill": {"partitionBy": "$device", "sortBy": {"h": 1}, "output": {"avg": {"method": "locf"}, "n": {"value": 0}, "kind": {"method": "locf"}}}},
              {"$project": {"_id": 0, "device": 1, "h": 1, "avg": 1, "n": 1, "kind": 1}}, {"$sort": {"device": 1, "h": 1}}]
        yield "windows", "readings", [{"$match": {**rng, "meta.device": {"$in": ["s0-d000", "s1-d003", "s2-d006"]}}}, num,
              {"$setWindowFields": {"partitionBy": "$meta.device", "sortBy": {"ts": 1}, "output": {
                  "ma": {"$avg": "$v", "window": {"range": [-30, "current"], "unit": "minute"}}, "mn": {"$min": "$v", "window": {"documents": [-5, 5]}}, "med": {"$median": {"input": "$v", "method": "approximate"}, "window": {"documents": [-7, 0]}},
                  "ema": {"$expMovingAvg": {"input": "$v", "N": 10}}, "rate": {"$derivative": {"input": "$v", "unit": "minute"}, "window": {"range": [-15, 0], "unit": "minute"}},
                  "area": {"$integral": {"input": "$v", "unit": "hour"}, "window": {"range": [-1, 0], "unit": "hour"}}, "rk": {"$documentNumber": {}}, "cum": {"$sum": "$v", "window": {"documents": ["unbounded", "current"]}},
                  "sd": {"$stdDevSamp": "$v", "window": {"documents": [-10, 0]}}, "last3": {"$push": "$v", "window": {"documents": [-2, 0]}}}}},
              {"$project": {"meta.device": 1, "ts": 1, "ma": 1, "mn": 1, "med": 1, "ema": 1, "rate": 1, "area": 1, "rk": 1, "cum": 1, "sd": 1, "last3": 1}}, {"$sort": {"meta.device": 1, "ts": 1}}]
        yield "covariance", "readings", [{"$match": {**rng, "meta.device": "s0-d001"}}, num, {"$setWindowFields": {"sortBy": {"ts": 1}, "output": {
              "c": {"$covariancePop": ["$v", "$seq"], "window": {"documents": [-20, 0]}}, "lf": {"$linearFill": "$v"}, "a3": {"$firstN": {"input": "$v", "n": 2}, "window": {"documents": [-3, 3]}}, "mx": {"$maxN": {"input": "$v", "n": 2}, "window": {"range": [-10, 10], "unit": "minute"}}}}}, {"$sort": {"ts": 1}}]
        yield "dashboard", "readings", [{"$match": rng}, {"$facet": {
              "by_kind": [{"$sortByCount": "$meta.kind"}], "hist": [num, {"$match": {"meta.kind": "power"}}, {"$bucketAuto": {"groupBy": "$v", "buckets": 8, "output": {"n": {"$sum": 1}, "avg": {"$avg": "$v"}}}}],
              "bands": [num, {"$bucket": {"groupBy": "$v", "boundaries": [-1000, 0, 10, 50, 200, 700, 5000], "default": "other", "output": {"n": {"$sum": 1}, "devs": {"$addToSet": "$meta.device"}}}}, {"$set": {"devs": {"$size": "$devs"}}}],
              "errs": [{"$unwind": "$diag.err"}, {"$group": {"_id": "$diag.err", "n": {"$sum": 1}, "bat": {"$avg": "$diag.bat"}}}, {"$sort": {"_id": 1}}],
              "types": [{"$group": {"_id": {"$type": "$v"}, "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}]}}]
        yield "local_days", "readings", [{"$match": rng}, num, {"$lookup": {"from": "sites", "localField": "meta.site", "foreignField": "_id", "as": "s"}}, {"$unwind": "$s"},
              {"$group": {"_id": {"site": "$meta.site", "h": {"$dateToString": {"date": "$ts", "format": "%Y-%m-%dT%H%z (%u %V %j)", "timezone": "$s.tz"}}}, "n": {"$sum": 1}, "lo": {"$min": "$ts"}, "hi": {"$max": "$ts"}}}, {"$sort": {"_id.site": 1, "lo": 1}}]
        yield "silent", "devices", [{"$lookup": {"from": "readings", "let": {"d": "$_id"}, "as": "last", "pipeline": [{"$match": {"$expr": {"$eq": ["$meta.device", "$$d"]}}}, {"$sort": {"ts": -1}}, {"$limit": 1}, {"$project": {"ts": 1, "v": 1}}]}},
              {"$set": {"last": {"$first": "$last"}}}, {"$set": {"quiet": {"$dateDiff": {"startDate": "$last.ts", "endDate": b, "unit": "minute"}}}}, {"$match": {"$or": [{"last": {"$exists": False}}, {"quiet": {"$gt": 5}}]}}, {"$project": {"last": 1, "quiet": 1, "site": 1}}, {"$sort": {"_id": 1}}]
        yield "topology", "devices", [{"$match": {"parent": None}}, {"$graphLookup": {"from": "devices", "startWith": "$_id", "connectFromField": "_id", "connectToField": "parent", "as": "kids", "depthField": "lvl", "restrictSearchWithMatch": {"active": True}}},
              {"$project": {"n": {"$size": "$kids"}, "deep": {"$max": "$kids.lvl"}, "ids": {"$sortArray": {"input": "$kids._id", "sortBy": 1}}}}, {"$sort": {"_id": 1}}]
        yield "worst", "hourly", [{"$setWindowFields": {"partitionBy": {"s": "$site", "k": "$kind"}, "sortBy": {"max": -1}, "output": {"r": {"$rank": {}}, "dr": {"$denseRank": {}}}}}, {"$match": {"r": {"$lte": 3}}}, {"$sort": {"site": 1, "kind": 1, "r": 1, "_id": 1}}]
        yield "last_point", "readings", [{"$sort": {"meta.device": 1, "ts": -1}}, {"$group": {"_id": "$meta.device", "ts": {"$first": "$ts"}, "v": {"$first": "$v"}}}, {"$sort": {"_id": 1}}]
        yield "union", "hourly", [{"$match": {"site": "site-0"}}, {"$project": {"t": "$h", "v": "$avg", "src": "hour"}}, {"$unionWith": {"coll": "daily", "pipeline": [{"$match": {"site": "site-0"}}, {"$project": {"t": "$day", "v": {"$divide": ["$sum", "$n"]}, "src": "day"}}]}}, {"$sort": {"t": 1, "src": 1, "_id": 1}}]
        yield "calibrated", "readings", [{"$match": {**rng, "meta.kind": "co2"}}, num, {"$lookup": {"from": "devices", "localField": "meta.device", "foreignField": "_id", "as": "d"}}, {"$set": {"d": {"$first": "$d"}}},
              {"$set": {"c": {"$add": [{"$multiply": ["$v", "$d.calib.scale"]}, "$d.calib.offset"]}}}, {"$group": {"_id": {"fw": "$d.fw", "t": {"$type": "$c"}}, "hi": {"$max": "$c"}, "lo": {"$min": "$c"}, "n": {"$sum": 1}, "s": {"$sum": {"$round": ["$c", 1]}}}}, {"$sort": {"_id": 1}}]
        yield "errors_reduce", "raw", [{"$match": {"diag.err": {"$all": ["E1", "E7"]}}}, {"$project": {"k": {"$reduce": {"input": "$diag.err", "initialValue": "", "in": {"$concat": ["$$value", "|", "$$this"]}}}, "z": {"$zip": {"inputs": ["$diag.err", {"$range": [0, 3]}], "useLongestLength": True}}, "o": {"$objectToArray": "$meta"}}}, {"$sort": {"_id": 1}}]
        yield "alerts", "alerts", [{"$project": {"audited": 0}}, {"$sort": {"_id": 1}}]
