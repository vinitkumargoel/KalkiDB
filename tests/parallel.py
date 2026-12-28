#!/usr/bin/env python3
"""Several threads read a large collection for a $group or $count. The answer must be, to the byte, what one thread gives: the order
of the groups, the last digit of sums and the errors too. A $limit larger than the collection keeps a pipeline to one thread.
usage: parallel.py <server binary> <free port> [seconds] [seed]
Build the server with --features tiny-segments: it cuts collections into small slices then, and shares even small ones."""
import random, shutil, subprocess, sys, tempfile, threading, time
import os
sys.path.append(os.path.join(os.path.dirname(os.path.abspath(__file__)), "harness"))
import threads as thread_errors
thread_errors.watch()
import pymongo
from bson import Decimal128, Int64, decode
from bson.raw_bson import RawBSONDocument
from pymongo.errors import OperationFailure

exe, port = sys.argv[1], int(sys.argv[2]); seconds = float(sys.argv[3]) if len(sys.argv) > 3 else 30
seed = int(sys.argv[4]) if len(sys.argv) > 4 else random.randrange(1 << 30)
R = random.Random(seed); data = tempfile.mkdtemp(prefix="parallel"); log = open(data + ".log", "w+")
p = subprocess.Popen([exe, "--port", str(port), "--dbpath", data], stdout=log, stderr=log)
client = lambda: pymongo.MongoClient("127.0.0.1", port, directConnection=True, document_class=RawBSONDocument, serverSelectionTimeoutMS=15000)

INTS = lambda: R.choice([R.randrange(-9, 9), R.randrange(1 << 31), Int64(R.randrange(1 << 40)), True, None])
WIDE = lambda: R.choice([Int64(1 << 53), Int64((1 << 63) - 1), Int64(-(1 << 63)), 1, Int64(3)])
REAL = lambda: R.choice([R.random() * 10 ** R.randrange(-3, 9), R.randrange(100), 0.1, -0.0, 1e300, float("inf"), 2.5])
MIXED = lambda: R.choice([REAL, REAL, INTS, WIDE, lambda: Decimal128(str(R.random())), lambda: "text", lambda: [1, R.randrange(5)], lambda: {"x": R.randrange(3), "y": "b"}])()
def doc(i, late):
    # some kinds of value turn up only near the end
    num = MIXED if late else R.choice([INTS, INTS, REAL])
    d = {"_id": i, "k": R.randrange(6), "w": R.choice([1, 1.0, Int64(1), "a", None, [1], {"x": 1}, 2]), "u": i, "i": R.randrange(-1000, 1000), "f": R.uniform(-50, 50), "m": num(), "s": "s" * R.randrange(9) + str(R.randrange(40)),
         "a": [R.randrange(9) for _ in range(R.randrange(4))], "o": {"x": R.randrange(4), "y": R.random()}, "z": 0 if late and R.random() < 0.01 else 1}
    for f in R.sample(list(d)[1:], R.randrange(3)): del d[f]
    return d
FIELDS = ["$k", "$w", "$u", "$i", "$f", "$m", "$s", "$a", "$o", "$o.x", "$o.y", "$none"]
def value():
    f = lambda: R.choice(FIELDS)
    return R.choice([f, f, f, lambda: 1, lambda: {"$add": ["$i", 1]}, lambda: {"$multiply": ["$f", "$i"]}, lambda: {"$cond": [{"$gt": ["$i", 0]}, f(), f()]}, lambda: {"$ifNull": ["$m", 0]}, lambda: {"$concat": ["$s", "-"]},
                     lambda: {"$toString": "$k"}, lambda: {"a": f(), "b": "$k"}, lambda: [f(), f()], lambda: {"$divide": ["$i", "$z"]} if R.random() < 0.2 else 2.5])()
def acc():
    n = {"n": R.randrange(1, 5)}
    return R.choice([lambda: {R.choice(["$sum", "$avg"]): value()}, lambda: {R.choice(["$sum", "$avg"]): R.choice(["$f", "$i", "$m"])}, lambda: {R.choice(["$min", "$max", "$first", "$last"]): value()}, lambda: {R.choice(["$push", "$addToSet"]): value()}, lambda: {"$count": {}},
                     lambda: {R.choice(["$stdDevPop", "$stdDevSamp"]): value()}, lambda: {R.choice(["$firstN", "$lastN", "$minN", "$maxN"]): {"input": value(), **n}}, lambda: {"$mergeObjects": R.choice(["$o", "$o", "$none", "$m"])},
                     lambda: {"$top": {"output": value(), "sortBy": {"i": 1}}}, lambda: {"$median": {"input": "$f", "method": "approximate"}}, lambda: {"$setUnion": "$a"}, lambda: {"$concatArrays": "$a"}])()
def pipeline(few):
    before = R.choices([lambda: {"$match": {R.choice(["i", "f", "k"]): {R.choice(["$gt", "$lt"]): R.randrange(5)}}}, lambda: {"$match": {"$expr": {"$ne": ["$k", "$o.x"]}}}, lambda: {"$unwind": R.choice(["$a", {"path": "$a", "preserveNullAndEmptyArrays": True}])},
                        lambda: {"$set": {R.choice(["k", "i", "n", "o.x"]): value()}}, lambda: {"$project": {"k": 1, "i": 1, "f": value(), "m": 1}}, lambda: {"$replaceRoot": {"newRoot": {"k": "$k", "i": "$i", "o": "$$ROOT.o", "m": "$m"}}}], k=R.choice([0, 0, 1, 2, 3]))
    last = R.choice([lambda: {"$count": "n"}, lambda: {"$sortByCount": value()}, lambda: {"$bucket": {"groupBy": "$i", "boundaries": [-1000, 0, 5, 1001], "default": "other", "output": {"a": acc()}}}] +
                    [lambda: {"$group": {"_id": R.choice([None, "$k", "$k", "$w", "$u", "$s", value(), {"a": "$k", "b": "$s"}]), **{f"a{i}": acc() for i in range(R.randrange(5))}}}] * 7)
    return [b() for b in before] + [last()] + R.choice([[], [], [{"$limit": 3}] if few else [], [{"$match": {"_id": {"$ne": None}}}]])
def answer(c, p, **k):
    try: return [bytes(d.raw) for d in c.t.c.aggregate(p, **k)]
    except OperationFailure as e: return (e.code, e.details["errmsg"])
try:
    c = client(); c.admin.command("ping"); end = time.time() + seconds; done = failed = 0
    while time.time() < end:
        n = R.choice([60, 200, 800, 3000]); late = R.randrange(n)
        c.t.c.drop(); c.t.c.insert_many([doc(i, i > late) for i in range(n)])
        if R.random() < 0.5: c.t.c.delete_many({"_id": {"$mod": [R.randrange(2, 5), 0]}})
        for _ in range(60):
            q = pipeline(n < 3000); k = {"collation": {"locale": "en", "strength": 1}} if R.random() < 0.1 else {}
            one, many = answer(c, [{"$limit": 1 << 40}] + q, **k), answer(c, q, **k); done += 1; failed += isinstance(one, tuple)
            # groups that go to disk come in another order
            if n == 3000 and type(one) == type(many) == list: one.sort(); many.sort()
            if one != many:
                show = lambda a: a if isinstance(a, tuple) else [decode(x) for x in a]
                raise AssertionError((q, k, n, *([(a, b) for a, b in zip(show(one), show(many)) if repr(a) != repr(b)][:2] if type(one) == type(many) == list else (str(show(one))[:300], str(show(many))[:300]))))
    # beside writers that move money around, new documents and other aggregations, nothing is read twice or left out
    c.t.c.drop(); c.t.c.insert_many([{"_id": i, "k": i % 7, "b": 100, "old": 1} for i in range(4000)]); stop = threading.Event(); wrong = []
    def write(s):
        r, m = random.Random(s), client()
        while not stop.is_set():
            m.t.c.update_one({"_id": r.randrange(4000)}, {"$set": {"pad": "x" * r.randrange(300)}, "$inc": {"n": 1}}); m.t.c.insert_one({"k": 1, "b": 1}); m.t.c.delete_one({"old": None})
    def read():
        m = client()
        while not stop.is_set():
            r = {d["_id"]: (d["n"], d["b"]) for d in m.t.c.aggregate([{"$match": {"old": 1}}, {"$group": {"_id": "$k", "n": {"$sum": 1}, "b": {"$sum": "$b"}}}])}
            if r != {k: (len(range(k, 4000, 7)), 100 * len(range(k, 4000, 7))) for k in range(7)}: wrong.append(r)
    def give_up():
        m = client()
        while not stop.is_set():
            try: list(m.t.c.aggregate([{"$unwind": {"path": "$none", "preserveNullAndEmptyArrays": True}}, {"$group": {"_id": "$_id", "a": {"$push": "$$ROOT"}}}], maxTimeMS=R.randrange(1, 9)))
            except OperationFailure as e: wrong.extend([e] if e.code != 50 else [])
    all = [threading.Thread(target=f, args=a) for f, a in [(write, (1,)), (write, (2,)), (read, ()), (read, ()), (read, ()), (give_up, ())]]
    [t.start() for t in all]; time.sleep(min(10, seconds)); stop.set(); [t.join() for t in all]; assert not wrong + thread_errors.failed(), (wrong + thread_errors.failed())[:3]
    log.flush(); log.seek(0); assert p.poll() is None and "panicked" not in log.read()
    print(f"parallel: OK, {done} pipelines, {failed} of them with errors, seed {seed}")
except BaseException: print("seed", seed); log.seek(0); print(log.read()[-800:]); raise
finally: p.kill(); p.wait(); shutil.rmtree(data)
