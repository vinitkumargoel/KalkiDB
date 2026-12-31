"""Many meters, clerks and customers at once on one server, killed now and then, and afterwards the rules of the books.
usage: busy.py <kalkidb binary, or mongodb> [--seconds 25] [--clients 16] [--kills 3] [--seed 1]"""
import argparse, os, random, shutil, signal, sys, threading, time
from decimal import Decimal
import pymongo
from pymongo.errors import ConnectionFailure, DuplicateKeyError, OperationFailure, PyMongoError
from base import OPT, D, UTC, Decimal128, dt
from billing import *
from servers import ours, start
ap = argparse.ArgumentParser(); ap.add_argument("binary"); ap.add_argument("--seconds", type=float, default=25); ap.add_argument("--clients", type=int, default=16); ap.add_argument("--kills", type=int, default=3); ap.add_argument("--seed", type=int, default=1); o = ap.parse_args()
PORT, PATH = 27511, "/tmp/electricity-busy"; shutil.rmtree(PATH, ignore_errors=True)
extra = [] if o.binary == "mongodb" else ["--dashboard", "off"]
server = [start("s", PORT, ours(o.binary), PATH, extra)]
connect = lambda: pymongo.MongoClient(f"mongodb://127.0.0.1:{PORT}/?replicaSet=rs&w=majority&serverSelectionTimeoutMS=60000").get_database("busy", codec_options=OPT)
db = connect(); r = random.Random(o.seed); MONTH = "2026-10"; NOW = dt.datetime(2026, 11, 2, tzinfo=UTC); N = 24; FIRST = dt.datetime(2026, 9, 28, tzinfo=UTC)
schema(db); cs, ms, ks, grid = customers(r, N); [db[n].insert_many(x) for n, x in (("customers", cs), ("meters", ms), ("contracts", ks), ("grid", grid), ("tariffs", tariffs()))]
for x in [readings(r, ms, {c["_id"] for c in cs if c["solar"]}, FIRST, 40)]: db.readings.insert_many(x)
for c in range(N): rollup(db, c, MONTH); bill(db, c, MONTH, NOW)
stop = threading.Event(); lock = threading.Lock(); paid, sent, done, errors = {}, {}, {}, {}


def count(k, n=1):
    with lock: done[k] = done.get(k, 0) + n


def client(me):
    d = connect(); r = random.Random(o.seed * 1000 + me); i = 0
    while not stop.is_set():
        i += 1; x = r.random(); c = r.randrange(N)
        try:
            if x < .35:      # a payment, sent again when the answer is lost, and now and then twice at once
                key = f"p{me}-{i}" if r.random() < .8 else f"shared{r.randrange(2000)}"; amount = Decimal(r.randrange(100, 900)).scaleb(-2)
                cur = d.invoices.find_one({"customer": c, "period": MONTH, "status": {"$ne": "cancelled"}})
                for _ in range(20):
                    try: a = pay(d, cur["number"], amount, key, NOW); break
                    except (ConnectionFailure, OperationFailure) as e: a = None
                if a is not None and "again" not in a:
                    with lock: paid[key] = amount
                if a is not None: count("payments")
            elif x < .45:
                bill(d, c, MONTH, NOW, "again"); count("bills")
            elif x < .6:
                t = dt.datetime(2026, 12, 1, tzinfo=UTC) + dt.timedelta(minutes=30 * i, milliseconds=me); docs = [{"t": t, "m": {"meter": f"M{k}", "ch": "import"}, "kwh": D("0.125"), "q": "A", "v": 1, "_id": f"{me}-{i}-{k}"} for k in range(20)]
                d.readings.insert_many(docs)
                with lock: sent[(me, i)] = 1
                count("batches of readings")
            elif x < .7: list(d.readings.aggregate(outages(d, FIRST, FIRST + dt.timedelta(days=9)))); count("outage reports")
            elif x < .75: rollup(d, me % N, "2026-11"); count("roll-ups")
            else:      # an audit in one snapshot: the open bill of each customer is what the ledger says
                with d.client.start_session(snapshot=True) as s:
                    a = {x["_id"]: x["s"].to_decimal() for x in d.ledger.aggregate([{"$match": {"account": "receivable"}}, {"$group": {"_id": "$customer", "s": {"$sum": "$amount"}}}], session=s)}
                    b = {x["customer"]: x["total"].to_decimal() for x in d.invoices.find({"status": {"$ne": "cancelled"}}, session=s)}
                    if a != b: errors["audit"] = (a, b)
                count("audits")
        except (ConnectionFailure, OperationFailure) as e: count(f"failed: {type(e).__name__} {getattr(e, 'code', '')}")


copy = {}; streamed = threading.Event()


def follow():
    d = connect(); token = None
    while not streamed.is_set():
        try:
            with d.ledger.watch(resume_after=token, full_document="updateLookup", max_await_time_ms=200) as s:
                ready.set()
                while not streamed.is_set():
                    e = s.try_next()
                    if e is None: continue
                    token = e["_id"]
                    if e["operationType"] == "insert":
                        if e["documentKey"]["_id"] in copy: errors["event twice"] = e
                        copy[e["documentKey"]["_id"]] = e["fullDocument"]["amount"]
        except PyMongoError: time.sleep(.05)


ready = threading.Event(); before = {x["_id"] for x in db.ledger.find()}; f = threading.Thread(target=follow); f.start(); ready.wait()
ts = [threading.Thread(target=client, args=(i,)) for i in range(o.clients)]; [t.start() for t in ts]
for _ in range(o.kills):
    time.sleep(o.seconds / (o.kills + 1)); server[0].send_signal(signal.SIGKILL); server[0].wait(); server[0] = start("s", PORT, ours(o.binary), PATH, extra)
time.sleep(o.seconds / (o.kills + 1)); stop.set(); [t.join() for t in ts]; time.sleep(3); streamed.set(); f.join()
bad = lambda what, x: errors.__setitem__(what, x)
led = {x["_id"]: x for x in db.ledger.find()}; inv = list(db.invoices.find())
for k, a in paid.items():
    if k not in led or -led[k]["amount"].to_decimal() != a: bad("payment lost or changed", (k, a, led.get(k)))
for me, i in sent:
    n = db.readings.count_documents({"_id": {"$in": [f"{me}-{i}-{k}" for k in range(20)]}})
    if n != 20: bad("readings lost or doubled", (me, i, n))
for c in range(N):
    v = sorted(x["version"] for x in inv if x["customer"] == c); cur = [x for x in inv if x["customer"] == c and x["status"] != "cancelled"]
    if v != list(range(1, len(v) + 1)) or len(cur) != 1 or cur[0]["version"] != v[-1]: bad("versions", (c, v, len(cur)))
    if db.customers.find_one({"_id": c})["seq"] != len(v): bad("numbers", c)
    s = sum(x["amount"].to_decimal() for x in led.values() if x["customer"] == c and x["account"] == "receivable")
    if s != cur[0]["total"].to_decimal(): bad("books", (c, s, cur[0]["total"]))
back = sum(x["amount"].to_decimal() for x in led.values() if x["account"] == "bank" and x["customer"] is not None); got = sum(x["paid"].to_decimal() for x in inv)
if -back != got: bad("paid is not what the bank says", (back, got))
if {k: v["amount"] for k, v in led.items() if k not in before} != copy: bad("copy by the change stream", (len(led) - len(before), len(copy)))
for c in db.list_collection_names():
    if not c.startswith("system.") and c != "current_invoices" and not db.command("validate", c)["valid"]: bad("validate", c)
server[0].terminate(); server[0].wait()
print(done); print("wrong:", {k: str(v)[:400] for k, v in errors.items()} or "nothing"); sys.exit(bool(errors))
