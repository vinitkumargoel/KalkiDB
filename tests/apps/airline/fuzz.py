#!/usr/bin/env python3
"""Random questions and changes about the airline's data, the same on both servers.
    python3 fuzz.py --seed 1 --seconds 50 [--part dates|plans|updates|zones]"""
import argparse, random, sys, time
from bson import Regex
from both import Both, raw, rows, loose
from app import *
import servers

ZONES = [a[3] for a in AIRPORTS] + ["Africa/El_Aaiun", "Antarctica/Troll", "America/Nuuk", "America/Scoresbysund", "Asia/Gaza", "Asia/Tehran", "Pacific/Kiritimati", "Africa/Monrovia", "Europe/Istanbul", "America/Caracas", "Asia/Pyongyang", "Asia/Kolkata", "US/Eastern", "GMT", "UTC", "+05:45", "-0930", "+14", "-12:00",
    "Etc/GMT+5", "Africa/Cairo", "Asia/Beirut", "America/Asuncion", "Atlantic/Azores", "Asia/Amman", "Europe/Volgograd", "Pacific/Norfolk", "Africa/Juba", "Pacific/Fiji", "Pacific/Tongatapu", "America/Mexico_City", "Asia/Almaty", "America/Ciudad_Juarez", "Europe/Amsterdam", "Asia/Singapore", "CET", "EST5EDT", "Antarctica/Casey"]
UNITS = ["year", "quarter", "month", "week", "day", "hour", "minute", "second", "millisecond"]
class Gen:
    def __init__(self, r, start): self.r, self.start = r, start
    def date(self):
        r = self.r; x = r.random()
        if x < .5: return self.start + dt.timedelta(minutes=r.randrange(-3 * 1440, 40 * 1440))
        if x < .9: return day(r.choice([1883, 1900, 1916, 1941, 1947, 1969, 1970, 1987, 2007, 2011, 2016, 2025, 2026, 2027, 2037, 2038, 2050, 2099]), r.randrange(1, 13), r.randrange(1, 29), r.randrange(24), r.choice([0, 1, 29, 30, 59])) + dt.timedelta(milliseconds=r.choice([0, 0, 1, 999]))
        return r.choice([day(1, 1, 1), day(9999, 12, 31, 23, 59), day(2026, 3, 29, 1), day(2026, 11, 1, 6), day(2024, 2, 29), day(2011, 12, 30, 10), day(2026, 12, 31, 23, 59)])
    def tz(self): r = self.r; return r.choice(ZONES) if r.random() < .75 else r.choice(["$tz.from", "$tz.to"])
    def dx(self, k=2):
        """An expression that gives a date."""
        r = self.r; x = r.random()
        if k == 0 or x < .35: return r.choice(["$dep", "$arr", "$sched", self.date()])
        tz = {"timezone": self.tz()} if r.random() < .85 else {}
        if x < .55: return {r.choice(["$dateAdd", "$dateSubtract"]): {"startDate": self.dx(k - 1), "unit": r.choice(UNITS), "amount": r.choice([0, 1, -1, 2, 3, 7, -11, 13, 25, -48, 100, 1000]), **tz}}
        if x < .75: u = r.choice(UNITS); return {"$dateTrunc": {"date": self.dx(k - 1), "unit": u, **({"binSize": r.choice([1, 2, 3, 5, 7, 12, 45, 100])} if r.random() < .6 else {}), **({"startOfWeek": r.choice(["mon", "Sunday", "fri", "sat"])} if u == "week" and r.random() < .7 else {}), **tz}}
        if x < .9: return {"$dateFromParts": r.choice([{"year": r.choice([2026, 2024, 1999, 2011]), "month": r.randrange(-3, 16), "day": r.randrange(-5, 40), "hour": r.randrange(-3, 30), "minute": r.choice([0, 30, 75]), **tz}, {"isoWeekYear": r.choice([2026, 2020, 2009]), "isoWeek": r.randrange(0, 56), "isoDayOfWeek": r.randrange(0, 9), "hour": r.randrange(0, 5), **tz}])}
        return {"$dateFromString": {"dateString": {"$dateToString": {"date": self.dx(k - 1), "format": "%Y-%m-%d %H:%M"}}, "format": "%Y-%m-%d %H:%M", "onError": None, **tz}}
    def value(self):
        r = self.r; x = r.random(); tz = {"timezone": self.tz()} if r.random() < .85 else {}
        if x < .3: return self.dx()
        if x < .55: u = r.choice(UNITS); return {"$dateDiff": {"startDate": self.dx(), "endDate": self.dx(), "unit": u, **({"startOfWeek": r.choice(["mon", "Sunday", "fri"])} if u == "week" and r.random() < .7 else {}), **tz}}
        if x < .75: return {r.choice(["$hour", "$dayOfMonth", "$isoWeek", "$week", "$isoWeekYear", "$dayOfYear", "$isoDayOfWeek", "$minute", "$year"]): {"date": self.dx(), **tz}}
        if x < .9: return {"$dateToString": {"date": self.dx(), **({"format": r.choice(["%Y-%m-%d %H:%M %z", "%G-W%V-%u %Z", "%j %U %w %H", "%d %b %Y %L", "%B%%"])} if r.random() < .8 else {}), **tz, "onNull": "-"}}
        return {"$dateToParts": {"date": self.dx(), "iso8601": r.random() < .5, **tz}}
    # ---------------------------------------------------------------- filters and pipelines
    def cond(self, k=2):
        r = self.r; x = r.random(); fc = r.choice("JDWPYMKX"); ap = lambda: r.choice(AIRPORTS)[0]; d = lambda: self.start + dt.timedelta(hours=r.randrange(-24, 24 * 30)); n = lambda: r.choice([0, 1, 2, 5, 12, 30])
        if k and x < .16: return {r.choice(["$or", "$or", "$and", "$nor"]): [self.cond(k - 1) for _ in range(r.randrange(1, 4))]}
        return r.choice([lambda: {"from": ap()}, lambda: {"to": {"$in": [ap(), ap(), ap()]}}, lambda: {"dep": {"$gte": d()}}, lambda: {"dep": {"$gt": d(), "$lte": d()}}, lambda: {"status": r.choice(["open", "delayed", {"$ne": "open"}, "departed"])}, lambda: {"no": f"KA{r.randrange(98, 172)}"},
            lambda: {"no": Regex(f"^KA1{r.randrange(7)}", r.choice(["", "i"]))}, lambda: {"date": {r.choice(["$gt", "$lt", "$eq"]): d().strftime("%Y-%m-%d")}}, lambda: {"share": r.choice([None, [], {"$size": 2}, Regex("^BA"), {"$exists": False}, {"$gt": "QF"}, {"$not": Regex("^AI")}])},
            lambda: {"cabins": {"$elemMatch": {"c": r.choice("JWY"), "sold": {"$gte": n()}}}}, lambda: {"cabins.sold": {r.choice(["$gt", "$lte"]): n()}}, lambda: {"buckets": {"$elemMatch": {"fc": fc, "sold": {"$lt": n()}, "price": {"$gt": dec(r.randrange(50, 900))}}}}, lambda: {"buckets.0.sold": n()},
            lambda: {"rows.s.pnr": r.choice([None, {"$exists": True}, {"$gt": "P0003"}])}, lambda: {"rows": {"$elemMatch": {"cab": "Y", "s": {"$elemMatch": {"st": "taken", "f": "window"}}}}}, lambda: {"rows.s.f": {"$all": ["exit", "window"]}}, lambda: {"late": r.choice([None, {"$gt": 60}, {"$mod": [20, 0]}, {"$type": "number"}, {"$ne": None}])}, lambda: {"arr": {"$lt": d()}},
            lambda: {"$expr": {"$gt": [{"$sum": "$cabins.sold"}, n()]}}, lambda: {"$expr": {"$eq": [{"$hour": {"date": "$dep", "timezone": "$tz.from"}}, r.randrange(24)]}}, lambda: {"$expr": {"$and": [{"$eq": ["$from", ap()]}, {"$lt": ["$dep", d()]}]}}, lambda: {"_id": r.choice([{"$gt": "KA140"}, f"KA{r.randrange(100, 170)}/{d():%Y-%m-%d}"])}, lambda: {"tz.from": r.choice(ZONES[:18])}, lambda: {"intl": r.random() < .5}])()
    def filter(self):
        f = {}; 
        for _ in range(self.r.choice([0, 1, 1, 2, 2, 3])): f.update(self.cond())
        return f
    def stage(self, st):
        """One stage; st holds the paths that are there."""
        r = self.r; x = r.random(); p = r.choice(st["f"]); q = r.choice(st["f"]); new = r.choice(["x", "y", "late", "status", "from"])
        if x < .22: return {"$match": self.filter() if st["whole"] else {p: r.choice([{"$ne": None}, {"$gt": 1}, {"$exists": True}, {"$gte": self.date()}, {"$lt": "M"}, None, {"$not": {"$gt": 3}}])}}
        if x < .32: st["f"].append(new); return {r.choice(["$set", "$addFields"]): {new: r.choice([f"${p}", {"$ifNull": [f"${p}", "none"]}, {"$size": {"$ifNull": ["$share", []]}}, {"$cond": [{"$gt": [f"${p}", f"${q}"]}, f"${p}", "$$REMOVE"]}, self.value() if st["whole"] else 1, "$$REMOVE", {"$type": f"${p}"}])}}
        if x < .40 and st["whole"]: st["f"] = ["from", "to", "dep", "late", "no"]; st["whole"] = False; return {"$project": {"from": 1, "to": 1, "dep": 1, "late": 1, "no": 1, **({"cabins.sold": 1} if r.random() < .5 else {}), **({"x": f"${p}"} if r.random() < .5 else {})}}
        if x < .48: st["ties"] = True; return {"$unwind": r.choice([lambda: "$cabins", lambda: {"path": "$share", "preserveNullAndEmptyArrays": True, "includeArrayIndex": "i"}, lambda: "$buckets", lambda: {"path": "$rows", "preserveNullAndEmptyArrays": r.random() < .5}])()}
        if x < .60:
            as_ = r.choice(["a", "from", "x"]); st["f"] += [as_ + ".city", as_ + ".tz"]; k = r.random()
            if k < .5: return {"$lookup": {"from": "airports", "localField": r.choice(["from", "to"]), "foreignField": "_id", "as": as_, **({"pipeline": [r.choice([{"$match": {"country": r.choice(["US", "NZ", "GB"])}}, {"$project": {"city": 1}}, {"$limit": 1}])]} if r.random() < .4 else {})}}
            return {"$lookup": {"from": "schedules", "let": {"n": "$no", "d": "$dep"}, "pipeline": [{"$match": {"$expr": {"$and": [{"$eq": ["$_id", "$$n"]}, {r.choice(["$lt", "$gt"]): ["$valid.from", "$$d"]}]}}}, {"$project": {"tz": "$from", "city": "$to", "share": 1}}], "as": as_}}
        if x < .66: return {"$sort": {p: r.choice([1, -1]), "_id": 1}} 
        if x < .70: return {"$limit": r.choice([1, 5, 40, 200])} if st.get("sorted") else {"$sort": {"dep": 1, "_id": 1}}
        if x < .80:
            st["whole"] = False; g = r.choice([f"${p}", {"a": f"${p}", "b": f"${q}"}, {"$dateTrunc": {"date": "$dep", "unit": r.choice(["day", "week", "month"]), "timezone": self.tz()}}, None]); st["f"] = ["_id", "n", "m", "s"]
            return {"$group": {"_id": g, "n": {"$sum": 1}, "m": {r.choice(["$max", "$min"]): f"${q}"}, "s": r.choice([{"$sum": f"${q}"}, {"$sum": {"$size": {"$ifNull": ["$share", []]}}}, {"$max": "$dep"}, {"$count": {}}])}}
        if x < .86 and st.get("ties"): return {"$match": {}}   # a window over equal places has no one right answer
        if x < .86: st["f"] += ["w", "k"]; return {"$setWindowFields": {"partitionBy": r.choice([f"${p}", "$from", None]), "sortBy": {"dep": 1, "_id": 1}, "output": {"w": r.choice([{"$sum": "$late", "window": {"documents": [-2, 2]}}, {"$shift": {"output": "$dep", "by": -1}}, {"$first": "$no", "window": {"documents": ["unbounded", "current"]}}, {"$push": "$date", "window": {"documents": [-1, 0]}}]), "k": {"$sum": 1, "window": {"documents": ["unbounded", "current"]}}}}}
        if x < .90: st["f"] += ["net"]; return {"$graphLookup": {"from": "routes", "startWith": "$to", "connectFromField": "to", "connectToField": "from", "as": "net0", "maxDepth": r.randrange(3), "restrictSearchWithMatch": {"min": {"$lt": r.choice([100, 300, 600])}}}}, {"$set": {"net": {"$size": "$net0"}}}, {"$unset": "net0"}
        if x < .94: st["whole"] = False; st["f"] = ["_id", "no"]; return {"$replaceWith": {"_id": "$_id", "no": f"${p}"}}
        if x < .97: return {"$unset": [r.choice(["rows", "cabins", "late", "tz.from"])]}
        return {"$unionWith": {"coll": "flights", "pipeline": [{"$match": self.filter()}, {"$sort": {"_id": 1}}, {"$limit": 3}]}}
    def pipeline(self):
        r = self.r; st = {"f": ["from", "to", "dep", "arr", "no", "status", "late", "share", "cabins.sold", "tz.from", "cabins", "date", "plane"], "whole": True}; out = [{"$match": self.filter()}] if r.random() < .7 else []
        for _ in range(r.randrange(1, 7)):
            s = self.stage(st); out += s if isinstance(s, tuple) else [s]
            if "$sort" in out[-1]: st["sorted"] = True
            elif not {"$limit", "$set", "$addFields", "$match", "$project"} & set(out[-1]): st["sorted"] = False
        return out if any("$limit" in x for x in out) or r.random() < .5 else out + [{"$limit": 100000}]
    def update(self):
        r = self.r; fc = r.choice("JYWMKX"); n = r.choice([1, -1, 2, 5]); row = r.randrange(1, 14); l = r.choice("ABCDEFGHJK"); a = r.choice(["$[]", "$[a]", "0", "3", "7"]); s = r.choice(["$[]", "$[b]", "1", "2"]); pnr = f"P{r.randrange(30):03}"
        F = lambda u: (u, [x for x, k in (({"a.r": {r.choice(["$gt", "$eq", "$lte"]): row}}, "$[a]"), (r.choice([{"b.l": l}, {"b.st": "free"}, {"$or": [{"b.l": l}, {"b.pnr": pnr}]}, {"b.f": {"$in": ["exit", "window"]}}, {"b.f.0": "window"}, {"b": {"$elemMatch": {"x": 1}}}, {"b.pnr": {"$exists": False}}]), "$[b]"), ({"c.fc": fc, "c.sold": {"$lt": 9}}, "$[c]"), ({"d.c": {"$ne": "W"}}, "$[d]")) if k in str(u)])
        return F(r.choice([lambda: {"$set": {f"rows.{a}.s.{s}.st": r.choice(["taken", "free", "blocked"])}, "$inc": {"v": 1}}, lambda: {"$set": {f"rows.{a}.s.{s}.pnr": pnr, f"rows.{a}.s.{s}.p": r.randrange(4)}}, lambda: {"$unset": {f"rows.{a}.s.{s}.pnr": ""}}, lambda: {"$inc": {f"buckets.$[c].sold": n, "cabins.$[d].held": n}}, lambda: {"$mul": {"buckets.$[c].price": r.choice([dec("1.1"), 2, 0.5])}},
            lambda: {"$push": {f"rows.{a}.s.{s}.f": {"$each": [r.choice(["bulkhead", "exit"])], "$position": r.choice([0, 1, -1]), "$slice": r.choice([3, -2])}}}, lambda: {"$addToSet": {f"rows.{a}.s.{s}.f": {"$each": ["exit", "legroom"]}}}, lambda: {"$pull": {f"rows.{a}.s": {"l": {"$in": [l, "K"]}, "st": "blocked"}}}, lambda: {"$pull": {f"rows.{a}.s.{s}.f": {"$in": ["exit", "bulkhead"]}}},
            lambda: {"$push": {"notes": {"$each": [{"k": r.randrange(5), "t": pnr}, {"k": 2}], "$sort": {"k": r.choice([1, -1])}, "$slice": 4}}}, lambda: {"$pull": {"notes": {"k": {"$gte": 3}}}}, lambda: {"$pop": {f"rows.{a}.s": r.choice([1, -1])}}, lambda: {"$bit": {"mask": {r.choice(["or", "xor", "and"]): Int64(1 << r.randrange(60))}}}, lambda: {"$min": {"buckets.$[].price": dec(100)}, "$max": {"cabins.0.auth": 9}, "$currentDate": {}}, lambda: {"$rename": {"late": "was.late", "was.late": "late2"} if r.random() < .5 else {"notes": "was.notes"}},
            lambda: [{"$set": {"rows": {"$map": {"input": "$rows", "as": "w", "in": {"$mergeObjects": ["$$w", {"open": {"$size": {"$filter": {"input": "$$w.s", "cond": {"$eq": ["$$this.st", "free"]}}}}}]}}}}}, {"$unset": r.choice(["rows.s.p", "cabins.cap2", "late"])}], lambda: [{"$set": {f"buckets.price": dec(r.randrange(50, 500))}}], lambda: [{"$replaceWith": {"$setField": {"field": "best", "input": "$$ROOT", "value": {"$getField": {"field": "price", "input": {"$first": {"$sortArray": {"input": "$buckets", "sortBy": {"price": 1, "fc": 1}}}}}}}}}]])())

INDEXES = [[("from", 1), ("to", 1), ("dep", -1)], [("cabins.c", 1), ("cabins.sold", -1)], [("status", 1), ("from", 1), ("arr", 1)], [("rows.s.pnr", 1)], [("late", 1)], [("buckets.fc", 1), ("buckets.price", 1), ("buckets.sold", 1)], [("no", 1), ("share", 1)], [("rows.s.f", 1), ("rows.cab", 1)], [("date", -1), ("no", 1)], [("tz.from", 1), ("dep", 1)], [("tz.$**", 1)]]
def main():
    p = argparse.ArgumentParser(); p.add_argument("--seed", type=int, default=1); p.add_argument("--seconds", type=float, default=50); p.add_argument("--part", default="dates,plans,updates"); a = p.parse_args()
    uris, own = servers.pair(); r = random.Random(a.seed); start = r.choice([day(2026, 3, 1), day(2026, 3, 25), day(2026, 10, 1), day(2026, 10, 24), day(2026, 9, 20)]); g = Gen(r, start); name = f"fuzz{a.seed}"
    b = Both(uris, lambda c: Airline(c, name, a.seed, True, start)); end = time.time() + a.seconds
    try:
        b("setup", lambda e: e.setup()); b("publish", lambda e: e.publish(start, 30 if "dates" in a.part else 7)); s = a.seed
        def stir(e):   # sales, delays and seats, the same on both
            q = random.Random(s); ops = []
            for f in [x["_id"] for x in e.flights.find({}, {"_id": 1}).sort("_id", 1)]:
                n = q.randrange(0, 40); ops.append(UpdateOne({"_id": f}, {"$set": {"cabins.$[c].sold": n, "status": q.choice(["open", "open", "delayed", "departed"]), **({"late": q.choice([20, 45, 60.0, Int64(90), None])} if q.random() < .4 else {}), **{f"rows.{q.randrange(7)}.s.{q.randrange(4)}": {"l": "Q", "st": "taken", "pnr": f"P{q.randrange(9000):04}", "f": ["window"]} for _ in range(q.randrange(4))}}, "$inc": {"buckets.$[].sold": n // 5}}, array_filters=[{"c.c": "Y"}]))
            for i in range(0, len(ops), 500): e.flights.bulk_write(ops[i:i + 500])
        b("stir", stir); parts = a.part.split(","); n = 0
        while time.time() < end:
            n += 1; part = r.choice(parts)
            if part == "dates": pipe = [{"$sort": {"_id": 1}}, {"$skip": r.randrange(900)}, {"$limit": 25}, {"$project": {k: g.value() for k in "abc"}}]; b("dates", lambda e: list(e.flights.aggregate(pipe)))
            elif part == "zones": z = r.choice(ZONES); pipe = [{"$documents": [{"i": i} for i in range(200)]}, {"$set": {"d": {"$add": [g.date(), {"$multiply": ["$i", r.choice([600000, 3600000, 86400000 * 7, 86400000 * 37])]}]}}}, {"$project": {"t": {"$dateToString": {"date": "$d", "timezone": z}}, "p": {"$dateFromParts": {"year": {"$year": "$d"}, "month": {"$month": "$d"}, "day": {"$dayOfMonth": "$d"}, "hour": {"$hour": "$d"}, "minute": {"$minute": "$d"}, "timezone": z}}, "a": {"$dateAdd": {"startDate": "$d", "unit": "day", "amount": 1, "timezone": z}}, "q": {"$dateTrunc": {"date": "$d", "unit": r.choice(["day", "hour", "week"]), "binSize": r.choice([1, 2, 6]), "timezone": z}}}}]; b("zones", lambda e: list(e.db.aggregate(pipe)))
            elif part == "plans":
                x = r.random()
                if x < .06: ix = r.choice(INDEXES); kw = r.choice([{}, {}, {"sparse": True}, {"partialFilterExpression": {"late": {"$gt": 30}}}, {"partialFilterExpression": {"status": "open"}}]) if "$**" not in str(ix) else {}; b("index", lambda e: e.flights.create_index(ix, name="f_" + "_".join(k for k, _ in ix).replace("$", "").replace("*", "x"), **kw))
                elif x < .10: 
                    have = sorted(k for k in b.e[0].flights.index_information() if k.startswith("f_"))
                    if have: k = r.choice(have); b("drop index", lambda e: e.flights.drop_index(k))
                elif x < .35: f, so, li, pr = g.filter(), r.choice([[("_id", 1)], [("dep", 1), ("_id", 1)], [("late", -1), ("_id", 1)], [("from", 1), ("dep", -1), ("_id", -1)], [("cabins.sold", 1), ("_id", 1)], [("share", 1), ("_id", 1)]]), r.choice([0, 1, 10, 100]), r.choice([None, {"_id": 1}, {"from": 1, "dep": 1, "_id": 0}, {"cabins": {"$elemMatch": {"sold": {"$gt": 3}}}}, {"rows": {"$slice": 1}}, {"cabins.sold": 1, "late": 1}, {"rows": 0}]); b.bag("find", lambda e: list(e.flights.find(f, pr).sort(so).limit(li)), {"filter": f, "sort": dict(so), "limit": li, "projection": pr})
                elif x < .43: f = g.filter(); k = r.choice(["from", "late", "share", "cabins.sold", "rows.s.f", "status", "tz"]); b("distinct", lambda e: sorted(map(raw, e.flights.distinct(k, f)))); b("count", lambda e: e.flights.count_documents(f))
                else: pipe = g.pipeline(); b.bag("aggregate", lambda e: list(e.flights.aggregate(pipe)), pipe)
            else:
                f = g.filter(); u, af = g.update(); k = r.random()
                if k < .5: f = {"$and": [f, {"_id": {"$gt": f"KA{r.randrange(100, 165)}"}}]}; b("update many", lambda e: e.flights.update_many(f, u, **({"array_filters": af} if af else {})).raw_result.get("nModified"))
                else: so = [(r.choice(["dep", "from", "late"]), 1), ("_id", 1)]; b("find and update", lambda e: e.flights.find_one_and_update(f, u, sort=so, return_document=r1, projection={"rows": {"$slice": [2, 3]}} if r2 else None, **({"array_filters": af} if af else {}))) if (r1 := r.random() < .5) in (True, False) and (r2 := r.random() < .5) in (True, False) else 0
            if part == "updates":   # what is stored must be the same after each change. If not, tell it once and make it equal again
                h = [e.db.command("dbHash", collections=["flights"])["collections"]["flights"] for e in b.e]
                if h[0] != h[1]:
                    x, y = ({d["_id"]: d for d in e.flights.find()} for e in b.e); bad = [k for k in x if raw(x[k]) != raw(y.get(k))]
                    b.tell("stored after update", "SAME REPLY" if b.same else "refused half way", x[bad[0]], y.get(bad[0]), {"q": f, "u": u, "af": af, "docs": len(bad)}); [b.e[1].flights.replace_one({"_id": k}, x[k], upsert=True) for k in bad]
        b.data(name); print("seed", a.seed, n, "random commands")
        for k, (c, x, y) in b.time.items(): print(f"  {k:20} {c:6} times, MongoDB {x / c * 1000:8.2f} ms, KalkiDB {y / c * 1000:8.2f} ms")
        return b.end()
    finally:
        for x in own: x.close()
if __name__ == "__main__": sys.exit(main())
