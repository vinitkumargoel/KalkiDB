"""Reads through a router: the options, orders of text, views, tags and members that a client chose go along to every shard."""
import threading, time
from bson import Int64
from pymongo.errors import PyMongoError
from pymongo.read_concern import ReadConcern
from shards import two_shards
from tests import chunk_of, other, test


@test("Sharding")
def a_cursor_keeps_the_options_it_was_opened_with(cx):
    """What a router reads and writes for a later batch goes by the options of the cursor's own command, whatever its threads did in between."""
    from pymongo import ReadPreference, WriteConcern

    rs, bad = cx.sharded(), []
    c = rs.routers[0].client()
    two_shards(rs, c, "app.c")
    two_shards(rs, c, "app.o")
    for name in "c", "u":
        c.app[name].insert_many([{"_id": i, "k": i if i % 2 else -i - 1, "a": 1} for i in range(300)])
    c.app.o.insert_one({"_id": 0, "k": 1, "a": 1, "n": 0})
    by, o = {"$sort": {"_id": 1}}, c.app.o
    c.app.command({"create": "v", "viewOn": "c", "pipeline": [by, {"$lookup": {"from": "o", "localField": "a", "foreignField": "a", "as": "j"}}]})
    stages = {
        "$lookup": ("c", [by, {"$lookup": {"from": "o", "localField": "a", "foreignField": "a", "as": "j"}}]),
        "$lookup in a view": ("v", []),
        "$graphLookup": ("c", [by, {"$graphLookup": {"from": "o", "startWith": "$a", "connectFromField": "none", "connectToField": "a", "as": "j"}}]),
        "$unionWith": ("c", [by, {"$unionWith": {"coll": "o", "pipeline": [{"$set": {"j": [{"n": "$n"}]}}]}}]),
        "$unionWith of an unsharded one": ("u", [by, {"$unionWith": {"coll": "o", "pipeline": [{"$set": {"j": [{"n": "$n"}]}}]}}]),
    }

    def between():
        """What others have the same router do."""
        o.update_one({"_id": 0}, {"$inc": {"n": 1}})
        list(c.app.c.find({}, comment="another").limit(1))
        with c.start_session(snapshot=True) as s:
            list(c.app.c.aggregate([{"$limit": 1}], session=s))
        with c.start_session() as s, s.start_transaction():
            c.app.c.find_one({"k": 1}, session=s)
        o.update_one({"_id": 0}, {"$inc": {"n": 1}})

    def seen(docs):
        return sorted({x["n"] for d in docs for x in d.get("j", [])})

    for what, (name, p) in stages.items():
        for how in ("no session", "snapshot", *["transaction"] * (what in ("$lookup", "$graphLookup"))) * 2:
            try:
                n = o.find_one()["n"]
                with c.start_session(snapshot=how == "snapshot") as s:
                    if how == "transaction":
                        s.start_transaction()
                        c.app.o.insert_one({"_id": 1, "k": -1, "a": 1, "n": -1}, session=s)
                    cur = c.app[name].aggregate(p, batchSize=2, session=None if how == "no session" else s)
                    docs = [next(cur)]
                    between()
                    docs += cur
                    if how == "transaction":
                        s.abort_transaction()
                got, want = seen(docs), {"snapshot": [n], "transaction": [-1]}.get(how)
                if not got or want and (got if how == "snapshot" else got[:1]) != want:
                    bad.append(f"{what}, {how}: saw {got}, n was {n} at first")
            except PyMongoError as e:
                bad.append(f"{what}, {how}: {str(e)[:200]}")

    # what the shards are asked for a later batch
    on = [s.primary().client().app for s in rs.sets[:2]]
    for own in None, "of the batch":
        with c.start_session() as s:
            r = c.app.command("aggregate", "c", pipeline=stages["$lookup"][1], cursor={"batchSize": 2}, comment="mine", readConcern={"level": "majority"}, session=s, read_preference=ReadPreference.SECONDARY_PREFERRED)
            between()
            for d in on:
                d.command("profile", 2)
            try:
                c.app.command({"getMore": Int64(r["cursor"]["id"]), "collection": "c", **({"comment": own} if own else {})}, session=s)
            except PyMongoError as e:
                bad.append(f"a later batch, its comment {own}: {str(e)[:200]}")
            asked = [x["command"] for d in on for x in d.system.profile.find({"ns": "app.o"})]
            for d in on:
                d.command("profile", 0)
                d.system.profile.drop()
            got = {(x.get("comment"), x.get("readConcern", {}).get("level"), x.get("$readPreference", {}).get("mode"), x.get("lsid", {}).get("id") == s.session_id["id"], "txnNumber" in x) for x in asked}
            if got != {(own or "mine", "majority", "secondaryPreferred", True, False)}:
                bad.append(f"a later batch, its comment {own}, asked with {got or 'nothing'}")

    # nothing is written before the first batch that is asked for
    for w, stage in ((w, stage) for stage in ({"$merge": "m"}, {"$out": "x"}) for w in (1, 3)):
        r = c.app.command("aggregate", "c", pipeline=[by, {"$limit": 5}, stage], cursor={"batchSize": 0}, writeConcern={"w": w, "wtimeout": 100})
        c.app.w.with_options(write_concern=WriteConcern(4 - w, wtimeout=100)).aggregate([{"$merge": "none"}])
        try:
            c.app.command({"getMore": Int64(r["cursor"]["id"]), "collection": "c"})
            failed = None
        except PyMongoError as e:
            failed = e.code
        if (failed is None) != (w == 1):
            bad.append(f"{stage} with w: {w} in a later batch: error {failed}")
    return bad


@test("Sharding")
def statements_and_pipelines_keep_their_collation_and_variables(cx):
    """Where the router compares or computes by itself, it goes by the statement's own collation and by the command's variables."""
    rs, bad = cx.sharded(), []
    c = rs.client()
    two_shards(rs, c, "app.s")
    s = c.app.s
    mine, other = {"q": {"g": 1}, "u": {"$set": {"hit": 1}}, "sort": {"v": 1}}, {"q": {"g": 2}, "u": {"$set": {"hit": 1}}}
    for ordered in False, True:
        for a, b, want in (({"locale": "en"}, None, [-1]), (None, {"locale": "en"}, [1])):
            s.delete_many({})
            s.insert_many([{"_id": -1, "k": -1, "v": "a", "g": 1}, {"_id": 1, "k": 1, "v": "B", "g": 1}])
            c.app.command("update", "s", updates=[{**x, **({"collation": y} if y else {})} for x, y in ((mine, a), (other, b))], ordered=ordered)
            if (got := [d["_id"] for d in s.find({"hit": 1})]) != want:
                bad.append(f"sorted by {a}, before a statement with {b}, ordered: {ordered}: changed {got}, not {want}")

    # an insert has no variables, whether a client sends it or the router makes one of an upsert
    ask, to = c.admin.command, [{"$set": {"n": "$$v"}}]
    for name in "s", "u":
        for ordered in False, True:
            c.app[name].delete_many({})
            ops = [{"insert": 0, "document": {"_id": 5, "k": 5}}, {"update": 0, "filter": {"_id": 5}, "updateMods": to}, {"update": 0, "filter": {"g": 6}, "updateMods": [{"$set": {"_id": 6, "k": -6, "n": "$$v"}}], "upsert": True},
                   {"insert": 0, "document": {"_id": 7, "k": -7}}, {"delete": 0, "filter": {"$expr": {"$eq": ["$_id", "$$v"]}}, "multi": True}]
            r = ask({"bulkWrite": 1, "ops": ops, "nsInfo": [{"ns": f"app.{name}"}], "let": {"v": 7}, "ordered": ordered})
            up = c.app.command("update", name, updates=[{"q": {"g": 8}, "u": [{"$set": {"_id": 8, "k": 8, "n": "$$v"}}], "upsert": True}], let={"v": 7})
            got = [(d["_id"], d.get("n")) for d in c.app[name].find().sort("_id", 1)]
            if r["nErrors"] or up.get("writeErrors") or got != [(5, 7), (6, 7), (8, 7)]:
                bad.append(f"variables of writes to {name}, ordered: {ordered}: {got}, {str(r['cursor']['firstBatch'])[:300]}, {up.get('writeErrors')}")

    # the part of a pipeline that runs at the router, and what it asks the shards in turn
    s.delete_many({})
    s.insert_many([{"_id": i, "k": i if i % 2 else -i - 1} for i in range(300)])
    two_shards(rs, c, "app.t")
    c.app.t.insert_many([{"_id": i, "k": -i} for i in range(5)])
    c.app.command({"create": "w", "viewOn": "s", "pipeline": [{"$sort": {"_id": 1}}]})
    by, three = {"$sort": {"_id": 1}}, {"$match": {"$expr": {"$eq": ["$_id", "$$w"]}}}
    for what, name, p, want in (
        ("$set", "s", [{"$limit": 200}, {"$set": {"x": "$$v"}}], [1] * 200),
        ("$set over a view", "w", [{"$limit": 200}, {"$set": {"x": "$$v"}}], [1] * 200),
        ("$match", "s", [by, {"$limit": 9}, {"$match": {"$expr": {"$lt": ["$_id", "$$w"]}}}, {"$set": {"x": "$_id"}}], [0, 1, 2]),
        ("$group", "s", [by, {"$group": {"_id": "$$w", "x": {"$push": {"$multiply": ["$$v", "$_id"]}}}}, {"$set": {"x": {"$size": "$x"}}}], [300]),
        ("$facet", "s", [{"$limit": 1}, {"$facet": {"a": [{"$set": {"x": "$$w"}}]}}, {"$set": {"x": {"$first": "$a.x"}}}], [3]),
        ("$lookup", "s", [by, {"$limit": 200}, {"$lookup": {"from": "t", "let": {"v": 5}, "pipeline": [three, {"$set": {"y": {"$add": ["$$v", "$$w"]}}}], "as": "a"}}, {"$set": {"x": {"$first": "$a.y"}}}], [8] * 200),
        ("$graphLookup", "s", [by, {"$limit": 200}, {"$graphLookup": {"from": "t", "startWith": "$$w", "connectFromField": "none", "connectToField": "_id", "as": "a"}}, {"$set": {"x": {"$first": "$a._id"}}}], [3] * 200),
        ("$unionWith", "s", [{"$limit": 1}, {"$set": {"x": 0}}, {"$unionWith": {"coll": "t", "pipeline": [three, {"$set": {"x": {"$add": ["$$v", "$_id"]}}}]}}], [0, 4]),
        ("a variable without a value", "s", [{"$limit": 1}, {"$set": {"x": {"$ifNull": ["$$none", "none"]}}}], ["none"]),
    ):
        try:
            got = [d.get("x") for d in c.app[name].aggregate(p, let={"v": 1, "w": {"$add": ["$$v", 2]}, "none": "$$REMOVE"}, batchSize=100)]
        except PyMongoError as e:
            got = str(e)[:200]
        if got != want:
            bad.append(f"variables in {what}: {str(got)[:300]}, not {str(want)[:100]}")
    return bad


@test("Sharding")
def a_router_goes_by_the_collections_own_collation(cx):
    """What a router compares, groups or looks for by itself follows the default collation of the collection or view, unless the command names one."""
    rs, bad = cx.sharded(), []
    c, second = (r.client() for r in rs.routers)
    db, en, simple = c.app, {"locale": "en", "strength": 2}, {"locale": "simple"}

    def make(name, docs=(), how=en, sharded=True):
        db.command({"create": name, **({"collation": how} if how else {})})
        if sharded:
            rs.admin({"shardCollection": f"app.{name}", "key": {"k": 1}, **({"collation": simple} if how else {})})
            rs.admin({"split": f"app.{name}", "middle": {"k": 0}})
            on = chunk_of(c, f"app.{name}", {"k": 0})["shard"]
            rs.admin({"moveChunk": f"app.{name}", "find": {"k": 1}, "to": other(on)})
        if docs:
            db[name].insert_many(docs)

    def same(what, got, want):
        if got != want:
            bad.append(f"{what}: {str(got)[:300]}, not {str(want)[:300]}")

    def attempt(f):
        try:
            return f()
        except PyMongoError as e:
            return f"error {e.code}: {str(e)[:150]}"

    words = [{"_id": i, "k": -i if i % 2 else i, "v": v, "n": i} for i, v in enumerate("B a D c b A d C".split(), 1)]
    more = [{"_id": i, "k": i if i % 2 else -i, "v": v, "to": to} for i, (v, to) in enumerate((("A", "B"), ("b", "c"), ("C", "D"), ("x", "a")), 1)]
    for name, docs in ("s", words), ("t", more):
        make(name, docs)
        make(name + "0", docs, None)
        make("u" + name, docs, sharded=False)
        make("u" + name + "0", docs, None, sharded=False)
    for name, on, how in ("w", "s0", en), ("w0", "s", None), ("uw", "us0", en), ("uw0", "us", None):
        db.command({"create": name, "viewOn": on, "pipeline": [{"$match": {"n": {"$gt": 0}}}], **({"collation": how} if how else {})})

    # what one server says of all of it is what a router has to say of its parts
    by, low, tidy = {"$sort": {"v": 1, "_id": 1}}, {"$toLower": "$v"}, {"$sort": {"_id": 1}}
    push = {"$push": "$_id"}
    pipelines = {
        "$sort": lambda t: [by],
        "$sort and $limit": lambda t: [by, {"$limit": 3}, {"$project": {"v": 1}}],
        "$match after a $limit": lambda t: [by, {"$limit": 8}, {"$match": {"v": {"$in": ["a", "C"]}}}],
        "$match by $expr": lambda t: [tidy, {"$limit": 8}, {"$match": {"$expr": {"$lt": ["$v", "C"]}}}],
        "$group": lambda t: [{"$group": {"_id": "$v", "n": {"$sum": "$n"}}}, {"$sort": {"n": 1}}, {"$project": {"_id": 0}}],
        "$group with $push": lambda t: [by, {"$group": {"_id": "$v", "n": push}}, {"$sort": {"n": 1}}, {"$project": {"_id": 0}}],
        "$min and $max": lambda t: [{"$group": {"_id": None, "a": {"$min": "$v"}, "z": {"$max": "$v"}}}, {"$set": {"a": {"$toLower": "$a"}, "z": {"$toLower": "$z"}}}],
        "$addToSet": lambda t: [{"$group": {"_id": None, "a": {"$addToSet": "$v"}}}, {"$project": {"n": {"$size": "$a"}}}],
        "$sortByCount": lambda t: [{"$match": {"n": {"$ne": 8}}}, {"$sortByCount": "$v"}, {"$match": {"count": 1}}, {"$project": {"_id": 0}}],
        "$bucket": lambda t: [{"$bucket": {"groupBy": "$v", "boundaries": ["a", "c", "e"], "default": "other", "output": {"n": {"$sum": 1}}}}],
        "$setWindowFields": lambda t: [{"$setWindowFields": {"partitionBy": "$v", "sortBy": {"n": 1}, "output": {"r": {"$sum": "$n", "window": {"documents": ["unbounded", "current"]}}}}}, tidy],
        "$setWindowFields by text": lambda t: [{"$match": {"n": {"$lt": 5}}}, {"$setWindowFields": {"sortBy": {"v": 1}, "output": {"r": {"$rank": {}}}}}, tidy],
        "$lookup": lambda t: [by, {"$lookup": {"from": t, "localField": "v", "foreignField": "v", "as": "j"}}],
        "$lookup with a pipeline": lambda t: [by, {"$lookup": {"from": t, "let": {"v": "$v"}, "pipeline": [{"$match": {"$expr": {"$eq": ["$v", "$$v"]}}}, by], "as": "j"}}],
        "$graphLookup": lambda t: [by, {"$graphLookup": {"from": t, "startWith": "$v", "connectFromField": "to", "connectToField": "v", "depthField": "d", "as": "j"}}, {"$unwind": "$j"}, {"$sort": {"n": 1, "j._id": 1}}],
        "$unionWith": lambda t: [{"$unionWith": {"coll": t, "pipeline": [{"$match": {"v": "a"}}]}}, {"$sort": {"v": 1, "_id": 1, "k": 1}}],
        "$facet": lambda t: [{"$facet": {"a": [by, {"$match": {"v": "b"}}]}}],
    }
    asks = {
        "find": lambda n, o: list(db[n].find({}, **o).sort([("v", 1), ("_id", 1)])),
        "find, batch by batch": lambda n, o: list(db[n].find({}, batch_size=2, **o).sort([("v", 1), ("_id", 1)])),
        "find with a filter": lambda n, o: list(db[n].find({"v": {"$gte": "b", "$lt": "D"}}, **o).sort([("v", -1), ("_id", 1)]).skip(1).limit(3)),
        "distinct": lambda n, o: sorted(x.lower() for x in db[n].distinct("v", **o)),
        "count": lambda n, o: db[n].count_documents({"v": {"$in": ["a", "D"]}}, **o),
        "count, the command": lambda n, o: db.command({"count": n, "query": {"v": {"$in": ["a", "D"]}}, **o})["n"],
        **{k: lambda n, o, p=p: list(db[n].aggregate(p("u" * (n[0] == "u") + "t" + "0" * (n[-1] == "0")), batchSize=3, **o)) for k, p in pipelines.items()},
    }
    first = [d["v"] for d in db.s.find({"_id": {"$in": [1, 2, 3, 4]}}).sort("v")]
    same("a sorted find", first, ["a", "B", "c", "D"])
    for what, ask in asks.items():
        for name in "s", "s0", "w", "w0":
            for o in ({}, {"collation": simple}, {"collation": en}) if name[0] == "s" else ({},):
                same(f"{what} of {name} with {o}", attempt(lambda: ask(name, o)), attempt(lambda: ask("u" + name, o)))
    # the collection it starts from is on one shard, the other on both, and the other way round
    for what in "$lookup", "$lookup with a pipeline", "$graphLookup", "$unionWith":
        for a, b, one in (("us", "t", "ut"), ("us", "t0", "ut"), ("us0", "t", "ut0"), ("s", "ut", "ut"), ("s", "ut0", "ut"), ("s0", "ut", "ut0"), ("uw", "t0", "ut")):
            alone = "us" if one == "ut" else "us0"
            same(f"{what} from {a} into {b}", attempt(lambda: list(db[a].aggregate(pipelines[what](b), batchSize=3))), attempt(lambda: list(db[alone].aggregate(pipelines[what](one)))))
    same("another collation for a view", attempt(lambda: list(db.w.find({}, collation=simple)))[:9], "error 167")
    same("a stage at the router behind $merge's source", attempt(lambda: list(db.us.aggregate([by, {"$limit": 3}, {"$match": {"v": "A"}}, {"$merge": "m"}]))), [])
    same("what that wrote", sorted(d["_id"] for d in db.m.find()), [2, 6])

    # writes that pick one document
    pick = lambda name, o: {
        "update": lambda: (db.command({"update": name, "updates": [{"q": {"k": {"$ne": 99}}, "u": {"$set": {"hit": 1}}, "sort": {"v": 1}, **o}]}), db[name].find_one({"hit": 1})["_id"])[1],
        "findAndModify": lambda: db.command({"findAndModify": name, "query": {}, "sort": {"v": -1}, "update": {"$set": {"hit": 2}}, **o})["value"]["_id"],
        "findAndModify, remove": lambda: db.command({"findAndModify": name, "query": {}, "sort": {"v": 1}, "remove": True, **o})["value"]["_id"],
        "bulkWrite": lambda: (c.admin.command({"bulkWrite": 1, "ops": [{"update": 0, "filter": {}, "updateMods": {"$set": {"hit": 3}}, "sort": {"v": 1}, **o}], "nsInfo": [{"ns": f"app.{name}"}]}), db[name].find_one({"hit": 3})["_id"])[1],
        "delete of many": lambda: db.command({"delete": name, "deletes": [{"q": {"v": "C"}, "limit": 0, **o}]})["n"],
        "delete of one": lambda: db.command({"delete": name, "deletes": [{"q": {"v": "b"}, "limit": 1, **o}]})["n"],
    }
    four = [{"_id": v, "k": k, "v": v} for v, k in (("B", -1), ("a", 1), ("D", 2), ("c", -2))]
    make("p"), make("p0", how=None)
    for name, o, plain in ("p", {}, False), ("p", {"collation": simple}, True), ("p0", {}, True), ("p0", {"collation": en}, False):
        for what, want in {"update": "Ba", "findAndModify": "cD", "findAndModify, remove": "Ba", "bulkWrite": "Ba", "delete of many": [0, 1], "delete of one": [0, 1]}.items():
            db[name].delete_many({})
            db[name].insert_many(four)
            same(f"{what} of {name} with {o}", attempt(pick(name, o)[what]), want[0 if plain else 1])

    # texts in the shard key: a chunk ends between two that the collation takes for one
    db.command({"create": "g", "collation": en})
    rs.admin({"shardCollection": "app.g", "key": {"k": 1}, "collation": simple})
    rs.admin({"split": "app.g", "middle": {"k": "a"}})
    on = chunk_of(c, "app.g", {"k": "a"})["shard"]
    rs.admin({"moveChunk": "app.g", "find": {"k": "a"}, "to": other(on)})

    def texts():
        db.g.delete_many({})
        db.g.insert_many([{"_id": i, "k": k, "n": 0} for i, k in enumerate(("A", "a", "B", "b"))])

    texts()
    ids = lambda q, **o: sorted(d["_id"] for d in db.g.find(q, **o))
    same("find by a shard key that is text", ids({"k": "a"}), [0, 1])
    same("find in a range of it", ids({"k": {"$gte": "a", "$lt": "B"}}), [0, 1])
    same("the same by simple comparison", ids({"k": "a"}, collation=simple), [1])
    same("aggregate by it", sorted(d["_id"] for d in db.g.aggregate([{"$match": {"k": {"$in": ["a", "x"]}}}])), [0, 1])
    same("count by it", db.command({"count": "g", "query": {"k": "B"}})["n"], 2)
    same("distinct by it", len(db.g.distinct("_id", {"k": "B"})), 2)
    same("update of many by it", db.g.update_many({"k": "a"}, {"$set": {"n": 1}}).modified_count, 2)
    same("delete by it", db.g.delete_many({"k": "B"}).deleted_count, 2)
    same("findAndModify by it", db.command({"findAndModify": "g", "query": {"k": "A"}, "sort": {"_id": -1}, "update": {"$set": {"n": 2}}})["value"]["_id"], 1)
    same("an upsert that finds one", db.g.update_one({"k": "a", "_id": 0}, {"$set": {"n": 3}}, upsert=True).matched_count, 1)
    same("an upsert of many by it", attempt(lambda: db.g.update_many({"k": "z"}, {"$set": {"n": 3}}, upsert=True))[:8], "error 61")
    texts()
    same("an update of one that is there", [db.g.replace_one({"_id": 0, "k": "a"}, {"k": "A", "n": 5}).matched_count, ids({"n": 5})], [1, [0]])

    # two _ids that the collation takes for one, on two shards or on one: the document found is the one changed
    make("i", [{"_id": "x", "k": 1, "v": 2}, {"_id": "X", "k": -1, "v": 1}])
    db.command({"update": "i", "updates": [{"q": {"v": {"$gt": 0}}, "u": {"$set": {"hit": 1}}, "sort": {"v": -1}}]})
    same("an update of one of two such _ids", [d["_id"] for d in db.i.find({"hit": 1})], ["x"])
    make("j", [{"_id": "x", "k": 1, "v": 2}, {"_id": "X", "k": 1, "v": 1}, {"_id": "y", "k": -1, "v": 3}], None)
    db.command({"update": "j", "updates": [{"q": {"_id": "x"}, "u": {"$set": {"hit": 1}}, "sort": {"v": 1}, "collation": en}]})
    same("the same on one shard", [d["_id"] for d in db.j.find({"hit": 1})], ["X"])
    same("an upsert whose _id the collation takes for another one's", attempt(lambda: db.command({"findAndModify": "i", "query": {"v": 9}, "update": {"$setOnInsert": {"_id": "X", "k": 2}}, "upsert": True}))[:11], "error 11000")

    # another collection of that name, made through the other router
    for how, sharded, want in ((None, True, "BDac"), (en, True, "aBcD"), (None, False, "BDac"), (en, False, "aBcD"), (simple, True, "BDac")):
        second.app.drop_collection("p")
        second.app.command({"create": "p", **({"collation": how} if how else {})})
        if sharded:
            second.admin.command({"shardCollection": "app.p", "key": {"k": 1}, "collation": simple})
            second.admin.command({"split": "app.p", "middle": {"k": 0}})
            second.admin.command({"moveChunk": "app.p", "find": {"k": 1}, "to": "shard1"})
        second.app.p.insert_many(four)
        for r, x in enumerate((c, second)):
            same(f"router {r}, made again with {how}, sharded: {sharded}, find", "".join(d["v"] for d in x.app.p.find().sort("v")), want)
            same(f"router {r}, made again with {how}, sharded: {sharded}, aggregate", "".join(d["v"] for d in x.app.p.aggregate([{"$unionWith": "none"}, {"$sort": {"v": 1}}])), want)
    second.app.command({"create": "z", "viewOn": "s0", "collation": en})
    same("a view", [d["_id"] for d in db.z.find().sort([("v", 1), ("_id", 1)])], [2, 6, 1, 5, 4, 8, 3, 7])
    second.app.drop_collection("z")
    second.app.command({"create": "z", "viewOn": "s0"})
    same("the view made again without one", [d["_id"] for d in db.z.find().sort([("v", 1), ("_id", 1)])], [6, 1, 8, 3, 2, 5, 4, 7])

    # what $merge writes: "A" is another one than "a", unless the pipeline goes by a collation that takes them for one
    make("e", [{"_id": "x", "k": 1, "v": "a"}])
    for on, keys in ("e", [("k", 1), ("v", 1)]), ("f", [("v", 1)]):
        db[on].create_index(keys, unique=True, name="by_v", collation=simple if on == "e" else en)
    db.f.insert_one({"_id": 1, "v": "a"})
    into = lambda name, to, **o: attempt(lambda: list(db[name].aggregate([{"$match": {"v": "A", "k": {"$gt": 1}}}, {"$set": {"_id": "$n", "k": 1}}, {"$merge": {"into": to, **o}}])))
    same("$merge without a collation, by an index without one", [into("s0", "e", on=["k", "v"]), sorted(d["v"] for d in db.e.find())], [[], ["A", "a"]])
    same("$merge without a collation into a collection with one", str(into("s0", "e"))[:14], "error 11749300")
    same("$merge by the collection's collation", [into("us", "f", on="v", whenMatched=[{"$set": {"hit": 1}}]), list(db.f.find())], [[], [{"_id": 1, "v": "a", "hit": 1}]])

    # a change stream shows the document that changed, not one that the collation takes for it
    db.g.delete_many({})
    db.g.insert_many([{"_id": "x", "k": "a"}, {"_id": "X", "k": "A"}])
    with db.g.watch(full_document="updateLookup", max_await_time_ms=500) as w:
        for d in list(db.g.find()):
            db.g.update_one({"_id": d["_id"], "k": d["k"]}, {"$set": {"by": d["_id"]}}, collation=simple)
        same("what a change stream shows", sorted((e["documentKey"]["_id"], e["fullDocument"]["_id"]) for e in (next(w), next(w))), [("X", "X"), ("x", "x")])

    # another shard key, another name
    rs.admin({"reshardCollection": "app.s", "key": {"n": 1}, "numInitialChunks": 1})
    rs.admin({"split": "app.s", "middle": {"n": 5}})
    on = chunk_of(c, "app.s", {"n": 5})["shard"]
    rs.admin({"moveChunk": "app.s", "find": {"n": 5}, "to": other(on), "_waitForDelete": True})
    same("after another shard key", [d["_id"] for d in db.s.find().sort([("v", 1), ("_id", 1)])], [2, 6, 1, 5, 4, 8, 3, 7])
    rs.admin({"renameCollection": "app.s", "to": "app.r"})
    same("after another name", [d["_id"] for d in db.r.find().sort([("v", 1), ("_id", 1)])], [2, 6, 1, 5, 4, 8, 3, 7])
    if not cx.real:
        # earlier versions kept what shardCollection was told, which had to be "simple"
        rs.sets[2].primary().client().config.collections.update_one({"_id": "app.r"}, {"$set": {"defaultCollation": simple}})
        second.admin.command("flushRouterConfig")
        same("as earlier versions kept it", [d["_id"] for d in second.app.r.find().sort([("v", 1), ("_id", 1)])], [2, 6, 1, 5, 4, 8, 3, 7])
    return bad


@test("Sharding")
def views_of_both_shards_in_a_transaction(cx):
    """A view of a sharded collection, or one that joins it, is read in a transaction: as the first statement, after others, before writes. The transaction goes on."""
    rs, bad = cx.sharded(), []
    c = rs.routers[0].client()
    two_shards(rs, c, "app.s")
    db, everything = c.app, list(range(-3, 4))
    db.s.insert_many([{"_id": i, "k": i, "a": abs(i)} for i in everything])
    db.u.insert_many([{"_id": i, "a": i} for i in range(4)])
    join = {"$lookup": {"from": "s", "localField": "a", "foreignField": "a", "as": "j"}}
    for name, on, p in ("v", "s", [{"$match": {"a": {"$gte": 0}}}]), ("vv", "v", [{"$set": {"b": 1}}]), ("w", "u", [join]):
        db.command({"create": name, "viewOn": on, "pipeline": p})
    ids = lambda docs: sorted(d["_id"] for d in docs)
    reads = {
        "find": lambda s, v: ids(db[v].find({}, session=s, batch_size=2)),
        "find with a sort": lambda s, v: [d["_id"] for d in db[v].find({}, session=s).sort("_id", 1)],
        "count": lambda s, v: list(range(db[v].count_documents({}, session=s))),
        "distinct": lambda s, v: sorted(db[v].distinct("_id", session=s)),
        "aggregate": lambda s, v: ids(db[v].aggregate([{"$match": {"a": {"$lt": 9}}}], session=s, batchSize=2)),
        "a $lookup into the view": lambda s, v: sorted({x["_id"] for d in db.u.aggregate([{**join, "$lookup": {**join["$lookup"], "from": v}}], session=s) for x in d["j"]}),
    }

    def check(what, got, want):
        if got != want:
            bad.append(f"{what}: {got}, not {want}")

    for (what, read), v, first, level in ((r, v, f, l) for r in reads.items() for v in ("v", "vv", "w") for f in ("nothing", "a read", "a write") for l in ("local", "snapshot")):
        if v == "w" and "view" in what:
            continue
        here = f"{what} of {v} after {first}, {level}"
        shown = lambda more=(): list(range(4)) + [9] * bool(more) if v == "w" else list(range(7 + len(more))) if what == "count" else sorted([*everything, *more])
        try:
            with c.start_session() as s:
                s.start_transaction(read_concern=ReadConcern(level))
                if first == "a read":
                    db.s.find_one({"k": 1}, session=s)
                elif first == "a write":
                    db.s.insert_one({"_id": 9, "k": 9, "a": 2}, session=s)
                more = [9] * (first == "a write" and v != "w")
                check(here, read(s, v), shown(more))
                db.s.insert_one({"_id": -9, "k": -9, "a": 2}, session=s)
                check(f"{here}, after its own write", read(s, v), shown([*more, -9] if v != "w" else more))
                if db.s.count_documents({}) != 7:
                    bad.append(f"{here}: others see what is not committed")
                s.commit_transaction()
            check(f"{here}, committed", ids(db.s.find()), sorted([*everything, -9, *[9] * (first == "a write")]))
        except PyMongoError as e:
            bad.append(f"{here}: {str(e)[:200]}")
        db.s.delete_many({"_id": {"$in": [9, -9]}})

    # given up, or ended by a mistake, such a transaction leaves nothing behind
    for how in "given up", "a mistake":
        with c.start_session() as s:
            s.start_transaction()
            db.v.find_one({}, session=s)
            db.s.update_many({}, {"$set": {"hit": 1}}, session=s)
            try:
                if how == "a mistake":
                    list(db.v.aggregate([{"$set": {"x": {"$divide": [1, "$a"]}}}], session=s))
                    bad.append("a division by zero in a transaction went well")
                s.abort_transaction()
            except PyMongoError as e:
                check(how, how, "a mistake")
        check(f"{how}: changed", db.s.count_documents({"hit": 1}), 0)
        db.s.update_many({}, {"$inc": {"n": 1}})
    db.v.drop()
    db.command({"collMod": "s", "validator": {}})  # waits for all that still read it
    left = [n for r in rs.sets[:2] if (n := r.primary().client().admin.command("serverStatus")["transactions"]["currentOpen"])]
    check("transactions left open at the shards", left, [])
    return bad


@test("Sharding")
def reads_go_to_members_with_the_tags_asked_for(cx):
    """$readPreference's tag sets: the first one that a member fits decides, also for later batches, $lookup and change streams."""
    from pymongo.read_preferences import Nearest, PrimaryPreferred, Secondary, SecondaryPreferred

    other = {"votes": 0, "priority": 0}
    rs, bad = cx.sharded(members=3, extra=[{}, {**other, "tags": {"use": "web"}}, {**other, "tags": {"use": "report"}}]), []
    rs.spread("app.c", "app.o")
    c = rs.client(w=3)
    c.app.c.insert_many([{"_id": i} for i in range(40)])
    c.app.o.insert_many([{"_id": i} for i in range(40)])
    rs.wait_healthy()
    on = [[s.client().app for s in r.servers] for r in rs.sets[:2]]  # no other member than the first can be primary
    for d in (d for m in on for d in m):
        d.command("profile", 2)
    web, report, no = {"use": "web"}, {"use": "report"}, {"use": "nothing"}
    cases = [(Secondary([report]), {2}), (Secondary([no, web]), {1}), (Secondary([web, report]), {1}), (SecondaryPreferred([report]), {2}), (SecondaryPreferred([no]), {0}),
             (PrimaryPreferred([no]), {0}), (Nearest([report]), {2}), (Nearest([no, {}]), {0, 1, 2}), (Secondary([{}]), {1, 2})]
    for n, (pref, want) in enumerate(cases):
        what, k = f"{pref.mongos_mode} {pref.tag_sets}", c.app.get_collection("c", read_preference=pref)
        try:
            for _ in range(8):
                if len(list(k.find({}, batch_size=7, comment=f"r{n}"))) != 40:
                    bad.append(f"{what}: documents are missing")
            list(k.aggregate([{"$lookup": {"from": "o", "localField": "_id", "foreignField": "_id", "as": "j"}}], batchSize=7, comment=f"r{n}"))
            with k.watch(comment=f"r{n}", max_await_time_ms=100) as w:
                w.try_next()
        except PyMongoError as e:
            bad.append(f"{what}: {str(e)[:200]}")
        got = [{i for i, d in enumerate(m) if d.system.profile.find_one({"command.comment": f"r{n}", "ns": {"$ne": "app.system.profile"}})} for m in on]
        if got != [want, want]:
            bad.append(f"{what}: members {got} of the shards were read, not {want}")
    for pref, code in (({"mode": "secondary", "tags": [no]}, 133), ({"mode": "primary", "tags": [report]}, 2)):
        try:
            c.app.command({"find": "c", "filter": {"_id": 1}, "$readPreference": pref})  # one shard: one wait for a member
            bad.append(f"{pref} succeeded")
        except PyMongoError as e:
            if e.code != code:
                bad.append(f"{pref}: {str(e)[:200]}")
    return bad


@test("Sharding")
def reads_go_around_members_that_do_not_answer(cx):
    """Secondaries of a shard freeze or are killed: reads through routers go on elsewhere, and only the first may wait for them."""
    rs, bad, real = cx.sharded(members=3, extra=[{}, *[{"votes": 0, "priority": 0}] * 2]), [], cx.real
    rs.spread("app.near")
    c = rs.client(w="majority")
    c.app.near.insert_many([{"_id": i} for i in range(100)])
    rs.wait_healthy()
    first, others = rs.sets[0].primary(), rs.sets[0].secondaries()
    modes = ["primaryPreferred", "secondaryPreferred", "nearest", "secondary"]

    def reads(what, router, mode, seconds, limits):
        """limits: for the slowest read, and for the slowest after the first of them that took long."""
        took, end = [], time.time() + seconds
        try:
            with router.client(readPreference=mode, socketTimeoutMS=30000, retryReads=False) as k:
                while time.time() < end:
                    t = time.time()
                    n = len(list(k.app.near.find({})))
                    took.append(time.time() - t)
                    if n != 100:
                        bad.append(f"{what}, {mode}: {n} documents of 100")
                        return
                    time.sleep(0.01)
        except PyMongoError as e:
            bad.append(f"{what}, {mode}: after {len(took)} reads {str(e)[:200]}")
            return
        took = sorted(took + [0])  # there may be a single one
        cx.note.append(f"{what}, {mode}: {len(took)} reads, median {took[len(took) // 2] * 1000:.1f} ms, slowest {took[-1] * 1000:.0f} and {took[-2] * 1000:.0f} ms")
        if not real and (took[-1] > limits[0] or took[-2] > limits[1]):
            bad.append(cx.note[-1])

    def everybody(what, router, seconds, limits, modes=modes):
        ts = [threading.Thread(target=reads, args=(f"{what}, {router.name}", router, m, seconds, limits)) for m in modes]
        [t.start() for t in ts]
        [t.join() for t in ts]

    a, b = rs.routers
    for how, down, up in (("frozen", lambda s: s.pause(), lambda s: s.resume()), ("killed", lambda s: s.kill(), lambda s: s.start())):
        everybody("all well", a, 1, (1, 1))
        down(others[0])
        everybody(f"one {how}", a, 9, (0.6, 0.6))  # long enough for it to be asked again
        b.kill()
        b.start()  # it knows nobody yet, nor who is primary
        everybody(f"one {how}", b, 2, (2.7, 0.6))
        down(others[1])
        everybody(f"both {how}", a, 9, (2.7, 0.6), modes[:3])
        t = time.time()
        try:
            with a.client(readPreference="secondary", retryReads=False) as k:
                list(k.app.near.find({}, max_time_ms=1000))
            bad.append(f"both {how}: a secondary was read from")
        except PyMongoError as e:
            if time.time() - t > 5:
                bad.append(f"both {how}: it took {time.time() - t:.1f} s to say {e}")
        [up(s) for s in others]
        rs.wait_healthy()
        # they are read from again before long, each of them
        count = lambda: [s.client().admin.command("serverStatus")["opcounters"]["query"] for s in others]
        time.sleep(1)
        before, end = count(), time.time() + 20
        with a.client(readPreference="secondary") as k:
            while min(n - m for m, n in zip(before, count())) < 5 and time.time() < end:
                list(k.app.near.find({}))
                time.sleep(0.02)
        if time.time() >= end:
            bad.append(f"after {how}: {before} reads, then {count()}")
    if rs.sets[0].primary() is not first:
        return bad + ["the shard got another primary"]
    first.kill()  # nobody else may be elected
    others[0].pause()
    everybody("no primary, one frozen", a, 9, (2.7, 0.6))
    rs.heal()
    return bad
