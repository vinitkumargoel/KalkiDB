"""Operators on dates: every type in every argument, constant and from a field; zones, units, limits and missing or unknown names."""
import datetime, os, random
from bson import Binary, Code, DatetimeMS, Decimal128 as Dec, Int64 as L, MaxKey, MinKey, ObjectId, Regex, Timestamp
R = random.Random(3)
D = datetime.datetime
A = D(2024, 1, 31, 13, 45, 30, 123000)
TYPES = [None, 5, L(7), 1.5, 2.0, Dec("3"), Dec("3.5"), float("nan"), float("inf"), "x", "", "day", "UTC", True, False, [], [1], {}, {"a": 1}, A, ObjectId("65ba4e5a0000000000000000"), ObjectId("f5ba4e5a0000000000000000"), Timestamp(1700000000, 5), Timestamp(4000000000, 5), Binary(b"ab"), Binary(b"ab", 5), Regex("a", "i"), Code("x"), MinKey(), MaxKey()]
DATES = [A, D(1969, 12, 31, 23, 59, 59, 999000), D(1970, 1, 1), D(2024, 2, 29), D(2023, 12, 31, 23, 30), D(2021, 1, 3), D(1, 1, 1), D(9999, 12, 31, 23, 59, 59), D(1900, 2, 28), D(2024, 3, 10, 7, 30), D(2024, 11, 3, 5, 30), D(2024, 11, 3, 6, 30), D(1883, 11, 18, 17), D(2500, 7, 1), DatetimeMS(-62167219200001), DatetimeMS(253402300800000), DatetimeMS(2**63 - 1), DatetimeMS(-2**63), DatetimeMS(2**53)]
ZONES = ["UTC", "GMT", "Etc/UTC", "America/New_York", "Europe/London", "Asia/Kolkata", "Asia/Kathmandu", "Australia/Lord_Howe", "America/St_Johns", "Pacific/Apia", "Africa/Monrovia", "+05:30", "-0330", "+14", "-00:30", "+00:00", "+99:99", "EST", "EST5EDT", "Africa/Casablanca", "Europe/Dublin"]
BADZONES = ["", "Z", "z", "x", "utc", "+5", "+05:3", "05:30", " UTC", "America", "America/", "America//New_York", "/UTC", "../UTC", "posix/UTC", "posixrules", "localtime", "right/UTC", "America/New_York ", "Étc", "+0a:00", "+", "-", 5, None, [], True]
UNITS = ["year", "quarter", "month", "week", "day", "hour", "minute", "second", "millisecond"]
PART = ["$year", "$month", "$dayOfMonth", "$hour", "$minute", "$second", "$millisecond", "$dayOfWeek", "$dayOfYear", "$week", "$isoWeek", "$isoWeekYear", "$isoDayOfWeek"]
DATA = {"t": [{"_id": i, "v": v} for i, v in enumerate(TYPES)] + [{"_id": 99}], "d": [{"_id": i, "d": d} for i, d in enumerate(DATES)], "z": [{"_id": i, "z": z, "d": d} for i, (z, d) in enumerate((z, d) for z in ZONES for d in DATES[:14])]}

def one(e, i=0, c="t"): return (c, [{"$match": {"_id": i}}, {"$project": {"_id": 0, "r": e}}])
def all_(e, c): return (c, [{"$sort": {"_id": 1}}, {"$project": {"r": e}}])
def lit(v): return {"$literal": v}
FULL = {op: {"date": A, "timezone": "Europe/London"} for op in PART}
FULL |= {"$dateToString": {"date": A, "timezone": "Europe/London", "format": "%Y %z", "onNull": 1}, "$dateToParts": {"date": A, "timezone": "Europe/London", "iso8601": True},
    "$dateFromParts": {"year": 2024, "month": 2, "day": 3, "hour": 4, "minute": 5, "second": 6, "millisecond": 7, "timezone": "Europe/London"},
    "$dateAdd": {"startDate": A, "unit": "day", "amount": 2, "timezone": "Europe/London"}, "$dateSubtract": {"startDate": A, "unit": "day", "amount": 2, "timezone": "Europe/London"},
    "$dateDiff": {"startDate": A, "endDate": D(2024, 5, 1), "unit": "week", "timezone": "Europe/London", "startOfWeek": "mon"},
    "$dateTrunc": {"date": A, "unit": "week", "binSize": 2, "timezone": "Europe/London", "startOfWeek": "mon"},
    "$dateFromString": {"dateString": "2024-01-31", "timezone": "Europe/London", "format": "%Y-%m-%d", "onError": 1, "onNull": 2}}
ISO = {"isoWeekYear": 2024, "isoWeek": 5, "isoDayOfWeek": 2, "hour": 3}
CASES = [one({op: "$v"}, i) for op in PART for i in [*range(len(TYPES)), 99]]
CASES += [one({op: lit(v)}) for op in PART[:1] + PART[-2:] for v in TYPES]
CASES += [one({op: a}) for op in FULL for a in (5, None, "x", "$v", [], [A], [A, A], [[A]], {}, [{}], {"x": 1}, {"date": A}, [{"date": A}], {"date": A, "x": 1}, {"timezone": "UTC"}, {"timezone": "x"}, {"$literal": A}, {"$nope": 1}, {"date": A, "$x": 1})]
# every type in every argument, the others as they should be; constant, from a field, and the other way around
for op, full in [*FULL.items(), ("$dateFromParts", ISO)]:
    for k in full:
        CASES += [one({op: {**full, k: lit(v)}}) for v in TYPES]
        CASES += [one({op: {**full, k: "$v"}}, i) for i in [*range(len(TYPES)), 99]]
        first = next(iter(full))
        CASES += [one({op: {**full, first: "$zz" if k != first else "$v", k: lit(v)}}) for v in TYPES if k != first]
        CASES += [one({op: {x: y for x, y in full.items() if x != k}})]
        CASES += [one({op: {**full, k: {"$divide": [1, 0]}}}), one({op: {**full, k: {"$divide": [1, "$v"]}}}, 13)]
    CASES += [one({op: {**full, "x": 1}}), one({op: {**full, "x": 1, next(iter(full)): None}})]
    # two wrong ones: which counts?
    keys = list(full)
    CASES += [one({op: {**full, a: lit(x), b: lit(y)}}) for a in keys for b in keys if a < b for x in (None, 5, "x") for y in (None, 5, "x")]
    CASES += [one({op: {**full, a: {"$ifNull": ["$zz", lit(x)]}, b: {"$ifNull": ["$zz", lit(y)]}}}) for a in keys for b in keys if a < b for x in (None, 5, "x") for y in (None, 5, "x")]
# zones
CASES += [all_({op: {"date": "$d", "timezone": z}}, "d") for op in PART for z in ZONES[:16]]
CASES += [all_({op: {"date": "$d", "timezone": "$z"}}, "z") for op in PART]
CASES += [one({"$hour": {"date": d, "timezone": lit(z)}}) for z in BADZONES for d in (A, None, "$zz", "$v")]
CASES += [one({"$dateDiff": {"startDate": A, "endDate": A, "unit": "day", "timezone": lit(z)}}) for z in BADZONES]
FORMATS = ["%Y-%m-%dT%H:%M:%S.%LZ", "%Y%m%d", "", "abc", "%%", "%j %w %u %U %V %G", "%B %b", "%z %Z", "é %Y ☃", "%Y %", "%q", "%", "%y", "%%%", "%Y%", "%a", "%D", "%f", "% Y"]
for z in (None, *ZONES):
    for f in (None, "%Y %z %Z", "%G-%V-%u %j %U %w"):
        CASES.append(all_({"$dateToString": {"date": "$d", **({"timezone": z} if z else {}), **({"format": f} if f else {})}}, "d")) if z in (None, "UTC", "+00:00") else None
        CASES.append(("d", [{"$match": {"_id": {"$lt": 14}}}, {"$sort": {"_id": 1}}, {"$project": {"r": {"$dateToString": {"date": "$d", **({"timezone": z} if z else {}), **({"format": f} if f else {})}}}}]))
CASES += [one({"$dateToString": {"date": d, "format": f}}, i, "d") for f in FORMATS for d in (A, "$d", None, "$zz") for i in (0, 14, 15, 16)]
CASES += [one({"$dateToParts": {"date": "$d", "timezone": z, "iso8601": iso}}, i, "d") for z in ZONES[:10] for iso in (True, False) for i in range(len(DATES))]
# from parts
NUMS = [0, 1, -1, 13, 60, 366, 32767, 32768, -32768, -32769, L(2**31), 2**40, 2**62, 2**63 - 1, -2**63, 1.0, 1.5, Dec("2"), Dec("1E+40"), 9999, 10000, 1e300]
for full in (FULL["$dateFromParts"], ISO):
    CASES += [one({"$dateFromParts": {**full, k: n}}) for k in full if k != "timezone" for n in NUMS]
CASES += [one({"$dateFromParts": {"year": R.randint(1, 9999), "month": R.randint(-20, 20), "day": R.randint(-400, 400), "hour": R.randint(-99, 99), "minute": R.randint(-999, 999), "second": R.randint(-9999, 9999), "millisecond": R.randint(-99999, 99999), "timezone": R.choice(ZONES)}}) for _ in range(150)]
CASES += [one({"$dateFromParts": {"isoWeekYear": R.randint(1, 9999), "isoWeek": R.randint(-60, 70), "isoDayOfWeek": R.randint(-20, 20), "timezone": R.choice(ZONES)}}) for _ in range(100)]
CASES += [one({"$dateFromParts": a}) for a in ({"month": 1}, {"isoWeek": 1}, {"year": 1, "isoWeek": 1}, {"isoWeekYear": 1, "day": 1}, {"year": 1, "isoWeekYear": 1}, {"timezone": "UTC"}, {"year": "$zz"}, {"year": 2024, "month": "$zz"}, {"year": 0, "month": 99999}, {"year": 0, "month": "x"}, {"hour": 1})]
# local times that a clock change skips or repeats
GAPS = [(2024, 3, 10, h, m) for h in (1, 2, 3) for m in (0, 30, 59)] + [(2024, 11, 3, h, m) for h in (0, 1, 2) for m in (0, 30, 59)] + [(2024, 3, 31, h, 30) for h in (0, 1, 2, 3)] + [(2024, 10, 27, h, 30) for h in (0, 1, 2, 3)] + [(2011, 12, 30, 5, 0), (2024, 4, 7, 1, 45), (2024, 10, 6, 2, 15)]
CASES += [one({"$dateFromParts": {"year": y, "month": m, "day": d, "hour": h, "minute": n, "timezone": z}}) for y, m, d, h, n in GAPS for z in ("America/New_York", "Europe/London", "Europe/Berlin", "Australia/Lord_Howe", "Pacific/Apia", "Europe/Dublin", "Africa/Casablanca")]
# arithmetic
AMOUNTS = [0, 1, -1, 5, -14, 100, 2**31, L(2**40), 2**63 - 1, -2**63, 1.0, 1.5, Dec("2"), 292000000, 584942417, 584942418, 7019309015, 7019309016, 2339769671, 30500568904, 30500568905, 213503982334, 213503982335, 5124095576039, 5124095576040, 307445734562399, 307445734562400, 18446744073743999, 18446744073744000]
CASES += [one({op: {"startDate": d, "unit": u, "amount": n}}) for op in ("$dateAdd", "$dateSubtract") for u in UNITS for n in AMOUNTS for d in (A, DATES[16], DATES[17])]
CASES += [all_({"$dateAdd": {"startDate": "$d", "unit": u, "amount": n, "timezone": "$z"}}, "z") for u in UNITS for n in (1, -1, 7, 13, -25)]
CLOCK = [D(y, m, d, h, n) for y, m, d, h, n in GAPS]
CASES += [one({"$dateAdd": {"startDate": R.choice(CLOCK) + datetime.timedelta(hours=R.randint(-30, 30)), "unit": u, "amount": R.randint(-3, 3), "timezone": R.choice(("America/New_York", "Europe/London", "Australia/Lord_Howe"))}}) for u in UNITS for _ in range(40)]
def near(): return DatetimeMS(R.choice((R.randint(-10**10, 10**11), R.randint(1700000000000, 1735000000000), R.randint(-10**14, 10**14))))
WEEKS = [None, "monday", "Sun", "TUESDAY", "wed", "thu", "Friday", "sat"]
def week(): return R.choice([{}, *({"startOfWeek": w} for w in WEEKS[1:])])
CASES += [one({"$dateDiff": {"startDate": near(), "endDate": near(), "unit": u, "timezone": R.choice(ZONES), **week()}}) for u in UNITS for _ in range(80)]
CASES += [one({"$dateDiff": {"startDate": x, "endDate": y, "unit": u, "timezone": z}}) for x in CLOCK[:18:3] for y in CLOCK[1:18:3] for u in ("hour", "minute", "day") for z in ("America/New_York", "Asia/Kolkata", "Australia/Lord_Howe")]
CASES += [one({"$dateDiff": {"startDate": x, "endDate": y, "unit": u}}) for x in DATES[14:] for y in DATES[14:] for u in UNITS]
CASES += [one({"$dateTrunc": {"date": near(), "unit": u, "binSize": R.choice((1, 1, 2, 3, 7, 10, 24, 25, 1000)), "timezone": R.choice(ZONES), **week()}}) for u in UNITS for _ in range(100)]
CASES += [one({"$dateTrunc": {"date": d, "unit": u, "binSize": b, "timezone": z}}) for d in (A, DATES[9], DATES[10], *DATES[14:]) for u in UNITS for b in (1, 100000000000, 100000000001, 2**63 - 1, 9007199254740993) for z in ("UTC", "America/New_York")]
CASES += [one({"$dateTrunc": {"date": d + datetime.timedelta(minutes=R.randint(-300, 300)), "unit": u, "binSize": b, "timezone": z}}) for d in CLOCK[::4] for u in ("hour", "minute", "day") for b in (1, 2, 5) for z in ("America/New_York", "Australia/Lord_Howe", "Asia/Kolkata")]
CASES += [one({op: {**FULL[op], "startOfWeek": w, "unit": u}}) for op in ("$dateDiff", "$dateTrunc") for w in ("mo", "mond", "MON", "", " mon", "sunday ", 5, None) for u in ("week", "day", "nope", 5, None)]
CASES += [one({op: {**FULL[op], "unit": u}}) for op in ("$dateDiff", "$dateTrunc", "$dateAdd") for u in ("years", "Day", "", "ms", "decade")]
# to and from the hour that comes twice when daylight saving time ends
TWICE = [D(2024, 11, 2, 5, 30), D(2024, 11, 3, 5, 30), D(2024, 11, 3, 6, 30), D(2024, 11, 3, 5, 0), D(2024, 11, 3, 7), D(2024, 11, 4, 6, 30), D(2024, 11, 10, 6, 30), D(2024, 3, 9, 7, 30), D(2024, 3, 10, 7, 30), D(2024, 10, 27, 0, 30), D(2024, 10, 27, 1, 30), D(2024, 10, 28, 1, 30), D(2024, 4, 6, 15, 30), D(2024, 4, 6, 16, 30), D(2024, 11, 3, 4, 30)]
CASES += [one({"$dateAdd": {"startDate": d, "unit": u, "amount": n, "timezone": z}}) for z in ("America/New_York", "Europe/London", "Europe/Paris", "Australia/Sydney", "America/Havana") for d in TWICE for u, n in (("year", -5), ("year", 5), ("quarter", 24), ("month", 0), ("week", -1), ("week", 1), ("day", -1), ("day", 0), ("day", 1), ("hour", 1), ("hour", 24))]
CASES += [one({"$dateTrunc": {"date": d, "unit": u, "timezone": z}}) for z in ("America/New_York", "Europe/London", "America/Havana", "Asia/Amman", "Asia/Beirut", "America/Asuncion", "America/Sao_Paulo", "Atlantic/Azores") for d in [*TWICE, D(2017, 2, 19, 1, 30), D(2017, 2, 19, 2, 30), D(2017, 2, 19, 5), D(2021, 10, 28, 21, 30), D(2021, 10, 30, 21, 30), D(2021, 10, 29, 5)] for u in ("day", "week", "hour", "month")]
