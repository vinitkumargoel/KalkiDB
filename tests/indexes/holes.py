#!/usr/bin/env python3
"""Shapes an index's tree on purpose. Every round empties a stretch of keys (the first ones, the last ones or some in the
middle), fills the hole again in rising, falling or random order, and compares the whole index and many ranges with what
must be in it. Keys come in several lengths, because long keys make deep trees out of few documents.
usage: holes.py <server binary> [--seconds 60] [--seed N] [--keys 6000]
Prints one JSON object per shape of key and exits with 1 if anything was wrong."""
import argparse, bisect, concurrent.futures, json, random, shutil, signal, socket, subprocess, sys, tempfile, time
import pymongo

P = argparse.ArgumentParser(usage=__doc__)
P.add_argument("binary"); P.add_argument("--seconds", type=float, default=60); P.add_argument("--seed", type=int, default=random.randrange(1 << 30)); P.add_argument("--keys", type=int, default=6000)
args = P.parse_args()

SPACE = 1_000_000   # keys are numbers below this, turned into values that sort the same way
SHAPES = {   # name -> (feature, index, the document for a number, the filter for a range of numbers)
    "int": ("Single field", {"v": 1}, lambda n: {"v": n}, lambda a, b: {"v": {"$gte": a, "$lt": b}}),
    "falling": ("Single field", {"v": -1}, lambda n: {"v": n}, lambda a, b: {"v": {"$gte": a, "$lt": b}}),
    "long text": ("Single field", {"v": 1}, lambda n: {"v": "k" * 400 + f"{n:07}"}, lambda a, b: {"v": {"$gte": "k" * 400 + f"{a:07}", "$lt": "k" * 400 + f"{b:07}"}}),
    "text that differs early": ("Single field", {"v": 1}, lambda n: {"v": f"{n:07}" + "x" * (n * 7919 % 700)}, lambda a, b: {"v": {"$gte": f"{a:07}", "$lt": f"{b:07}"}}),
    "compound": ("Compound", {"g": 1, "v": 1}, lambda n: {"g": n // 50_000, "v": n % 50_000}, lambda a, b: {"$or": [{"g": a // 50_000, "v": {"$gte": a % 50_000}}, {"g": {"$gt": a // 50_000, "$lt": b // 50_000}}, {"g": b // 50_000, "v": {"$lt": b % 50_000}}]} if a // 50_000 < b // 50_000 else {"g": a // 50_000, "v": {"$gte": a % 50_000, "$lt": b % 50_000}}),
    "mostly equal": ("Compound", {"g": 1, "v": 1}, lambda n: {"g": "same" * 60, "v": n}, lambda a, b: {"g": "same" * 60, "v": {"$gte": a, "$lt": b}}),
    "in an array": ("Multikey (arrays)", {"v": 1}, lambda n: {"v": [n]}, lambda a, b: {"v": {"$elemMatch": {"$gte": a, "$lt": b}}}),
    "unique": ("Unique", {"v": 1}, lambda n: {"v": n}, lambda a, b: {"v": {"$gte": a, "$lt": b}}),
}

def run(shape):
    feature, key, make, within = SHAPES[shape]; R = random.Random(f"{args.seed}/{shape}"); name = shape.replace(" ", "_")
    t = pymongo.MongoClient("127.0.0.1", port, directConnection=True, retryWrites=False).holes[name]
    t.create_index(list(key.items()), name="i", **({"unique": True} if shape == "unique" else {}))
    down = -1 in key.values(); have, rounds, history = [], 0, []     # the numbers that are in, sorted
    def insert(ns, order):
        ns = sorted(set(ns) - set(have))
        if order == "falling": ns.reverse()
        elif order == "random": R.shuffle(ns)
        for i in range(0, len(ns), 500): t.insert_many([{"_id": n, **make(n)} for n in ns[i:i + 500]])
        have.extend(ns); have.sort()
    def remove(a, b, how):
        if how == "range": got = t.delete_many(within(a, b)).deleted_count
        else:   # one by one, from either end or in any order
            ns = [n for n in have if a <= n < b]
            if how == "falling": ns.reverse()
            elif how == "random": R.shuffle(ns)
            got = sum(t.delete_many({"_id": {"$in": ns[i:i + 200]}}).deleted_count for i in range(0, len(ns), 200))
        want = bisect.bisect_left(have, b) - bisect.bisect_left(have, a)
        if got != want: return f"deleted {got} of {want} documents"
        del have[bisect.bisect_left(have, a):bisect.bisect_left(have, b)]
    def check():
        got = [d["_id"] for d in t.find({}, {"_id": 1}, hint="i")]
        if got != (have[::-1] if down else have): return f"the index gives {len(got)} entries, not {len(have)}: lacks {sorted(set(have) - set(got))[:3]}, too many {sorted(set(got) - set(have))[:3]}, in order: {got == sorted(got, reverse=down)}"
        for _ in range(12):
            a = R.choice([R.randrange(SPACE), R.choice(have) if have else 0]); b = min(SPACE - 1, a + R.choice([1, 500, 50_000, SPACE])); i, j = bisect.bisect_left(have, a), bisect.bisect_left(have, b)
            if a >= b: continue
            got = sorted(d["_id"] for d in t.find(within(a, b), {"_id": 1}, hint="i"))
            if got != have[i:j]: return f"from {a} to {b} it gives {len(got)} entries, not {j - i}"
        for n in R.sample(have, min(20, len(have))):
            if [d["_id"] for d in t.find(make(n), {"_id": 1}, hint="i")] != [n]: return f"it doesn't find {n}"
    order = lambda: R.choice(["rising", "falling", "random"])
    try:
        while time.time() < end:
            if len(have) < args.keys // 4: what = ["fill", args.keys - len(have), order()]; insert([R.randrange(SPACE) for _ in range(what[1])], what[2]); wrong = None
            else:
                size = R.choice([1, 30, 300, 1500, len(have) // 2, len(have)]); i = R.choice([0, 0, max(0, len(have) - size), R.randrange(len(have))]); a = have[i] if R.random() < .5 or i else 0
                b = have[min(len(have) - 1, i + size)] if i + size < len(have) else SPACE - 1; how = R.choice(["range", "rising", "falling", "random"])
                what = ["empty", a, b, how]; wrong = remove(a, b, how) or (check() if R.random() < .5 else None)
                if not wrong and R.random() < .85 and b - a > 1:   # back into the hole, or just into its lower or upper part
                    x, y = R.choice([(a, b), (a, a + max(1, (b - a) // 10)), (b - max(1, (b - a) // 10), b)]); n = R.choice([50, 1000, 3000]); o = order(); what += ["then fill", x, y, n, o]; insert([R.randrange(x, y) for _ in range(n)], o)
            history.append(what); rounds += 1; wrong = wrong or check()
            if wrong: return shape, feature, f"{wrong}, after round {rounds}: {history[-3:]}", rounds
    except pymongo.errors.PyMongoError as e: return shape, feature, f"{e!r}"[:500], rounds
    return shape, feature, None, rounds

with socket.socket() as s: s.bind(("127.0.0.1", 0)); port = s.getsockname()[1]
root = tempfile.mkdtemp(prefix="holes"); log = open(root + "/log", "w")
server = subprocess.Popen([args.binary, "--port", str(port), "--dbpath", root + "/data"], stdout=log, stderr=log)
pymongo.MongoClient("127.0.0.1", port, directConnection=True, serverSelectionTimeoutMS=60_000).admin.command("ping")
end = time.time() + args.seconds; failed = False
with concurrent.futures.ThreadPoolExecutor(len(SHAPES)) as pool:
    for shape, feature, wrong, rounds in pool.map(run, SHAPES):
        failed |= bool(wrong)
        print(json.dumps({"id": f"holes-{shape.replace(' ', '-')}", "area": "Index types and options", "feature": feature, "status": "fail" if wrong else "pass", "detail": f"{wrong or 'nothing wrong'} (seed {args.seed}, {rounds} rounds)"}), flush=True)
server.send_signal(signal.SIGTERM); server.wait(); shutil.rmtree(root)
sys.exit(failed)
