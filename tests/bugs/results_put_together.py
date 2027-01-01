"""What a router puts together from several shards is what one server says: sums that cancel out, averages beside fields of any name, samples, places in arrays on views. Also $firstN and $merge as MongoDB does them."""
from lab import *
from door_lab import check, done
from bson import Decimal128 as D

single = Server()
with Cluster(shards=2) as k:
    both = {"a cluster": k.r, "one server": single.c}

    def make(name, docs, at=50):
        for what, c in both.items():
            if what == "a cluster":
                c.admin.command("shardCollection", f"t.{name}", key={"_id": 1})
                c.admin.command("split", f"t.{name}", middle={"_id": at})
                here = c.config.databases.find_one({"_id": "t"})["primary"]
                c.admin.command("moveChunk", f"t.{name}", find={"_id": at + 1}, to="s1" if here == "s0" else "s0")
            c.t[name].insert_many(docs)

    def same(what, f):
        a, b = (attempt(lambda: f(c.t)) for c in both.values())
        check(repr(a) == repr(b), f"{what}: {str(a)[:110]}" + ("" if repr(a) == repr(b) else f", and one server {str(b)[:110]}"))

    group = lambda c, **fields: lambda t: list(t[c].aggregate([{"$group": {"_id": None, **fields}}]))
    make("a", [{"_id": i, "v": i, "a": [i, i + 1], "b": [{"c": i}]} for i in range(0, 100, 5)])
    same("an average beside a__s", group("a", a={"$avg": "$v"}, a__s={"$sum": 1}))
    same("an average beside a__n", group("a", a__n={"$max": "$v"}, a={"$avg": "$v"}))
    same("the order of the fields", group("a", a={"$avg": "$v"}, z={"$sum": "$v"}, b={"$avg": "$v"}))
    make("big", [{"_id": 1, "v": 1e17, "w": 2**62, "x": D("1E+40")}, {"_id": 2, "v": 1, "w": 2**62, "x": D("1")}, {"_id": 99, "v": -1e17, "w": -(2**62), "x": D("-1E+40")}, {"_id": 98, "v": .5, "w": -(2**62), "x": .1}])
    for f in "vwx":
        for op in ("$sum", "$avg"):
            same(f"{op} of {f}, which cancels out", group("big", r={op: "$" + f}))
    for c in both.values():
        c.t.command("create", "view", viewOn="a", pipeline=[{"$match": {"_id": {"$gte": 0}}}])
    for f in ("a", "a.0", "b.c", "b.0.c"):
        same(f"distinct {f} on a view", lambda t: sorted(t.view.distinct(f)))

    make("few", [{"_id": i} for i in range(5)] + [{"_id": 100 + i} for i in range(995)])
    for size, times, most in ((1, 300, 15), (20, 40, 25)):
        n = sum(d["_id"] < 50 for _ in range(times) for d in k.r.t.few.aggregate([{"$sample": {"size": size}}]))
        check(n <= most, f"$sample of {size}, {times} times, takes one of the five in a thousand {n} times")

    for what, c in both.items():
        c.t.odd.insert_many([{"_id": i, "x": x} for i, x in enumerate((4, -5, "text"))])
        said = attempt(lambda: list(c.t.odd.aggregate([{"$sort": {"_id": 1}}, {"$group": {"_id": None, "v": {"$firstN": {"input": {"$abs": "$x"}, "n": 2}}}}])))
        check(said == [{"_id": None, "v": [4, 5]}], f"$firstN on {what} looks at no more than it takes: {str(said)[:110]}")
        c.t.dst.create_index("g", unique=True)
        c.t.dst.insert_one({"_id": 1, "g": 1})
        c.t.src.insert_one({"_id": 1, "g": 3})
        said = attempt(lambda: list(c.t.src.aggregate([{"$merge": {"into": "dst", "on": "g", "whenMatched": "keepExisting"}}])))
        check(said == [] and list(c.t.dst.find()) == [{"_id": 1, "g": 1}], f"$merge on {what} keeps what is there: {str(said)[:110]}")
done()
