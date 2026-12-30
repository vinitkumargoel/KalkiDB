"""Each difference of the README, as small as it gets. usage: repro.py [number]      ends with 1 while one of the first three is there"""
import sys
import bson
from base import *
dbs = both("electricity_repro"); wrong = 0
at = lambda s: dt.datetime.fromisoformat(s + "+00:00")


def show(n, title, setup, *asks):
    global wrong
    if len(sys.argv) > 1 and sys.argv[1] != str(n): return
    print(f"\n{n}. {title}")
    for d in dbs: d.client.drop_database(d.name); setup(d)
    for text, f in asks:
        out = []
        for d in dbs:
            try: out.append(answer(f, d))
            except bson.errors.InvalidBSON as e: out.append(f"the driver can't read the reply: {e}")
        same = isinstance(out[0], type(out[1])) and not differ(*out); wrong += not same and n < 4
        text_of = lambda x: ", ".join(str(y)[:19] if isinstance(y, dt.datetime) else str(y) for y in x) if isinstance(x, list) else str(x)
        print(f"   {text}\n      MongoDB  {text_of(out[0])}\n      KalkiDB  {text_of(out[1])}{'' if same else '      <- differs'}")


one = lambda e: lambda d: next(d.aggregate([{"$documents": [{}]}, {"$project": {"x": e}}]))["x"]
day = lambda t, z: {"$dateTrunc": {"date": at(t), "unit": "day", "timezone": z}}
show(1, "The day on which a country ends summer time for good begins an hour late", lambda d: None,
     ("local day of 2022-10-30 05:30 UTC, 00:30 in Mexico City: midnight was 05:00", one(day("2022-10-30T05:30:00", "America/Mexico_City"))),
     ("week from Sunday, for Thursday of that week", one({"$dateTrunc": {"date": at("2022-11-03T12:00:00"), "unit": "week", "timezone": "America/Mexico_City"}})),
     ("the text 2022-10-30 00:30 of Mexico City in UTC", one({"$dateFromString": {"dateString": "2022-10-30T00:30:00", "timezone": "America/Mexico_City"}})),
     ("$dateFromParts for the same", one({"$dateFromParts": {"year": 2022, "month": 10, "day": 30, "minute": 30, "timezone": "America/Mexico_City"}})),
     ("the day before, which is right", one(day("2022-10-29T12:00:00", "America/Mexico_City"))))


def mixed(d):
    d.r.insert_many([{"kwh": D(x), "meter": "M1"} for x in ("NaN", "-1", "2")]); d.r.create_index("kwh")
show(2, "distinct with $lt or $lte and an index also gives NaN", mixed,
     ("distinct kwh where kwh <= 0", lambda d: d.r.distinct("kwh", {"kwh": {"$lte": 0}})), ("find with the same filter", lambda d: [x["kwh"] for x in d.r.find({"kwh": {"$lte": 0}})]))


def huge(x):
    def f(d): d.r.insert_one({"kwh": D(x), "meter": "M1"}); d.r.create_index([("kwh", 1), ("meter", 1)])
    return f
for x in ("1E+300", "1E-6100"):
    show(3, f"distinct by the second field of an index gives a broken value when the first is a decimal such as {x}", huge(x), ("distinct meter where kwh > 0", lambda d: d.r.distinct("meter", {"kwh": {"$gt": 0}})))
show(4, "An hour that comes twice, in zones that had summer time on 1 January 1970", lambda d: None,
     ("2026-04-05 02:30 in Hobart", one({"$dateFromString": {"dateString": "2026-04-05T02:30:00", "timezone": "Australia/Hobart"}})), ("the same in Sydney, whose clocks are the same", one({"$dateFromString": {"dateString": "2026-04-05T02:30:00", "timezone": "Australia/Sydney"}})),
     ("2026-04-04 23:30 in Santiago", one({"$dateFromString": {"dateString": "2026-04-04T23:30:00", "timezone": "America/Santiago"}})))
show(5, "$dateAdd into an hour that comes twice, in zones whose winter time counts as the special one", lambda d: None,
     ("a day after 2026-10-24 01:30 in Dublin", one({"$dateAdd": {"startDate": at("2026-10-24T00:30:00"), "unit": "day", "amount": 1, "timezone": "Europe/Dublin"}})), ("the same in London", one({"$dateAdd": {"startDate": at("2026-10-24T00:30:00"), "unit": "day", "amount": 1, "timezone": "Europe/London"}})))


low = at("2026-01-01T00:00:00")
show(6, "Not KalkiDB's fault: $fill after $densify", lambda d: d.r.insert_many([{"m": m, "t": low - dt.timedelta(hours=5), "x": 5} for m in (1, 2)]),
     ("the last value should be carried on: 5 six times", lambda d: [x.get("x") for x in d.r.aggregate([{"$densify": {"field": "t", "partitionByFields": ["m"], "range": {"step": 1, "unit": "hour", "bounds": [low, low + dt.timedelta(hours=2)]}}}, {"$fill": {"partitionBy": "$m", "sortBy": {"t": 1}, "output": {"x": {"method": "locf"}}}}, {"$sort": {"m": 1, "t": 1}}])]))
for d in dbs: d.client.drop_database(d.name)
sys.exit(wrong > 0)
