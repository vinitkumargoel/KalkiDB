"""An airline: schedules in local time, flights in UTC, seat maps, fare classes, overbooking, trips of several legs, miles.
Nothing in here knows which server it talks to. `now` is the airline's own clock, so that two servers can be given the same day."""
import datetime as dt, random
from decimal import Decimal as D
from bson import Decimal128, Int64
from bson.codec_options import CodecOptions, DatetimeConversion
from pymongo import ASCENDING, DESCENDING, IndexModel, InsertOne, ReturnDocument, UpdateOne
from pymongo.errors import DuplicateKeyError
from pymongo.read_concern import ReadConcern
from pymongo.write_concern import WriteConcern

UTC = dt.timezone.utc
def day(y, m, d, h=0, mi=0): return dt.datetime(y, m, d, h, mi, tzinfo=UTC)
def dec(x): return Decimal128(str(x))

AIRPORTS = [   # code, city, country, zone, longitude, latitude, minutes needed to change planes
    ("JFK", "New York", "US", "America/New_York", -73.78, 40.64, 75), ("EWR", "New York", "US", "America/New_York", -74.17, 40.69, 60),
    ("LHR", "London", "GB", "Europe/London", -0.46, 51.47, 75), ("DUB", "Dublin", "IE", "Europe/Dublin", -6.27, 53.42, 50),
    ("CDG", "Paris", "FR", "Europe/Paris", 2.55, 49.01, 70), ("CMN", "Casablanca", "MA", "Africa/Casablanca", -7.59, 33.37, 60),
    ("GRU", "São Paulo", "BR", "America/Sao_Paulo", -46.47, -23.43, 90), ("YYT", "St. John's", "CA", "America/St_Johns", -52.75, 47.62, 40),
    ("DEL", "Delhi", "IN", "Asia/Kolkata", 77.10, 28.57, 80), ("KTM", "Kathmandu", "NP", "Asia/Kathmandu", 85.36, 27.70, 60),
    ("SYD", "Sydney", "AU", "Australia/Sydney", 151.18, -33.95, 60), ("LDH", "Lord Howe", "AU", "Australia/Lord_Howe", 159.08, -31.54, 30),
    ("AKL", "Auckland", "NZ", "Pacific/Auckland", 174.79, -37.01, 60), ("CHT", "Chatham", "NZ", "Pacific/Chatham", -176.46, -43.81, 30),
    ("APW", "Apia", "WS", "Pacific/Apia", -172.01, -13.83, 45), ("HNL", "Honolulu", "US", "Pacific/Honolulu", -157.92, 21.32, 60),
    ("LAX", "Los Angeles", "US", "America/Los_Angeles", -118.41, 33.94, 90), ("SIN", "Singapore", "SG", "Asia/Singapore", 103.99, 1.36, 60)]
ROUTES = [("JFK", "LHR", 420), ("LHR", "JFK", 475), ("EWR", "CDG", 435), ("CDG", "EWR", 490), ("LHR", "DEL", 510), ("DEL", "LHR", 565), ("DEL", "KTM", 105), ("KTM", "DEL", 110),
    ("LHR", "SIN", 780), ("SIN", "LHR", 830), ("SIN", "SYD", 465), ("SYD", "SIN", 490), ("SYD", "LDH", 110), ("LDH", "SYD", 115), ("SYD", "AKL", 185), ("AKL", "SYD", 215), ("AKL", "CHT", 125),
    ("CHT", "AKL", 135), ("AKL", "APW", 235), ("APW", "AKL", 245), ("AKL", "HNL", 520), ("HNL", "AKL", 540), ("HNL", "LAX", 320), ("LAX", "HNL", 350), ("LAX", "JFK", 325), ("JFK", "LAX", 370),
    ("LAX", "SYD", 900), ("SYD", "LAX", 810), ("JFK", "GRU", 580), ("GRU", "JFK", 595), ("CDG", "CMN", 185), ("CMN", "CDG", 180), ("CMN", "GRU", 550), ("GRU", "CMN", 530), ("LHR", "DUB", 80),
    ("DUB", "LHR", 80), ("DUB", "YYT", 330), ("YYT", "DUB", 290), ("YYT", "JFK", 230), ("JFK", "YYT", 195), ("LHR", "CDG", 75), ("CDG", "LHR", 80), ("SIN", "DEL", 340), ("DEL", "SIN", 335)]
PLANES = {"A20N": [("J", 2, "AC DF"), ("Y", 8, "ABC DEF")], "B789": [("J", 3, "A DG K"), ("W", 2, "AC DEF HK"), ("Y", 9, "ABC DEF HJK")], "AT76": [("Y", 7, "AC DF")]}
CLASSES = [("J", "J", 9.0), ("D", "J", 6.5), ("W", "W", 3.2), ("P", "W", 2.6), ("Y", "Y", 2.0), ("M", "Y", 1.5), ("K", "Y", 1.0), ("X", "Y", .7)]   # dearest first within a cabin
RULES = {"J": (0, 1, 1.5), "D": (100, .9, 1.5), "W": (75, .9, 1.25), "P": (120, .5, 1.1), "Y": (0, 1, 1), "M": (90, .7, 1), "K": (150, .25, .5), "X": (None, 0, .25)}   # fee to change, part refunded, miles
TIERS = [("Platinum", 60000, 1.0), ("Gold", 30000, .5), ("Silver", 12000, .25), ("Base", 0, 0)]
NAMES = ["Müller", "MULLER", "Mueller", "Núñez", "Nunez", "O'Brien", "Obrien", "Ångström", "Angstrom", "Çelik", "Celik", "Łukasz", "Lukasz", "Đặng", "Dang", "Straße", "Strasse", "İnan", "Inan", "Søren", "Soren", "王", "佐藤", "Иванов"]

class Refuse(Exception): """The airline says no. Both servers must give the same reason."""

def seatmap(plane, r=None):
    rows, n = [], 1
    for cabin, count, layout in PLANES[plane]:
        for k in range(count):
            seats = []
            for i, ch in enumerate(layout):
                if ch == " ": continue
                f = (["window"] if i in (0, len(layout) - 1) else []) + (["aisle"] if " " in layout[max(0, i - 1):i + 2] else []) + (["exit"] if cabin == "Y" and k == count // 2 else [])
                seats.append({"l": ch, "st": "free", "f": f})
            rows.append({"r": n, "cab": cabin, "s": seats}); n += 1
    return rows

class Airline:
    def __init__(self, client, name, seed=1, txn=True, now=day(2026, 3, 1)):
        self.client, self.name, self.r, self.now, self.txn = client, name, random.Random(seed), now, txn
        self.db = client.get_database(name, codec_options=CodecOptions(tz_aware=True, datetime_conversion=DatetimeConversion.DATETIME_AUTO)); self.n = 0
        for c in "airports routes schedules flights bookings members ledger rules planes payments events waitlist revenue".split(): setattr(self, c, self.db[c])
    def id(self, kind): self.n += 1; return f"{kind}{self.n:06}"
    def tx(self, f):
        """One transaction, tried again as the drivers do."""
        if not self.txn: return f(None)
        with self.client.start_session() as s: return s.with_transaction(f, read_concern=ReadConcern("snapshot"), write_concern=WriteConcern("majority"))

    # ------------------------------------------------------------ setup
    def setup(self, schedules=70, members=120):
        r, db = self.r, self.db; self.client.drop_database(self.name)
        db.create_collection("bookings", validator={"$jsonSchema": {"title": "booking", "required": ["pax", "segs", "status"], "properties": {
            "status": {"enum": ["held", "ticketed", "cancelled", "expired", "flown"]}, "pax": {"bsonType": "array", "minItems": 1, "maxItems": 9, "items": {"required": ["name", "type"], "properties": {"type": {"enum": ["ADT", "CHD", "INF"]}}}},
            "segs": {"bsonType": "array", "items": {"bsonType": "object", "required": ["f", "fc", "st"], "properties": {"fc": {"bsonType": "string", "pattern": "^[JDWPYMKX]$"}, "price": {"bsonType": "decimal", "minimum": 0}}}}}}},
            changeStreamPreAndPostImages={"enabled": True})
        db.create_collection("members", collation={"locale": "en", "strength": 1})
        db.create_collection("events", capped=True, size=4 << 20)
        self.airports.insert_many([{"_id": c, "city": city, "country": k, "tz": z, "loc": {"type": "Point", "coordinates": [x, y]}, "mct": Int64(m)} for c, city, k, z, x, y, m in AIRPORTS])
        self.routes.insert_many([{"_id": f"{a}-{b}", "from": a, "to": b, "min": m} for a, b, m in ROUTES])
        self.rules.insert_many([{"_id": c, "cabin": cab, "mult": dec(mult), "rank": i, "change": None if RULES[c][0] is None else dec(RULES[c][0]), "refund": dec(RULES[c][1]), "miles": RULES[c][2]} for i, (c, cab, mult) in enumerate(CLASSES)])
        self.planes.insert_many([{"_id": p, "rows": seatmap(p), "cabins": [{"c": c, "cap": n * len(l.replace(" ", "")), "auth": int(n * len(l.replace(" ", "")) * (1.1 if c == "Y" else 1))} for c, n, l in cab],
            "buckets": [{"fc": fc, "cab": cab2, "frac": [1, .7, .5, .25][[x for x, y, _ in CLASSES if y == cab2].index(fc)]} for fc, cab2, _ in CLASSES if cab2 in {c for c, _, _ in cab}]} for p, cab in PLANES.items()])
        sch = []
        for i in range(schedules):
            a, b, m = ROUTES[i % len(ROUTES)]; plane = "B789" if m > 300 else r.choice(["A20N", "AT76"])
            sch.append({"_id": f"KA{100 + i}", "from": a, "to": b, "min": m, "dep": {"h": r.choice([0, 1, 1, 2, 2, 3, 6, 9, 13, 18, 22, 23]), "m": r.choice([0, 5, 15, 30, 45, 59])}, "days": r.randrange(1, 128) | 1 << r.randrange(7) | 1 << r.randrange(7), "plane": plane,
                "base": dec(round(m * r.uniform(.4, .9), 2)), "share": [f"{r.choice(['BA', 'QF', 'AI'])}{r.randrange(1000, 9999)}" for _ in range(r.randrange(3))], "valid": {"from": day(2026, 1, 1), "to": day(2026, 12, 31)}})
        self.schedules.insert_many(sch)
        self.members.insert_many([{"_id": Int64(10_000_000 + i), "name": {"last": r.choice(NAMES), "first": r.choice(["Ana", "Bo", "Zoë", "zoe", "Li"])}, "tier": "Base", "miles": Int64(0), "home": r.choice(AIRPORTS)[0], "born": day(r.randrange(1930, 2012), r.randrange(1, 13), r.randrange(1, 29)), "prefs": {"seat": r.choice(["window", "aisle", None])}} for i in range(members)])
        self.flights.create_indexes([IndexModel([("from", 1), ("dep", 1)]), IndexModel([("to", 1), ("arr", 1)]), IndexModel([("no", 1), ("date", 1)], unique=True), IndexModel([("status", 1), ("dep", 1)]), IndexModel([("share", 1), ("date", 1)]), IndexModel([("legs", "hashed")], sparse=True)])
        self.bookings.create_indexes([IndexModel([("segs.f", 1), ("segs.st", 1)]), IndexModel([("expires", 1)], partialFilterExpression={"status": "held"}), IndexModel([("pax.member", 1), ("made", -1)], sparse=True), IndexModel([("pax.name.last", 1), ("pax.name.first", 1)], collation={"locale": "en", "strength": 1}, name="names"), IndexModel([("status", 1), ("made", 1)])])
        self.airports.create_index([("loc", "2dsphere")]); self.schedules.create_index([("from", 1), ("to", 1)])
        self.ledger.create_indexes([IndexModel([("member", 1), ("at", 1), ("_id", 1)]), IndexModel([("ref", 1), ("kind", 1), ("member", 1)], unique=True), IndexModel([("expires", 1)], partialFilterExpression={"left": {"$gt": 0}})])
        self.waitlist.create_index([("f", 1), ("fc", 1), ("prio", -1), ("at", 1)]); self.payments.create_index([("pnr", 1), ("at", 1)]); self.payments.create_index("key", unique=True)
        db.create_collection("board", viewOn="flights", pipeline=[{"$match": {"status": {"$nin": ["departed", "cancelled"]}}}, {"$lookup": {"from": "airports", "localField": "from", "foreignField": "_id", "as": "a"}}, {"$unwind": "$a"},
            {"$project": {"no": 1, "to": 1, "from": 1, "status": 1, "dep": 1, "local": {"$dateToString": {"date": "$dep", "timezone": "$a.tz", "format": "%Y-%m-%d %H:%M %z"}}, "free": {"$sum": {"$map": {"input": "$cabins", "in": {"$subtract": ["$$this.auth", "$$this.sold"]}}}}}}])

    # ------------------------------------------------------------ schedules
    def publish(self, first, days):
        """Makes flights out of the schedules: local departure times become UTC by the rules of the airport's zone, also in the hour that is missing or there twice."""
        local = {"$dateFromParts": {"year": {"$year": "$d"}, "month": {"$month": "$d"}, "day": {"$dayOfMonth": "$d"}, "hour": "$dep.h", "minute": "$dep.m", "timezone": "$a.tz"}}
        self.schedules.aggregate([
            {"$match": {"valid.from": {"$lte": first}, "valid.to": {"$gte": first}}},
            {"$set": {"d": {"$map": {"input": {"$range": [0, days]}, "in": {"$dateAdd": {"startDate": first, "unit": "day", "amount": "$$this"}}}}}}, {"$unwind": "$d"},
            {"$match": {"$expr": {"$gt": [{"$bitAnd": ["$days", {"$toInt": {"$pow": [2, {"$subtract": [{"$isoDayOfWeek": "$d"}, 1]}]}}]}, 0]}}},
            {"$lookup": {"from": "airports", "localField": "from", "foreignField": "_id", "as": "a"}}, {"$lookup": {"from": "airports", "localField": "to", "foreignField": "_id", "as": "b"}},
            {"$lookup": {"from": "planes", "localField": "plane", "foreignField": "_id", "as": "p"}},
            {"$set": {"a": {"$first": "$a"}, "b": {"$first": "$b"}, "p": {"$first": "$p"}}}, {"$set": {"utc": local}},
            {"$lookup": {"from": "rules", "let": {"base": "$base", "wk": {"$isoDayOfWeek": "$d"}}, "pipeline": [{"$sort": {"rank": 1}}, {"$project": {"cabin": 1, "price": {"$round": [{"$multiply": ["$$base", "$mult", {"$cond": [{"$gte": ["$$wk", 5]}, dec("1.15"), dec(1)]}]}, 2]}}}], "as": "fares"}},
            {"$project": {"_id": {"$concat": ["$_id", "/", {"$dateToString": {"date": "$d", "format": "%Y-%m-%d"}}]}, "no": "$_id", "date": {"$dateToString": {"date": "$d", "format": "%Y-%m-%d"}}, "from": 1, "to": 1, "plane": 1, "share": 1,
                "dep": "$utc", "arr": {"$dateAdd": {"startDate": "$utc", "unit": "minute", "amount": "$min"}}, "sched": "$utc", "tz": {"from": "$a.tz", "to": "$b.tz"}, "intl": {"$ne": ["$a.country", "$b.country"]},
                "status": {"$literal": "open"}, "v": {"$literal": Int64(1)}, "rows": "$p.rows",
                "cabins": {"$map": {"input": "$p.cabins", "in": {"$mergeObjects": ["$$this", {"sold": 0, "held": 0}]}}},
                "buckets": {"$map": {"input": "$p.buckets", "as": "k", "in": {"$let": {"vars": {"c": {"$first": {"$filter": {"input": "$p.cabins", "cond": {"$eq": ["$$this.c", "$$k.cab"]}}}}, "x": {"$first": {"$filter": {"input": "$fares", "cond": {"$eq": ["$$this._id", "$$k.fc"]}}}}},
                    "in": {"fc": "$$k.fc", "cab": "$$k.cab", "au": {"$toInt": {"$ceil": {"$multiply": ["$$c.auth", "$$k.frac"]}}}, "sold": 0, "price": "$$x.price"}}}}}}},
            {"$merge": {"into": "flights", "on": "_id", "whenMatched": "keepExisting", "whenNotMatched": "insert"}}])
        return self.flights.count_documents({"date": {"$gte": first.strftime("%Y-%m-%d")}})
    def retime(self, no, h, m):
        """The season's new departure time, in local time, for all flights that have not left."""
        self.schedules.update_one({"_id": no}, {"$set": {"dep": {"h": h, "m": m}}})
        parts = {"$dateToParts": {"date": "$sched", "timezone": "$tz.from"}}
        return self.flights.update_many({"no": no, "status": "open", "dep": {"$gt": self.now}}, [{"$set": {"_p": parts, "_len": {"$dateDiff": {"startDate": "$dep", "endDate": "$arr", "unit": "minute"}}}},
            {"$set": {"dep": {"$dateFromParts": {"year": "$_p.year", "month": "$_p.month", "day": "$_p.day", "hour": h, "minute": m, "timezone": "$tz.from"}}}},
            {"$set": {"sched": "$dep", "arr": {"$dateAdd": {"startDate": "$dep", "unit": "minute", "amount": "$_len"}}, "v": {"$add": ["$v", 1]}, "changes": {"$concatArrays": [{"$ifNull": ["$changes", []]}, [{"at": self.now, "was": "$sched"}]]}}}, {"$unset": ["_p", "_len"]}]).modified_count

    # ------------------------------------------------------------ search
    def direct(self, a, b, date, pax=1, cabin="Y"):
        """Flights that leave on a local date, with the cheapest class that has room, and local times."""
        return list(self.flights.aggregate([{"$match": {"from": a, "to": b, "date": date, "status": "open", "dep": {"$gt": self.now}}}] + self.priced(pax, cabin) + [{"$sort": {"price": 1, "dep": 1, "_id": 1}},
            {"$project": {"rows": 0, "buckets": 0}}]))
    def priced(self, pax, cabin):
        left = lambda x: {"$subtract": [f"{x}.au", f"{x}.sold"]}
        return [{"$set": {"cab": {"$first": {"$filter": {"input": "$cabins", "cond": {"$eq": ["$$this.c", cabin]}}}}}},
            {"$set": {"room": {"$subtract": ["$cab.auth", {"$add": ["$cab.sold", "$cab.held"]}]}, "offer": {"$first": {"$sortArray": {"input": {"$filter": {"input": "$buckets", "as": "k", "cond": {"$and": [{"$eq": ["$$k.cab", cabin]}, {"$gte": [left("$$k"), pax]}]}}}, "sortBy": {"price": 1}}}}}},
            {"$match": {"$expr": {"$gte": ["$room", pax]}, "offer": {"$ne": None}}}, {"$set": {"fc": "$offer.fc", "price": "$offer.price"}}, {"$unset": ["offer", "cab"]}]
    def connections(self, a, b, date, pax=1, cabin="Y", limit=10):
        """Trips with one or two changes. Each change needs the airport's minimum time and at most a day."""
        slim = {"$project": {"no": 1, "from": 1, "to": 1, "dep": 1, "arr": 1, "fc": 1, "price": 1, "room": 1}}
        hop = lambda last, name, extra: {"$lookup": {"from": "flights", "let": {"at": f"${last}.arr", "x": f"${last}.to"}, "pipeline": [{"$match": {"$expr": {"$and": [{"$eq": ["$from", "$$x"]},
            {"$gt": ["$dep", "$$at"]}, {"$lt": ["$dep", {"$dateAdd": {"startDate": "$$at", "unit": "hour", "amount": 24}}]}]}, "status": "open", **extra}}, *self.priced(pax, cabin), slim], "as": name}}
        ok = lambda p, q, m: {"$gte": [{"$dateDiff": {"startDate": f"${p}.arr", "endDate": f"${q}.dep", "unit": "minute"}}, f"${m}.mct"]}
        ap = lambda x, name: [{"$lookup": {"from": "airports", "localField": x, "foreignField": "_id", "as": name}}, {"$set": {name: {"$first": f"${name}"}}}]
        fin = lambda legs: [{"$project": {"_id": 0, "legs": [f"${x}" for x in legs], "price": {"$round": [{"$multiply": [{"$add": [f"${x}.price" for x in legs]}, dec("0.92")]}, 2]}, "mins": {"$dateDiff": {"startDate": f"${legs[0]}.dep", "endDate": f"${legs[-1]}.arr", "unit": "minute"}}}}]
        first = [{"$match": {"from": a, "date": date, "status": "open", "dep": {"$gt": self.now}, "to": {"$ne": b}}}, *self.priced(pax, cabin), slim, {"$project": {"l1": "$$ROOT", "_id": 0}}, *ap("l1.to", "m1"), hop("l1", "l2", {"to": {"$ne": a}}), {"$unwind": "$l2"}, {"$match": {"$expr": ok("l1", "l2", "m1")}}]
        return list(self.flights.aggregate([*first, {"$match": {"l2.to": b}}, *fin(["l1", "l2"]), {"$unionWith": {"coll": "flights", "pipeline": [*first, {"$match": {"l2.to": {"$nin": [a, b]}}}, *ap("l2.to", "m2"), hop("l2", "l3", {"to": b}), {"$unwind": "$l3"}, {"$match": {"$expr": ok("l2", "l3", "m2")}}, *fin(["l1", "l2", "l3"])]}},
            {"$sort": {"price": 1, "mins": 1, "legs._id": 1}}, {"$limit": limit}]))
    def reach(self, a, stops):
        return list(self.airports.aggregate([{"$match": {"_id": a}}, {"$graphLookup": {"from": "routes", "startWith": "$_id", "connectFromField": "to", "connectToField": "from", "as": "net", "maxDepth": stops, "depthField": "hops", "restrictSearchWithMatch": {"min": {"$lt": 800}}}},
            {"$unwind": "$net"}, {"$group": {"_id": "$net.to", "hops": {"$min": "$net.hops"}, "ways": {"$sum": 1}, "via": {"$addToSet": "$net.from"}}}, {"$set": {"via": {"$sortArray": {"input": "$via", "sortBy": 1}}}}, {"$sort": {"hops": 1, "_id": 1}}]))
    def nearby(self, a, km):
        p = self.airports.find_one({"_id": a}); return list(self.airports.aggregate([{"$geoNear": {"near": p["loc"], "distanceField": "m", "maxDistance": km * 1000, "query": {"_id": {"$ne": a}}, "spherical": True}},
            {"$lookup": {"from": "routes", "localField": "_id", "foreignField": "from", "pipeline": [{"$sort": {"min": 1, "_id": 1}}, {"$limit": 3}], "as": "out"}}, {"$project": {"city": 1, "km": {"$round": [{"$divide": ["$m", 1000]}, 1]}, "out._id": 1}}]))

    # ------------------------------------------------------------ booking
    def take(self, s, f, fc, k, over=0):
        """k seats of a class and its cabin, or None. Classes are nested: selling a dear one also uses up the cheaper ones."""
        cab = next(c for x, c, _ in CLASSES if x == fc); rank = [x for x, _, _ in CLASSES]; below = [x for x in rank if rank.index(x) >= rank.index(fc) and dict((a, b) for a, b, _ in CLASSES)[x] == cab]
        return self.flights.find_one_and_update({"_id": f, "status": {"$in": ["open", "delayed"]}, "$expr": {"$let": {"vars": {"b": {"$first": {"$filter": {"input": "$buckets", "cond": {"$eq": ["$$this.fc", fc]}}}}, "c": {"$first": {"$filter": {"input": "$cabins", "cond": {"$eq": ["$$this.c", cab]}}}}},
            "in": {"$and": [{"$gte": [{"$subtract": [{"$add": ["$$b.au", over]}, "$$b.sold"]}, k]}, {"$gte": [{"$subtract": [{"$add": ["$$c.auth", over]}, {"$add": ["$$c.sold", "$$c.held"]}]}, k]}]}}}},
            {"$inc": {"cabins.$[c].held": k, "buckets.$[b].sold": k, "v": 1}}, array_filters=[{"c.c": cab}, {"b.fc": {"$in": below}}], projection={"rows": 0}, return_document=ReturnDocument.AFTER, session=s)
    def give(self, s, f, fc, k, field):
        cab = next(c for x, c, _ in CLASSES if x == fc); rank = [x for x, _, _ in CLASSES]; below = [x for x in rank if rank.index(x) >= rank.index(fc) and dict((a, b) for a, b, _ in CLASSES)[x] == cab]
        self.flights.update_one({"_id": f}, {"$inc": {f"cabins.$[c].{field}": -k, "buckets.$[b].sold": -k, "v": 1}}, array_filters=[{"c.c": cab}, {"b.fc": {"$in": below}}], session=s)
    def event(self, s, kind, **x): 
        if s is None: self.events.insert_one({"_id": self.id("E"), "at": self.now, "kind": kind, **x})
    def hold(self, legs, pax, hours=24):
        """Takes seats on every leg or on none."""
        pnr = self.id("P"); k = sum(p["type"] != "INF" for p in pax)
        def go(s):
            segs = []
            for i, (f, fc) in enumerate(legs):
                got = self.take(s, f, fc, k)
                if not got: raise Refuse(f"no room on {f} in {fc}")
                segs.append({"n": i + 1, "f": f, "fc": fc, "st": "HK", "from": got["from"], "to": got["to"], "dep": got["dep"], "arr": got["arr"], "price": next(b["price"] for b in got["buckets"] if b["fc"] == fc), "seats": {}})
            b = {"_id": pnr, "status": "held", "pax": pax, "segs": segs, "made": self.now, "expires": self.now + dt.timedelta(hours=hours), "log": [{"at": self.now, "what": "made"}], "v": 1}
            self.bookings.insert_one(b, session=s); return pnr
        try: r = self.tx(go)
        except Refuse as x: return str(x)
        self.event(None, "held", pnr=pnr); return r
    def total(self, b, s=None):
        """The price, worked out by the database: children pay 75%, infants 10%, both ways on one ticket get 5% off."""
        return next(self.bookings.aggregate([{"$match": {"_id": b}}, {"$project": {"sum": {"$round": [{"$multiply": [{"$reduce": {"input": "$segs", "initialValue": dec(0), "in": {"$add": ["$$value", {"$cond": [{"$eq": ["$$this.st", "HK"]}, "$$this.price", 0]}]}}},
            {"$reduce": {"input": "$pax", "initialValue": dec(0), "in": {"$add": ["$$value", {"$switch": {"branches": [{"case": {"$eq": ["$$this.type", "CHD"]}, "then": dec("0.75")}, {"case": {"$eq": ["$$this.type", "INF"]}, "then": dec("0.1")}], "default": dec(1)}}]}}},
            {"$cond": [{"$eq": [{"$first": "$segs.from"}, {"$last": "$segs.to"}]}, dec("0.95"), 1]}]}, 2]}}}], session=s))["sum"]
    def ticket(self, pnr, key):
        """Pays. A key that was used before changes nothing."""
        def go(s):
            b = self.bookings.find_one({"_id": pnr, "status": "held", "expires": {"$gt": self.now}}, session=s)
            if not b: raise Refuse("not held")
            t = self.total(pnr, s); self.payments.insert_one({"_id": self.id("Y") if not s else f"Y-{pnr}", "key": key, "pnr": pnr, "amt": t, "at": self.now, "kind": "sale"}, session=s); k = sum(p["type"] != "INF" for p in b["pax"])
            for g in b["segs"]:
                cab = next(c for x, c, _ in CLASSES if x == g["fc"]); self.flights.update_one({"_id": g["f"], "cabins.c": cab}, {"$inc": {"cabins.$.held": -k, "cabins.$.sold": k, "v": 1}}, session=s)
            self.bookings.update_one({"_id": pnr}, {"$set": {"status": "ticketed", "paid": t}, "$unset": {"expires": 1}, "$push": {"log": {"at": self.now, "what": "paid", "amt": t}}, "$inc": {"v": 1}}, session=s); return t
        try: return self.tx(go)
        except (Refuse, DuplicateKeyError) as x: return type(x).__name__
    def cancel(self, pnr, only=None):
        """Gives seats back and refunds what the rules of each class say. `only`: one passenger's leg numbers."""
        def go(s):
            b = self.bookings.find_one({"_id": pnr, "status": {"$in": ["held", "ticketed"]}}, session=s)
            if not b: raise Refuse("nothing to cancel")
            k = sum(p["type"] != "INF" for p in b["pax"]); gone = [g for g in b["segs"] if g["st"] == "HK" and (not only or g["n"] in only)]
            for g in gone: self.give(s, g["f"], g["fc"], k, "sold" if b["status"] == "ticketed" else "held"); self.free(s, pnr, g["f"])
            back = next(self.bookings.aggregate([{"$match": {"_id": pnr}}, {"$unwind": "$segs"}, {"$match": {"segs.n": {"$in": [g["n"] for g in gone]}}}, {"$lookup": {"from": "rules", "localField": "segs.fc", "foreignField": "_id", "as": "r"}},
                {"$group": {"_id": "$_id", "back": {"$sum": {"$multiply": ["$segs.price", {"$first": "$r.refund"}, {"$size": "$pax"}]}}, "n": {"$count": {}}}}, {"$set": {"back": {"$round": ["$back", 2]}}}], session=s), {"back": dec(0)})["back"]
            if b["status"] == "ticketed": self.payments.insert_one({"_id": f"R-{pnr}-{b['v']}", "key": f"R-{pnr}-{b['v']}", "pnr": pnr, "amt": Decimal128(-back.to_decimal()), "at": self.now, "kind": "refund"}, session=s)
            done = "flown" if any(g["st"] in ("FL", "NS") for g in b["segs"]) else "cancelled"; left = len([g for g in b["segs"] if g["st"] == "HK"]) - len(gone)
            self.bookings.update_one({"_id": pnr}, {"$set": {"segs.$[g].st": "XX", "segs.$[g].seats": {}, **({} if left else {"status": done})}, "$push": {"log": {"$each": [{"at": self.now, "what": "cancelled", "n": [g["n"] for g in gone]}], "$slice": -12}}, "$inc": {"v": 1}, **({} if left else {"$unset": {"expires": 1}})}, array_filters=[{"g.n": {"$in": [g["n"] for g in gone]}}], session=s)
            return [back, [g["f"] for g in gone]]
        try: return self.tx(go)
        except Refuse as x: return str(x)
    def expire(self):
        """Holds that nobody paid. Each in a transaction of its own."""
        out = []
        for b in list(self.bookings.find({"status": "held", "expires": {"$lte": self.now}}, {"_id": 1}).sort("_id", 1)):
            out.append(self.cancel(b["_id"])); self.bookings.update_one({"_id": b["_id"], "status": "cancelled"}, {"$set": {"status": "expired"}})
        return out
    def rebook(self, pnr, n, f, fc, free=False, over=0):
        """One leg moves to another flight; the rest stays."""
        def go(s):
            b = self.bookings.find_one({"_id": pnr, "status": "ticketed", "segs": {"$elemMatch": {"n": n, "st": "HK"}}}, session=s)
            if not b: raise Refuse("no such leg")
            if any(x["f"] == f for x in b["segs"]): raise Refuse("on it already")
            g = b["segs"][n - 1]; k = sum(p["type"] != "INF" for p in b["pax"]); rule = self.rules.find_one({"_id": g["fc"]}, session=s)
            if not free and rule["change"] is None: raise Refuse("fare can't be changed")
            got = self.take(s, f, fc, k, over)
            if not got: raise Refuse("no room")
            if n > 1 and b["segs"][n - 2]["st"] == "HK" and b["segs"][n - 2]["arr"] > got["dep"] or n < len(b["segs"]) and b["segs"][n]["st"] == "HK" and b["segs"][n]["dep"] < got["arr"]: raise Refuse("legs overlap")
            self.give(s, g["f"], g["fc"], k, "sold"); self.free(s, pnr, g["f"]); cab = next(c for x, c, _ in CLASSES if x == fc)
            self.flights.update_one({"_id": f, "cabins": {"$elemMatch": {"c": cab}}}, {"$inc": {"cabins.$.held": -k, "cabins.$.sold": k}}, session=s)
            price = next(x["price"] for x in got["buckets"] if x["fc"] == fc); fee = dec(0) if free else rule["change"]
            r = self.bookings.find_one_and_update({"_id": pnr, "v": b["v"]}, [{"$set": {"segs": {"$map": {"input": "$segs", "as": "g", "in": {"$cond": [{"$eq": ["$$g.n", n]}, {"$mergeObjects": ["$$g", {"f": f, "fc": fc, "dep": got["dep"], "arr": got["arr"], "was": "$$g.f", "seats": {"$literal": {}}, "price": {"$cond": [free, "$$g.price", price]}}]}, "$$g"]}}},
                "v": {"$add": ["$v", 1]}, "log": {"$concatArrays": ["$log", [{"at": self.now, "what": "moved", "from": g["f"], "to": f, "fee": fee}]]}, "due": {"$cond": [free, "$due", {"$max": [dec(0), {"$add": [fee, {"$subtract": [price, g["price"]]}]}]}]}}}], projection={"log": {"$slice": -1}, "due": 1, "segs.f": 1}, return_document=ReturnDocument.AFTER, session=s)
            return r
        try: return self.tx(go)
        except Refuse as x: return str(x)

    # ------------------------------------------------------------ seats
    def free(self, s, pnr, f): self.flights.update_one({"_id": f, "rows.s.pnr": pnr}, {"$set": {"rows.$[].s.$[x].st": "free"}, "$unset": {"rows.$[].s.$[x].pnr": "", "rows.$[].s.$[x].p": ""}}, array_filters=[{"x.pnr": pnr}], session=s)
    def seat(self, pnr, f, p, row, letter):
        """One seat, if it is still free; the passenger's old one is given back in the same transaction."""
        def go(s):
            b = self.bookings.find_one({"_id": pnr, "status": "ticketed", "segs": {"$elemMatch": {"f": f, "st": "HK"}}, f"pax.{p}": {"$exists": True}}, session=s)
            if not b: raise Refuse("no booking")
            self.flights.update_one({"_id": f}, {"$set": {"rows.$[].s.$[x].st": "free"}, "$unset": {"rows.$[].s.$[x].pnr": "", "rows.$[].s.$[x].p": ""}}, array_filters=[{"x.pnr": pnr, "x.p": p}], session=s)
            got = self.flights.update_one({"_id": f, "rows": {"$elemMatch": {"r": row, "s": {"$elemMatch": {"l": letter, "st": "free"}}}}}, {"$set": {"rows.$[a].s.$[b].st": "taken", "rows.$[a].s.$[b].pnr": pnr, "rows.$[a].s.$[b].p": p}, "$inc": {"v": 1}}, array_filters=[{"a.r": row}, {"b.l": letter}], session=s).modified_count
            if not got: raise Refuse("taken")
            self.bookings.update_one({"_id": pnr, "segs.f": f}, {"$set": {f"segs.$.seats.{p}": f"{row}{letter}"}, "$inc": {"v": 1}}, session=s); return f"{row}{letter}"
        try: return self.tx(go)
        except Refuse as x: return str(x)
    def together(self, f, cabin, k):
        """Rows with k free seats side by side, the best first."""
        return list(self.flights.aggregate([{"$match": {"_id": f}}, {"$unwind": {"path": "$rows", "includeArrayIndex": "i"}}, {"$match": {"rows.cab": cabin}},
            {"$set": {"run": {"$reduce": {"input": "$rows.s", "initialValue": {"best": [], "cur": []}, "in": {"$let": {"vars": {"c": {"$cond": [{"$eq": ["$$this.st", "free"]}, {"$concatArrays": ["$$value.cur", ["$$this.l"]]}, []]}}, "in": {"cur": "$$c", "best": {"$cond": [{"$gt": [{"$size": "$$c"}, {"$size": "$$value.best"}]}, "$$c", "$$value.best"]}}}}}}}},
            {"$match": {"$expr": {"$gte": [{"$size": "$run.best"}, k]}}}, {"$project": {"_id": 0, "i": 1, "row": "$rows.r", "seats": {"$slice": ["$run.best", k]}, "exit": {"$anyElementTrue": {"$map": {"input": "$rows.s", "in": {"$in": ["exit", "$$this.f"]}}}}, "waste": {"$subtract": [{"$size": "$run.best"}, k]}}}, {"$sort": {"waste": 1, "row": 1}}]))
    def picture(self, f):
        return list(self.flights.aggregate([{"$match": {"_id": f}}, {"$project": {"map": {"$map": {"input": "$rows", "as": "w", "in": {"$concat": [{"$toString": "$$w.r"}, " ", {"$reduce": {"input": "$$w.s", "initialValue": "", "in": {"$concat": ["$$value", {"$cond": [{"$eq": ["$$this.st", "free"]}, "$$this.l", "-"]}]}}}]}}},
            "free": {"$arrayToObject": {"$map": {"input": {"$setUnion": "$rows.cab"}, "as": "c", "in": [ "$$c", {"$sum": {"$map": {"input": {"$filter": {"input": "$rows", "as": "w", "cond": {"$eq": ["$$w.cab", "$$c"]}}}, "in": {"$size": {"$filter": {"input": "$$this.s", "as": "z", "cond": {"$eq": ["$$z.st", "free"]}}}}}}}]}}}}}]))
    def autoseat(self, f):
        """Everybody without a seat gets one, by wish, before the doors open."""
        out = []
        for b in list(self.bookings.find({"status": "ticketed", "segs": {"$elemMatch": {"f": f, "st": "HK"}}}).sort([("made", 1), ("_id", 1)])):
            g = next(g for g in b["segs"] if g["f"] == f); cab = next(c for x, c, _ in CLASSES if x == g["fc"]); need = [i for i, p in enumerate(b["pax"]) if p["type"] != "INF" and str(i) not in g["seats"]]
            if not need: continue
            rows = self.together(f, cab, len(need)) if len(need) <= 3 else []
            spots = [(rows[0]["row"], l) for l in rows[0]["seats"]] if rows else [(w["r"], z["l"]) for w in self.flights.find_one({"_id": f}, {"rows": 1})["rows"] if w["cab"] == cab for z in w["s"] if z["st"] == "free"]
            out += [self.seat(b["_id"], f, i, *sp) for i, sp in zip(need, spots)]
            if len(spots) < len(need): out.append(["no seat", b["_id"], len(need) - len(spots)])
        return out
    def swap(self, f, plane):
        """Another aircraft: new seat map, seats that still exist are kept, limits are worked out again."""
        p = self.planes.find_one({"_id": plane}); old = self.flights.find_one({"_id": f, "status": {"$in": ["open", "delayed"]}})
        if not old or {c["c"] for c in old["cabins"] if c["sold"] + c["held"]} - {c["c"] for c in p["cabins"]}: return "can't"
        def go(s):
          r = self.flights.update_one({"_id": f, "v": old["v"]}, [{"$set": {"plane": plane, "v": {"$add": ["$v", 1]}, "_old": {"$reduce": {"input": "$rows", "initialValue": [], "in": {"$concatArrays": ["$$value", {"$map": {"input": {"$filter": {"input": "$$this.s", "as": "z", "cond": {"$eq": ["$$z.st", "taken"]}}}, "as": "z", "in": {"$mergeObjects": ["$$z", {"r": "$$this.r", "cab": "$$this.cab"}]}}}]}}}}},
            {"$set": {"rows": {"$map": {"input": {"$literal": p["rows"]}, "as": "w", "in": {"$mergeObjects": ["$$w", {"s": {"$map": {"input": "$$w.s", "as": "z", "in": {"$let": {"vars": {"o": {"$first": {"$filter": {"input": "$_old", "cond": {"$and": [{"$eq": ["$$this.r", "$$w.r"]}, {"$eq": ["$$this.l", "$$z.l"]}, {"$eq": ["$$this.cab", "$$w.cab"]}]}}}}}, "in": {"$cond": [{"$ne": [{"$type": "$$o"}, "missing"]}, {"$mergeObjects": ["$$z", {"st": "taken", "pnr": "$$o.pnr", "p": "$$o.p"}]}, "$$z"]}}}}}}]}}},
              "cabins": {"$map": {"input": {"$literal": p["cabins"]}, "as": "c", "in": {"$mergeObjects": [{"sold": 0, "held": 0}, {"$first": {"$filter": {"input": "$cabins", "cond": {"$eq": ["$$this.c", "$$c.c"]}}}}, "$$c"]}}}}},
            {"$set": {"lost": {"$filter": {"input": "$_old", "as": "o", "cond": {"$not": [{"$anyElementTrue": [{"$map": {"input": "$rows", "as": "w", "in": {"$anyElementTrue": [{"$map": {"input": "$$w.s", "as": "z", "in": {"$and": [{"$eq": ["$$z.pnr", "$$o.pnr"]}, {"$eq": ["$$z.p", "$$o.p"]}]}}}]}}}]}]}}}}}, {"$unset": "_old"}], session=s)
          lost = self.flights.find_one({"_id": f}, {"lost": 1, "cabins": 1}, session=s)
          for z in lost.get("lost", []) if r.modified_count else []: self.bookings.update_one({"_id": z["pnr"], "segs.f": f}, {"$unset": {f"segs.$.seats.{z['p']}": ""}, "$inc": {"v": 1}}, session=s)
          return [r.modified_count, lost]
        return self.tx(go)

    # ------------------------------------------------------------ operations
    def delay(self, f, minutes):
        self.flights.update_one({"_id": f, "status": {"$in": ["open", "delayed"]}}, [{"$set": {"dep": {"$dateAdd": {"startDate": "$dep", "unit": "minute", "amount": minutes}}, "arr": {"$dateAdd": {"startDate": "$arr", "unit": "minute", "amount": minutes}}, "status": "delayed", "late": {"$add": [{"$ifNull": ["$late", 0]}, minutes]}, "v": {"$add": ["$v", 1]}}}])
        x = self.flights.find_one({"_id": f}, {"dep": 1, "arr": 1}); 
        return self.bookings.update_many({"segs": {"$elemMatch": {"f": f, "st": "HK"}}}, {"$set": {"segs.$[g].dep": x["dep"], "segs.$[g].arr": x["arr"]}, "$inc": {"v": 1}}, array_filters=[{"g.f": f}]).modified_count
    def missed(self, f):
        """Who misses the next flight because of this one, worked out from both flights and the airport's minimum time."""
        return list(self.bookings.aggregate([{"$match": {"status": "ticketed", "segs.f": f}}, {"$set": {"i": {"$indexOfArray": ["$segs.f", f]}}}, {"$set": {"g": {"$arrayElemAt": ["$segs", "$i"]}, "next": {"$arrayElemAt": ["$segs", {"$add": ["$i", 1]}]}}}, {"$match": {"next": {"$exists": True}, "next.st": "HK", "g.st": "HK"}},
            {"$lookup": {"from": "airports", "localField": "next.from", "foreignField": "_id", "as": "a"}}, {"$unwind": "$a"}, {"$set": {"gap": {"$dateDiff": {"startDate": "$g.arr", "endDate": "$next.dep", "unit": "minute"}}}}, {"$match": {"$expr": {"$lt": ["$gap", "$a.mct"]}}},
            {"$lookup": {"from": "members", "localField": "pax.member", "foreignField": "_id", "as": "m"}}, {"$project": {"gap": 1, "mct": "$a.mct", "next": "$next.f", "n": "$next.n", "fc": "$next.fc", "to": "$next.to", "tiers": {"$sortArray": {"input": "$m.tier", "sortBy": 1}}}}, {"$sort": {"gap": 1, "_id": 1}}]))
    def cancel_flight(self, f):
        """The flight is off. Everybody goes to the next flights with room, by tier, then fare, then time of booking; overbooking is allowed by 2. Who finds none is refunded."""
        x = self.flights.find_one_and_update({"_id": f, "status": {"$in": ["open", "delayed"]}}, {"$set": {"status": "cancelled"}, "$inc": {"v": 1}}, projection={"rows": 0})
        if not x: return "not open"
        people = list(self.bookings.aggregate([{"$match": {"status": {"$in": ["held", "ticketed"]}, "segs": {"$elemMatch": {"f": f, "st": "HK"}}}}, {"$set": {"g": {"$first": {"$filter": {"input": "$segs", "cond": {"$eq": ["$$this.f", f]}}}}}},
            {"$lookup": {"from": "members", "let": {"m": "$pax.member"}, "pipeline": [{"$match": {"$expr": {"$in": ["$_id", {"$ifNull": ["$$m", []]}]}}}, {"$group": {"_id": None, "t": {"$max": {"$indexOfArray": [["Base", "Silver", "Gold", "Platinum"], "$tier"]}}}}], "as": "m"}},
            {"$lookup": {"from": "rules", "localField": "g.fc", "foreignField": "_id", "as": "r"}}, {"$set": {"prio": {"$ifNull": [{"$first": "$m.t"}, -1]}, "rank": {"$first": "$r.rank"}}}, {"$sort": {"prio": -1, "rank": 1, "made": 1, "_id": 1}}, {"$project": {"status": 1, "n": "$g.n", "fc": "$g.fc", "prio": 1, "size": {"$size": "$pax"}}}]))
        out = []
        for b in people:
            if b["status"] == "held": out.append([b["_id"], self.cancel(b["_id"])]); continue
            alt = list(self.flights.find({"from": x["from"], "to": x["to"], "status": "open", "dep": {"$gt": x["dep"], "$lt": x["dep"] + dt.timedelta(days=4)}}, {"_id": 1}).sort("dep", 1).limit(4)); res = "none"
            for a in alt:
                res = self.rebook(b["_id"], b["n"], a["_id"], b["fc"], True, 2)
                if not isinstance(res, str): break
            if isinstance(res, str): res = [res, self.cancel(b["_id"], [b["n"]])]
            out.append([b["_id"], res])
        return out
    def wait(self, pnr, n, f, fc, prio): self.waitlist.insert_one({"_id": self.id("W"), "pnr": pnr, "n": n, "f": f, "fc": fc, "prio": prio, "at": self.now}); return True
    def clear_waitlist(self, f):
        out = []
        for _ in range(4):
            w = self.waitlist.find_one_and_delete({"f": f}, sort=[("prio", -1), ("at", 1), ("_id", 1)])
            if not w: break
            out.append([w["pnr"], self.rebook(w["pnr"], w["n"], f, w["fc"])])
        return out
    def depart(self, f):
        """Doors close: who is flown gets miles, 7% don't show up. Everything in one transaction."""
        seats = self.autoseat(f); r = random.Random(f)
        def go(s):
            x = self.flights.find_one_and_update({"_id": f, "status": {"$in": ["open", "delayed"]}}, {"$set": {"status": "departed", "off": self.now}, "$inc": {"v": 1}}, projection={"rows": 0}, session=s)
            if not x: raise Refuse("not open")
            km = next(self.routes.aggregate([{"$match": {"_id": f"{x['from']}-{x['to']}"}}, {"$project": {"mi": {"$toLong": {"$multiply": ["$min", 8]}}}}], session=s))["mi"]; ops, led = [], []
            for b in self.bookings.find({"status": "ticketed", "segs": {"$elemMatch": {"f": f, "st": "HK"}}}, session=s).sort("_id", 1):
                g = next(g for g in b["segs"] if g["f"] == f); show = r.random() > .07; last = all(o["st"] != "HK" for o in b["segs"] if o["f"] != f)
                ops.append(UpdateOne({"_id": b["_id"], "segs.f": f}, {"$set": {"segs.$.st": "FL" if show else "NS", **({"status": "flown"} if last else {})}, "$inc": {"v": 1}}))
                for i, p in enumerate(b["pax"]):
                    if show and p.get("member") and str(i) in g["seats"]: led.append((p["member"], b["_id"], i, int(km * RULES[g["fc"]][2])))
            if ops: self.bookings.bulk_write(ops, ordered=False, session=s)
            for m, pnr, i, mi in led:
                mem = self.members.find_one({"_id": m}, session=s); mi += int(mi * dict((t, b) for t, _, b in TIERS)[mem["tier"]])
                self.ledger.insert_one({"_id": f"{pnr}-{f}-{i}", "member": m, "ref": f"{pnr}/{f}/{i}", "kind": "fly", "miles": Int64(mi), "left": Int64(mi), "at": self.now, "expires": self.now + dt.timedelta(days=120)}, session=s)
                self.members.update_one({"_id": m}, {"$inc": {"miles": Int64(mi)}, "$max": {"last": self.now}, "$push": {"recent": {"$each": [{"f": f, "mi": mi}], "$position": 0, "$slice": 5}}, "$addToSet": {"been": {"$each": [x["from"], x["to"]]}}}, session=s)
            return [len(ops), led]
        try: return [seats, self.tx(go)]
        except Refuse as x: return str(x)

    # ------------------------------------------------------------ miles
    def tiers(self):
        """Every member's tier by the miles flown in the last 365 days."""
        self.members.aggregate([{"$lookup": {"from": "ledger", "localField": "_id", "foreignField": "member", "pipeline": [{"$match": {"kind": "fly", "at": {"$gt": self.now - dt.timedelta(days=365)}}}, {"$group": {"_id": None, "s": {"$sum": "$miles"}}}], "as": "y"}}, {"$set": {"year": {"$ifNull": [{"$first": "$y.s"}, 0]}}},
            {"$project": {"tier": {"$switch": {"branches": [{"case": {"$gte": ["$year", n]}, "then": t} for t, n, _ in TIERS[:-1]], "default": "Base"}}, "year": {"$toLong": "$year"}}}, {"$merge": {"into": "members", "whenMatched": [{"$set": {"since": {"$cond": [{"$eq": ["$tier", "$$new.tier"]}, "$since", self.now]}, "tier": "$$new.tier", "year": "$$new.year"}}], "whenNotMatched": "discard"}}])
        return list(self.members.aggregate([{"$sortByCount": "$tier"}, {"$sort": {"_id": 1}}]))
    def redeem(self, m, miles, ref):
        """Spends the oldest miles first."""
        def go(s):
            if not self.members.find_one_and_update({"_id": m, "miles": {"$gte": miles}}, {"$inc": {"miles": Int64(-miles)}}, session=s): raise Refuse("not enough")
            need, used = miles, []
            for l in self.ledger.find({"member": m, "left": {"$gt": 0}, "expires": {"$gt": self.now}}, session=s).sort([("expires", 1), ("_id", 1)]):
                k = min(need, l["left"]); need -= k; used.append({"l": l["_id"], "k": Int64(k)}); self.ledger.update_one({"_id": l["_id"]}, {"$inc": {"left": Int64(-k)}}, session=s)
                if not need: break
            if need: raise Refuse("expired")
            self.ledger.insert_one({"_id": f"S-{ref}", "member": m, "ref": ref, "kind": "spend", "miles": Int64(-miles), "at": self.now, "used": used}, session=s); return used
        try: return self.tx(go)
        except (Refuse, DuplicateKeyError) as x: return type(x).__name__
    def lapse(self):
        out = []
        for l in list(self.ledger.find({"left": {"$gt": 0}, "expires": {"$lte": self.now}}).sort("_id", 1)):
            def go(s):
                k = self.ledger.find_one_and_update({"_id": l["_id"], "left": {"$gt": 0}}, {"$set": {"left": Int64(0)}}, session=s)["left"]
                self.ledger.insert_one({"_id": f"L-{l['_id']}", "member": l["member"], "ref": f"L-{l['_id']}", "kind": "lapse", "miles": Int64(-k), "at": self.now}, session=s); return self.members.update_one({"_id": l["member"]}, {"$inc": {"miles": Int64(-k)}}, session=s).modified_count
            out.append(self.tx(go))
        return out
    def statement(self, m):
        return list(self.ledger.aggregate([{"$match": {"member": m}}, {"$setWindowFields": {"partitionBy": {"$dateTrunc": {"date": "$at", "unit": "quarter", "timezone": "Pacific/Auckland"}}, "sortBy": {"at": 1, "_id": 1}, "output": {"run": {"$sum": "$miles", "window": {"documents": ["unbounded", "current"]}}, "n": {"$sum": 1, "window": {"documents": ["unbounded", "current"]}}}}},
            {"$setWindowFields": {"sortBy": {"at": 1}, "output": {"last90": {"$sum": "$miles", "window": {"range": [-90, "current"], "unit": "day"}}, "gap": {"$shift": {"output": "$at", "by": -1}}}}} , {"$project": {"kind": 1, "miles": 1, "run": 1, "n": 1, "last90": 1, "days": {"$dateDiff": {"startDate": "$gap", "endDate": "$at", "unit": "day", "timezone": "Pacific/Apia"}}}}, {"$sort": {"n": 1, "_id": 1}}]))
