"""buckets.py A B [seconds] [seed]: random time series go from server A to server B and back as buckets (`rawData`, as mongodump and
mongorestore do it), and have to be the same afterwards. A and B are ports; one of them is MongoDB, which also validates what it got."""
import datetime as dt, random, sys, time, uuid
import bson, pymongo
from bson.raw_bson import RawBSONDocument
from bson.codec_options import CodecOptions, DatetimeConversion

A, B = (pymongo.MongoClient("127.0.0.1", int(p), directConnection=True) for p in sys.argv[1:3])
seconds = float(sys.argv[3]) if len(sys.argv) > 3 else 20
seed = int(sys.argv[4]) if len(sys.argv) > 4 else int(time.time())
raw = CodecOptions(document_class=RawBSONDocument)
r = random.Random(seed)

def text(n): return "".join(r.choice("abcXYZé 0") for _ in range(n))
def value(kind, i, st):
    """A value of this kind; `st` is what a sensor remembers."""
    st["n"] = st.get("n", 0) + r.choice([0, 0, 1, 1, 1, -1, 7, -300, r.randrange(1 << 20)])
    n = st["n"]
    return {
        "int": lambda: n % (1 << 31),
        "long": lambda: bson.Int64(r.choice([n, n << 20, -n, r.getrandbits(63) - (1 << 62), r.choice([-(1 << 63), (1 << 63) - 1])])),
        "steady": lambda: bson.Int64(1 << 40),
        "double": lambda: r.choice([n / 10, n / 100, n / 10000, float(n)]),
        "real": lambda: r.choice([r.random(), r.gauss(0, 1e9), float("nan"), -0.0, 0.0, float("inf")]),
        "tenth": lambda: round(20 + (n % 50) / 10, 1),
        "bool": lambda: n % 3 == 0,
        "date": lambda: dt.datetime(2020, 1, 1) + dt.timedelta(milliseconds=i * 1000 + r.choice([0, 0, 0, n % 1000])),
        "oid": lambda: bson.ObjectId(),
        "oids": lambda: bson.ObjectId(bytes([r.randrange(256) for _ in range(12)])),
        "short": lambda: text(r.randrange(17)),
        "text": lambda: text(r.randrange(40)),
        "same": lambda: "always the same text here",
        "zero": lambda: "\0" * r.randrange(3) + text(2),
        "bin": lambda: bson.Binary(bytes(r.randrange(256) for _ in range(st.setdefault("size", r.randrange(20)))), r.choice([0, 0, 0, 5, 128])),
        "uuid": lambda: bson.Binary.from_uuid(uuid.UUID(int=n * 977 + (1 << 90))),
        "dec": lambda: bson.Decimal128(str(r.choice([n, n / 100, "NaN", "1E+300", -n]))),
        "ts": lambda: bson.Timestamp(1700000000 + i, r.randrange(3)),
        "null": lambda: None,
        "min": lambda: bson.MinKey(),
        "max": lambda: bson.MaxKey(),
        "regex": lambda: bson.Regex("a" * (n % 2), "i"),
        "code": lambda: bson.Code(text(3)),
        "scope": lambda: bson.Code("x", {"a": n % 2}),
        "array": lambda: [value(r.choice(["int", "tenth"]), i, st) for _ in range(st.setdefault("size", r.randrange(4)))],
        "arrays": lambda: [n % 9] * r.randrange(4),
        "empty": lambda: {} if n % 5 else [],
        "doc": lambda: {
            k: value(kd, i, st.setdefault(k, {}))
            for k, kd in st.setdefault("doc", {k: r.choice(KINDS) for k in r.sample("pqrs", r.randrange(4))}).items()
            if r.random() < st.setdefault("hole", r.choice([1, 1, .9, .3]))
        },
        "mixed": lambda: value(r.choice(["int", "text", "null", "doc"]), i, st),
    }[kind]()
KINDS = """int long steady double real tenth bool date oid oids short text same zero bin uuid dec ts null min max regex code scope
    array arrays empty doc mixed""".split()

def readings():
    fields = {f: (r.choice(KINDS), r.choice([1, 1, 1, .95, .5, .02]), {}) for f in r.sample(["a", "b", "c", "d", "e f", "g.h", "é"], r.randrange(1, 7))}
    metas = [r.choice([None, i, text(3), {"site": i, "b": {"z": 1, "a": 2}}, [i, {"q": 1}]]) for i in range(r.choice([1, 3, 20]))]
    gap = r.choice([0.001, 1, 1, 60, 5000])
    start = r.choice([dt.datetime(2026, 6, 1), dt.datetime(2026, 6, 1, 0, 59), dt.datetime(1965, 1, 1), dt.datetime(2120, 1, 1)])
    for i in range(r.choice([1, 5, 100, 1500, 4000])):
        d = {"t": start + dt.timedelta(milliseconds=int(1000 * gap * i))}
        if metas != [None]:
            d["m"] = metas[i % len(metas)]
        for f, (kind, often, st) in fields.items():
            if r.random() < often:
                d[f] = value(kind, i, st)
        d["_id"] = i if r.random() < .1 else bson.ObjectId()
        yield d

ANY = CodecOptions(datetime_conversion=DatetimeConversion.DATETIME_MS)
def plain(b):
    """With the fields in order, as a bucket does not keep that."""
    d = bson.decode(b.raw, codec_options=ANY)
    return bson.encode({k: d[k] for k in sorted(d)}, codec_options=ANY)
def all_of(c): return sorted(plain(d) for d in c.with_options(raw).find())
def make(db, options):
    db.drop_collection("v")
    return db.create_collection("v", timeseries=options)
def copy(a, b, options, mongo):
    """Moves the buckets of a to b, and says how many there were."""
    make(b, options)
    if mongo:
        b.command("collMod", "v", timeseriesBucketsMayHaveMixedSchemaData=True)
    c, n = a.command({"find": "v", "rawData": True, "batchSize": 7}, codec_options=raw)["cursor"], 0
    batch = list(c["firstBatch"])
    while batch:
        out = b.command({"insert": "v", "documents": batch, "ordered": False, "rawData": True, "bypassEmptyTsReplacement": True})
        assert not out.get("writeErrors"), str(out)[:1500]
        n += len(batch)
        if not c["id"]:
            break
        c = a.command({"getMore": c["id"], "collection": "v", "batchSize": 50}, codec_options=raw)["cursor"]
        batch = list(c["nextBatch"])
    return n
def same(had, has, way):
    if had != has:
        first = [(bson.decode(x, ANY), bson.decode(y, ANY)) for x, y in zip(had, has) if x != y][:1]
        raise AssertionError(f"{way}: {len(had)} and {len(has)} readings, {first}")
def valid(db):
    db.client.admin.command("fsync")  # it does not look at what is still to be written
    for _ in range(100):
        v = db.command("validate", "v", full=True)
        if "transient" not in str(v):
            break
        db.client.admin.command("fsync")
    assert v["valid"] and not v.get("warnings") and not v.get("errors"), "validate: " + str({k: v[k] for k in ("warnings", "errors")})[:3000]

a, b = A[f"buckets{seed}"], B[f"buckets{seed}"]
mongo = [not str(c.admin.command("buildInfo")).lower().count("kalkidb") for c in (A, B)]
end, rounds, total, buckets = time.time() + seconds, 0, 0, [0, 0]
while time.time() < end:
    sizes = r.choice([{}, {"granularity": "minutes"}, {"granularity": "hours"}, {"bucketMaxSpanSeconds": 100, "bucketRoundingSeconds": 100}])
    options = {"timeField": "t", "metaField": "m", **sizes}
    docs = [bson.encode(d) for d in readings()]
    try:
        c = make(a, options)
        c.with_options(raw).insert_many([RawBSONDocument(d) for d in docs])
        have = all_of(c)
        buckets[0] += copy(a, b, options, mongo[1])
        same(have, all_of(b.v), "A to B")
        if mongo[1]:
            valid(b)
        buckets[1] += copy(b, a, options, mongo[0])
        same(have, all_of(a.v), "B to A")
        if mongo[0]:
            valid(a)
    except Exception as e:
        print("seed", seed, "round", rounds, options, type(e).__name__, str(e)[:3000])
        sys.exit(1)
    rounds, total = rounds + 1, total + len(docs)
A.drop_database(a.name); B.drop_database(b.name)
print(f"{rounds} time series with {total} readings went there and back in {buckets[0]} and {buckets[1]} buckets")
