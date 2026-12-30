"""Sharding commands, right and wrong ones, on both. Compares the answers and, after each, which chunk is where.

python3 admin.py [seed] [random steps]
"""
import argparse, datetime, random, sys, time
from bson import Int64, MinKey, MaxKey, ObjectId
from bson.son import SON
import servers, pair as lib
from pair import Pair, layout, plain

MIN, MAX = MinKey(), MaxKey()
A = argparse.ArgumentParser(); A.add_argument("seed", type=int, nargs="?", default=1); A.add_argument("steps", type=int, nargs="?", default=150); A.add_argument("--show", type=int, default=60); A.add_argument("--uris", nargs=2); A.add_argument("--only", default="keys,zones,chunks,reshard,status,writes,hashed,random")

class Admin:
    def __init__(self, clients): self.p = Pair(clients); self.k = 0
    def fresh(self, docs=(), index="k"):
        self.k += 1; self.db = f"adm{self.k}"; self.ns = f"{self.db}.c"
        self.both("setup", lambda c: (c.drop_database(self.db), c.admin.command("enableSharding", self.db, primaryShard="us"), docs and c[self.db].c.insert_many([dict(d) for d in docs]) and index and c[self.db].c.create_index(index)) and None)
    def both(self, what, f, **kw): return self.p.do(what, f, note=kw.pop("note", None), **kw)
    def cmd(self, name, value=None, note=None, keep=(), look=True, **kw):
        """An admin command. Only ok, the error and the fields in `keep` are compared."""
        value = self.ns if value is None else value
        def f(c): r = c.admin.command(name, value, **kw); return {k: r.get(k) for k in ("ok", *keep)}
        self.both(name, f, note=(value, kw), order=True)
        if look: self.both(f"chunks after {name}", lambda c: [layout(c, self.ns, not (name == "shardCollection" and "hashed" in kw.get("key", {}).values())), list((plain(t["min"], True), plain(t["max"], True), t["tag"]) for t in c.config.tags.find({"ns": self.ns}, {"_id": 0}).sort("min", 1))], note=(name, value, kw), order=True)
    def on(self, what, f, **kw): return self.both(what, lambda c: f(c[self.db]), **kw)

DOCS = [{"_id": i, "k": i, "t": f"t{i % 5}", "n": {"x": i % 7}, "l": [i]} for i in range(100)]

def keys(a):
    docs = DOCS
    # which keys can be used, and what the first chunks look like
    keys = [{"k": 1}, {"_id": 1}, {"_id": "hashed"}, {"k": "hashed"}, SON([("t", 1), ("k", "hashed")]), SON([("t", "hashed"), ("k", 1)]), {"n.x": 1}, {"k": -1}, {"k": "text"}, {"k": "2d"}, {"l": 1}, {}, {"nothing": 1}, SON([("t", "hashed"), ("k", "hashed")]), {"$k": 1}, {"k": 0}, {"k": 1.0}, {"n": 1}, {"k.0": 1}, SON([("k", 1), ("k.x", 1)]), {"k": True}]
    for key in keys:
        for full in (False, True):
            a.fresh(docs if full else (), None); a.cmd("shardCollection", key=key)
            a.on("indexes", lambda db: [plain(i, True) for i in db.c.list_indexes()], note=key)
    for o in (dict(unique=True), dict(numInitialChunks=6), dict(presplitHashedZones=True), dict(collation={"locale": "simple"}), dict(collation={"locale": "en"}), dict(enforceUniquenessCheck=False), dict(implicitlyCreateIndex=False), dict(wrong=1)):
        for key in ({"k": 1}, {"k": "hashed"}, SON([("t", 1), ("k", "hashed")])): a.fresh(); a.cmd("shardCollection", key=key, **o)
    a.fresh(docs); a.cmd("shardCollection", key={"k": 1}); a.cmd("shardCollection", key={"k": 1}); a.cmd("shardCollection", key={"t": 1}); a.cmd("shardCollection", key={"k": 1}, unique=True)
    for ns in ("admin.c", "config.c", "local.c", "x", "", f"{a.db}.system.x", f"{a.db}.c$d", 5): a.cmd("shardCollection", ns, key={"k": 1}, look=False)
def zones(a):
    docs = DOCS
    # zones and first chunks
    for key, zs in (({"k": 1}, [({"k": 10}, {"k": 20}, "EU"), ({"k": 50}, {"k": MAX}, "AP")]), (SON([("t", 1), ("k", "hashed")]), [({"t": "a", "k": MIN}, {"t": "b", "k": MIN}, "EU"), ({"t": "b", "k": MIN}, {"t": "c", "k": MIN}, "US")]), ({"k": "hashed"}, [({"k": MIN}, {"k": Int64(0)}, "EU")]), (SON([("t", "hashed"), ("k", 1)]), [({"t": MIN, "k": MIN}, {"t": MAX, "k": MAX}, "EU")])):
        for o in ({}, dict(presplitHashedZones=True)):
            a.fresh()
            for lo, hi, z in zs: a.cmd("updateZoneKeyRange", min=lo, max=hi, zone=z)
            a.cmd("shardCollection", key=key, **o)
    a.fresh(docs); a.cmd("shardCollection", key={"k": 1})
    for lo, hi, z in (({"k": 1}, {"k": 5}, "EU"), ({"k": 3}, {"k": 9}, "US"), ({"k": 1}, {"k": 5}, "US"), ({"k": 5}, {"k": 5}, "US"), ({"k": 9}, {"k": 5}, "US"), ({"x": 1}, {"x": 5}, "US"), ({"k": 5}, {"k": 9}, "nope"), ({"k": 5}, {"k": 9}, "US"), ({"k": 1}, {"k": 4}, None), ({"k": 1}, {"k": 5}, None), ({"k": 70}, {"k": 80}, None), ({"k": 1, "t": 1}, {"k": 2, "t": 1}, "EU"), ({"k": MIN}, {"k": MAX}, "EU")):
        a.cmd("updateZoneKeyRange", min=lo, max=hi, zone=z)
    a.cmd("addShardToZone", "us", zone="GOLD", look=False); a.cmd("addShardToZone", "nope", zone="GOLD", look=False); a.cmd("removeShardFromZone", "us", zone="US", look=False); a.cmd("removeShardFromZone", "us", zone="GOLD", look=False); a.cmd("removeShardFromZone", "us", zone="GOLD", look=False); a.cmd("addShardToZone", "us", zone="US", look=False)
def chunks(a):
    docs = DOCS
    # splitting, joining, moving
    a.fresh(docs); a.cmd("shardCollection", key={"k": 1})
    for o in (dict(middle={"k": 10}), dict(middle={"k": 10}), dict(find={"k": 50}), dict(bounds=[{"k": MIN}, {"k": 10}]), dict(bounds=[{"k": 1}, {"k": 10}]), dict(middle={"x": 1}), dict(middle={"k": MIN}), dict(middle={"k": MAX}), dict(middle={"k": 10.0}), dict(middle={"k": "x"}), dict(middle={"k": [1]}), dict(middle={"k": None}), dict(find={"x": 1}), {}, dict(find={"k": 1}, middle={"k": 2}), dict(middle={"k": 70, "t": 1}), dict(find={"k": 5000})):
        a.cmd("split", **o)
    for o in (dict(find={"k": 5}, to="eu"), dict(find={"k": 5}, to="eu"), dict(find={"k": 5}, to="nope"), dict(bounds=[{"k": 10}, {"k": 60}], to="ap"), dict(bounds=[{"k": 10}, {"k": 50}], to="ap"), dict(find={"x": 5}, to="ap"), dict(to="ap"), dict(find={"k": 5}), dict(find={"k": 200}, to="eu", forceJumbo=True), dict(find={"k": 5}, bounds=[{"k": 10}, {"k": 50}], to="us")):
        a.cmd("moveChunk", **o)
    for o in (dict(min={"k": 20}, max={"k": 30}, toShard="us"), dict(min={"k": 20}, toShard="eu"), dict(max={"k": 20}, toShard="eu"), dict(min={"k": 30}, max={"k": 20}, toShard="eu"), dict(min={"k": 0}, max={"k": 90}, toShard="eu"), dict(toShard="eu"), dict(min={"k": 21}, max={"k": 22}, toShard="nope"), dict(min={"x": 21}, max={"x": 22}, toShard="eu"), dict(min={"k": 21}, max={"k": 22}, toShard="ap")): a.cmd("moveRange", **o)
    a.on("all after moves", lambda db: list(db.c.find().sort("_id", 1)))
    for b in ([{"k": MIN}, {"k": 20}], [{"k": MIN}, {"k": MAX}], [{"k": 10}, {"k": 20}], [{"k": 11}, {"k": 20}], [{"k": 20}], [{"x": 1}, {"x": 2}]): a.cmd("mergeChunks", bounds=b)
    for s in ("eu", "us", "ap", "nope"): a.cmd("mergeAllChunksOnShard", shard=s)
    a.cmd("clearJumboFlag", find={"k": 5}); a.cmd("clearJumboFlag", bounds=[{"k": 1}, {"k": 2}]); a.cmd("clearJumboFlag")
def reshard(a):
    docs = DOCS
    # refining and resharding
    a.fresh([{**d, "z": d["_id"] * 2} for d in docs]); a.cmd("shardCollection", key={"k": 1}); a.cmd("split", middle={"k": 50}); a.cmd("moveChunk", find={"k": 60}, to="eu")
    a.cmd("updateZoneKeyRange", min={"k": 0}, max={"k": 10}, zone="US")
    for key in (SON([("k", 1), ("t", 1)]), SON([("t", 1), ("k", 1)]), {"k": 1}): a.cmd("refineCollectionShardKey", key=key)
    a.on("index", lambda db: db.c.create_index([("k", 1), ("t", 1)])); a.cmd("refineCollectionShardKey", key=SON([("k", 1), ("t", 1)])); a.cmd("refineCollectionShardKey", key=SON([("k", 1), ("t", 1)])); a.cmd("refineCollectionShardKey", key=SON([("k", 1), ("t", "hashed")]))
    a.on("missing part of the key", lambda db: [db.c.insert_one({"_id": 1000, "k": 5}).inserted_id, db.c.count_documents({"k": 5, "t": None}), db.c.delete_one({"k": 5, "t": None}).deleted_count])
    a.cmd("reshardCollection", key={"z": 1}); a.cmd("updateZoneKeyRange", min={"k": 0}, max={"k": 10}, zone=None)
    a.fresh([{**d, "z": d["_id"] * 2} for d in docs]); a.cmd("shardCollection", key={"k": 1})
    for o in (dict(key={"z": 1}, numInitialChunks=2), dict(key={"z": 1}), dict(key={"z": 1}, forceRedistribution=True, numInitialChunks=3), dict(key={"t": "hashed"}, numInitialChunks=4), dict(key={"t": "hashed"}, unique=True), dict(key={"nothing": 1}), dict(key={"l": 1}), dict(key={"k": 1}, unique=True), dict(key={"_id": 1}, zones=[{"min": {"_id": MIN}, "max": {"_id": 50}, "zone": "EU"}, {"min": {"_id": 50}, "max": {"_id": MAX}, "zone": "AP"}]), dict(key={"_id": 1}, zones=[{"min": {"_id": 0}, "max": {"_id": 50}, "zone": "nope"}]), dict(key={"_id": 1}, collation={"locale": "en"}), {}, dict(key={"k": 1}, shardDistribution=[{"shard": "ap", "min": {"k": MIN}, "max": {"k": 30}}, {"shard": "us", "min": {"k": 30}, "max": {"k": MAX}}]), dict(key={"k": 1}, wrong=2)):
        a.cmd("reshardCollection", **o); a.on("indexes after resharding", lambda db: [plain(i, True) for i in db.c.list_indexes()]); a.on("all after resharding", lambda db: [db.c.count_documents({}), sum(d["k"] for d in db.c.find())])
    for o in (dict(toShard="eu"), dict(toShard="nope"), dict(), dict(toShard="us")): a.cmd("unshardCollection", **o); a.on("all after", lambda db: db.c.count_documents({}))
    for o in (dict(toShard="ap"), dict(toShard="ap"), dict(toShard="nope")): a.cmd("moveCollection", **o); a.on("all after", lambda db: db.c.count_documents({}))
    a.cmd("shardCollection", key={"k": 1}); a.cmd("moveCollection", toShard="us"); a.cmd("movePrimary", a.db, to="eu", look=False); a.cmd("movePrimary", a.db, to="eu", look=False); a.cmd("movePrimary", a.db, to="nope", look=False); a.cmd("movePrimary", "nodb", to="eu", look=False)
    a.both("primary", lambda c: c.config.databases.find_one({"_id": a.db})["primary"])
    a.on("rename", lambda db: db.c.rename("d") and None); a.both("chunks of the new name", lambda c: layout(c, f"{a.db}.d")); a.on("rename to another", lambda db: (db.e.insert_one({"_id": 1}), db.d.rename("e", dropTarget=True)) and db.e.count_documents({})); a.on("drop", lambda db: db.e.drop()); a.both("chunks after drop", lambda c: layout(c, f"{a.db}.e"))
def status(a):
    docs = DOCS
    # balancing and status
    a.fresh(docs); a.cmd("shardCollection", key={"k": 1})
    for o in (dict(chunkSize=8), dict(chunkSize=0), dict(chunkSize=2000), dict(enableAutoMerger=False), dict(noBalance=True), {}, dict(enableBalancing=False), dict(chunkSize=-1), dict(wrong=1)):
        a.cmd("configureCollectionBalancing", **o); a.both("balancing settings", lambda c: {k: v for k, v in c.config.collections.find_one({"_id": a.ns}).items() if k in ("noBalance", "maxChunkSizeBytes", "enableAutoMerge", "permitMigrations", "defragmentCollection")})
    a.cmd("balancerCollectionStatus", keep=("balancerCompliant", "firstComplianceViolation", "chunkSize"), look=False); a.cmd("balancerCollectionStatus", f"{a.db}.none", look=False)
    a.cmd("balancerStatus", 1, keep=("mode", "inBalancerRound", "term"), look=False); a.cmd("listShards", 1, look=False); a.cmd("getShardMap", 1, look=False); a.cmd("isdbgrid", 1, keep=("isdbgrid",), look=False); a.cmd("flushRouterConfig", 1, look=False); a.cmd("flushRouterConfig", a.ns, look=False); a.cmd("getShardVersion", look=False); a.cmd("checkMetadataConsistency", 1, look=False); a.cmd("listShards", 1, filter={"draining": True}, look=False)
    a.on("consistency", lambda db: [plain(d) for d in db.command("checkMetadataConsistency")["cursor"]["firstBatch"]]); a.on("consistency of a collection", lambda db: [plain(d) for d in db.command("checkMetadataConsistency", "c", checkIndexes=True)["cursor"]["firstBatch"]])
    a.both("shards", lambda c: [{k: (k == "host" or s[k]) for k in s if k not in ("topologyTime", "replSetConfigVersion")} for s in c.admin.command("listShards")["shards"]], sort=True)
    a.both("distribution", lambda c: [{**d, "shards": sorted((s["shardName"], s["numOwnedDocuments"], s["numOrphanedDocs"]) for s in d["shards"])} for d in c.admin.aggregate([{"$shardedDataDistribution": {}}, {"$match": {"ns": a.ns}}])])
    a.on("collStats", lambda db: {k: (sorted(v) if k == "shards" else v) for k, v in db.command("collStats", "c").items() if k in ("sharded", "count", "ns", "nindexes", "capped", "shards", "avgObjSize", "size")})
    a.on("$collStats", lambda db: sorted((d["shard"], d["count"]) for d in db.c.aggregate([{"$collStats": {"count": {}}}]))); a.on("$indexStats", lambda db: sorted((d["shard"], d["name"]) for d in db.c.aggregate([{"$indexStats": {}}])))
    a.on("dbStats", lambda db: {k: (sorted(v) if k == "raw" else v) for k, v in db.command("dbStats").items() if k in ("db", "collections", "objects", "indexes", "views", "raw")}, note="names of raw have ports", codes_only=True) if False else None
    a.on("explain", lambda db: shape(db.command("explain", {"find": "c", "filter": {"k": 5}}, verbosity="queryPlanner")["queryPlanner"]["winningPlan"])); a.on("explain all", lambda db: shape(db.command("explain", {"find": "c", "filter": {"t": "t1"}, "sort": {"n.x": 1}}, verbosity="executionStats")["queryPlanner"]["winningPlan"]))
def writes(a):
    docs = DOCS
    # writes and the shard key
    a.fresh(); a.cmd("shardCollection", key=SON([("t", 1), ("k", 1)])); a.cmd("split", middle={"t": "t2", "k": MIN}); a.cmd("moveChunk", find={"t": "t3", "k": 1}, to="ap"); a.on("fill", lambda db: len(db.c.insert_many([dict(d) for d in docs]).inserted_ids))
    from pymongo import ReturnDocument
    W = [("no key at all", lambda c: c.insert_one({"_id": 500}).inserted_id), ("a list in the key", lambda c: c.insert_one({"_id": 501, "t": ["a"], "k": 1}).inserted_id), ("a list as a dotted key", lambda c: c.insert_one({"_id": 502, "t": {"x": [1]}, "k": 1}).inserted_id),
         ("set to a list", lambda c: c.update_one({"_id": 1}, {"$set": {"t": [1]}}).modified_count), ("unset of a part", lambda c: c.update_one({"_id": 1}, {"$unset": {"t": 1}}).modified_count), ("many with a new key", lambda c: c.update_many({"t": "t1", "k": 1}, {"$set": {"k": 777}}).modified_count), ("many across shards", lambda c: c.update_many({"t": "t0"}, {"$set": {"t": "t9"}}).modified_count),
         ("replacement without the key", lambda c: c.replace_one({"_id": 6}, {"a": 1}).modified_count), ("replacement upsert", lambda c: c.replace_one({"_id": 600, "t": "q", "k": 5}, {"a": 1}, upsert=True).upserted_id), ("upsert without key", lambda c: c.update_one({"_id": 601}, {"$set": {"a": 1}}, upsert=True).upserted_id), ("upsert with a part", lambda c: c.update_one({"_id": 602, "t": "t3"}, {"$set": {"a": 1}}, upsert=True).upserted_id),
         ("upsert by a range", lambda c: c.update_one({"_id": 603, "t": {"$gt": "t3"}, "k": 5}, {"$set": {"a": 1}}, upsert=True).upserted_id), ("upsert that sets the key", lambda c: c.update_one({"_id": 604, "t": "t0", "k": 5555}, {"$set": {"t": "t4"}}, upsert=True).upserted_id), ("upsert many without key", lambda c: c.update_many({"_id": 605}, {"$set": {"a": 1}}, upsert=True).upserted_id),
         ("find and upsert without key", lambda c: c.find_one_and_update({"_id": 606}, {"$set": {"b": 1}}, upsert=True, return_document=ReturnDocument.AFTER)), ("find and change key", lambda c: c.find_one_and_update({"_id": 4}, {"$set": {"t": "t0"}}, return_document=ReturnDocument.AFTER)), ("find, sort, no key", lambda c: c.find_one_and_update({"n.x": 3}, {"$set": {"q": 1}}, sort=[("k", -1)], projection={"_id": 1})), ("find and delete", lambda c: c.find_one_and_delete({"n.x": 4}, sort=[("k", -1)], projection={"_id": 1})),
         ("change _id", lambda c: c.update_one({"_id": 9}, {"$set": {"_id": 10}}).modified_count), ("change key and _id", lambda c: c.update_one({"_id": 9}, {"$set": {"_id": 9999, "t": "t0"}}).modified_count), ("same _id on two shards", lambda c: [c.insert_one({"_id": 777, "t": "t0", "k": 1}).inserted_id, c.insert_one({"_id": 777, "t": "t4", "k": 1}).inserted_id, c.count_documents({"_id": 777})]), ("move onto the same _id", lambda c: c.update_one({"_id": 777, "t": "t0", "k": 1}, {"$set": {"t": "t4"}}).modified_count),
         ("delete one of two", lambda c: [c.delete_one({"_id": 777}).deleted_count, c.count_documents({"_id": 777})]), ("collation, no key", lambda c: c.update_one({"t": "T1"}, {"$set": {"coll": 1}}, collation={"locale": "en", "strength": 2}).modified_count), ("collation with key", lambda c: c.update_many({"t": "T4", "k": 4}, {"$set": {"coll": 1}}, collation={"locale": "en", "strength": 2}).modified_count), ("rename of a part", lambda c: c.update_one({"_id": 11}, {"$rename": {"t": "tt"}}).modified_count),
         ("null and missing", lambda c: [c.insert_many([{"_id": 700, "t": None, "k": 1}, {"_id": 701, "k": 1}]) and 0, c.count_documents({"t": None}), c.count_documents({"t": {"$exists": False}}), c.update_one({"_id": 701, "t": None, "k": 1}, {"$set": {"t": "t4"}}).modified_count, c.update_one({"t": None, "k": 1}, {"$set": {"seen": 1}}).modified_count, c.find_one({"_id": 701})]),
         ("unique without the key", lambda c: c.create_index("k", unique=True)), ("unique with the key", lambda c: c.create_index([("t", 1), ("k", 1), ("z", 1)], unique=True)), ("drop the key's index", lambda c: c.drop_index("t_1_k_1")), ("hide the key's index", lambda c: c.database.command("collMod", "c", index={"name": "t_1_k_1", "hidden": True})["ok"]), ("sparse", lambda c: c.create_index([("t", 1), ("k", 1)], sparse=True, name="sp")), ("to capped", lambda c: c.database.command("convertToCapped", "c", size=9999)["ok"]), ("drop all indexes", lambda c: (c.drop_indexes(), [i["name"] for i in c.list_indexes()])[1]),
         ("int and double are one key", lambda c: [c.update_one({"t": "t1", "k": 1.0}, {"$set": {"dbl": 1}}).matched_count, c.update_one({"_id": 16, "t": "t1", "k": 16}, {"$set": {"k": 16.0}}).modified_count, c.find_one({"_id": 16})]), ("max pushes the key over", lambda c: [c.update_one({"_id": 21}, {"$max": {"t": "t3"}}).modified_count, c.find_one({"_id": 21})]), ("inc the key", lambda c: [c.update_one({"_id": 22}, {"$inc": {"k": 5}}).modified_count, c.find_one({"_id": 22})])]
    for name, f in W: a.on(name, lambda db: f(db.c))
    a.on("all at the end", lambda db: list(db.c.find().sort([("_id", 1), ("t", 1)])), order=True)
def hashed(a):
    docs = DOCS
    # hashed keys: numbers that are equal, dates, lists
    a.fresh(); a.cmd("shardCollection", key={"h": "hashed"}); vals = [1, 1.0, 1.5, 1.9, -1, Int64(1), "1", None, True, MIN, MAX, {"a": 1}, datetime.datetime(2026, 1, 1), 2**60, 1e300, -0.0, float("nan"), float("inf")]
    a.on("hashed values", lambda db: [db.c.insert_many([{"_id": i, "h": v} for i, v in enumerate(vals)]) and 0, [[d["_id"] for d in db.c.find({"h": v}).sort("_id", 1)] for v in vals], [d["_id"] for d in db.c.find({"h": {"$gt": 1}}).sort("_id", 1)]]); a.on("a list under a hashed key", lambda db: db.c.insert_one({"h": [1]}) and 0)
    a.on("$toHashedIndexKey", lambda db: [d["x"] for d in db.c.aggregate([{"$sort": {"_id": 1}}, {"$project": {"x": {"$toHashedIndexKey": "$h"}}}])]); a.both("who has what", lambda c: {n: sorted(d["_id"] for d in up_direct(c, n, a.db)) for n in servers.SHARDS})
    a.both("shards of a database that is gone", lambda c: (c.drop_database(a.db), c.config.databases.find_one({"_id": a.db}), layout(c, a.ns))[1:])

DIRECT = {}
def up_direct(c, shard, db): return DIRECT[id(c)].primary(shard).direct()[db].c.find({}, {"_id": 1}) if id(c) in DIRECT else []
def shape(p):
    if isinstance(p, dict):
        out = {}
        for k, v in p.items():
            if k in ("stage", "keyPattern", "indexName", "filter", "indexBounds", "sortPattern", "shardName", "direction"): out[k] = plain(v)
            elif k in ("inputStage", "inputStages", "winningPlan", "queryPlan", "shards"): out[k] = shape(v)
        return out
    return sorted((shape(x) for x in p), key=repr) if isinstance(p, list) else p

def rnd(a, seed, steps):
    """A random walk: chunks, zones, keys and writes. Afterwards everything has to be the same."""
    R = random.Random(seed); K = [{"k": 1}, SON([("t", 1), ("k", 1)]), SON([("t", 1), ("k", "hashed")]), {"_id": "hashed"}]; key = R.choice(K)
    a.fresh([{"_id": i, "k": i, "t": f"t{i % 9}", "z": i % 13} for i in range(300)])
    for q in K: a.on("index", lambda db: db.c.create_index(list(q.items())))
    a.cmd("shardCollection", key=key)
    val = lambda f: MIN if R.random() < .1 else {"k": R.randrange(300), "t": f"t{R.randrange(9)}", "z": R.randrange(13), "_id": R.randrange(300)}[f]
    def point(): return SON([(f, Int64(R.randrange(-2**63, 2**63)) if v == "hashed" else val(f)) for f, v in key.items()])
    shard = lambda: R.choice(list(servers.SHARDS))
    for _ in range(steps):
        r = R.random()
        if r < .22: a.cmd("split", middle=point())
        elif r < .42:
            x, to = R.random(), shard()
            def f(c):
                u = c.config.collections.find_one({"_id": a.ns})["uuid"]; ch = list(c.config.chunks.find({"uuid": u}).sort("min", 1)); q = ch[int(x * len(ch))]; return c.admin.command("moveChunk", a.ns, bounds=[q["min"], q["max"]], to=to, _waitForDelete=x < .5)["ok"]
            a.both("move", f, note=(x, to)); a.both("chunks after move", lambda c: layout(c, a.ns), note=(x, to), order=True)
        elif r < .5: a.cmd("mergeAllChunksOnShard", shard=shard())
        elif r < .62:
            x = R.random()
            def f(c):
                u = c.config.collections.find_one({"_id": a.ns})["uuid"]; ch = list(c.config.chunks.find({"uuid": u}).sort("min", 1)); i = int(x * len(ch)); return c.admin.command("mergeChunks", a.ns, bounds=[ch[i]["min"], ch[min(i + 1, len(ch) - 1)]["max"]])["ok"]
            a.both("merge", f); a.both("chunks after merge", lambda c: layout(c, a.ns), order=True)
        elif r < .7: lo, hi = sorted([point(), point()], key=lambda p: [(0, 0) if isinstance(v, MinKey) else (1, v) for v in p.values()]); a.cmd("updateZoneKeyRange", min=lo, max=hi, zone=R.choice(["EU", "US", "AP", None]))
        elif r < .85:
            i, t, k = R.randrange(300), f"t{R.randrange(9)}", R.randrange(300); a.on("change keys", lambda db: [db.c.update_one({"_id": i}, {"$set": {"t": t, "k": k}}).raw_result.get("nModified"), db.c.count_documents({"t": t}), db.c.count_documents({"k": {"$lt": k}})], note=(i, t, k))
        else: a.on("all", lambda db: list(db.c.find().sort("_id", R.choice([1]))))
    a.on("all", lambda db: list(db.c.find().sort("_id", 1)))

if __name__ == "__main__":
    x = A.parse_args(); t = time.time()
    if x.uris: clients = {n: servers.pymongo.MongoClient(u) for n, u in zip(lib.NAMES, x.uris)}
    else: up = servers.both(); clients = {n: c.client() for n, c in up.items()}; DIRECT.update({id(clients[n]): up[n] for n in up})
    a = Admin(clients)
    for part in x.only.split(","):
        n = len(a.p.diffs); t1 = time.time()
        if part == "random": rnd(a, x.seed, x.steps)
        else: globals()[part](a)
        print(f"\n===== {part}: {len(a.p.diffs) - n} differences, {time.time() - t1:.0f} s")
        for d in a.p.diffs[n:n + x.show]: lib.show(d)
        sys.stdout.flush()
    a.p.report(); seen = set(); print(f"{time.time() - t:.0f} s")
    for what, note, k, m in a.p.words:
        if (what, str(m)[:30]) not in seen: seen.add((what, str(m)[:30])); print(f"  words of {what} {str(note)[:120]}: {str(k)[:200]}\n     MongoDB: {str(m)[:200]}")
