"""The pricing and analytics service: PyMongo, MongoEngine and Beanie.  usage: service.py feature|types-write|types-read|storm|bench <uri> ..."""
import asyncio, datetime as dt, json, os, sys, threading, time, uuid
from bson.binary import UuidRepresentation
from bson import Binary, Code, Decimal128, Int64, MaxKey, MinKey, ObjectId, Regex, Timestamp, json_util
from pymongo import DESCENDING, InsertOne, MongoClient, ReturnDocument, UpdateOne
from pymongo.errors import BulkWriteError, PyMongoError

LANG = "python"
EXT = json_util.CANONICAL_JSON_OPTIONS.with_options(uuid_representation=UuidRepresentation.STANDARD)
UTC = dt.timezone.utc


def money(cents):
    return Decimal128(f"{cents // 100}.{cents % 100:02d}")


def show(name, f):
    try:
        r = f()
    except Exception as e:
        r = {"error": getattr(e, "code", None) or type(e).__name__, "labels": sorted(getattr(e, "_error_labels", []))}
    print(f"{name}: {json_util.dumps(r, json_options=EXT)}", flush=True)


# ---- values that every language writes and reads ----

def values():
    return {
        "i32": 42, "i64": Int64(9007199254740993), "dbl": 0.1, "whole": 42.0, "negzero": -0.0, "nan": float("nan"), "inf": float("inf"),
        "dec": Decimal128("12.50"), "decbig": Decimal128("9.999999999999999999999999999999999E+6144"), "decnan": Decimal128("NaN"),
        "date": dt.datetime(2024, 2, 29, 12, 34, 56, 789000, UTC), "olddate": dt.datetime(1, 1, 1, tzinfo=UTC), "oid": ObjectId("65a1b2c3d4e5f60718293a4b"),
        "uuid": Binary(uuid.UUID("00112233-4455-6677-8899-aabbccddeeff").bytes, 4), "olduuid": Binary(bytes.fromhex("7766554433221100ffeeddccbbaa9988"), 3), "bin": Binary(b"\0\1\2\xff", 0),
        "str": "Crème brûlée 🍮\0x", "re": Regex("^spicy", "i"), "ts": Timestamp(1700000000, 7), "nil": None, "yes": True,
        "arr": [1, [2, "x"], {"a": None}], "obj": {"b": 1, "a": {"z": 2}}, "min": MinKey(), "max": MaxKey(), "js": Code("function() {}"),
    }


def types_write(uri):
    c = MongoClient(uri).food.types
    c.delete_one({"_id": LANG})
    c.insert_one({"_id": LANG, **values()})


def types_read(uri):
    c = MongoClient(uri, tz_aware=True).food.types
    for f, v in values().items():
        show(f"find {f}", lambda: [d["_id"] for d in c.find({f: {"$eq": v}}, {"_id": 1}).sort("_id", 1)])
    show("sum", lambda: list(c.aggregate([{"$sort": {"_id": 1}}, {"$project": {"n": {"$add": ["$i32", "$i64"]}, "d": {"$add": ["$dec", "$dbl"]}, "t": {"$map": {"input": {"$objectToArray": "$$ROOT"}, "in": {"$type": "$$this.v"}}}}}])))


# ---- a rush hour: orders as transactions ----

def storm(uri, seconds, workers, log):
    db = MongoClient(uri).food
    end, out, guard = time.time() + float(seconds), open(log, "a"), threading.Lock()

    def note(*a):
        with guard:
            print(*a, file=out, flush=True)

    def work(w):
        n = 0
        while time.time() < end:
            n += 1
            k, cust, rest = f"{LANG}-{w}-{n}", (w * 31 + n) % 200, (w * 7 + n) % 20
            items = [(rest * 10 + n % 10, 1 + n % 3)]
            other = rest * 10 + (n * 3 + 1) % 10
            if other != items[0][0]:
                items.append((other, 1))
            price = lambda i: (i % 17 + 1) * 125
            total = sum(price(i) * q for i, q in items)

            def place(s):
                no = db.restaurants.find_one_and_update({"_id": rest}, {"$inc": {"seq": 1}}, session=s, return_document=ReturnDocument.AFTER)["seq"]
                for i, q in items:
                    if not db.stock.update_one({"_id": i, "qty": {"$gte": q}}, {"$inc": {"qty": -q}}, session=s).matched_count:
                        s.abort_transaction()
                        return "sold"
                db.orders.insert_one({"_id": k, "restaurant": rest, "number": no, "customer": cust, "status": "placed", "lang": LANG, "placedAt": dt.datetime.now(UTC),
                                      "lines": [{"item": i, "qty": q, "price": money(price(i))} for i, q in items], "total": money(total), "history": []}, session=s)
                db.accounts.update_one({"_id": f"c{cust}"}, {"$inc": {"balance": Decimal128("-" + str(money(total)))}}, session=s)
                db.accounts.update_one({"_id": f"r{rest}"}, {"$inc": {"balance": money(total)}}, session=s)
                return "ok"
            try:
                with db.client.start_session() as s:
                    r = s.with_transaction(place)
                note(r, k)
                if r == "ok":
                    db.orders.update_one({"_id": k}, {"$set": {"status": "cooking"}, "$push": {"history": {"s": "cooking", "by": LANG}}})
                    note("cook", k)
                d = db.orders.find_one_and_update({"status": "cooking"}, {"$set": {"status": "delivered", "courier": k}}, sort=[("placedAt", 1)], projection={"_id": 1})
                if d:
                    note("dlv", d["_id"], k)
                if n % 5 == 0:
                    db.pings.bulk_write([InsertOne({"_id": f"{k}-{i}", "of": k}) for i in range(5)], ordered=False)
                    note("ping", k)
            except Exception as e:
                note("err", k, getattr(e, "code", None) or type(e).__name__, str(e)[:150].replace("\n", " "))
                time.sleep(0.1)
    ts = [threading.Thread(target=work, args=(w,)) for w in range(int(workers))]
    [t.start() for t in ts]
    [t.join() for t in ts]


# ---- the benchmark ----

def bench(uri, workers, scale):
    workers, scale, run = int(workers), float(scale), os.environ.get("RUN", "0")
    client = MongoClient(uri)
    db, base = client.bench, dt.datetime(2026, 1, 1, tzinfo=UTC)

    def order(k, i):
        return {"_id": k, "restaurant": i % 200, "customer": i % 5000, "status": "placed", "placedAt": base + dt.timedelta(seconds=i), "total": money(1000 + i % 5000),
                "lines": [{"item": i % 977, "qty": 1 + i % 3, "price": money(995)}, {"item": i % 499, "qty": 1, "price": money(450)}], "note": "n" * 100, "history": []}

    def txn(i, tag):
        def f(s):
            db.counters.update_one({"_id": i * 3 % 1000}, {"$inc": {"n": 1}}, session=s)
            db.orders.insert_one(order(f"t-{LANG}-{run}-{tag}-{i}", i), session=s)
            db.accounts.update_one({"_id": f"c{i % 5000}"}, {"$inc": {"balance": money(100)}}, session=s)
            db.accounts.update_one({"_id": f"r{i % 1000}"}, {"$inc": {"balance": money(100)}}, session=s)
        with client.start_session() as s:
            s.with_transaction(f)
    ops = [
        ("insert", 4000, lambda i, t: db.orders.insert_one(order(f"b-{LANG}-{run}-{t}-{i}", i))),
        ("find by id", 8000, lambda i, t: db.orders.find_one({"_id": f"o{i * 7919 % 200000}"})["total"]),
        ("recent orders", 4000, lambda i, t: len(list(db.orders.find({"customer": i * 31 % 5000}).sort("placedAt", DESCENDING).limit(20)))),
        ("update", 4000, lambda i, t: db.orders.update_one({"_id": f"o{i * 104729 % 200000}"}, {"$set": {"status": ["placed", "cooking", "sent", "done"][i % 4]}, "$push": {"history": {"s": i % 4, "at": base}}})),
        ("find and modify", 4000, lambda i, t: db.counters.find_one_and_update({"_id": i % 1000}, {"$inc": {"n": 1}}, return_document=ReturnDocument.AFTER)["n"]),
        ("transaction", 1500, txn),
        ("bulk insert 500", 40, lambda i, t: db.imports.insert_many([order(f"i-{LANG}-{run}-{t}-{i}-{j}", j) for j in range(500)], ordered=False)),
        ("report", 160, lambda i, t: list(db.orders.aggregate([{"$match": {"restaurant": i % 200}}, {"$group": {"_id": "$status", "n": {"$sum": 1}, "total": {"$sum": "$total"}}}, {"$sort": {"_id": 1}}]))),
    ]

    def par(total, f, tag):
        lat, it, guard = [], iter(range(total)), threading.Lock()

        def go():
            mine = []
            while True:
                with guard:
                    i = next(it, None)
                if i is None:
                    break
                t = time.perf_counter()
                f(i, tag)
                mine.append(time.perf_counter() - t)
            with guard:
                lat.extend(mine)
        ts = [threading.Thread(target=go) for _ in range(workers)]
        t0 = time.perf_counter()
        [t.start() for t in ts]
        [t.join() for t in ts]
        return time.perf_counter() - t0, sorted(lat)
    for name, n, f in ops:
        n = max(workers, int(n * scale))
        par(max(workers, n // 10), f, "w")
        secs, lat = par(n, f, "m")
        print(json.dumps({"op": name, "n": n, "secs": secs, "p50": lat[n // 2] * 1000, "p99": lat[min(n - 1, n * 99 // 100)] * 1000}), flush=True)


def watch(uri, log):
    """Writes down every change of an order, across failovers, until the order "stop" comes."""
    out = open(log, "a")
    print("open", file=out, flush=True)
    c, at = MongoClient(uri).food.orders, None
    while True:  # a driver resumes by itself, but gives up when the server goes away again meanwhile
        try:
            with c.watch(max_await_time_ms=500, resume_after=at) as s:
                for e in s:
                    at = e["_id"]
                    print(event(e["operationType"], e["documentKey"]["_id"], (e.get("updateDescription") or {}).get("updatedFields", {})), file=out, flush=True)
                    if e["documentKey"]["_id"] == "stop":
                        return
        except PyMongoError as e:
            print("again after", repr(e)[:200], flush=True)
            time.sleep(0.3)


def event(op, k, f):
    return f"{op} {k} {f.get('status', '-')} {f.get('courier', '-')}"


if __name__ == "__main__":
    what, uri, *rest = sys.argv[1:]
    if what == "feature":
        import mappers
        mappers.run(uri, show)
    else:
        {"types-write": types_write, "types-read": types_read, "storm": storm, "watch": watch, "bench": bench}[what](uri, *rest)
