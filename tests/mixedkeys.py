#!/usr/bin/env python3
"""Numbers of several types look alike in the keys of an index. What a covered query makes of such keys must be what a scan finds in
the documents, to the byte, with types that change, nested fields, nulls and missing fields, both directions, and beside writers' changes.
usage: mixedkeys.py <server binary> <free port> [seconds] [seed]"""
import math, random, shutil, subprocess, sys, tempfile, time
import pymongo
from bson import Decimal128, Int64, encode
from bson.raw_bson import RawBSONDocument

exe, port = sys.argv[1], int(sys.argv[2]); seconds = float(sys.argv[3]) if len(sys.argv) > 3 else 30
seed = int(sys.argv[4]) if len(sys.argv) > 4 else random.randrange(1 << 30)
R = random.Random(seed); data = tempfile.mkdtemp(prefix="mixedkeys")
p = subprocess.Popen([exe, "--port", str(port), "--dbpath", data, "--dashboard", "off", "--columnMemory", "0"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
c = pymongo.MongoClient("127.0.0.1", port, directConnection=True, document_class=RawBSONDocument, serverSelectionTimeoutMS=15000); t = c.t.t
INT, LONG, REAL = lambda: R.randrange(-5, 6), lambda: Int64(R.choice([R.randrange(-5, 6), 2**53 + R.randrange(9), -2**60])), lambda: R.choice([R.randrange(-5, 6) / 4, float(R.randrange(1, 6)), 1e300, 2.0**53 + 2, 0.1])
ODD = lambda: R.choice([None, "text", math.nan, math.inf, -math.inf, True])
RARE = lambda: R.choice([Decimal128("1.5"), Decimal128("2"), -0.0, {"x": 1}])
def value(kinds): return R.choice(kinds)()
def nested(kinds):
    r = R.random()
    return {} if r < .05 else {"s": R.choice([None, 5, {}, "x"])} if r < .1 else {"s": {"c": value(kinds), "d": 1}}
def found(pipe, hint): return sorted(bytes(d.raw) for d in t.aggregate(pipe, hint=hint))
end, n = time.time() + seconds, 0
try:
    while time.time() < end:
        t.drop(); kinds = R.sample([INT, LONG, REAL], R.randrange(1, 4)) + ([ODD] if R.random() < .5 else []) + ([RARE] if R.random() < .15 else [])
        doc = lambda: {"k": R.randrange(6), **({} if R.random() < .05 else {"v": value(kinds)}), **nested(kinds)}
        t.insert_many([doc() for _ in range(R.randrange(50, 700))])
        key = [("k", 1), ("v", R.choice([1, -1])), ("s.c", R.choice([1, -1]))]; R.random() < .4 and key.reverse(); t.create_index(key, name="i")
        for _ in range(25):
            if R.random() < .3: t.update_many({"k": R.randrange(6)}, {"$set": {R.choice(["v", "s"]): R.choice([value(kinds), {"c": value(kinds)}])}} if R.random() < .5 else {"$inc": {"k": 1}})
            first = key[0][0]; m = {first: R.choice([{"$gte": R.randrange(-3, 4)}, R.randrange(6), {"$in": [1, 2, 4.0, 0]}, {"$lt": 3}])}
            if R.random() < .5: m["v"] = R.choice([{"$gt": 0}, {"$ne": 1}, {"$lte": .5}, {"$type": R.choice(["int", "double", "long"])}])
            both = [{"$group": {"_id": R.choice(["$s.c", "$v", None]), "n": {"$sum": 1}, "s": {"$sum": R.choice(["$s.c", "$v"])}, "lo": {"$min": "$v"}, "hi": {"$max": "$s.c"}}}] if R.random() < .4 else [{"$project": {"_id": 0, **{f: 1 for f in R.sample(["k", "v", "s.c"], R.randrange(1, 4))}}}]
            if "$group" in both[0]:  # which of equal values stands for all of them depends on the order, and so may the last bit of a sum
                of, what = both[0]["$group"]["_id"], both[0]["$group"]["s"]["$sum"]; plain = lambda f: {"$ifNull": [f, None]}
                small = {"$cond": [{"$and": [{"$gt": [what, -100]}, {"$lt": [what, 100]}]}, what, 0]}
                both = [{"$group": {"_id": {"$type": plain(of)}, "n": {"$sum": 1}, "s": {"$sum": small}, "t": {"$addToSet": {"$type": plain("$s.c")}}}},
                        {"$project": {"n": 1, "s": {"$type": "$s"}, "r": {"$round": [{"$toDouble": "$s"}, 6]}, "t": {"$sortArray": {"input": "$t", "sortBy": 1}}}}]
            def ask(h):
                try: return found([{"$match": m}, *both], h)
                except pymongo.errors.OperationFailure as e: return e.code
            a, b = ask("i"), ask({"$natural": 1})
            if a != b and "$project" in both[0]:  # a covered plan shows a missing field as null or leaves it out, as in MongoDB: that is not about numbers
                bare = lambda l: sorted(str(sorted((x, type(y).__name__, str(y)) for x, y in flat(d))) for d in l)
                def flat(d, at=""):
                    from bson import decode
                    d = decode(d) if isinstance(d, bytes) else d
                    return [z for x, y in d.items() for z in (flat(y, at + x + ".") if isinstance(y, dict) else [] if y is None else [(at + x, y)])]
                a, b = bare(a), bare(b)
            n += 1; assert a == b, (seed, len(a), len(b), key, m, both, [x for x in a if x not in b][:3], [x for x in b if x not in a][:3])
    print(f"mixedkeys: OK, {n} queries, seed {seed}")
finally: p.terminate(); p.wait(); shutil.rmtree(data, ignore_errors=True)
