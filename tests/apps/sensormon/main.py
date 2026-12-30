import sys
from compare import *
from checks import checks

ap = argparse.ArgumentParser()
ap.add_argument("--mongo", default="mongodb://127.0.0.1:27117/?directConnection=true"); ap.add_argument("--kalki", default="mongodb://127.0.0.1:27118/?directConnection=true")
ap.add_argument("--hours", type=int, default=30); ap.add_argument("--seed", type=int, default=7); ap.add_argument("--name", default="sensormon")
o = ap.parse_args()
opt = CodecOptions(tz_aware=True)
p = Pair(*[pymongo.MongoClient(u).get_database(o.name, codec_options=opt) for u in (o.mongo, o.kalki)])
fleet = Fleet(o.seed)
data = fleet.readings(T0, o.hours * 60)
print(len(data), "readings")
P = Platform
p.do("setup", lambda d: P(d).setup())
p.do("register", lambda d: P(d).register(fleet))
span = len(data) // o.hours + 1
for h in range(o.hours):
    part = data[h * span:(h + 1) * span]
    for i in range(0, len(part), 1500): p.do(f"ingest h{h}", lambda d: P(d).ingest([dict(x) for x in part[i:i + 1500]]))
    a, b = T0 + h * HOUR, T0 + (h + 1) * HOUR
    if h % 3 == 2:
        p.do(f"hours h{h}", lambda d: P(d).roll_hours(b - 7 * HOUR, b))
        p.do(f"alerts h{h}", lambda d: P(d).check_alerts(b - 3 * HOUR, b))
        p.do(f"days h{h}", lambda d: P(d).roll_days())
end = T0 + o.hours * HOUR
for c, s in [("raw", "_id"), ("readings", "_id"), ("latest", "_id"), ("hourly", "_id"), ("daily", "_id"), ("audit", "_id")]:
    p.do(f"content {c}", lambda d: list(d[c].find().sort([(s, 1)])))
for a, b, w in [(T0, end, "all"), (T0 + 5 * HOUR, T0 + 11 * HOUR, "6h")]:
    for name, coll, pipe in P(None).reports(a, b): p.do(f"report {name} {w}", lambda d: list(d[coll].aggregate(pipe, allowDiskUse=True)))
checks(p, end)
for n, c, x in p.orders: print(f"ORDER {n}: {c} documents, first {x}")
tot = {}
for n, a, b in p.times:
    k = n.split(" h")[0]; x = tot.setdefault(k, [0, 0]); x[0] += a; x[1] += b
print(f"\n{p.n} operations compared, {len(p.diffs)} differ")
print("slowest here relative to MongoDB:")
for k, (a, b) in sorted(tot.items(), key=lambda x: x[1][0] - x[1][1])[:12]: print(f"  {k:40} mongo {a*1000:8.1f} ms  kalki {b*1000:8.1f} ms")
