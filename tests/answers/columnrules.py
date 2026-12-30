#!/usr/bin/env python3
"""What docs/columns.md promises about columns, one rule at a time, each on a server of its own. tests/answers/columns.py looks for wrong answers
at random; this is about when columns are made and dropped, whom they keep waiting, and cases that random data rarely has.
usage: columnrules.py <server binary> <free port> [rule]...
Any build will do but one with tiny-segments, whose limits are others."""
import collections, datetime, os, random, sys, threading, time
import pymongo
from bson import Decimal128, Int64, MinKey
from pymongo.errors import PyMongoError
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from common.servers import Failed, Server

exe, port, only = sys.argv[1], int(sys.argv[2]), sys.argv[3:]; R = random.Random(1)
rules = []
def rule(*options):
    def add(f): rules.append((f.__name__, options, f)); return f
    return add
def status(c): return c.admin.command("serverStatus")["kalkidb"]
def fill(t, n, doc):
    for a in range(0, n, 10000): t.insert_many([doc(i) for i in range(a, min(n, a + 10000))])
def reads(c, query):
    """The query has to use columns."""
    n = status(c)["columnReads"]; query(); assert status(c)["columnReads"] > n
def settle(c):
    """Waits until the thread that makes columns has nothing left to do."""
    n = -1
    while n != (n := status(c)["columnBytes"]): time.sleep(0.15)
def waits(t, query, times=4):
    """Nobody who writes meanwhile waits for long."""
    l, stop = [], threading.Event()
    def write():
        i = 0
        while not stop.is_set(): a = time.time(); t.update_one({"_id": i}, {"$inc": {"n": 1}}); l.append(time.time() - a); i += 1; time.sleep(0.001)
    w = threading.Thread(target=write); w.start()
    try: [query() for _ in range(times)]
    finally: stop.set(); w.join()
    l.sort()
    print(f"  longest waits of {len(l)} writes: " + ", ".join(f"{x * 1000:.0f}" for x in l[-3:]) + " ms")
    assert l[-2] < 0.05, l[-5:]
def groups(t, *stages, **o): return sorted((repr(sorted(d.items(), key=str)) for d in t.aggregate(list(stages), **o)))

@rule()
def dates_far_apart(c, t):
    """Parts of time that are too many for a table."""
    day = datetime.datetime(1990, 1, 1)
    fill(t, 30000, lambda i: {"_id": i, "at": day + datetime.timedelta(hours=11 * i, minutes=i % 60)})
    t.insert_one({"_id": -1, "at": datetime.datetime(9999, 12, 31)})
    for key in [{"$month": {"date": "$at", "timezone": "America/New_York"}}, {"$dateTrunc": {"date": "$at", "unit": "minute"}}, {"$dateToString": {"date": "$at", "format": "%Y %H:%M"}}, {"$year": "$at"}]:
        g = {"$group": {"_id": key, "n": {"$sum": 1}}}
        said = [groups(t, g) for _ in range(4)]
        assert said.count(said[0]) == 4 and sum(d["n"] for d in t.aggregate([g])) == 30001, key

@rule()
def nothing_and_null(c, t):
    """What an index covers gives null for a field that isn't there, before there are columns and after."""
    fill(t, 20000, lambda i: {"_id": i, "a": i % 50, **({"b": i % 3} if i % 4 else {})}); t.create_index([("a", 1), ("b", 1)])
    q = [{"$match": {"a": {"$gte": 5}}}, {"$group": {"_id": {"b": "$b"}, "s": {"$sum": "$a"}}}]
    said = [groups(t, *q) for _ in range(5)]
    assert said.count(said[0]) == 5, said

@rule()
def strings_that_differ(c, t):
    """A column that can't give its values back is of no use to a $group, which must not go to the end of the collection for it."""
    fill(t, 150000, lambda i: {"_id": i, "name": f"somebody {i}", "b": i % 90})
    q = [{"$group": {"_id": "$name", "n": {"$sum": "$b"}}}, {"$group": {"_id": None, "n": {"$sum": "$n"}, "of": {"$sum": 1}}}]
    before = status(c)["columnBytes"]
    for _ in range(5): assert list(t.aggregate(q)) == [{"_id": None, "n": sum(i % 90 for i in range(150000)), "of": 150000}]; settle(c); assert status(c)["columnBytes"] <= before + 1000, status(c)
    find = lambda: [d["_id"] for d in t.find({"name": "somebody 77"})]
    for _ in range(4): assert find() == [77]; settle(c)
    reads(c, find)  # which still gets one

@rule()
def time_between(c, t):
    """$dateDiff between fields with many different dates, of which some are missing, null or long ago."""
    day = datetime.datetime(2025, 1, 1); H = datetime.timedelta(hours=1)
    def doc(i):
        d = {"_id": i, "k": i % 7, "a": day + i * H / 7}
        if i % 5: d["b"] = None if i % 11 == 0 else d["a"] + H * (i % 1000 / 3 - 40)
        if i % 999 == 0: d["a"] = datetime.datetime(1900, 1, 1, 0, 0, 0, 1000)
        return d
    fill(t, 40000, doc)
    for unit in ["millisecond", "second", "minute", "hour", "day", "week", "month"]:
        lapse = {"$dateDiff": {"startDate": "$a", "endDate": "$b", "unit": unit}}
        g = {"$group": {"_id": "$k", "s": {"$sum": lapse}, "m": {"$avg": lapse}, "n": {"$sum": 1}}}
        want = groups(t, {"$match": {"$expr": {"$gte": ["$_id", 0]}}}, g, hint="_id_")
        said = [groups(t, g) for _ in range(4)] + [groups(t, {"$match": {"a": {"$exists": True}}}, g) for _ in range(3)]
        assert all(x == want for x in said), unit
        if unit not in ("week", "month"): reads(c, lambda: groups(t, g))
    t.update_one({"_id": 3}, {"$set": {"b": "never"}})
    for _ in range(3):
        try: groups(t, g); assert False
        except PyMongoError as e: assert e.code == 7157922, e

@rule()
def an_index_that_covers(c, t):
    """It is read until there are columns, and then these if it has more than a few keys to give."""
    fill(t, 200000, lambda i: {"_id": i, "a": i % 80, "b": i % 7, "v": i % 1000 / 4, **({"w": i} if i % 3 else {})})
    q = lambda n: [{"$match": {"a": {"$lt": n}, "b": {"$gte": 3}}}, {"$group": {"_id": None, "n": {"$sum": 1}, "v": {"$sum": "$v"}, "w": {"$max": "$w"}, "l": {"$min": "$w"}}}]
    t.create_index([("a", 1), ("b", 1), ("v", 1), ("w", 1)])
    want = {n: groups(t, *q(n)) for n in (1, 2)}; assert status(c)["columnReads"] == 0
    for _ in range(3): assert groups(t, *q(2), hint={"$natural": 1}) == want[2]; settle(c)
    reads(c, lambda: groups(t, *q(2)))
    for k in (1, 2): assert groups(t, *q(k)) == want[k]
    t.insert_one({"_id": -1, "a": 0, "b": 5, "v": 0.5, "w": 10 ** 9}); want = groups(t, *q(2), hint={"$natural": 1})
    assert groups(t, *q(2)) == want and "1000000000" in want[0]

@rule()
def an_index_with_fields_inside_documents(c, t):
    """Sums of these pay for columns after a few runs, and say the same then, also where the whole document around a field is missing."""
    fill(t, 200000, lambda i: {"_id": i, "a": i % 20, "k": i % 3, **R.choice([{}, {"o": 5}, {"o": {}}, {"o": {"x": None}}, {"o": {"x": i % 700 / 4}}, {"o": {"x": i % 700 / 4}}])})
    t.create_index([("a", 1), ("k", 1), ("o.x", 1)]); m = {"$match": {"a": {"$in": [1, 2]}}}
    for q in [[m, {"$group": {"_id": "$k", "n": {"$sum": 1}, "s": {"$sum": "$o.x"}, "m": {"$avg": "$o.x"}, "l": {"$min": "$o.x"}}}], [m, {"$group": {"_id": "$o.x", "n": {"$sum": 1}}}], [m, {"$group": {"_id": "$k", "l": {"$max": {"$ifNull": ["$o.x", "none"]}}, "t": {"$min": {"$type": "$o.x"}}}}]]:
        said = [groups(t, *q) for _ in range(12)]; assert said.count(said[0]) == 12, said[0][:3]
        if "s" in q[1]["$group"]: reads(c, lambda: groups(t, *q))

@rule()
def the_second_query(c, t):
    fill(t, 50000, lambda i: {"_id": i, "a": i % 50, "b": i, "c": i % 9, "d": i, "e": i})
    for q in [lambda: t.count_documents({"a": 1}), lambda: list(t.find().sort("b", 1).limit(3)), lambda: t.distinct("c"), lambda: list(t.aggregate([{"$group": {"_id": None, "n": {"$sum": "$d"}}}])), lambda: list(t.aggregate([{"$match": {"e": 1}}, {"$group": {"_id": None, "n": {"$push": "$$ROOT"}}}]))]:
        before = status(c)["columnBytes"]; q(); once = status(c)["columnBytes"]; q(); settle(c); twice = status(c)["columnBytes"]
        assert once == before < twice, (before, once, twice); reads(c, q)

@rule()
def the_second_takes_no_longer(c, t):
    """Columns are made beside the queries: none of them waits for that, and one that reads all documents goes over to them once they are there."""
    fill(t, 600000, lambda i: {"_id": i, "at": i, "k": f"k{i % 20}", "a": i % 70001, "b": i % 7, "c": i % 90, "d": i % 1000, "pad": "x" * 200}); t.create_index("at")
    few = [{"$match": {"at": {"$gte": 580000}, "b": {"$ne": 3}}}, {"$group": {"_id": "$c", "n": {"$sum": "$a"}}}, {"$sort": {"_id": 1}}]
    all = [{"$group": {"_id": {"k": "$k", "b": "$b"}, "n": {"$sum": 1}, "s": {"$sum": "$a"}, "m": {"$avg": "$c"}}}, {"$sort": {"_id": 1}}]
    whole = [{"$group": {"_id": {"c": "$c", "b": "$b"}, "n": {"$sum": 1}, "s": {"$sum": "$d"}}}, {"$sort": {"_id": 1}}]; t.create_index([("c", 1), ("b", 1), ("d", 1)])
    for p in few, all, whole: # the last one takes all from the keys of an index
        l, said = [], []
        for _ in range(60): a = time.time(); said.append(list(t.aggregate(p))); l.append((time.time() - a) * 1000)
        settle(c); a = time.time(); said.append(list(t.aggregate(p))); last = (time.time() - a) * 1000
        print(f"  {l[0]:.0f} ms, then {l[1]:.0f}, {l[2]:.0f}, {l[3]:.0f} ms, in the end {last:.0f} ms")
        assert said.count(said[0]) == 61; reads(c, lambda: list(t.aggregate(p)))
        assert max(l[1:]) < l[0] * 1.5 + 15 and last < l[0], l
        assert p is not whole or l[1] < l[0] * 0.8, l

@rule("--columnMemory", "2")
def columns_in_use_stay(c, t):
    """One that doesn't fit takes no room from another that is in use."""
    fill(t, 260000, lambda i: {"_id": i, "a": i % 50, "b": i})
    for _ in range(3): t.count_documents({"a": 1}); settle(c)
    held = status(c)["columnBytes"]
    for i in range(4):
        t.count_documents({"b": 1}); assert status(c)["columnBytes"] >= held; reads(c, lambda: t.count_documents({"a": 1}))
        t.insert_one({"_id": 260000 + i, "a": 1, "b": 1}) # so that it lacks a row

@rule()
def one_that_is_not_finished(c, t):
    """While the column of one field is in the making, others are used all the same, also after writes."""
    fill(t, 800000, lambda i: {"_id": i, "a": i % 50, "b": i, "pad": "x" * 200})
    for _ in range(3): t.count_documents({"a": 1}); settle(c)
    for _ in range(2):  # the second one has a column made
        try: t.count_documents({"b": 1}, maxTimeMS=8); print("  (it was finished too soon to tell)")
        except PyMongoError: pass
    for i in range(5): t.update_one({"_id": i}, {"$set": {"a": 1}}); reads(c, lambda: t.count_documents({"a": 1}))

@rule()
def writers_wait_little(c, t):
    """A query about a field inside arrays has to ask every document. Writers must get in between."""
    fill(t, 400000, lambda i: {"_id": i, "city": i % 50, "items": [{"price": i % 7, "name": f"thing {i}" * 5}]})
    waits(t, lambda: [t.distinct("city", {"items.price": 5}), list(t.find({"items.price": 5}).sort("city", 1).limit(5)), t.count_documents({"items.price": 5}), list(t.aggregate([{"$match": {"items.price": 5}}, {"$group": {"_id": "$city"}}]))])

@rule()
def writers_wait_little_for_sums(c, t):
    fill(t, 600000, lambda i: {"_id": i, "k": i % 999, "a": i % 7001, "b": i % 77, "u": i % 90001})
    add = lambda j: {"$sum": {"$multiply": ["$a", {"$add": ["$b", j]}]}}
    for g in [{"_id": "$k", "w": add(1), "x": add(2), "y": add(3), "z": add(4)}, {"_id": {"$add": ["$a", 1]}}, {"_id": "$u", "s": {"$sum": "$a"}, "f": {"$push": "$b"}}, {"_id": {"$concat": [{"$toString": "$a"}, "-", {"$toString": "$b"}]}}]:
        waits(t, lambda: list(t.aggregate([{"$group": g}, {"$count": "n"}], allowDiskUse=True)))

@rule()
def sums_beside_changing_types(c, t):
    """A sum goes on in another way when a column gets values of other types between two parts of it. What was added up before still counts."""
    N, last = 900000, range(899000, 900000); fill(t, N, lambda i: {"_id": i, "g": i % 5 if i < 899000 else 9, "u": i // 9, "a": i % 7 + .5, "b": i % 3 + .5, "n": i % 11})
    asks = [[{"$group": {"_id": "$g", "x": {"$sum": {"$multiply": ["$a", "$b"]}}, "y": {"$sum": "$n"}, "z": {"$avg": "$a"}, "c": {"$sum": 2}}}],
            [{"$group": {"_id": "$u", "x": {"$sum": "$a"}, "y": {"$sum": "$n"}, "c": {"$sum": 2}}}, {"$match": {"_id": {"$lt": 99000}}}, {"$group": {"_id": None, "x": {"$sum": "$x"}, "y": {"$sum": "$y"}, "c": {"$sum": "$c"}}}],
            [{"$bucket": {"groupBy": "$n", "boundaries": [0, 4, 7, 11], "default": "other", "output": {"c": {"$sum": {"$cond": [{"$lt": ["$_id", 899000]}, 1, 0]}}}}}, {"$match": {"c": {"$gt": 0}}}]]
    ask = lambda q: groups(t, *q, {"$match": {"_id": {"$ne": 9}}})
    right = [ask(q) for q in asks]; stop, n = threading.Event(), []
    for q in asks: [(ask(q), settle(c)) for _ in range(3)]
    def write():
        while not stop.is_set():
            f, v = random.choice([("a", None), ("a", "text"), ("a", 1), ("a", 2.5), ("a", Int64(2**60)), ("a", Decimal128("1.5")), ("a", [1, 2]), ("b", Decimal128("2")), ("b", 3), ("b", None), ("b", 1.5), ("n", 1.5), ("n", 3), ("n", None), ("u", None), ("u", 99999), ("u", 10**12)])
            t.update_one({"_id": random.choice(last)}, {"$set": {f: v}}); n.append(1); time.sleep(random.choice([0, .001, .01]))
    before = status(c)["columnReads"]; w = threading.Thread(target=write); w.start()
    try:
        for k in range(150):
            i = k % 3; got = ask(asks[i]); assert got == right[i], (i, got, right[i])
    finally: stop.set(); w.join()
    print(f"  {len(n)} changes, columns read {status(c)['columnReads'] - before} times"); assert status(c)["columnReads"] > before

@rule()
def lists_that_grow(c, t):
    """The items of a list have places in a column. Lists that grow get new ones, and now and then all are put in order: nobody waits long, and no item is lost."""
    N = 400000; fill(t, N, lambda i: {"_id": i, "l": [{"p": (i + k) % 500, "q": k + 1} for k in range(i % 4)]})
    ask = lambda: next(iter(t.aggregate([{"$unwind": "$l"}, {"$group": {"_id": "$l.p", "n": {"$sum": 1}, "q": {"$sum": "$l.q"}}}, {"$group": {"_id": None, "n": {"$sum": "$n"}, "q": {"$sum": "$q"}}}])))
    right = lambda: (sum(i % 4 for i in range(N)), sum((i % 4) * (i % 4 + 1) // 2 for i in range(N)))
    for _ in range(3): ask(); settle(c)
    n, q = right(); assert (ask()["n"], ask()["q"]) == (n, q); reads(c, ask)
    waits(t, ask, 30); assert (ask()["n"], ask()["q"]) == (n, q)
    for k in range(1, 9):
        ids = list(range(k, N, 7)); t.update_many({"_id": {"$in": ids}}, {"$push": {"l": {"$each": [{"p": 1, "q": 5}] * 4}}}); n += 4 * len(ids); q += 20 * len(ids)
        assert (ask()["n"], ask()["q"]) == (n, q), k; settle(c)
    ask(); settle(c); waits(t, ask, 30); reads(c, ask); assert (ask()["n"], ask()["q"]) == (n, q)

@rule()
def a_facet_sees_the_same_documents(c, t):
    """All pipelines of a $facet get the same documents, though others write meanwhile, and columns are worth it for them sooner than for one."""
    N = 300000; fill(t, N, lambda i: {"_id": i, "a": i % 7, "b": i % 100 / 4, "d": Decimal128(f"{i % 5000}.25")}); stop, n = threading.Event(), [0]
    ask = lambda: next(iter(t.aggregate([{"$facet": {"all": [{"$count": "n"}], "a": [{"$group": {"_id": "$a", "n": {"$sum": 1}, "d": {"$sum": "$d"}}}, {"$sort": {"_id": 1}}], "b": [{"$group": {"_id": None, "n": {"$sum": 1}}}], "top": [{"$sort": {"b": -1, "_id": -1}}, {"$limit": 3}]}}])))
    first = ask()
    for _ in range(4): ask(); settle(c)
    reads(c, ask); assert ask() == first and [x["_id"] for x in first["top"]] == [N - 1, N - 101, N - 201], first["top"]
    def write():
        k = N
        while not stop.is_set(): t.insert_one({"_id": k, "a": k % 7, "b": k * 1.0, "d": Decimal128(f"{k}.5")}); t.delete_one({"_id": k - N}); k += 1; n[0] += 1
    w = threading.Thread(target=write); w.start()
    try:
        for _ in range(60):
            x = ask(); assert x["all"][0]["n"] == sum(g["n"] for g in x["a"]) == x["b"][0]["n"], x
    finally: stop.set(); w.join()
    assert n[0] > 100, n

@rule()
def groups_nobody_needs(c, t):
    """Of very many groups only those are made that the next stage needs. They count right while others write, also with numbers less and greater than all before."""
    N = 300000; fill(t, N, lambda i: {"_id": i, "k": i * i % 59999, "v": 1.0}); stop, new = threading.Event(), []
    group = {"$group": {"_id": "$k", "n": {"$sum": 1}, "v": {"$sum": "$v"}}}
    often = lambda: {x["_id"]: x["groups"] for x in t.aggregate([{"$group": {"_id": "$k", "n": {"$sum": 1}}}, {"$group": {"_id": "$n", "groups": {"$sum": 1}}}])}
    top = lambda: [(x["_id"], x["n"], x["v"]) for x in t.aggregate([group, {"$sort": {"n": -1, "_id": 1}}, {"$limit": 5}])]
    def right():
        n = collections.Counter(i * i % 59999 for i in range(N)); n.update(new)
        assert often() == collections.Counter(n.values()); assert top() == [(k, m, float(m)) for k, m in sorted(n.items(), key=lambda x: (-x[1], x[0]))[:5]]
    for _ in range(4): often(); top(); settle(c)
    reads(c, often); reads(c, top); right()
    def write():
        while not stop.is_set(): k = 60000 + len(new) // 3; t.insert_one({"_id": N + len(new), "k": k, "v": 1.0}); new.append(k)
    w = threading.Thread(target=write); w.start()
    try:
        for _ in range(60):
            had = len(new); n = sum(k * m for k, m in often().items()); assert N + had <= n <= N + len(new) + 1, (had, n, len(new)); assert all(n == v for _, n, v in top())
    finally: stop.set(); w.join()
    assert len(new) > 100, len(new); right()
    for k in (-7, -7, 10**6, 10**12): t.insert_one({"_id": N + len(new), "k": k, "v": 1.0}); new.append(k); right()

@rule()
def values_nobody_asks_for(c, t):
    """A pattern that takes too long on a value counts only where a document with it is asked."""
    fill(t, 20000, lambda i: {"_id": i, "a": i % 50, "s": f"name {i % 3000}"}); t.insert_one({"_id": -1, "a": 77, "s": "a" * 900 + "!"})
    for _ in range(5): assert t.count_documents({"a": 3, "s": {"$regex": r"^(a|aa|a.?)+\1$"}}) == 0
    t.delete_one({"_id": -1})
    for _ in range(3): assert t.count_documents({"s": {"$regex": r"^(a|aa|a.?)+\1$"}}) == 0

@rule()
def costly_patterns(c, t):
    """They are not tried on all values of a column with writers waiting, but on the documents that need it."""
    fill(t, 60000, lambda i: {"_id": i, "a": i % 5000, "s": "a" * 10 + str(i % 30000)})
    for _ in range(3): t.count_documents({"a": 1}); t.distinct("s", {"a": 2}); settle(c)
    q = {"a": 3, "s": {"$regex": r"^(a|aa|a.?)+\\1$"}}
    def ask(): a = time.time(); t.count_documents(q); l.append(time.time() - a)
    l = []; waits(t, ask, 3); print(f"  {l[-1] * 1000:.0f} ms"); assert min(l) < 1, l

@rule()
def chance_is_asked_once(c, t):
    fill(t, 50000, lambda i: {"_id": i, "a": i % 50, "b": i})
    for f in [{"a": 3, "$sampleRate": 0.5}, {"a": 3, "$expr": {"$lt": [{"$rand": {}}, 0.5]}}]:
        for _ in range(5): assert len(list(t.find(f).sort("b", 1).limit(300))) == 300
    t.delete_many({}); fill(t, 100000, lambda i: {"_id": i, "a": 1 if i % 10 == 0 else [2], "b": i})
    for _ in range(3): t.distinct("b", {"a": 1}); settle(c)
    l = [n for _ in range(6) for n in t.distinct("b", {"a": 1, "$sampleRate": 0.5})]
    for k in range(4): assert 0.45 < sum(k * 25000 <= n < (k + 1) * 25000 for n in l) / 15000 < 0.55, k

@rule()
def new_texts_meanwhile(c, t):
    """They find their place in the order of a column, which is not sorted anew."""
    fill(t, 300000, lambda i: {"_id": i, "g": i % 7, "s": f"text {i * 7919 % 50000}"}); stop, l, n = threading.Event(), [], []
    def write():
        while not stop.is_set(): t.update_one({"_id": random.randrange(300000)}, {"$set": {"s": f"new {random.random()}"}}); n.append(1); time.sleep(0.002)
    for q in [lambda: list(t.find().sort("s", -1).limit(10)), lambda: list(t.aggregate([{"$group": {"_id": "$g", "m": {"$max": "$s"}}}]))]:
        for _ in range(3): q(); settle(c)
        stop.clear(); w = threading.Thread(target=write); w.start(); l = []
        for _ in range(60): a = time.time(); q(); l.append(time.time() - a)
        stop.set(); w.join(); print(f"  {sorted(l)[30] * 1000:.0f} ms beside {len(n)} new texts"); assert sorted(l)[30] < 0.15, l

@rule()
def a_batch_makes_no_column(c, t):
    fill(t, 1200000, lambda i: {"_id": i, "b": i * 7919 % 1000}); worst = 0
    for _ in range(12):
        cur = c.t.command("find", "c", filter={"b": {"$lt": 20}}, batchSize=2)["cursor"]["id"]; a = time.time(); got = c.t.command("getMore", Int64(cur), collection="c", batchSize=400)
        worst = max(worst, time.time() - a); assert len(got["cursor"]["nextBatch"]) == 400; c.t.command("killCursors", "c", cursors=[cur])
    print(f"  {worst * 1000:.0f} ms"); assert worst < 0.1 and status(c)["columnBytes"] == 0, (worst, status(c)["columnBytes"])

@rule()
def one_write_before_each_query(c, t):
    """What turns out not to be possible with columns alone still uses the one of the filter."""
    fill(t, 300000, lambda i: {"_id": i, "city": i % 300, "arr": [i, i + 1], "g": i % 9, **({"s": "x" * 900 + str(i % 5000)} if i < 60000 else {})})
    for q in [lambda: list(t.find({"city": 7}).sort("arr", 1).limit(10)), lambda: t.distinct("arr", {"city": 7}), lambda: list(t.aggregate([{"$match": {"city": 7}}, {"$group": {"_id": "$arr"}}]))]:
        for _ in range(4): q(); settle(c)
        for i in range(4): t.update_one({"_id": i}, {"$inc": {"city": 1}}); reads(c, q)
    def most(op): return lambda: list(t.aggregate([{"$group": {"_id": "$g", "s": {op: "$s"}}}, {"$project": {"n": {"$strLenCP": {"$toString": {"$type": "$s"}}}}}]))
    for _ in range(3): most("$max")(); settle(c)
    for _ in range(3): most("$push")()
    reads(c, most("$max"))

@rule()
def one_odd_value(c, t):
    """One double among dates or longs does not make their column useless."""
    fill(t, 50000, lambda i: {"_id": i, "d": datetime.datetime(2020, 1, 1) + datetime.timedelta(minutes=i), "l": Int64(i * 10 ** 9)}); t.insert_one({"_id": -1, "d": 1.5, "l": 1.5})
    for q, n in [({"d": {"$lt": datetime.datetime(2020, 1, 1, 1)}}, 60), ({"l": {"$gte": 49000 * 10 ** 9}}, 1000)]:
        for _ in range(3): t.count_documents(q); settle(c)
        reads(c, lambda: t.count_documents(q)); assert t.count_documents(q) == n

@rule()
def never_slower_than_documents(c, t):
    """What reads on after its filter does not ask the columns the same again."""
    fill(t, 400000, lambda i: {"_id": i, "b": i % 6, "s": f"name {i % 50000}", "g": [1, 2]}); t.database.o.insert_one({"_id": 1})
    def best(p, n): l = []; [(lambda a: (list(t.aggregate(p)), l.append(time.time() - a)))(time.time()) for _ in range(n)]; return l
    for p in [[{"$match": {"b": {"$mod": [6, 1]}}}, {"$lookup": {"from": "o", "localField": "b", "foreignField": "_id", "as": "o"}}, {"$group": {"_id": "$o.x"}}],
              [{"$match": {"s": {"$regex": "e .*(1|2).*(3|4).*5"}}}, {"$project": {"s": 1, "g": 1}}, {"$unwind": "$g"}, {"$group": {"_id": "$g", "n": {"$sum": 1}}}],
              [{"$match": {"s": {"$in": ["name 1", "name 7"]}}}, {"$project": {"g": 1}}, {"$unwind": "$g"}, {"$group": {"_id": "$g", "n": {"$sum": 1}}}]]:
        first, later = best(p, 1)[0], min(best(p, 6)[3:])
        print(f"  {first * 1000:.0f} ms by documents, {later * 1000:.0f} ms later"); assert later < first * 1.3 + 0.01

@rule()
def batches_take_as_long(c, t):
    fill(t, 200000, lambda i: {"_id": i, "s": f"some name {i % 50000} here"})
    for q in [{"s": {"$regex": "name .*[02468] h"}}, {"s": {"$gt": "some name 3"}}]:
        l = []
        for _ in range(6): a = time.time(); sum(1 for _ in t.find(q, batch_size=1000)); l.append(time.time() - a)
        print(f"  {l[0] * 1000:.0f} ms by documents, {min(l[3:]) * 1000:.0f} ms later"); assert min(l[3:]) < l[0] * 1.3 + 0.01

@rule()
def index_keys_count_once(c, t):
    fill(t, 100000, lambda i: {"_id": i, "h": i % 1000, "g": i % 5, "x": i}); t.create_index("h")
    p = [{"$match": {"h": {"$gte": 500}}}, {"$group": {"_id": "$g", "n": {"$sum": "$x"}}}]
    e = t.database.command("explain", {"aggregate": "c", "pipeline": p, "cursor": {}}, verbosity="executionStats")
    n = e["stages"][0]["$cursor"]["executionStats"]["totalKeysExamined"] if "stages" in e else e["executionStats"]["totalKeysExamined"]; assert n <= 50001, n

@rule()
def explain_counts_the_same(c, t):
    fill(t, 100000, lambda i: {"_id": i, "g": i % 9, "h": i % 1000})
    looked = lambda q: t.database.command("explain", {"find": "c", **q}, verbosity="executionStats")["executionStats"]["totalDocsExamined"]
    for q in [{"filter": {"g": 3}, "limit": 2000}, {"filter": {"g": 3}, "limit": 2000, "sort": {"$natural": -1}}, {"filter": {"h": 5}, "limit": 90}, {"filter": {"h": 5}}]:
        first = looked(q); later = [looked(q) for _ in range(5)]; assert set(later) == {first}, (q, first, later)

@rule()
def what_comes_before_null(c, t):
    fill(t, 30000, lambda i: {"_id": i, **({"v": MinKey() if i == 29000 else i % 100} if i % 2 == 0 else {})})
    for n in (1, 3, 10):
        for _ in range(4): assert next(t.find().sort("v", 1).limit(n))["_id"] == 29000

@rule()
def null_in_an_index(c, t):
    fill(t, 40000, lambda i: {"_id": i, "a": i % 10, **({"b": i % 3} if i % 4 else {})}); t.create_index([("a", 1), ("b", 1)])
    p = [{"$match": {"a": {"$gte": 5}}}, {"$group": {"_id": {"$type": "$b"}, "s": {"$sum": "$a"}}}, {"$sort": {"_id": 1}}]; first = list(t.aggregate(p))
    for _ in range(6): assert list(t.aggregate(p)) == first; t.distinct("a", {"b": 1}); list(t.aggregate([{"$group": {"_id": "$b", "s": {"$sum": "$a"}}}], hint={"$natural": 1}))

@rule()
def groups_count_their_memory(c, t):
    fill(t, 200000, lambda i: {"_id": i, "s": "x" * 100 + str(i % 9000)}); memory = lambda: c.admin.command("serverStatus")["mem"]["resident"]
    p = [{"$group": {"_id": None, **{f"f{i}": {"$max": {"$concat": ["$s", "$s", str(i)]}} for i in range(100)}}}]
    for _ in range(3): t.distinct("s"); settle(c)
    before = memory(); list(t.aggregate(p)); list(t.aggregate(p)); assert memory() - before < 60, (before, memory())

@rule()
def large_lists(c, t):
    """What collects much stops at its memory limit, and lets writers in between."""
    fill(t, 200000, lambda i: {"_id": i, "s": "x" * 900 + str(i % 5000)})
    for _ in range(3): t.distinct("s"); settle(c)
    pid = c.admin.command("serverStatus")["pid"]; peak = lambda: int(next(l for l in open(f"/proc/{pid}/status") if l.startswith("VmHWM")).split()[1]) >> 10
    before = peak()
    def ask():
        try: list(t.aggregate([{"$group": {"_id": None, **{f"f{i}": {"$push": "$s"} for i in range(40)}}}], allowDiskUse=False)); assert False
        except pymongo.errors.OperationFailure as e: assert "emory" in str(e), e
    waits(t, ask, 2); assert peak() - before < 800, (before, peak())

@rule()
def fields_inside_arrays_get_none(c, t):
    fill(t, 50000, lambda i: {"_id": i, "o": [{"p": i % 9}]})
    for _ in range(4): t.count_documents({"o.p": 3})
    assert status(c)["columnBytes"] < 50000, status(c)

@rule()
def many_groups(c, t):
    """More groups, or results of an expression, than columns keep numbers for."""
    fill(t, 1200000, lambda i: {"a": {"k": f"{i:07}"}, "b": i / 7})
    for g in [{"$group": {"_id": "$b"}}, {"$group": {"_id": None, "m": {"$max": {"$toUpper": "$a.k"}}}}]:
        said = [list(t.aggregate([g, {"$count": "n"}] if g["$group"]["_id"] else [g], allowDiskUse=True)) for _ in range(3)]
        assert said.count(said[0]) == 3 and said[0][0] in ({"n": 1200000}, {"_id": None, "m": "1199999"}), said

@rule("--columnMemory", "2")
def beside_everything(c, t):
    """Many columns with room for few, made, dropped and read while others write, build indexes, run out of time and drop collections.
    Two halves of an amount always add up to the same, and in the end every answer is what the documents say."""
    N, F = 40000, 10
    def doc(r, i): x = r.randrange(-500, 500); return {"_id": i, "g": i % 5, "x": x, "y": 1000 - x, **{f"f{k}": r.choice([r.randrange(9), r.random() * 100, f"s{r.randrange(99)}", None, [1, 2]] if k > 6 else [r.randrange(9 ** (k + 1))]) for k in range(F)}}
    r = random.Random(4); t.insert_many([doc(r, i) for i in range(N)]); wrong, end = [], time.time() + 25
    def writer(seed):
        r = random.Random(seed)
        while time.time() < end:
            i = r.randrange(N); k = r.random()
            if k < 0.6: d = doc(r, i); d.pop("_id"); t.replace_one({"_id": i}, d)
            elif k < 0.8: x = r.randrange(9); t.update_many({"_id": {"$gte": i, "$lt": i + r.choice([1, 50, 2000])}}, {"$inc": {"x": x, "y": -x}})
            elif k < 0.95: j = N + seed * 10 ** 6 + r.randrange(300); t.insert_many([{"_id": f"{j}", "g": 9}]) if not t.delete_one({"_id": f"{j}"}).deleted_count else None
            elif k < 0.97: o = c.t.other; o.insert_many([{"a": n % 5} for n in range(5000)]); [o.count_documents({"a": 1}) for _ in range(3)]; o.drop()
            else: f = f"f{r.randrange(F - 3)}"; t.create_index(f); time.sleep(0.2); t.drop_index(f + "_1")
    def reader(seed):
        r = random.Random(seed)
        while time.time() < end:
            try:
                got = sorted((d["_id"], d["n"], d["s"]) for d in t.aggregate([{"$match": {"g": {"$lt": 5}}}, {"$group": {"_id": "$g", "n": {"$sum": 1}, "s": {"$sum": {"$add": ["$x", "$y"]}}}}]))
                if got != [(g, N // 5, 1000 * N // 5) for g in range(5)]: wrong.append(got)
                f = f"f{r.randrange(F)}"; ms = r.choice([None, None, 3, 30])
                r.choice([lambda: t.count_documents({f: r.randrange(9)}, **({"maxTimeMS": ms} if ms else {})), lambda: t.distinct(f), lambda: list(t.find({"g": 1}).sort(f, r.choice([1, -1])).limit(5)), lambda: list(t.aggregate([{"$group": {"_id": f"${f}", "n": {"$sum": 1}}}], **({"maxTimeMS": ms} if ms else {})))])()
            except PyMongoError as e:
                if getattr(e, "code", 0) not in (50, 175, 276): wrong.append(repr(e)[:300])
    def tried(f, *a):
        try: f(*a)
        except Exception as e:
            if getattr(e, "code", 0) not in (85, 27, 175): wrong.append(repr(e)[:300])
    all = [threading.Thread(target=tried, args=(f, n)) for n, f in enumerate([writer] * 3 + [reader] * 4)]; [x.start() for x in all]; [x.join() for x in all]
    assert not wrong, wrong[:3]
    docs = list(t.find())
    for k in range(F):
        f = f"f{k}"
        for _ in range(4):
            assert t.count_documents({f: 3}) == sum(d.get(f) == 3 for d in docs), f
            if k < 7: assert {d["_id"]: d["n"] for d in t.aggregate([{"$group": {"_id": f"${f}", "n": {"$sum": 1}}}])} == dict(collections.Counter(d.get(f) for d in docs)), f
    assert status(c)["columnBytes"] <= 3 << 20 and status(c)["columnReads"] > 100, status(c)

bad = 0
for i, (name, options, f) in enumerate(r for r in rules if not only or r[0] in only):
    s = Server(exe, *options, port=port)
    try: c = s.client(); f(c, c.t.c); s.finish(); print("ok    ", name)
    except (AssertionError, Failed, PyMongoError) as e: bad += 1; print("FAILED", name, repr(e)[:600]); s.kill()
sys.exit(bad > 0)
