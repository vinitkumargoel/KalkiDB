"""Does an aggregation get slower when several clients run it at once? The roll-up of one meter's month, cut off after each of its stages.
usage: crowd.py <port> [clients ... in turn, "1 2 2 2" tries two clients three times]      a server that has nothing in the database "crowd"; clients run on the machine's last two cores"""
import multiprocessing as mp, os, sys, time
import pymongo
from base import D, OPT, UTC, dt
PORT = int(sys.argv[1]); CLIENTS = [int(x) for x in sys.argv[2:]] or [1, 2, 4, 8]; A = dt.datetime(2026, 10, 1, tzinfo=UTC); B = A + dt.timedelta(days=31); Z = "Europe/Berlin"
STAGES = [("$match", {"m.ch": "import", "t": {"$gte": A, "$lt": B}}), ("$group", {"_id": {"meter": "$m.meter", "t": "$t"}, "r": {"$top": {"sortBy": {"v": -1, "kwh": 1}, "output": {"kwh": "$kwh", "q": "$q"}}}}),
    ("$project", {"_id": 0, "meter": "$_id.meter", "t": "$_id.t", "kwh": "$r.kwh", "q": "$r.q"}), ("$densify", {"field": "t", "partitionByFields": ["meter"], "range": {"step": 30, "unit": "minute", "bounds": [A, B]}}),
    ("$fill", {"partitionByFields": ["meter"], "sortBy": {"t": 1}, "output": {"kwh": {"method": "linear"}, "q": {"value": "E"}}}), ("$set", {"p": {"$dateToParts": {"date": "$t", "timezone": Z}}}),
    ("$group", {"_id": {"d": {"$dateToString": {"date": "$t", "timezone": Z, "format": "%Y-%m-%d"}}, "h": "$p.hour"}, "kwh": {"$sum": "$kwh"}})]


def client(me, n, seconds, q):
    os.sched_setaffinity(0, sorted(os.sched_getaffinity(0))[-2:]); c = pymongo.MongoClient("127.0.0.1", PORT, directConnection=True).crowd.readings; end = time.time() + seconds; k = 0
    while time.time() < end:
        p = [{s: v} for s, v in STAGES[:n]]; p[0] = {"$match": {**STAGES[0][1], "m.meter": f"M{(me * 37 + k) % 200}"}}; list(c.aggregate(p + [{"$count": "n"}])); k += 1
    q.put(k / seconds)


if __name__ == "__main__":
    c = pymongo.MongoClient("127.0.0.1", PORT, directConnection=True); d = c.get_database("crowd", codec_options=OPT)
    if "readings" not in d.list_collection_names():
        d.create_collection("readings", timeseries={"timeField": "t", "metaField": "m", "granularity": "minutes"}); d.readings.create_index([("m.meter", 1), ("m.ch", 1), ("t", 1)])
        for m in range(200): d.readings.insert_many([{"t": A + dt.timedelta(minutes=30 * i), "m": {"meter": f"M{m}", "ch": "import"}, "kwh": D(f"{(i * 7 + m) % 1400}E-3"), "q": "A", "v": 1} for i in range(1488) if i % 97])
    print("a second, up to and with", *(f"{n:>4} clients" for n in CLIENTS))
    for n in range(1, len(STAGES) + 1):
        out = []
        for k in CLIENTS:
            q = mp.Queue(); ps = [mp.Process(target=client, args=(i, n, 2.5, q)) for i in range(k)]; [p.start() for p in ps]; out.append(sum(q.get() for _ in ps)); [p.join() for p in ps]
        print(f"{n} {STAGES[n - 1][0]:22}", *(f"{x:12.0f}" for x in out), flush=True)
