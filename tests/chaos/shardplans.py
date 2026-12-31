"""What a router asks its shards for: only what the answer needs, in few round trips, and the answer must be the same."""
import collections, uuid
from bson import Binary, Code, Decimal128, Int64
from pymongo.errors import PyMongoError
from pymongo.read_concern import ReadConcern
from shards import two_shards
from tests import chunk_of, other, test


@test("Sharding")
def a_deep_skip_takes_few_round_trips(cx):
    """What a router skips comes from the shards in larger batches, and a find with $skip, $limit and any batch size still gives the right documents."""
    rs, bad = cx.sharded(), []
    c = rs.client()
    two_shards(rs, c, "app.s")
    at = c.app.s
    at.insert_many([{"_id": i, "k": i if i % 2 else -i - 1, "o": i * 7919 % 12000, "pad": "x" * 200} for i in range(12000)])
    on = [s.primary().client().app for s in rs.sets[:2]]
    for sort in [("_id", 1)], None:
        for d in on:
            d.command("profile", 0)
            d.system.profile.drop()
            d.command("profile", 2)
        got = [d["_id"] for d in at.find(sort=sort).skip(10000).limit(10)]
        n = sum(d.system.profile.count_documents({"op": "getmore", "ns": "app.s"}) for d in on)
        cx.note.append(f"{n} getMores")
        if len(set(got)) != 10 or sort and got != list(range(10000, 10010)):
            bad.append(f"sort {sort}, skip 10000: {got}")
        if not cx.real and not 0 < n <= 30:  # 98 when each batch has 101 documents
            bad.append(f"sort {sort}, skip 10000: {n} getMores")
    for d in on:
        d.command("profile", 0)

    # all of the first filter is on both shards, all of the second on one
    small = {"_id": {"$lt": 700}}
    for q, ids in (small, range(700)), ({**small, "k": {"$gt": 0}}, range(1, 700, 2)):
        for sort in [("_id", 1)], [("o", -1)], None:
            want = sorted(ids, key=lambda i: -(i * 7919 % 12000)) if sort and sort[0][0] == "o" else list(ids)
            for skip in 0, 1, 101, 333, len(want) - 1, len(want), 5000:
                for limit in 0, 1, 150:
                    for size in 0, 1, 7, 101, 1000:
                        got = [d["_id"] for d in at.find(q, sort=sort, skip=skip, limit=limit, batch_size=size)]
                        right = want[skip:][:limit or None]
                        if got != right if sort else (len(got), len(set(got) & set(want))) != (len(right), len(right)):
                            bad.append(f"{q}, sort {sort}, skip {skip}, limit {limit}, batches of {size}: {len(got)} documents, {got[:5]}, expected {len(right)}, {right[:5]}"[:400])
    return bad[:5]


@test("Sharding")
def graph_lookups_that_ask_the_same_again(cx):
    """Many documents of a $graphLookup at a router start from the same links, or come to them. The shards are asked once for each list of links and batch, and every document reaches what it would reach alone, in the same order."""
    from bson import Regex
    rs, bad, real = cx.sharded(), [], cx.real
    c = rs.client()
    app = c.app
    rs.spread("app.c")
    for n in ("app.g", "app.big"):  # whoever has one of the links up to 9 is on one shard, the others on the other
        rs.admin({"shardCollection": n, "key": {"k": 1}})
        rs.admin({"split": n, "middle": {"k": 10}})
        rs.admin({"moveChunk": n, "find": {"k": 10}, "to": other(chunk_of(c, n, {"k": 10})["shard"])})
    kinds = [1, 1.0, Int64(1), Decimal128("1"), "a", "A", None, [], [1], [2, 1], [1, 2], [None], [None, 1], ["A", 3], {"a": 1}, {"a": 1.0}, True, *(["c", "d"] if real else [Regex("a"), [[1]]])]  # (what MongoDB finds for the last two depends on what it has looked for before)
    app.c.insert_many([{"_id": i, "five": i % 5, "own": i, "leaf": 10 + i % 5, **({"any": kinds[i % 20]} if i % 20 < 19 else {})} for i in range(60)])
    # 0..9 lead to their double and one more, and the leaves lead back to where all began
    app.g.insert_many([{"_id": i, "k": i, "up": [2 * i, 2 * i + 1] if i < 10 else 0, "n": 0, "t": "bA"[i % 2], "any": kinds[i % 20] if i % 20 < 19 else 9, "p": i % 3} for i in range(80)])
    app.g.insert_many([{"_id": f"none {i}", "k": 100 + i} for i in range(3)] + [{"_id": "null", "k": 104, "any": None}])
    app.big.insert_many([{"_id": i, "k": i, "x": "x" * 300000} for i in range(6)])
    count = lambda: sum(s.primary().client().admin.command("serverStatus")["metrics"]["commands"]["aggregate"]["total"] for s in rs.sets[:2])
    graph = lambda start, to="k", of="g", out="up", **more: {"$graphLookup": {"from": of, "startWith": "$" + start, "connectFromField": out, "connectToField": to, "as": "j", **more}}
    first = {"$sort": {"_id": 1}}

    def ask(what, *stages, least, most, same=True, **o):
        """Asks for all, which should take so many commands beside the two for the documents, and for each document alone."""
        before = count()
        got = list(app.c.aggregate([first, *stages], **o))
        asked = count() - before - 2
        if not real and not least <= asked <= most:
            bad.append(f"{what}: {asked} commands at the shards, not {least} to {most}")
        cx.note.append(f"{what}: {asked}")
        if same:
            want = [d for i in range(60) for d in app.c.aggregate([{"$match": {"_id": i}}, *stages], **o)]
            if real:  # it promises no order
                [d[k].sort(key=repr) for d in got + want for k in "ji" if k in d]
            if got != want:
                bad.append(f"{what}: {[(a, b) for a, b in zip(got, want) if a != b][:1]}, {len(got)} and {len(want)}"[:900])
        return got

    ask("five starts", graph("five", out="none"), least=5, most=5)
    ask("one level of the leaves", graph("leaf", maxDepth=0), least=5, most=5)
    ask("depth", graph("five", depthField="d"), least=20, most=25)
    ask("depth, two levels", graph("five", maxDepth=1, depthField="d.e"), least=9, most=12)
    ask("a filter", graph("five", restrictSearchWithMatch={"p": {"$ne": 1}}, depthField="d"), least=9, most=12)
    ask("nothing shared", graph("own", out="none"), least=60, most=60)
    ask("kinds of links", graph("any", to="any", out="none"), least=17, most=38)
    ask("kinds of links, on", graph("any", to="any", out="any", depthField="d"), least=17, most=120)
    ask("a collation", graph("any", to="t", out="none"), least=17, most=38, collation={"locale": "en", "strength": 2})
    ask("two at once", graph("five", out="none"), {"$graphLookup": {**graph("five", out="none", to="p")["$graphLookup"], "as": "i"}}, least=15, most=15)
    ask("more than 1 MB", graph("five", of="big", out="none"), least=6, most=60)

    # a view that may show something else each time is asked each time
    r = {"$set": {"r": {"$rand": {}}}}
    app.command("create", "shown", viewOn="g", pipeline=[r])
    app.command("create", "over", viewOn="shown", pipeline=[{"$set": {"y": 1}}])
    app.command("create", "still", viewOn="g", pipeline=[{"$set": {"y": 1}}])
    ask("a view", graph("five", of="still", out="none"), least=5, most=20)
    for of in ("shown", "over"):
        got = ask(f"a view with $rand, {of}", graph("five", of=of, out="none"), least=60, most=1000, same=False)
        if not real and len({d["j"][0]["r"] for d in got}) != len(got):
            bad.append(f"{of}: the same comes twice")

    # a batch may keep what it has found, the next one looks again
    c.close()
    c = rs.client(retryWrites=False)
    app = c.app
    app.many.insert_many([{"_id": i, "five": 5, "leaf": 10} for i in range(1000)])
    for what, start in ("the first level", "leaf"), ("the second level", "five"):
        app.g.update_one({"k": 10}, {"$set": {"n": 1}})
        cur = app.many.aggregate([first, graph(start, depthField="d")], batchSize=2)
        n = lambda d: next(x["n"] for x in d["j"] if x["_id"] == 10)
        seen = [n(next(cur))]
        app.g.update_one({"k": 10}, {"$set": {"n": 2}})
        seen += [n(d) for d in cur]
        if not real and (seen[0] != 1 or seen[-1] != 2 or seen != sorted(seen)):  # a shard of MongoDB has looked for them all by then
            bad.append(f"{what}, in batches: {collections.Counter(seen)}")
    return bad


@test("Sharding")
def repeats_whose_search_goes_wrong(cx):
    """A write for one document that does not name the shard key is repeated. Meanwhile the search for it would fail, or find another document. It is done once, and the answers that follow belong to their questions."""
    rs, bad, real = cx.sharded(), [], cx.real
    c = rs.client()
    rs.admin({"shardCollection": "app.o", "key": {"k": 1}})
    rs.admin({"split": "app.o", "middle": {"k": 0}})
    rs.admin({"moveChunk": "app.o", "find": {"k": 1}, "to": other(c.config.chunks.find_one({"min": {"k": 0}})["shard"])})
    done = {"$set": {"g": "done"}, "$inc": {"n": 1}}
    cmds = {
        "update": lambda q: {"update": "o", "updates": [{"q": q, "u": done}]},
        "two updates": lambda q: {"update": "o", "updates": [{"q": q, "u": done}, {"q": q, "u": done}]},
        "upsert": lambda q: {"update": "o", "updates": [{"q": {**q, "new": True}, "u": {"$set": {"z": 1}, "$inc": {"n": 1}}, "upsert": True}]},
        "delete": lambda q: {"delete": "o", "deletes": [{"q": q, "limit": 1}]},
        "modify, new": lambda q: {"findAndModify": "o", "query": q, "sort": {"k": 1}, "update": done, "new": True},
        "modify, old": lambda q: {"findAndModify": "o", "query": q, "sort": {"k": -1}, "update": done},
        "modify, remove": lambda q: {"findAndModify": "o", "query": q, "remove": True},
    }
    if real:  # it repeats an upsert as an update, and answers a repeat with the error of its search
        del cmds["upsert"]
    parts = ("ok", "code", "n", "nModified", "value", "writeErrors", "upserted")
    see = lambda: list(c.app.o.find().sort("_id"))
    for turn in range(int(cx.seconds)):
        c.app.o.delete_many({})
        c.app.o.insert_many([{"_id": f"{g} {k}", "g": g, "k": k, "n": 0, "z": 1} for g in cmds for k in (-3, -2, -1, 1, 2, 3)])
        fresh = lambda k: {**cmds[k]({"g": k, **({} if real else {"$expr": {"$gt": [{"$divide": [1, "$z"]}, 0]}})}), "lsid": {"id": Binary(uuid.uuid4().bytes, 4)}, "txnNumber": Int64(1)}
        all_ = {k: fresh(k) for k in cmds}
        ask = lambda i, k: (lambda r: {p: r.get(p) for p in parts})(rs.routers[i].raw(all_[k], "app"))
        first = {k: ask(0, k) for k in cmds}
        bad += [f"{k}: {r}" for k, r in first.items() if r["ok"] != 1 or r["writeErrors"] or not (r["n"] or r["value"])]
        fails = turn % 2 == 0 and not real
        if fails:
            c.app.o.update_many({}, {"$set": {"z": 0}})
            r = rs.routers[0].raw(fresh("update"), "app")
            if r["ok"] and not r.get("writeErrors"):
                bad.append(f"the search was to fail: {r}"[:400])
        want = see()
        for i in (0, 1, 0):
            for k in cx.R.sample(list(cmds), len(cmds)):
                if (r := ask(i, k)) != first[k]:
                    bad.append(f"{k}, repeated when the search {'fails' if fails else 'finds another'}: first {first[k]}, then {r}"[:400])
                n, x = cx.R.randrange(10**9), cx.R.choice(want)
                got = rs.routers[i].raw({"aggregate": "o", "pipeline": [{"$match": {"_id": x["_id"]}}, {"$set": {"x": n}}], "cursor": {}}, "app")
                if got.get("cursor", {}).get("firstBatch") != [{**x, "x": n}]:
                    bad.append(f"after '{k}' repeated, the answer to another question is {got}"[:400])
        if (got := see()) != want:
            bad.append(f"the repeats changed {[b for b in got if b not in want][:4]}, gone {[b for b in want if b not in got][:4]}"[:600])
        if len(bad) > 4:
            break
    return bad


@test("Sharding")
def lookups_that_ask_the_same_again(cx):
    """Many documents of a $lookup at a router have the same key. The shards are asked once for each key and batch, and every document finds what it would find alone."""
    rs, bad, real = cx.sharded(), [], cx.real
    c = rs.client()
    app = c.app
    rs.spread("app.c", "app.many")
    rs.admin({"shardCollection": "app.o", "key": {"k": 1}})
    rs.admin({"split": "app.o", "middle": {"k": 3}})
    rs.admin({"moveChunk": "app.o", "find": {"k": 3}, "to": other(c.config.chunks.find_one({"min": {"k": 3}})["shard"])})
    kinds = [1, 1.0, Int64(1), Decimal128("1"), Decimal128("1.0"), "1", True, None, [], [1], [1, 2], [2, 1], [[1]], {"a": 1}, {"a": 1.0}, {"b": 1}]
    app.c.insert_many([{"_id": i, "k": i % 5, "two": i % 2, **({"any": kinds[i % 17]} if i % 17 < 16 else {})} for i in range(68)])
    app.many.insert_many([{"_id": i, "k": 0} for i in range(1000)])
    app.o.insert_many([{"_id": i, "k": i % 5, "n": 0} for i in range(15)])
    app.big.insert_many([{"_id": i, "k": min(i, 5), "x": "x" * 300000} for i in range(9)])
    app.u.insert_many([{"_id": i, "k": i} for i in range(5)])
    count = lambda: sum(s.primary().client().admin.command("serverStatus")["metrics"]["commands"]["aggregate"]["total"] for s in rs.sets[:2])
    look = lambda of="o", field="k", **more: {"$lookup": {"from": of, "localField": field, "foreignField": "k", "as": "j", **more}}
    first = {"$sort": {"_id": 1}}

    def ask(what, *stages, least, most, same=True):
        """Asks for all, which should take so many questions beside the two for the documents, and for each document alone."""
        before = count()
        got = list(app.c.aggregate([first, *stages]))
        asked = count() - before - 2
        if not real and not least <= asked <= most:
            bad.append(f"{what}: {asked} questions, not {least} to {most}")
        cx.note.append(f"{what}: {asked}")
        if same and got != (want := [d for i in range(68) for d in app.c.aggregate([{"$match": {"_id": i}}, *stages])]):
            bad.append(f"{what}: {[(a, b) for a, b in zip(got, want) if a != b][:2]}, {len(got)} and {len(want)}"[:600])
        return got

    typed = {"let": {"v": "$any"}, "pipeline": [first, {"$limit": 1}, {"$project": {"t": {"$type": "$$v"}, "v": "$$v"}}]}
    unwind = {"$unwind": "$j"}
    ask("five keys", look(pipeline=[first]), least=5, most=5)
    ask("five keys, unwound", look(pipeline=[first]), unwind, least=5, most=5)
    ask("no more wanted after the first", look(pipeline=[first]), unwind, {"$limit": 1}, least=1, most=1, same=False)
    ask("kinds of keys", look(field="any", pipeline=[first]), least=15, most=30)  # 1 and [1] ask for the same, and so do null, [] and nothing
    ask("kinds of variables", {"$lookup": {"from": "o", "as": "j", **typed}}, least=17, most=34)
    ask("two variables", look(let={"a": "$two", "b": "$_id"}, pipeline=[first, {"$project": {"s": {"$add": ["$n", "$$a", "$$b"]}}}]), least=68, most=68)
    ask("a variable that nobody reads", look(let={"a": "$two", "b": "$_id"}, pipeline=[first, {"$project": {"s": {"$add": ["$n", "$$a"]}}}]), least=10, most=10)
    ask("a variable and a key", look(let={"a": "$two"}, pipeline=[first, {"$project": {"s": {"$add": ["$n", "$$a"]}}}]), least=10, most=10)
    ask("a pipeline inside", look(let={"a": "$two"}, pipeline=[first, look("u", let={"b": "$n"}, pipeline=[{"$set": {"s": ["$$a", "$$b"]}}])]), least=20, most=60)
    ask("more than 1 MB", look("big", pipeline=[first]), least=6, most=68)
    app.c.update_many({"_id": {"$gte": 60}}, {"$set": {"k": 5}})
    ask("one answer of more than 1 MB", look("big", pipeline=[first]), unwind, least=13, most=68)

    # what may be something else each time is asked for each time
    r = {"$set": {"r": {"$rand": {}}}}
    js = {"lang": "js", "args": []}
    app.command("create", "shown", viewOn="o", pipeline=[r])
    app.command("create", "here", viewOn="u", pipeline=[r])  # one shard has all of it, and only that shard knows what it shows
    app.command("create", "over", viewOn="u", pipeline=[look("here", pipeline=[]), {"$set": {"r": "$j.r"}}])
    for what, of, p in (("$rand", "o", [r]), ("a view", "shown", []), ("a view on one shard", "here", []), ("a view of a view", "over", []), ("a view inside", "o", [look("here"), {"$set": {"r": "$j.r"}}]),
                        ("$function", "o", [{"$set": {"r": {"$function": {"body": Code("function() { return Math.random() }"), **js}}}}])):
        got = ask(what, {"$match": {"_id": {"$lt": 60}}}, look(of, pipeline=p), unwind, least=60, most=1000, same=False)
        if len({str(d["j"]["r"]) for d in got}) != len(got):
            bad.append(f"{what}: the same comes twice")
    group = {"$group": {"_id": None, "a": {"$accumulator": {"init": Code("function() { return 0 }"), "accumulate": Code("function(s) { return s + 1 }"), "accumulateArgs": [], "merge": Code("function(a, b) { return a + b }"), "lang": "js"}}}}
    for what, p in (("$sample", [{"$sample": {"size": 1}}]), ("$sampleRate", [{"$match": {"$sampleRate": 0.5}}]), ("$accumulator", [group]), ("$collStats", [{"$collStats": {"count": {}}}])):
        ask(what, {"$lookup": {"from": "o", "pipeline": p, "as": "j"}}, least=68, most=1000, same=False)

    # a batch may keep what it has found, the next one looks again
    c.close()
    c = rs.client(retryWrites=False)
    app, write = c.app, lambda n: c.app.o.update_one({"k": 0, "_id": 0}, {"$set": {"n": n}})
    for how, more, n in (("whole", [], lambda d: d["j"][0]["n"]), ("unwound", [unwind], lambda d: d["j"]["n"])):
        p = [first, look(pipeline=[{"$match": {"_id": 0}}]), *more]
        once = lambda s: {n(d) for d in app.many.aggregate(p, batchSize=2000, session=s)}
        write(1)
        cur = app.many.aggregate(p, batchSize=2)
        seen = [n(next(cur))]
        write(2)
        seen += [n(d) for d in cur]
        if not real and (seen[0] != 1 or seen[-1] != 2 or seen != sorted(seen)):  # a shard of MongoDB has looked for them all by then
            bad.append(f"{how}, in batches: {collections.Counter(seen)}")
        for kind, o in (("snapshot", {"snapshot": True}), ("transaction", {})):
            write(2)
            with c.start_session(**o) as s:
                if not o:
                    s.start_transaction(ReadConcern("snapshot"))
                seen = [once(s)]
                write(3)
                seen.append(once(s))
                if not o:
                    app.o.insert_one({"_id": 100, "k": 0, "n": 4}, session=s)
                    seen.append({n(d) for d in app.many.aggregate([first, look(pipeline=[{"$match": {"_id": 100}}]), *more], batchSize=2000, session=s)})
                    s.abort_transaction()
            if seen != [{2}, {2}, {4}][:len(seen)]:
                bad.append(f"{how}, in a {kind}: {seen}")
    return bad


@test("Sharding")
def limits_behind_other_stages_reach_the_shards(cx):
    """A $limit behind a $sort and stages that give one document for each one they get: no shard returns more than $skip and $limit take."""
    rs, bad = cx.sharded(), []
    rs.spread("app.l")
    c = rs.client()
    k = lambda i: i * 7919 % 1000  # all of 0..999, each once
    c.app.l.insert_many([{"_id": i, "k": k(i), "t": [1, 2] if k(i) % 3 == 0 else []} for i in range(1000)])
    c.app.names.insert_many([{"_id": i} for i in range(1000)])
    on = [s.primary().client().app for s in rs.sets[:2]]

    def ask(what, stages, want, most=None):
        for d in on:
            d.command("profile", 0)
            d.system.profile.drop()
            d.command("profile", 2)
        try:
            got = [d["k"] for d in c.app.l.aggregate([{"$sort": {"k": 1}}, *stages])]
        except PyMongoError as e:
            got = str(e)[:200]
        sent = [sum(x.get("nreturned", 0) for x in d.system.profile.find({"ns": "app.l"})) for d in on]
        if got != want:
            bad.append(f"{what}: {str(got)[:200]}, expected {want}"[:400])
        if most and not all(0 < n <= most for n in sent):
            bad.append(f"{what}: the shards returned {sent} documents, {most} from each would do")

    one_each = {"$project": {"k": 1}}, {"$set": {"x": 1}}, {"$unset": "t"}, {"$replaceRoot": {"newRoot": {"k": "$k"}}}, {"$lookup": {"from": "names", "localField": "_id", "foreignField": "_id", "as": "j"}}
    for s in one_each:
        name = next(iter(s))
        ask(name, [s, {"$limit": 10}], list(range(10)), 10)
        ask(f"{name} and $skip", [s, {"$skip": 5}, {"$limit": 10}], list(range(5, 15)), 15)
    # an $unwind makes more documents of one, or none: the limit stays behind it
    joined = {"$lookup": {"from": "names", "localField": "t", "foreignField": "_id", "as": "j"}}
    ask("$lookup and $unwind", [joined, {"$unwind": "$j"}, {"$limit": 9}], [0, 0, 3, 3, 6, 6, 9, 9, 12])
    ask("$set of the sorted field", [{"$set": {"k": {"$subtract": [0, "$k"]}}}, {"$limit": 10}], [-i for i in range(10)], 10)
    most = {"$skip": Int64(2**63 - 1)}
    ask("the largest $skip twice", [{"$project": {"k": 1}}, most, most, {"$limit": 10}], [])
    ask("an error beyond the limit", [{"$set": {"x": {"$divide": [1, {"$subtract": ["$k", 20]}]}}}, {"$limit": 10}], list(range(10)), 10)
    return bad


@test("Sharding")
def shards_send_only_the_fields_that_a_group_reads(cx):
    """A $group that only the router can do, a $facet or a $bucketAuto gets the fields it reads and no others, and answers what it does with whole documents."""
    import bson
    from bson.raw_bson import RawBSONDocument

    rs, bad = cx.sharded(), []
    c = rs.client()
    two_shards(rs, c, "app.g")
    at = c.app.g
    docs = [{"_id": i, "k": i if i % 2 else -i - 1, "g": i % 5, **({"b": i % 7} if i % 3 else {}), "a": {"x": [i % 4, {"y": i % 3}]}, "t": "word " * (i % 6 + 1), "pad": "x" * 2000} for i in range(600)]
    at.insert_many(docs)
    c.app.u.insert_many(docs)
    for name in "g", "u":
        c.app[name].create_index([("b", 1), ("_id", 1)])
        c.app[name].create_index([("t", "text")])
    c.app.command({"create": "v", "viewOn": "g", "pipeline": [{"$match": {"g": {"$gt": 1}}}, {"$set": {"w": {"$add": ["$g", 1]}}}]})
    on = [s.primary().client().app for s in rs.sets[:2]]

    def sent(stages):
        for d in on:
            d.command("profile", 0)
            d.system.profile.drop()
            d.command("profile", 2)
        list(at.aggregate(stages))
        n = [sum(x.get("responseLength", 0) for x in d.system.profile.find({"ns": "app.g"})) for d in on]
        for d in on:
            d.command("profile", 0)
        return n

    by = lambda *k: {"$sort": {**{f: 1 for f in k}, "_id": 1}}
    group = lambda key="$g", **f: {"$group": {"_id": key, **f}}
    first = {"$first": "$a.x"}
    for what, stages in (("$first", [by("k"), group(f=first)]), ("$push", [by("k"), group(f={"$push": "$b"})]), ("$addToSet", [group(f={"$addToSet": "$b"})])):
        n = sent(stages)
        if not all(0 < x < 100000 for x in n):
            bad.append(f"{what}: the shards sent {n} bytes, whole documents have 600000 each")

    # with $$ROOT the shards send whole documents
    score = {"$sort": {"s": {"$meta": "textScore"}, "_id": 1}}
    for where, stages in (("g", [by("k"), group(f=first, l={"$last": "$b"})]), ("g", [by("b"), group(None, f={"$push": "$b"})]), ("g", [by("k"), group(None, f={"$push": 5})]),
                          ("g", [by("a.x.1.y", "b"), group(f={"$push": "$_id"})]), ("g", [by("a.x.0"), group("$a.x.y", f=first)]), ("g", [by("b"), {"$limit": 50}, group(f={"$push": "$b"})]),
                          ("g", [{"$match": {"$text": {"$search": "word"}}}, score, group(f={"$push": "$_id"})]), ("g", [{"$match": {"$text": {"$search": "word"}}}, by("k"), group(f={"$push": {"$meta": "textScore"}})]),
                          ("g", [{"$set": {"b": {"$add": ["$b", "$$v"]}}}, by("k"), group(f={"$push": "$b"})]), ("g", [{"$project": {"g": 1, "k": 1}}, by("k"), group(f={"$push": "$b"}, h={"$first": "$k"})]),
                          ("v", [by("k"), group("$w", f={"$push": "$b"})])):
        got, want = [], []
        for out, last in (got, {}), (want, {"all": {"$last": "$$ROOT"}}):
            try:
                out += [{k: v for k, v in d.items() if k != "all"} for d in c.app[where].aggregate([*stages[:-1], {"$group": {**stages[-1]["$group"], **last}}, {"$sort": {"_id": 1}}], let={"v": 3})]
            except PyMongoError as e:
                out.append(str(e)[:200])
        if got != want or not got or isinstance(got[0], str):
            bad.append(f"{where}, {stages}: {str(got)[:200]}, with whole documents {str(want)[:200]}")

    # an index alone could answer here, and does not know which fields are missing
    want = [i % 7 for i in sorted(range(600), key=lambda i: (i % 3 > 0, i % 7 if i % 3 else 0, i)) if i % 3]
    for name in "g", "u":
        c.app[name].aggregate([by("b"), group(None, f={"$push": "$b"}), {"$out": "o"}])
        if (got := c.app.o.find_one()["f"]) != want:
            bad.append(f"$group and $out of {name}: {str(got)[:100]}, expected {str(want)[:100]}")

    # a field that is there twice hides no other
    two = b"".join(bson.encode({k: v})[4:-1] for k, v in (("_id", 1000), ("k", 1), ("a", 1), ("a", 2), ("g", 7)))
    at.insert_one(RawBSONDocument((len(two) + 5).to_bytes(4, "little") + two + b"\0"))
    me, a_g = {"_id": 1000}, {"a": 1, "g": 1}
    for what, got in (("find", at.find(me, a_g)), ("$project", at.aggregate([{"$match": me}, {"$project": a_g}])), ("$group", at.aggregate([{"$match": me}, group(g={"$first": "$g"}, a={"$push": "$a"})]))):
        if (found := [d.get("g") for d in got]) != [7]:
            bad.append(f"{what} of a document that has a field twice: g is {found}")

    # $facet and $bucketAuto answer as they do for a collection that is not sharded, to the order of the fields
    c.app.u.insert_one(RawBSONDocument((len(two) + 5).to_bytes(4, "little") + two + b"\0"))
    push, count = {"$push": "$b"}, [{"$count": "n"}]
    facet = lambda **f: {"$facet": f}
    auto = {"$bucketAuto": {"groupBy": "$g", "buckets": 3, "output": {"f": push, "a": {"$push": "$a"}}}}
    stored = [{"$match": {"g": {"$lt": 4}}}, {"$project": {"b": 1, "a.x": 1}}]
    index = {"$unwind": {"path": "$a.x", "includeArrayIndex": "b"}}
    added = {"$addFields": {"g": {"$add": ["$g", 1]}, "b": "$k"}}
    shown = facet(p=[{"$project": {"k": 1, "g": 1, "b": 1, "t": 1}}], s=[{"$sortByCount": "$g"}])
    for narrow, stages in ((True, [by("k"), facet(n=count, f=[group(f=push), {"$sort": {"_id": 1}}], p=stored)]), (True, [by("k"), auto]),
                           (False, [by("k"), facet(e=[], n=count)]), (False, [by("k"), facet(r=[group(f={"$push": "$$ROOT"})], n=count)]),
                           (False, [index, by("k"), shown]), (False, [added, by("k"), shown]), (True, [index, by("k"), facet(f=[group(f=push)])]),
                           (None, [{"$match": me}, facet(p=[{"$project": a_g}], f=[group(a={"$push": "$a"})])]), (None, [{"$match": me}, auto])):
        got, want = ([bson.encode(d) for d in c.app[name].aggregate(stages)] for name in ("g", "u"))
        if got != want:
            bad.append(f"{stages}: {str([bson.decode(d) for d in got])[:200]}, unsharded {str([bson.decode(d) for d in want])[:200]}")
        n = [] if narrow is None else sent(stages)
        if not all(0 < x < 100000 if narrow else x > 500000 for x in n):
            bad.append(f"{stages}: the shards sent {n} bytes, whole documents have 600000 each")
    return bad


@test("Sharding")
def shards_send_only_the_fields_that_a_sorted_page_needs(cx):
    """A sorted page with an inclusion projection gets no more from the shards than it needs, and answers as an unsharded collection does."""
    import bson
    from bson.codec_options import CodecOptions
    from bson.raw_bson import RawBSONDocument

    rs, bad = cx.sharded(), []
    c = rs.client()
    two_shards(rs, c, "app.p")
    some_a = lambda i: ({"a": [{"x": i, "z": 1}, 2]}, {"a": []}, {"a": i}, {"a": {"x": 1, "0": 2, "y": i}}, {})[i % 5]
    some_b = lambda i: ({"b": None}, {}, {"b": i % 7})[i % 3]
    docs = [{"_id": i, **some_b(i), **some_a(i), "u": i * 37 % 400, "k": i if i % 2 else -i - 1, "arr": [i % 4, i % 9], "d": {"x": i % 11, "y": 1}, "s": "Ab"[i % 2] + "x", "pad": "x" * 2000} for i in range(400)]
    pairs = (("_id", 1000), ("u", 7), ("a", 1), ("k", 1), ("a", 2), ("b", 3), ("u", 8), ("arr", []), ("pad", ""))
    two = b"".join(bson.encode({k: v})[4:-1] for k, v in pairs)
    for name in "p", "n":
        c.app[name].insert_many(docs)
        c.app[name].insert_one(RawBSONDocument((len(two) + 5).to_bytes(4, "little") + two + b"\0"))
    for name, of in ("v", "p"), ("w", "n"):
        c.app.command({"create": name, "viewOn": of, "pipeline": [{"$match": {"u": {"$gte": 0}}}]})
    on = [s.primary().client().app for s in rs.sets[:2]]
    raw = CodecOptions(document_class=RawBSONDocument)

    def find(name, projection, sort=None, skip=0, limit=0, filter=None, **o):
        return [d.raw for d in c.app.get_collection(name, codec_options=raw).find(filter or {}, projection, sort=list((sort or {"u": 1, "_id": 1}).items()), skip=skip, limit=limit, **o)]

    def agg(name, projection, sort=None, before=(), page=(), **o):
        return [d.raw for d in c.app.get_collection(name, codec_options=raw).aggregate([*before, {"$sort": sort or {"u": 1, "_id": 1}}, *page, {"$project": projection}], **o)]

    def same(what, ask, name="p", *a, **o):
        got, want = ask(name, *a, **o), ask({"p": "n", "v": "w"}[name], *a, **o)
        if got != want or not got:
            i = next((i for i, (x, y) in enumerate(zip(got, want)) if x != y), 0)
            bad.append(f"{what}: {len(got)} documents, {str([bson.decode(d) for d in got[i:i+1]])[:200]}, unsharded {len(want)}, {str([bson.decode(d) for d in want[i:i+1]])[:200]}")

    def sent(ask):
        for d in on:
            d.command("profile", 0)
            d.system.profile.drop()
            d.command("profile", 2)
        ask()
        n = [sum(x.get("responseLength", 0) for x in d.system.profile.find({"ns": "app.p"})) for d in on]
        for d in on:
            d.command("profile", 0)
        return n

    few, page = {"u": 1, "d.x": 1}, [{"$skip": 10}, {"$limit": 100}]
    narrow = {"find": lambda: find("p", few, skip=10, limit=100), "find without a limit": lambda: find("p", few), "find of a view": lambda: find("v", few, skip=10, limit=100),
              "$project": lambda: agg("p", few, page=page), "$project without a limit": lambda: agg("p", few), "$project of a view": lambda: agg("v", few, page=page)}
    for what, ask in narrow.items():
        n = sent(ask)
        if not all(0 < x < 50000 for x in n):
            bad.append(f"{what}: the shards sent {n} bytes")
    meta = {"u": 1, "m": {"$meta": "sortKey"}}
    for what, projection in ("exclusion", {"d": 0}), ("$slice", {"arr": {"$slice": 1}, "u": 1}), ("$elemMatch", {"arr": {"$elemMatch": {"$gt": 1}}, "u": 1}), ("$$ROOT", {"r": "$$ROOT"}), ("$meta", meta):
        asks = [lambda: find("p", projection)] + ([lambda: agg("p", projection)] if what in ("exclusion", "$$ROOT", "$meta") else [])
        for ask in asks:
            n = sent(ask)
            if not all(x > 300000 for x in n):
                bad.append(f"{what}: the shards sent {n} bytes, not whole documents")

    for projection in {"a.x": "$u"}, {"a.0": "lit"}, {"a": {"q": "$b"}}:
        for ask in find, agg:
            same(f"{ask.__name__} {projection}", ask, "p", projection)
    for projection, sort in (({"s": 1}, {"d.x": 1, "_id": -1}), ({"s": 1, "_id": 0}, {"arr": -1, "_id": 1}), ({"d.y": 1, "a.x": 1}, {"a": 1, "u": 1, "_id": 1}),
                             ({"arr": 1, "u": 1, "a": 1, "b": 1}, None), ({"x": "$a", "y": "$u", "_id": 0}, {"b": 1, "_id": 1})):
        for ask in find, agg:
            same(f"{ask.__name__} {projection} by {sort}", ask, "p", projection, sort)
        same(f"a view, {projection} by {sort}", find, "v", projection, sort, skip=5, limit=50)
    for stage, after in (({"$set": {"a": "$u", "new": 1}}, lambda d: {**d, "a": d["u"], "new": 1}), ({"$unset": "b"}, lambda d: {k: v for k, v in d.items() if k != "b"}),
                         ({"$replaceRoot": {"newRoot": {"u": "$u", "_id": "$_id", "b": "$b", "a": "$a"}}}, lambda d: {k: d[k] for k in ("u", "_id", "b", "a") if k in d})):
        keep = {"a": 1, "b": 1, "new": 1, "u": 1}
        got = [list(bson.decode(d).items()) for d in agg("p", keep, before=[{"$match": {"_id": {"$lt": 1000}}}, stage])]
        want = [[(k, v) for k, v in after(d).items() if k == "_id" or k in keep] for d in sorted(docs, key=lambda d: d["u"])]
        if got != want:
            bad.append(f"{stage} before $sort: {str([(x, y) for x, y in zip(got, want) if x != y][:2])[:300]}")
    for what, o in ("collation", {"collation": {"locale": "en", "strength": 2}}), ("transaction", {}), ("snapshot", {}):
        with c.start_session(snapshot=what == "snapshot") as session:
            if what == "transaction":
                session.start_transaction()
            same(what, find, "p", {"s": 1, "a.x": 1}, {"s": 1, "_id": -1}, skip=3, limit=150, session=session, **o)
            if what == "transaction":
                session.abort_transaction()

    # an index covers all of this, and does not know which fields are missing
    c.app.p.create_index([("k", 1), ("b", 1), ("_id", 1)], name="kb")
    mine = sorted(docs, key=lambda d: d["k"])
    for projection, name in ({"b": 1, "k": 1}, "b"), ({"x": "$b", "k": 1}, "x"):
        kept = lambda d: {name: d["b"]} if "b" in d else {}
        want = [{"_id": d["_id"], **(kept(d) if name == "b" else {}), "k": d["k"], **(kept(d) if name == "x" else {})} for d in mine]
        got = [bson.decode(d) for d in find("p", projection, {"k": 1}, filter={"k": {"$gte": -1000}, "_id": {"$lt": 1000}}, hint="kb")]
        if [list(d.items()) for d in got] != [list(d.items()) for d in want]:
            bad.append(f"{projection} with a covering index: {str([x for x, y in zip(got, want) if x != y][:3])[:300]}")
    return bad


@test("Sharding")
def a_positional_projection_over_several_shards(cx):
    """The router, which projects what it has merged, finds the item that the filter met, as an unsharded collection does."""
    import bson.int64

    rs, bad = cx.sharded(), []
    c = rs.client()
    ci = {"locale": "en", "strength": 2}
    for name in "p", "cp":
        o = {"collation": ci} if name == "cp" else {}
        c.app.create_collection(name, **o)
        c.app[name].create_index("k", collation={"locale": "simple"})
        rs.admin({"shardCollection": f"app.{name}", "key": {"k": 1}, **({"collation": {"locale": "simple"}} if o else {})})
        rs.admin({"split": f"app.{name}", "middle": {"k": 0}})
        on = chunk_of(c, f"app.{name}", {"k": 0})["shard"]
        rs.admin({"moveChunk": f"app.{name}", "find": {"k": 1}, "to": other(on), "_waitForDelete": True})
    c.app.create_collection("cn", collation=ci)
    doc = lambda i: {"_id": i, "k": i if i % 2 else -i - 1, "u": i * 37 % 60, "arr": [i % 4, 9, i % 3], "e": [{"x": i % 3, "y": 0}, {"x": 2, "y": i % 5}, {"x": i % 4, "y": 7}],
                     "d": {"l": [1, i % 5, 3]}, "w": ["a", "BC"[i % 2], "c"], "t": "word " * (i % 3 + 1), "at": [i, 0]}
    for name in "p", "n", "cp", "cn":
        c.app[name].insert_many([doc(i) for i in range(60)])
        c.app[name].create_index([("t", "text")], collation={"locale": "simple"})
        c.app[name].create_index([("at", "2d")], collation={"locale": "simple"})

    def got(ask):
        try:
            return ask()
        except PyMongoError as e:
            return f"error {getattr(e, 'code', e)}"

    def same(what, ask, names=("p", "n"), fails=False):
        a, b = (got(lambda: ask(c.app[n])) for n in names)
        if a != b or isinstance(a, str) != fails or not a:
            bad.append(f"{what}: {str(a)[:200]}, unsharded {str(b)[:200]}")

    by = [("u", 1), ("_id", 1)]
    find = lambda f, p, sort=by, **o: lambda at: list(at.find(f, p, sort=sort, **o))
    arr = {"arr.$": 1}
    for what, f, p in (("an item", {"arr": 2}, arr), ("$in", {"arr": {"$in": [1, 2]}}, arr), ("$or", {"$or": [{"arr": 1}, {"arr": 2}]}, arr), ("$and", {"arr": {"$gt": 1}, "u": {"$gte": 0}}, arr),
                       ("$elemMatch", {"e": {"$elemMatch": {"x": 2, "y": {"$gt": 1}}}}, {"e.$": 1}), ("a dotted path", {"e.y": {"$gt": 2}}, {"e.$": 1, "u": 1}), ("an array below", {"d.l": {"$gt": 1}}, {"d.l.$": 1})):
        same(what, find(f, p))
        same(f"{what}, in batches", find(f, p, skip=2, limit=30, batch_size=4))
    same("an array as the sort", find({"arr": 2}, arr, [("arr", -1), ("_id", 1)]))
    same("$text", find({"$text": {"$search": "word"}, "arr": 2}, arr))
    same("by the text score", lambda at: list(at.find({"$text": {"$search": "word"}, "arr": 2}, {"arr.$": 1, "s": {"$meta": "textScore"}}, sort=[("s", {"$meta": "textScore"}), ("_id", 1)])))
    same("by distance", lambda at: list(at.find({"at": {"$near": [0, 0]}, "arr": 2}, arr)))
    same("the command's collation", find({"w": "b"}, {"w.$": 1}, batch_size=4, collation=ci))
    same("the collection's collation", find({"w": "b"}, {"w.$": 1}, batch_size=4), ("cp", "cn"))
    same("a simple collation", find({"w": "B"}, {"w.$": 1}, collation={"locale": "simple"}), ("cp", "cn"))
    for what, f, p, o in (("no array in the filter", {"u": {"$gte": 0}}, arr, {}), ("$expr", {"arr": 2, "$expr": {"$eq": ["$_id", "$_id"]}}, arr, {}),
                          ("let", {"arr": 2, "$expr": {"$gte": ["$u", "$$v"]}}, arr, {"let": {"v": 0}}), ("two of them", {"arr": 2}, {"arr.$": 1, "w.$": 1}, {})):
        same(what, find(f, p, **o), fails=True)

    one = lambda f, **o: lambda at: at.find_one_and_update(f, {"$inc": {"n": 1}}, projection=arr, sort=by, **o)
    same("findAndModify", one({"arr": 2}))
    same("findAndModify with a collation", one({"w": "b", "arr": 1}, collation=ci))
    same("findAndModify by the collection's collation", one({"w": "b", "arr": 2}), ("cp", "cn"))
    same("findAndModify that removes", lambda at: at.find_one_and_delete({"arr": 0}, projection=arr, sort=by))
    # the document moves to the other shard
    move = lambda i, **o: lambda at: at.find_one_and_update({"_id": i, "k": doc(i)["k"], "arr": 9}, {"$set": {"k": -doc(i)["k"]}}, projection=arr, **o)
    same("findAndModify that changes the shard key", move(5))

    def within(at):
        with c.start_session() as s, s.start_transaction():
            return move(7, session=s)(at)

    same("the same in a transaction", within)
    # and a repeat of one that did so is answered from the document it moved
    with c.start_session() as s:
        cmd = {"findAndModify": "p", "query": {"_id": 9, "k": 9, "arr": 9}, "update": {"$set": {"k": -9}}, "fields": arr, "txnNumber": bson.int64.Int64(1000)}
        for turn in "first", "repeated":
            if (value := got(lambda: c.app.command(dict(cmd), session=s)["value"])) != {"_id": 9, "arr": [9]}:
                bad.append(f"findAndModify with a new shard key, {turn}: {str(value)[:200]}")
    return bad
