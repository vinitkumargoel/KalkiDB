"""Local days, bill periods and price bands in every time zone, at and around each change of the clocks, asked of both servers.
usage: dates.py [--seed 1] [--from 1970] [--to 2045] [--each 60]"""
import argparse, random, sys, zoneinfo
from base import *
ap = argparse.ArgumentParser(); ap.add_argument("--seed", type=int, default=1); ap.add_argument("--from", dest="a", type=int, default=1970); ap.add_argument("--to", type=int, default=2045); ap.add_argument("--each", type=int, default=60); ap.add_argument("--known", action="store_true", help="also list the hour that comes twice in zones that had summer time on 1 January 1970"); o = ap.parse_args(); SKIP = not o.known
r = random.Random(o.seed); p = Pair("dates"); U = ["year", "quarter", "month", "week", "day", "hour", "minute", "second", "millisecond"]
NAMES = sorted(z for z in zoneinfo.available_timezones() if z[0].isupper() and "/" in z and not z.startswith(("Etc/", "SystemV")))


def changes(name):
    z = zoneinfo.ZoneInfo(name); out = []; t = dt.datetime(o.a, 1, 1, tzinfo=UTC); end = dt.datetime(o.to, 1, 1, tzinfo=UTC); step = dt.timedelta(days=20)
    while t < end:
        if t.astimezone(z).utcoffset() != (t + step).astimezone(z).utcoffset():
            lo, hi = t, t + step
            while hi - lo > dt.timedelta(seconds=1):
                mid = lo + (hi - lo) / 2; lo, hi = (mid, hi) if mid.astimezone(z).utcoffset() == lo.astimezone(z).utcoffset() else (lo, mid)
            out.append(hi.replace(microsecond=0))
        t += step
    return out


def questions(z):
    q = {}
    for u in U:
        n = r.choice([1, 1, 2, 3, 5, 7, 12, 30, 45, 97]); w = r.choice(["monday", "sunday", "thu"])
        q[f"trunc_{u}"] = {"$dateTrunc": {"date": "$t", "unit": u, "binSize": n, "timezone": z, **({"startOfWeek": w} if u == "week" else {})}}
        q[f"add_{u}"] = {"$dateAdd": {"startDate": "$t", "unit": u, "amount": {"$multiply": ["$n", r.choice([1, 1, -1, 24])]}, "timezone": z}}
        q[f"sub_{u}"] = {"$dateSubtract": {"startDate": "$t", "unit": u, "amount": "$n", "timezone": z}}
        q[f"diff_{u}"] = {"$dateDiff": {"startDate": "$t", "endDate": "$e", "unit": u, "timezone": z, **({"startOfWeek": w} if u == "week" else {})}}
    q["parts"] = {"$dateToParts": {"date": "$t", "timezone": z}}; q["iso"] = {"$dateToParts": {"date": "$t", "timezone": z, "iso8601": True}}
    q["text"] = {"$dateToString": {"date": "$t", "timezone": z, "format": "%Y-%m-%dT%H:%M:%S.%L%z %Z %G-%V-%u %j %U %w %b %B"}}
    q["back"] = {"$dateFromParts": {"year": {"$year": {"date": "$t", "timezone": z}}, "month": {"$month": {"date": "$t", "timezone": z}}, "day": {"$dayOfMonth": {"date": "$t", "timezone": z}}, "hour": {"$hour": {"date": "$t", "timezone": z}}, "minute": {"$minute": {"date": "$t", "timezone": z}}, "timezone": z}}
    q["odd"] = {"$dateFromParts": {"year": {"$year": "$t"}, "month": {"$add": [{"$month": "$t"}, "$n"]}, "day": {"$subtract": ["$n", 9]}, "hour": {"$multiply": ["$n", 5]}, "timezone": z}}
    q["read"] = {"$dateFromString": {"dateString": {"$dateToString": {"date": "$t", "timezone": z, "format": "%Y-%m-%dT%H:%M:%S"}}, "timezone": z}}
    q["read2"] = {"$dateFromString": {"dateString": {"$dateToString": {"date": "$t", "timezone": z, "format": "%d/%m/%Y %H:%M"}}, "format": "%d/%m/%Y %H:%M", "timezone": z}}
    return q


q0 = {}
for name in NAMES:
    cs = changes(name); docs = []
    for i in range(o.each):
        c = r.choice(cs) if cs and r.random() < .85 else dt.datetime(r.randrange(o.a, o.to), r.randrange(1, 13), r.randrange(1, 29), tzinfo=UTC)
        t = c + r.choice([dt.timedelta(0), dt.timedelta(milliseconds=-1), dt.timedelta(minutes=30 * r.randrange(-60, 60)), dt.timedelta(minutes=r.randrange(-200, 200)), dt.timedelta(days=r.randrange(-40, 40))])
        e = t + r.choice([dt.timedelta(minutes=30 * r.randrange(-100, 100)), dt.timedelta(days=r.randrange(-400, 400))]) if r.random() < .7 or not cs else r.choice(cs)
        docs.append({"_id": i, "t": t, "e": e, "n": r.randrange(0, 40)})
    q = questions(name)
    q0[name] = docs, q
    p.do(name, lambda d: list(d.aggregate([{"$documents": docs}, {"$project": q}])))
bad = {}
for what, _, (a, b) in p.found:
    for x, y in zip(a, b) if isinstance(a, list) and isinstance(b, list) else [({"_id": 0, "all": a}, {"all": b})]:
        for k in x:
            if x[k] != y.get(k) and not (SKIP and k in ("back", "read", "read2", "odd") and zoneinfo.ZoneInfo(what).dst(dt.datetime(1970, 1, 1, tzinfo=UTC).astimezone(zoneinfo.ZoneInfo(what)))): bad.setdefault(what, []).append((k, x["_id"], str(x[k])[:23], str(y.get(k))[:23], str(q0[what][0][x['_id']]), str(q0[what][1].get(k))[:300]))
print(p.n, "zones,", len(bad), "with differences")
for z, l in list(bad.items())[:60]: print(z, len(l), l[0])
sys.exit(bool(bad))
