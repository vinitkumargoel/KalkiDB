#!/usr/bin/env python3
"""Columns (docs/columns.md) must not change any answer. Two servers get the same writes, one of them without columns, and must give
the same to the byte for random filters, counts, sorts, $group and distinct, with indexes and without, while the types of the values
change. Then documents are read beside writers.
usage: columns.py <server binary> <two free ports> [seconds] [seed]      env FILES=1: larger documents fill segments, whose fields
get files of their own, and the first server is stopped or killed now and then and finds these files whole, damaged or gone
Build the server with --features tiny-segments: small collections get columns then, and all limits are low."""
import datetime, glob, os, random, shutil, signal, sys, threading, time
import pymongo
from bson import Decimal128, Int64, MaxKey, MinKey, ObjectId, Regex, decode
from bson.raw_bson import RawBSONDocument
from pymongo.errors import BulkWriteError, OperationFailure
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from common.servers import Server

exe, port = sys.argv[1], int(sys.argv[2]); seconds = float(sys.argv[3]) if len(sys.argv) > 3 else 30
seed = int(sys.argv[4]) if len(sys.argv) > 4 else random.randrange(1 << 30)
R = random.Random(seed); files = "FILES" in os.environ; from_files = harmed = 0
servers = [Server(exe, *os.environ.get("ARGS", "").split(), *more, port=port + i) for i, more in enumerate([[], ["--columnMemory", "0"]])]
client = lambda i: servers[i].client(document_class=RawBSONDocument)

DAY = datetime.datetime(2024, 1, 1)
INT = lambda: R.randrange(-20, 20)
BIG = lambda: R.randrange(-10**9, 10**9)
LONG = lambda: Int64(R.choice([R.randrange(-20, 20), R.randrange(1 << 50), -(1 << 63), (1 << 63) - 1, (1 << 53) + 1]))
REAL = lambda: R.choice([R.uniform(-20, 20), R.uniform(-20, 20), round(R.uniform(-9, 9), 1), 0.0, -0.0, 3.0])
WILD = lambda: R.choice([float("nan"), float("inf"), float("-inf"), 1e300, 5e-324, 2.0**53, -1.0])
FAR = lambda: R.choice([DATE, DATE, lambda: datetime.datetime(R.choice([1, 1960, 1975, 2019, 2026, 2100, 9999]), R.randrange(1, 13), 2, R.randrange(24), R.randrange(60), R.randrange(60))])()
DATE = lambda: DAY + datetime.timedelta(days=R.randrange(-30, 30), milliseconds=R.choice([0, R.randrange(10**6)]))
TEXT = lambda: R.choice(["a", "b", "B", "", "abc", "nobody", "x" * R.choice([3, 1500])]) + R.choice(["", str(R.randrange(200))])
ODD = lambda: R.choice([lambda: None, lambda: [INT(), INT()], lambda: [], lambda: [TEXT(), None], lambda: {"x": INT()}, lambda: True, lambda: Decimal128(str(INT())), lambda: MinKey(), lambda: MaxKey(), lambda: ObjectId(b"%012d" % R.randrange(9)), lambda: Regex("^a"), lambda: b"\1\2", lambda: [{"x": 1}, {"x": 2}]])()
SPAN = lambda: datetime.datetime(R.randrange(1975, 2030), R.randrange(1, 13), 2, R.randrange(24), R.randrange(60), R.randrange(60))
KINDS = [INT, BIG, REAL, DATE, FAR, SPAN, TEXT, LONG, lambda: R.choice([INT, REAL])(), lambda: R.choice([INT, LONG])(), lambda: R.choice([REAL, WILD])(), lambda: R.choice([TEXT, INT, DATE, ODD, WILD])(), lambda: R.choice([1, 2, 3]), lambda: R.choice([INT, TEXT, lambda: None, lambda: None, lambda: None, MinKey, MaxKey, lambda: True])()]
KINDS += [lambda: R.randrange(3000), lambda: Int64(10**12 + R.randrange(400))]  # whole numbers close together
MONEY = lambda: Decimal128(f"{R.randrange(-10**5, 10**5) / 100:.2f}")
DIGITS = lambda: Decimal128(R.choice(["0", "-0", "0E+5", "0E-7", "1.5", "1.50", "-1.500", "2E+3", "1E-9", str(R.randrange(100)), f"{R.randrange(10**6)}E-{R.randrange(6)}"]))
HUGE = lambda: Decimal128(R.choice(["9" * 34, "-" + "9" * 34, "1E+40", "1E-40", "123456789012345678901234567890.1", "0E+6000", "NaN", "Infinity", "-Infinity"]))
KINDS += [MONEY, DIGITS, lambda: R.choice([MONEY, DIGITS, lambda: None])(), lambda: R.choice([DIGITS] * 9 + [HUGE])(), lambda: R.choice([MONEY, INT, REAL])()]
NAMES = ["a", "b", "c", "d", "o.x", "o.y", "p.q.r"]
def fresh(): return {**{n: (R.choice(KINDS), R.choice([0, 0, 0, 0.02, 0.3])) for n in NAMES}, "lists": R.choice([0, 0.01, 0.01, 1]), "l": R.choice([0, 1, 1, 1, 1.01]), "keep": R.random() < .4}
def value(kind): return ODD() if R.random() < kind[1] / 2 else kind[0]()
def doc(i, kinds):
    d = {"_id": i}
    for n, k in ((n, kinds[n]) for n in NAMES):
        if R.random() < k[1] / 2: continue
        *up, last = n.split("."); at = d
        for u in up: at = at.setdefault(u, {})
        at[last] = value(k)
    if kinds["l"]:  # lists of documents, some of which are none
        n = R.choice([0, 1, 1, 2, 3, 5, 5, R.choice([1, 40])]); d["l"] = [{**({"x": value(kinds["a"])} if R.random() < .97 else {}), "y": value(kinds["b"]), "s": {"z": R.randrange(9)}} for _ in range(n)]
        if R.random() < .1: del d["l"]
        elif R.random() < kinds["l"] - 1: d["l"] = R.choice([None, 5, {"x": 1, "y": 2.5}, [{"x": 1}, 7], [[{"x": 1}]], [{"x": [1, 2]}], "s", [None]])
    if R.random() < kinds["lists"]: d["o"] = [{"x": value(kinds["o.x"])}] if kinds["lists"] == 1 else R.choice([1, None, [{"x": 1}, {"x": "a", "y": 2}], [], "s"])
    return d
def leaf(kinds):
    n = R.choice(NAMES + ["o", "none", "a.0", "p.q"]); k = kinds.get(n, (INT, 0.2)); v = lambda: value(k) if R.random() < 0.9 else R.choice(KINDS)()
    def plain():
        x = v()
        return 1 if isinstance(x, Regex) else x
    op = R.choice([lambda: v(), lambda: v(), lambda: {R.choice(["$gt", "$lt", "$gte", "$lte", "$eq", "$ne"]): plain()}, lambda: {R.choice(["$gt", "$gte"]): plain(), R.choice(["$lt", "$lte"]): plain()}, lambda: {R.choice(["$in", "$nin"]): [v() for _ in range(R.randrange(5))]},
                   lambda: {"$exists": R.random() < 0.5}, lambda: None, lambda: {"$type": R.choice(["int", "double", "string", "array", "null", "number", "date"])}, lambda: {"$mod": [R.randrange(1, 5), 0]}, lambda: {"$regex": R.choice(["^a", "1$", "B"]), "$options": R.choice(["", "i"])},
                   lambda: {"$not": {"$gt": plain()}}, lambda: {"$size": 2}, lambda: {"$elemMatch": {"$gt": 0}}, lambda: {"$all": [plain()]}])()
    return {n: op}
def filter(kinds, deep=0):
    r = R.random()
    if r < 0.1 and not deep: return {}
    if r < 0.7 or deep > 1: return leaf(kinds)
    if r < 0.75: return {"$expr": R.choice([{"$gt": ["$a", "$b"]}, {"$eq": [{"$divide": ["$c", R.choice([0, 1])]}, 1]}])}
    return {R.choice(["$and", "$or", "$nor", "$and"]): [filter(kinds, deep + 1) for _ in range(R.randrange(1, 4))]}
F = lambda: "$" + R.choice(NAMES + ["o", "none"])
def ex():
    return R.choice([F, F, F, F, lambda: 1, lambda: 2.5, lambda: {R.choice(["$multiply", "$add"]): [F(), F()] + R.choice([[], [2], [1.5]])}, lambda: {"$subtract": [F(), R.choice([F(), 1, 0.5])]}, lambda: {"$multiply": [F(), {"$subtract": [1.0, F()]}]}, lambda: {"$year": F()}, lambda: {"$type": F()},
                     lambda: {"$cond": [{"$gt": [F(), 0]}, F(), 1]}, lambda: {"$ifNull": [F(), "-"]}, lambda: {"$toLower": F()}, lambda: {"$dateTrunc": {"date": F(), "unit": R.choice(["week", "month", "hour", "minute", "second"]), **R.choice([{}, {"timezone": "America/St_Johns"}, {"binSize": 3}])}},
                     lambda: {"$dateToString": {"date": F(), "format": R.choice(["%Y-%m", "%H", "%d %M", "%S"]), **R.choice([{}, {"timezone": "+05:30"}])}}, lambda: {R.choice(["$month", "$hour", "$dayOfWeek", "$isoWeek"]): R.choice([F(), {"date": F(), "timezone": "Asia/Kolkata"}])}, lambda: {"x": F(), "y": F()}, lambda: [F(), F()], LAPSE, LAPSE])()
LAPSE = lambda: {"$dateDiff": {"startDate": F(), "endDate": F(), "unit": R.choice(["millisecond", "second", "minute", "hour", "hour", "day", "week", "month", "none", None]), **R.choice([{}, {}, {}, {"timezone": "America/St_Johns"}])}}
def acc():
    return R.choice([lambda: {R.choice(["$sum", "$avg"]): ex()}] * 4 + [lambda: {"$sum": {"$cond": [{R.choice(["$eq", "$gte", "$lt"]): [F(), {"$literal": R.choice(KINDS)()}]}, 1, 0]}}] + [lambda: {R.choice(["$min", "$max", "$first", "$last"]): ex()}] * 4 + [lambda: {"$count": {}}, lambda: {R.choice(["$push", "$addToSet"]): ex()}, lambda: {R.choice(["$stdDevPop", "$stdDevSamp"]): ex()},
                     lambda: {"$top": {"output": F(), "sortBy": {"a": 1}}}, lambda: {R.choice(["$firstN", "$minN"]): {"input": F(), "n": 2}}, lambda: {"$mergeObjects": "$o"}, lambda: {"$median": {"input": ex(), "method": "approximate"}}, lambda: {"$percentile": {"input": F(), "p": [0, R.random(), 0.5, 1], "method": "approximate"}}])()
def bands():
    """$bucket with bounds of one type, as it asks for, which the values need not have."""
    most, kind = R.choice([2, 3, 6, 40]), R.choice([INT, INT, REAL, LONG, BIG, DATE, SPAN, TEXT, lambda: R.choice([INT, LONG, REAL, WILD, lambda: Decimal128(str(INT()))])(), lambda: R.randrange(3000)])
    few = {}
    for x in (kind() for _ in range(most)): few.setdefault(float(x.to_decimal()) if isinstance(x, Decimal128) else "nan" if x != x else x, x)
    at = [few[k] for k in sorted((k for k in few if k != "nan"))]
    if "nan" in few: at.insert(0, few["nan"])  # less than all numbers
    if len(at) < 2: at = [-20, 0, 5.5, 20]
    return {"$bucket": {"groupBy": R.choice([F, F, F, ex])(), "boundaries": at, **R.choice([{"default": "other"}, {"default": MinKey()}, {"default": None}, {}]), **R.choice([{}, {"output": {f"n{i}": acc() for i in range(R.randrange(1, 4))}}])}}
def sort(): return {n: R.choice([1, -1]) for n in R.sample(NAMES + ["_id", "none"], R.choice([1, 1, 1, 2, 3]))}
def ask(c, q):
    kind, *a = q
    try:
        if kind == "find": f, s, l, k = a; return [bytes(d.raw) for d in c.t.c.find(f, sort=s, limit=l, skip=k, batch_size=R.choice([0, 7]) if not l else 0)]
        if kind == "count": return c.t.c.count_documents(a[0], **a[1])
        if kind == "distinct": return repr(decode(c.t.command("distinct", "c", key=a[0], query=a[1], **(a[2] if len(a) > 2 else {}), codec_options=c.codec_options).raw)["values"])
        return [bytes(d.raw) for d in c.t.c.aggregate(a[0], **a[1])]
    except OperationFailure as e: return (e.code, e.details["errmsg"])
def index(c, k):
    try: return c.t.c.create_index([(f, 1) for f in k.split(",")])
    except OperationFailure as e:  # two arrays in one document
        if e.code != 171: raise
def large(l):
    """May its groups have gone to disk?"""
    return len(l) > 100 or sum(map(len, l)) > 100000
def alike(l):
    def plain(x):
        if isinstance(x, dict): return {k: plain(v) for k, v in x.items()}
        if isinstance(x, list): return [plain(v) for v in x]
        if isinstance(x, Decimal128): x = float(x.to_decimal())
        return "nan" if x != x else f"{float(x) + 0.0:.9g}" if isinstance(x, (int, float)) and not isinstance(x, bool) else x
    return sorted(repr(plain(decode(d))) for d in l) if isinstance(l, list) else l
def by_index(k):
    """An index may hold all that is asked for, where a missing field is null."""
    k = k.split(","); E = lambda: "$" + R.choice(k); e = lambda: R.choice([E, lambda: {"$type": E()}, lambda: {"x": E()}, lambda: [E(), E()], lambda: {"$ifNull": [E(), "-"]}, lambda: {"$eq": [E(), None]}])()
    return ("aggregate", [{"$match": {k[0]: R.choice([{"$gte": INT()}, {"$lt": TEXT()}, {"$gt": DATE()}, {"$gte": MinKey()}, {"$in": [INT(), None, TEXT()]}])}}, {"$group": {"_id": e(), **{f"n{i}": {R.choice(["$sum", "$min", "$max", "$avg"]): e()} for i in range(R.randrange(4))}}}], {})
def query(kinds):
    f = filter(kinds)
    def group():
        key = R.choice([lambda: None, F, F, F, ex, lambda: {"a": F(), "b": F()}, lambda: {"a": F()}])()
        g = R.choice([{"$group": {"_id": key, **{f"n{i}": acc() for i in range(R.randrange(5))}}}] * 6 + [{"$count": "n"}, {"$sortByCount": F()}, bands()])
        return ("aggregate", R.choice([[], [{"$match": f}]]) + [g] + R.choice([[], [], [{"$sort": {"_id": 1}}]]), {})
    L = lambda: "$l." + R.choice(["x", "x", "y", "y", "s.z", "none"])
    def tells():
        """1 or 0 for what is so, which counts."""
        n = R.choice(NAMES); own = n if R.random() < .5 else "l." + R.choice(["x", "y", "s.z"]); k = kinds[n] if own == n else kinds["a"] if own == "l.x" else kinds["b"]
        return {"$cond": [{R.choice(["$eq", "$eq", "$ne", "$gt", "$gte", "$lt", "$lte"]): ["$" + own, {"$literal": R.choice([value(k), value(k), INT(), None])}]}, R.choice([1, 1, 5, Int64(2), 1.5]), R.choice([0, 0, 3, None])]}
    def unwound():
        key = R.choice([lambda: None, L, L, L, lambda: {"a": L(), "b": L()}, lambda: {"$multiply": [L(), 2]}, lambda: {"$type": L()}, lambda: {"a": L(), "b": F()}, lambda: "$l", F, tells])()
        a = lambda: {R.choice(["$sum", "$sum", "$avg", "$min", "$max", "$first", "$last", "$push"]): R.choice([L, L, lambda: 1, F, tells, tells, lambda: {"$multiply": [L(), L()]}, lambda: {"$add": [L(), 1.5]}])()}
        return ("aggregate", R.choice([[], [], [{"$match": f}]]) + [{"$unwind": R.choice(["$l"] * 5 + [{"path": "$l", "preserveNullAndEmptyArrays": True}])}, {"$group": {"_id": key, **{f"n{i}": a() for i in range(R.randrange(4))}}}] + R.choice([[], [{"$sort": {"_id": 1}}]]), {})
    def pairs():
        """A $group whose groups the next one only counts."""
        k = {"p": R.choice([F, ex, lambda: 1])(), "q": F(), **R.choice([{}, {}, {"r": ex()}])}
        then = R.choice(["$_id.p", "$_id.p", "$_id.q", None, {"$type": "$_id.p"}, {"x": "$_id.p"}, "$_id", "$_id.p.x"])
        return ("aggregate", R.choice([[], [], [{"$match": f}]]) + [{"$group": {"_id": k}}, {"$group": {"_id": then, **R.choice([{"n": {"$sum": 1}}, {"n": {"$sum": 1}}, {"n": {"$sum": Int64(3)}, "m": {"$count": {}}}, {}, {"n": {"$sum": 1.5}}, {"n": {"$first": 1}}])}}] + R.choice([[], [{"$sort": {"_id": 1}}]]), {})
    def facet():
        """Several pipelines, whose groups are sorted, as those that go to disk come in another order."""
        def part():
            k = R.randrange(7)
            if k < 3: return [{"$group": {"_id": R.choice([None, F(), F(), ex()]), **{f"n{i}": acc() for i in range(R.randrange(4))}}}, {"$sort": {"_id": 1}}]
            if k == 3: return [{"$count": "n"}]
            if k == 4: return [g for g in unwound()[1] if "$match" not in g and "$sort" not in g] + [{"$sort": {"_id": 1}}]
            if k == 5 and R.random() < 0.3: return R.choice([[{"$limit": 3}], [{"$match": leaf(kinds)}, {"$count": "n"}], [{"$sort": {"a": 1}}, {"$project": {"a": 1}}], []])
            return [{"$sort": sort()}] + R.choice([[], [{"$skip": R.randrange(1, 30)}]]) + [{"$limit": R.randrange(1, 12)}] + R.choice([[], [{"$project": {"a": 1, "o": 1}}]])
        return ("aggregate", R.choice([[], [{"$match": f}]]) + [{"$facet": {f"p{i}": part() for i in range(R.choice([1, 2, 3, 5]))}}], {})
    def crowd():
        """A $group by whole numbers, mostly, of which the next stage wants a few groups or only what their counts are."""
        some = [n for n in NAMES if not kinds[n][1] and all(isinstance(kinds[n][0](), int) for _ in range(9))] + ["_id"]; W = lambda: "$" + R.choice(some) if R.random() < .8 else F()
        num = lambda: R.choice([{"$sum": 1}, {"$sum": R.choice([-2, 0, Int64(3), 1 << 40, 1.5])}, {"$count": {}}]); a = {f"n{i}": R.choice([num, num, lambda: {R.choice(["$sum", "$avg"]): W()}, lambda: {R.choice(["$sum", "$avg"]): F()}, acc] if R.random() < .5 else [num])() for i in range(R.randrange(1, 4))}
        if R.random() < .5: then = [{"$sort": {n: R.choice([1, -1]) for n in dict.fromkeys(R.sample([*a, "_id"], R.choice([1, 2])) + ["_id"])}}] + R.choice([[], [], [{"$skip": R.randrange(1, 9)}]]) + [{"$limit": R.randrange(1, 12)}]
        else:
            N = lambda: "$" + R.choice(list(a) * 6 + ["_id", "none", "n0.x"]); key = R.choice([N, N, N, lambda: None, lambda: {"x": N()}, lambda: {"$mod": [N(), 3]}, lambda: {"$type": N()}, lambda: {"$divide": [7, {"$subtract": [N(), 2]}]}])()
            then = [{"$group": {"_id": key, **{f"m{i}": R.choice([num, lambda: {R.choice(["$sum", "$avg", "$min", "$max", "$avg", "$first", "$push"]): N()}])() for i in range(R.randrange(3))}}}] + R.choice([[], [{"$sort": {"_id": 1}}]])
        return ("aggregate", R.choice([[], [], [{"$match": f}]]) + [{"$group": {"_id": W(), **a}}] + then, {})
    def top(): return ("aggregate", [{"$match": f}, {"$sort": sort()}] + R.choice([[], [{"$limit": R.randrange(1, 9)}]]) + R.choice([[], [{"$project": {"a": 1, "o": 1}}]]), {})
    return R.choice([lambda: ("find", f, None, R.choice([0, 0, 1, 5]), R.choice([0, 0, 3]))] * 2 + [lambda: ("find", f, sort(), R.choice([0, 1, 3, 10, 40]), R.choice([0, 0, 0, 4]))] * 3 + [lambda: ("count", f, R.choice([{}, {}, {}, {"limit": 5}, {"skip": 3}]))] * 3
                    + [lambda: ("distinct", R.choice(NAMES + ["o"]), f)] * 2 + [group] * 6 + [unwound] * 3 + [pairs] * 2 + [crowd] * 4 + [facet] * 3 + [top])()
def write(cs, kinds, n, ids):
    r = R.random()
    if r < 0.4: ops = [pymongo.ReplaceOne({"_id": i}, doc(i, kinds), upsert=True) for i in (R.choice(ids) for _ in range(R.choice([1, 3, 30])))]
    elif r < 0.6: ops = [pymongo.UpdateMany({"a": R.choice([1, {"$gt": 3}, None])}, {"$set": {R.choice(NAMES[:4]): value(kinds[R.choice(NAMES)])}})]
    elif r < 0.75 and kinds["keep"]: ops = [pymongo.UpdateMany({"_id": {"$in": R.sample(ids, min(len(ids), R.choice([1, 1, 20])))}, "l": {"$type": "array"}}, R.choice([{"$push": {"l": {"x": value(kinds["a"]), "s": {"z": 3}}}}, {"$pop": {"l": 1}}]))]
    elif r < 0.75: ops = [pymongo.DeleteMany({"_id": {"$in": R.sample(ids, min(len(ids), R.choice([1, 5, 60])))}})]
    elif r < 0.95: new = range(ids[-1] + 1, ids[-1] + 1 + R.choice([1, 20, 300])); ops = [pymongo.InsertOne(doc(i, kinds)) for i in new]; ids += new
    else: ops = [pymongo.UpdateMany({}, {"$inc": {"z": 1}})]
    said = []
    for c in cs:
        try: said.append(c.t.c.bulk_write(ops, ordered=True).bulk_api_result)
        except BulkWriteError as e: said.append(e.details["writeErrors"][0]["errmsg"])
    assert said[0] == said[1], said
def again(cs):
    """Stops or kills the first server, harms some of the files with fields, and starts it again."""
    global from_files, harmed
    from_files += cs[0].admin.command("serverStatus")["kalkidb"]["columnRowsFromFiles"]
    cs[0].close(); servers[0].signal(R.choice([signal.SIGTERM, signal.SIGKILL]))
    for f in glob.glob(f"{servers[0].dir}/*.fld") + glob.glob(f"{servers[0].dir}/*.pak"):
        r, size = R.random(), os.path.getsize(f)
        if r < 0.1:
            with open(f, "r+b") as o:
                o.seek(R.randrange(size)); b = o.read(1); o.seek(-1, 1); o.write(bytes([b[0] ^ 1 << R.randrange(8)]))
        elif r < 0.13: os.truncate(f, R.randrange(size))
        elif r < 0.16: os.remove(f)
        elif r < 0.19: shutil.copy(R.choice(glob.glob(f"{servers[0].dir}/*{f[-4:]}")), f + "x"); os.replace(f + "x", f)
        harmed += r < 0.19
    assert servers[0].start(), servers[0].last_words(); cs[0] = client(0); cs[0].admin.command("ping")
try:
    cs = [client(0), client(1)]; [c.admin.command("ping") for c in cs]; end = time.time() + seconds; done = failed = beside = 0
    while time.time() < end:
        n = R.choice([20, 150, 600, 2500]); kinds = fresh(); ids = list(range(n)); docs = [doc(i, kinds) for i in ids]; pad = {"pad": "x" * R.choice([1000, 4000])} if files and n > 100 else {}; docs = [{**d, **pad} for d in docs]; ixs = R.choice([[], [], ["a"], ["a", "b"], ["o.x"], ["a,b,c,d"], ["b,a", "c"]])
        for c in cs: c.t.c.drop(); c.t.c.insert_many(docs); made = [index(c, k) for k in ixs]
        ixs = [k for k, m in zip(ixs, made) if m]
        for _ in range(80):
            if R.random() < 0.3: write(cs, kinds, n, ids)
            if files and R.random() < 0.05: again(cs)
            if R.random() < 0.02: n0 = R.choice(NAMES); kinds[n0] = (R.choice(KINDS), 0.1)
            q = by_index(R.choice(ixs)) if ixs and R.random() < 0.1 else query(kinds); s = R.getstate(); a = ask(cs[0], q); R.setstate(s); b = ask(cs[1], q); done += 1; failed += isinstance(a, tuple)
            # groups that go to disk come in another order
            if q[0] == "aggregate" and type(a) == type(b) == list and large(a): a.sort(); b.sort()
            # which index will do also depends on long values it once had, and a restart forgets these. An index has null for a missing
            # field and undefined for an empty array, so after restarts both have to read the documents
            if files and ixs and a != b and q[0] in ("aggregate", "distinct"):
                hint = {"hint": {"$natural": 1}}; R.setstate(s); plain = (*q[:2], hint) if q[0] == "aggregate" else (*q, hint); a, b = ask(cs[0], plain), ask(cs[1], plain); beside += 1
                if type(a) == type(b) == list and large(a): a.sort(); b.sort()
            # sums follow the columns instead of an index that finds much of a collection, so they come as without the index
            # (with the same groups all the same, apart from the last digit of a sum, and which of two equal values stands for both)
            if a != b and ixs and q[0] == "aggregate":
                assert alike(a) == alike(b), (q, n, ixs, alike(a), alike(b))
                b = ask(cs[1], (*q[:2], {"hint": {"$natural": 1}})); beside += 1
                if alike(a) != alike(b): continue  # an index with all the fields gives null where one is missing, a document does not
            if type(a) == type(b) == list and large(a): a.sort(); b.sort()
            # a second $group gets the groups of the first in the order they come from disk, so another of two equal keys, such as 7 and 7.0, may stand for both
            if a != b and q[0] == "aggregate" and sum("$group" in x for x in q[1]) > 1 and type(a) == type(b) == list and large(a) and alike(a) == alike(b): continue
            if a != b:
                show = lambda a: a if not isinstance(a, list) else [decode(x) for x in a]
                raise AssertionError((q, n, ixs, *([len(a), len(b)] + [(x, y) for x, y in zip(show(a), show(b)) if repr(x) != repr(y)][:2] if type(a) == type(b) == list else (str(show(a))[:400], str(show(b))[:400]))))
    if files: again(cs); assert from_files > done and harmed, (from_files, harmed)
    used = cs[0].admin.command("serverStatus")["kalkidb"]["columnReads"]; none = cs[1].admin.command("serverStatus")["kalkidb"]["columnReads"]
    assert (used > done / 4 or files) and none == 0, (used, none, done)
    # beside writers nothing is read twice, left out or seen half done
    c = cs[0]; c.t.c.drop(); c.t.c.insert_many([{"_id": i, "k": i % 7, "b": 100, "old": 1, "top": i, "f": i / 7} for i in range(4000)]); stop = threading.Event(); wrong = []
    def writer(s):
        r, m = random.Random(s), client(0)
        while not stop.is_set():
            i = r.randrange(3900); m.t.c.update_one({"_id": i}, {"$set": {"pad": "x" * r.randrange(300), "f": r.random() * 1000}, "$inc": {"n": 1}}); m.t.c.insert_one({"k": 1, "b": 1, "top": -1}); m.t.c.delete_one({"top": -1})
    def reader():
        m = client(0); r = random.Random()
        while not stop.is_set():
            got = {d["_id"]: (d["n"], d["b"]) for d in m.t.c.aggregate([{"$match": {"old": 1}}, {"$group": {"_id": "$k", "n": {"$sum": 1}, "b": {"$sum": "$b"}}}])}
            if got != {k: (len(range(k, 4000, 7)), 100 * len(range(k, 4000, 7))) for k in range(7)}: wrong.append(got)
            if (x := m.t.c.count_documents({"old": 1, "k": 3})) != len(range(3, 4000, 7)): wrong.append(x)
            if (x := [d["_id"] for d in m.t.c.find({"old": 1}, sort={"top": -1}, limit=20)]) != list(range(3999, 3979, -1)): wrong.append(x)
            if (x := sorted(d["_id"] for d in m.t.c.find({"old": 1, "k": 2}, batch_size=50))) != list(range(2, 4000, 7)): wrong.append(x)
            # what a client has just written it must read
            i = r.randrange(3900, 3980); v = str(r.random()); m.t.c.update_one({"_id": i}, {"$set": {"mark": v}})
            if (x := [d["_id"] for d in m.t.c.find({"mark": v})]) != [i] and m.t.c.find_one({"_id": i})["mark"] == v: wrong.append((i, x))
    all = [threading.Thread(target=f, args=a) for f, a in [(writer, (1,)), (writer, (2,)), (reader, ()), (reader, ()), (reader, ())]]
    [t.start() for t in all]; time.sleep(min(10, seconds)); stop.set(); [t.join() for t in all]; assert not wrong, wrong[:3]
    for s in servers: s.finish()
    print(f"columns: OK, {done} queries, {failed} of them with errors, {used} times columns were read, {beside} times beside an index, seed {seed}")
except BaseException: print("seed", seed, *(s.log()[-1500:] for s in servers)); raise
