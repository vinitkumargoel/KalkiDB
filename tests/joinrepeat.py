#!/usr/bin/env python3
"""A $lookup that many documents ask for the same keeps what it finds, and one by _id reads the document without a plan. Neither may show
in an answer: random ones are compared with the same $lookup with a pipeline that changes nothing, for which both are not done, while the
other collection is written to, dropped, renamed, or is a view, capped, or has a collation. Then, beside a writer, no report may show a
document older than what was there when it began.
usage: joinrepeat.py <server binary> <free port> [seconds] [seed]"""
import datetime, itertools as it, os, random, shutil, subprocess, sys, tempfile, threading, time
sys.path.append(os.path.join(os.path.dirname(os.path.abspath(__file__)), "harness"))
import threads as thread_errors
thread_errors.watch()
import pymongo
from bson import Decimal128, Int64, ObjectId, Regex, encode
from bson.raw_bson import RawBSONDocument

exe, port = sys.argv[1], int(sys.argv[2]); seconds = float(sys.argv[3]) if len(sys.argv) > 3 else 30
seed = int(sys.argv[4]) if len(sys.argv) > 4 else random.randrange(1 << 30)
R = random.Random(seed); data = tempfile.mkdtemp(prefix="joinrepeat")
p = subprocess.Popen([exe, "--port", str(port), "--dbpath", data, "--dashboard", "off"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
c = pymongo.MongoClient("127.0.0.1", port, directConnection=True, document_class=RawBSONDocument, serverSelectionTimeoutMS=15000); d = c.t
SAME = [{"$match": {"none": {"$exists": False}}}]  # no document has it, and no index helps, which could change the order
NUM = lambda: R.choice([int, float, Int64, lambda x: Decimal128(str(x)), lambda x: Decimal128(f"{x}.0")])(R.randrange(9))
VAL = lambda: R.choice([NUM, NUM, NUM, lambda: R.choice("aAbB"), lambda: datetime.datetime(2024, 1, R.randrange(1, 4)), lambda: ObjectId(b"%012d" % R.randrange(3)), lambda: R.choice([True, False, None, -0.0, float("nan"), "x" * 300]), lambda: {"x": R.randrange(3)}])()
LOCAL = lambda: R.choice([VAL] * 6 + [lambda: [VAL() for _ in range(R.randrange(3))], lambda: Regex("^a")])()


def there(options):
    d.f.drop()
    if options is not None: d.create_collection("f", **options)
    many = R.choice([1, 1, 40])
    for _ in range(R.randrange(3, 30) * many):
        try: d.f.insert_one({**({"_id": VAL()} if R.random() < .8 else {}), "v": R.choice([VAL(), VAL(), [VAL(), VAL()]]), "o": {"v": VAL()}, "n": 0, **({"big": "y" * R.choice([10, 30000])} if many == 1 else {})})
        except pymongo.errors.DuplicateKeyError: pass
    if R.random() < .5: d.f.create_index(R.choice(["v", "o.v"]))


def ask(pipe, **how):
    try: return [bytes(x.raw) for x in d.l.aggregate(pipe, **how)]
    except pymongo.errors.OperationFailure as e: return e.code


def change():
    r = R.random()
    if r < .4: d.f.update_many({}, {"$inc": {"n": 1}})
    elif r < .55: d.f.delete_one({})
    elif r < .7 and "f" in d.list_collection_names() and not d.f.options().get("capped"): d.f.rename("g", dropTarget=True); d.g.rename("f")
    elif r < .75: d.f.drop()
    elif r < .95: d.f.insert_one({"v": VAL(), "n": 0})


runs, batches, end = 0, 0, time.time() + seconds * .7
try:
    while time.time() < end:
        there(R.choice([None, None, None, {"collation": {"locale": "en", "strength": 2}}, {"capped": True, "size": 1 << 20}]))
        d.w.drop(); d.create_collection("w", viewOn="f", pipeline=[{"$match": {"n": {"$gte": 0}}}])
        few = [LOCAL() for _ in range(R.choice([2, 5, 30]))]
        d.l.drop(); d.l.insert_many([{"_id": i, "n": i, **({} if R.random() < .05 else {"k": R.choice(few)}), "s": {"k": R.choice(few)}} for i in range(R.choice([3, 50, 400]))])
        for _ in range(12):
            to, key = R.choice(["j", "j", "n", "s.j"]), R.choice(["k", "k", "s.k", "none"])
            join = {"from": R.choice(["f", "f", "f", "w"]), "localField": key, "foreignField": R.choice(["_id", "_id", "v", "o.v", "n"]), "as": to}
            rest = R.choice([[], [{"$unwind": "$" + to}], [{"$unwind": {"path": "$" + to, "preserveNullAndEmptyArrays": True}}], [{"$unwind": "$" + to}, {"$group": {"_id": f"${to}.n", "c": {"$sum": 1}, "s": {"$sum": "$n"}}}, {"$sort": {"_id": 1}}],
                             [{"$unwind": "$" + to}, {"$set": {"n": {"$add": ["$_id", 1]}}}, {"$project": {"n": 1, "s.k": 1, to + ".n": 1}}] if to == "j" else [{"$set": {"z": {"$size": "$" + to}}}, {"$unset": to}]])
            how = R.choice([{}, {}, {}, {"collation": {"locale": "en", "strength": 2}}, {"allowDiskUse": True, "batchSize": 3}])
            a, b = ask([{"$lookup": join}, *rest], **how), ask([{"$lookup": {**join, "pipeline": SAME}}, *rest], **how)
            runs += 1
            assert a == b, (seed, join, rest, how, "found", [str(x)[:600] for x in a if x not in b][:2] if isinstance(a, list) and isinstance(b, list) else a, "should be", [str(x)[:600] for x in b if x not in a][:2] if isinstance(a, list) and isinstance(b, list) else b)
            change()
        # each batch of a cursor shows what is there by then, if the documents are too many to be read ahead
        d.b.drop(); d.b.insert_many([{"_id": i, "k": R.choice(few), "s": {"k": R.choice(few)}, "pad": "x" * 2000} for i in range(1500)])
        for _ in range(3):
            join = {"from": R.choice(["f", "f", "w"]), "localField": R.choice(["k", "s.k"]), "foreignField": R.choice(["_id", "v", "v", "n"]), "as": "j"}
            rest = R.choice([[], [{"$unwind": {"path": "$j", "preserveNullAndEmptyArrays": True}}, {"$match": {"j.o": {"$ne": 77}}}]]) + [{"$project": {"pad": 0}}] * R.randrange(2)
            two = [d.b.aggregate([{"$lookup": j}, *rest], batchSize=200) for j in (join, {**join, "pipeline": SAME})]
            for part in range(8):
                try: a, b = ([bytes(x.raw) for x in it.islice(cu, 200)] for cu in two)
                except pymongo.errors.OperationFailure as e: raise AssertionError((seed, join, e.details))
                batches += 1; assert a == b, (seed, join, rest, "batch", part, [str(x)[:600] for x in a if x not in b][:2], "should be", [str(x)[:600] for x in b if x not in a][:2])
                if not a: break
                change()
            [cu.close() for cu in two]
    # beside a writer, which raises a number in one document after another
    d.f.drop(); d.l.drop(); d.f.insert_many([{"_id": i, "v": i, "n": 0} for i in range(20)]); d.f.create_index("v")
    d.l.insert_many([{"_id": i, "k": i % 20} for i in range(3000)])
    said, stop, seen = [0] * 20, threading.Event(), 0
    def writes():
        w = pymongo.MongoClient("127.0.0.1", port, directConnection=True).t.f
        while not stop.is_set():
            for i in range(20): w.update_one({"_id": i}, {"$inc": {"n": 1}}); said[i] += 1
            time.sleep(R.choice([0, .002, .03]))
    t = threading.Thread(target=writes); t.start()
    try:
        end = time.time() + seconds * .3
        while time.time() < end:
            least = said[:]
            for x in d.l.aggregate([{"$lookup": {"from": "f", "localField": "k", "foreignField": R.choice(["_id", "v"]), "as": "j"}}, {"$unwind": "$j"}, {"$group": {"_id": "$k", "lo": {"$min": "$j.n"}, "c": {"$sum": 1}}}]):
                assert x["c"] == 150 and x["lo"] >= least[x["_id"]], (seed, dict(x), least)
            seen += 1
    finally: stop.set(); t.join()
    assert p.poll() is None
    print(f"joinrepeat: OK, {runs} pipelines, {batches} batches, {seen} beside a writer that wrote {sum(said)} times, seed {seed}")
finally: p.terminate(); p.wait(); shutil.rmtree(data, ignore_errors=True)
