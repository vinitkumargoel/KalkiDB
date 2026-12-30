#!/usr/bin/env python3
"""Every time zone, every hour around each change of its clock: local time from UTC and back, on both servers.
    python3 zones.py [first year] [last year]"""
import sys, zoneinfo
from collections import defaultdict
from pymongo import MongoClient
from app import *
import servers

def main():
    y0, y1 = map(int, sys.argv[1:3]) if len(sys.argv) > 2 else (2015, 2037)
    uris, own = servers.pair(); db = [MongoClient(u, tz_aware=True).zones for u in uris]; H = dt.timedelta(hours=1); bad = defaultdict(lambda: defaultdict(list)); asked = 0
    try:
        for z in sorted(zoneinfo.available_timezones()):
            if z.startswith(("SystemV", "right", "posix")) or z in ("Factory", "localtime"): continue
            t = day(y0, 1, 1); times = set(); f = {"$dateToString": {"date": {"$add": [t, {"$multiply": ["$i", 3600000 * 6]}]}, "timezone": z, "format": "%z"}}; off = []
            q = [{"$documents": {"$map": {"input": {"$range": [0, (y1 - y0 + 1) * 1461]}, "as": "i", "in": {"i": "$$i"}}}}, {"$group": {"_id": None, "o": {"$push": f}}}]
            try: off = [next(d.aggregate(q))["o"] for d in db]
            except Exception as x: bad[z]["refused"].append(str(x)[:150]); continue
            for o in off:
                for i in range(1, len(o)):
                    if o[i] != o[i - 1]: times |= {t + i * 6 * H + k * H / 2 for k in range(-36, 8)}
            times = sorted(times); asked += len(times)
            for n in range(0, len(times), 3000):
                p = [{"$documents": [{"t": x} for x in times[n:n + 3000]]}, {"$project": {"t": 1, "local": {"$dateToString": {"date": "$t", "timezone": z, "format": "%Y-%m-%d %H:%M %z"}},
                    "utc from local": {"$dateFromParts": {"year": {"$year": "$t"}, "month": {"$month": "$t"}, "day": {"$dayOfMonth": "$t"}, "hour": {"$hour": "$t"}, "minute": {"$minute": "$t"}, "timezone": z}}, "a day later": {"$dateAdd": {"startDate": "$t", "unit": "day", "amount": 1, "timezone": z}}, "start of day": {"$dateTrunc": {"date": "$t", "unit": "day", "timezone": z}}, "start of hour": {"$dateTrunc": {"date": "$t", "unit": "hour", "timezone": z}}}}]
                for a, b in zip(*(d.aggregate(p) for d in db)):
                    for k in a:
                        if a[k] != b[k]: bad[z][k].append((a["t"], a[k], b[k]))
        print(f"{asked} moments near changes of the clock compared")
        for z, ks in bad.items():
            for k, v in ks.items(): print(z, "|", k, "|", len(v), "|", *(str(x).replace("+00:00", "") for x in ((v[0], v[-1][0]) if isinstance(v[0], str) else (*v[0], "... to", v[-1][0]))))
    finally:
        for s in own: s.close()
if __name__ == "__main__": main()
