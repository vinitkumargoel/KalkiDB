"""Time series took 40 times the space that MongoDB needs. They have to be compressed without --compress, also those that an older
version has left, and with --no-compress nothing is; other collections stay as they are."""
import datetime as dt, random
from lab import *

T = dt.datetime(2026, 6, 1)
s = Server("--no-compress")
r = random.Random(1)


def readings(k):
    return [{"t": T + dt.timedelta(seconds=10 * (k * 1000 + i // 50)), "m": {"device": i % 50, "kind": "temperature"}, "v": round(r.gauss(20, 3), 1), "ok": True} for i in range(5000)]


def numbers():
    return s.c.admin.command("serverStatus")["kalkidb"]


def fill(name, series, n=40):
    c = s.c.d.create_collection(name, **({"timeseries": {"timeField": "t", "metaField": "m"}} if series else {}))
    for k in range(n):
        c.insert_many(readings(k), ordered=False)


bad = []
fill("old", True)
fill("plain", False)
if len([f for f in os.listdir(s.dir) if f.endswith(".seg")]) < 10:
    skip("this build's log segments are too large to fill them quickly")
time.sleep(3)
if numbers()["segmentsCompressed"]:
    bad.append("--no-compress")
sums = lambda: [list(s.c.d[n].aggregate([{"$group": {"_id": "$m.device", "n": {"$sum": 1}, "v": {"$sum": "$v"}}}, {"$sort": {"_id": 1}}])) for n in ("old", "plain")]
rounded = lambda x: [[(y["_id"], y["n"], round(y["v"], 3)) for y in z] for z in x]
before = rounded(sums())
s.stop()
s.more = [m for m in s.more if m != "--no-compress"]
s.start()
if not until(lambda: numbers()["bytesCompressed"] and numbers()["segmentsCompressed"] >= 2, 40):
    bad.append(f"nothing was compressed: {numbers()}")
time.sleep(2)
k = numbers()
print({x: k[x] for x in ("segmentsCompressed", "bytesCompressed", "bytesBeforeCompression")})
was, size = k["bytesBeforeCompression"], k["bytesCompressed"]
if size * 5 > was:
    bad.append(f"{was} bytes became {size}")
if was > 1.3 * 40 * 5000 * 130:
    bad.append(f"another collection was compressed too: {was} bytes")
if rounded(sums()) != before:
    bad.append("readings changed")
s.kill()
s.start()
if rounded(sums()) != before:
    bad.append("readings changed after a kill")
verdict(bool(bad), f"space of time series: {bad}")
