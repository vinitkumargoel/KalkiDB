#!/usr/bin/env python3
"""Transactions and indexes that refuse a key twice (unique, or prepared to be). First the cases one by one, compared with what MongoDB says; then
transactions, plain writes and builds of such indexes at random, where the server must stay up, no unique index may have a key twice, and each index must
find what a scan finds. usage: txnindex.py <server binary> <free port> [seconds] [seed]"""
import collections, random, shutil, subprocess, sys, tempfile, threading, time
import pymongo
from pymongo.errors import PyMongoError, BulkWriteError

binary, port = sys.argv[1], int(sys.argv[2])
secs, seed = float((sys.argv[3:4] or [20])[0]), int((sys.argv[4:5] or [random.randrange(1 << 30)])[0])
d = tempfile.mkdtemp(prefix="txnindex")
p = subprocess.Popen([binary, "--dbpath", d, "--port", str(port), "--replSet", "rs"], stdout=open(d + "/log", "w"), stderr=subprocess.STDOUT)
connect = lambda: pymongo.MongoClient("127.0.0.1", port, directConnection=True, socketTimeoutMS=60000, serverSelectionTimeoutMS=5000, retryWrites=False)
bad = []

def up():
    if p.poll() is not None: sys.exit(f"seed {seed}: the server ended: {open(d + '/log').read()[-400:]}")

def code(f):
    """0, or the number of the error"""
    try: f(); return 0
    except BulkWriteError as e: return e.details["writeErrors"][0]["code"]
    except pymongo.errors.OperationFailure as e: return e.code
    except PyMongoError as e: up(); raise e

def cases(a):
    """While an index is prepared to be unique, documents may keep keys that others have, but not get such a key."""
    c = a.t.c
    def fresh():
        c.drop(); c.insert_many([{"_id": i, "u": u} for i, u in enumerate([0, 1, 1, [2, 3], [3, 4], 5])])
        a.t.command("createIndexes", "c", indexes=[{"key": {"u": 1}, "name": "u", "prepareUnique": True}])
    new = lambda i, u: lambda s: c.insert_one({"_id": i, "u": u}, session=s)
    to = lambda i, u: lambda s: c.update_one({"_id": i}, {"$set": {"u": u}}, session=s)
    out = lambda i: lambda s: c.delete_one({"_id": i}, session=s)
    for name, steps, want in [
        ("a key that is there", [new(9, 5)], 11000), ("a change to a key that is there", [to(0, 5)], 11000), ("two new ones alike", [new(8, 7), new(9, 7)], 11000), ("a change and a new one", [to(0, 7), new(9, 7)], 11000),
        ("a key kept beside another", [to(3, [3, 9])], 0), ("a key given up by one of two", [to(1, 6)], 0), ("a key that was given up", [to(5, 6), to(0, 5)], 0), ("a key of one that was deleted", [out(5), new(9, 5)], 0),
        ("a key that a third still has", [out(1), new(9, 1)], 11000), ("nothing alike", [new(8, 7), new(9, 8), to(8, 9)], 0)]:
        for how in ("alone", "together"):
            fresh()
            if how == "alone": got = next((x for x in (code(lambda: s(None)) for s in steps) if x), 0)
            else:
                def run():
                    with a.start_session() as s, s.start_transaction(): [x(s) for x in steps]
                got = code(run)
            up()
            if got != want: bad.append(f"{name}, {how}: {got} instead of {want}")
    fresh()
    if code(lambda: c.insert_many([{"_id": 8, "u": 7}, {"_id": 9, "u": 7}])) != 11000: bad.append("two new ones alike in one insert")
    fresh()
    with a.start_session() as s:  # another client asks for a key that a transaction has taken
        s.start_transaction(); c.insert_one({"_id": 8, "u": 7}, session=s)
        t = threading.Timer(.3, s.commit_transaction); t.start()
        if code(lambda: c.insert_one({"_id": 9, "u": 7})) != 11000: bad.append("a key that a transaction had taken")
        t.join(); up()

N, KEYS = 20000, 30000
def mix(a):
    c = a.t.m
    for k in range(0, N, 5000): c.insert_many([{"_id": i, "u": i, "f": "x" * 60} for i in range(k, k + 5000)])
    stop, done = time.time() + secs, collections.Counter()
    def go(name, f, k):
        r, m = random.Random(seed * 100 + k), connect()
        while time.time() < stop and p.poll() is None:
            try: e = code(lambda: f(m, m.t.m, r))
            except PyMongoError: continue
            if e not in (0, 11000, 27, 112, 24, 251): bad.append(f"{name}: error {e}")
            done[name, e] += 1
    def build(m, x, r):
        what = r.choice([{"unique": True}, {"unique": True}, {"prepareUnique": True}])
        # the others are there so that the first has to wait for them
        more = [{"key": {"f": 1, "u": k}, "name": f"f{k}"} for k in range(1, r.choice([1, 2, 4]))]
        try:
            m.t.command("createIndexes", "m", indexes=[{"key": {"u": 1}, "name": "u", **what}] + more)
            done["built"] += 1
            if "unique" in what: check(m, x)
            time.sleep(r.random() * .1)
        finally:
            m.t.command("dropIndexes", "m", index="*")
            if r.random() < .3: heal(x)
    def heal(x):
        x.update_many({}, [{"$set": {"u": "$_id"}}])
    def check(m, x):
        with m.start_session() as s, s.start_transaction():
            f = {"u": {"$gte": 0}}
            ix, scan = (sorted(v["_id"] for v in x.find(f, {"_id": 1}, session=s).hint(h)) for h in ("u", [("$natural", 1)]))
            if ix != scan: bad.append(f"the index has {len(ix)} of {len(scan)}")
            twice = list(x.aggregate([{"$group": {"_id": "$u", "n": {"$sum": 1}}}, {"$match": {"n": {"$gt": 1}}}], session=s))
            if twice: bad.append(f"twice in a unique index: {twice[:3]}")
    def txn(m, x, r):
        with m.start_session() as s, s.start_transaction():
            some = r.sample(range(N), 3); u = -r.randrange(1, 1 << 40)
            how = r.randrange(5) if int(time.time()) % 3 == 0 else r.choice([2, 3])  # most builds are to succeed
            if how == 0:
                for i in some[:2]: x.update_one({"_id": i}, {"$set": {"u": u}}, session=s)
            elif how == 1:  # alike for a moment only
                for i, v in ((some[0], u), (some[1], u), (some[1], u - 1)): x.update_one({"_id": i}, {"$set": {"u": v}}, session=s)
            elif how == 2:  # they change places
                have = [x.find_one({"_id": i}, session=s) for i in some[:2]]
                for i, v in ((some[0], u), (some[1], have[0]["u"]), (some[0], have[1]["u"])): x.update_one({"_id": i}, {"$set": {"u": v}}, session=s)
            elif how == 3:
                have = x.find_one_and_delete({"_id": some[0]}, session=s); x.insert_one(have, session=s)
            else: x.update_one({"_id": some[0]}, {"$set": {"u": r.randrange(KEYS)}}, session=s)
            time.sleep(r.choice([0, .01, .1]))
    def one(m, x, r):
        x.update_one({"_id": r.randrange(N)}, {"$set": {"u": -r.randrange(1, 1 << 40)}}); time.sleep(.005)
    ts = [threading.Thread(target=go, args=(n, f, k)) for k, (n, f) in enumerate([("build", build)] + [("txn", txn)] * 6 + [("one", one)])]
    [t.start() for t in ts]; [t.join() for t in ts]
    up()
    heal(c); c.create_index("u", name="u", unique=True); check(a, c)
    if not a.t.command("validate", "m", full=True)["valid"]: bad.append("not valid")
    return dict(done)

try:
    a = connect()
    a.admin.command("replSetInitiate", {"_id": "rs", "members": [{"_id": 0, "host": f"127.0.0.1:{port}"}]})
    while not a.admin.command("hello")["isWritablePrimary"]: time.sleep(.05)
    a = connect()
    cases(a)
    print("seed", seed, mix(a))
    print("FAILED" if bad else "fine", len(bad), bad[:6])
finally:
    p.kill(); p.wait(); shutil.rmtree(d)
sys.exit(bool(bad))
