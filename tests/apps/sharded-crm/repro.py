"""Each difference alone, on new clusters of both: python3 repro.py [names]. Ends with 1 while KalkiDB differs."""
import sys, threading, time
from bson import Int64, MinKey, MaxKey
from bson.son import SON
from pymongo import MongoClient, monitoring
from pymongo.errors import PyMongoError
import servers
from pair import failure, plain
MIN, MAX = MinKey(), MaxKey()

def told(f):
    try: r = f(); return "ok" if isinstance(r, dict) and r.get("ok") else plain(r, True)
    except PyMongoError as e: x, w = failure(e); return f"error {x['error']}: {str(w)[:150]}"
class X:
    """One database on one cluster, with both routers."""
    def __init__(self, c, name): self.c, self.name, self.ns = c, name, f"{name}.c"; self.A, self.B = c.client(0), c.client(1); self.a, self.db = self.A.admin, self.A[name]; self.a.command("enableSharding", name, primaryShard="us")
    def cmd(self, name, **kw): return self.a.command(name, self.ns, **kw)
    def zones(self, key="r"):
        for z in ("AP", "EU", "US"): self.cmd("updateZoneKeyRange", min={key: z, "_id": MIN}, max={key: z + "~", "_id": MIN}, zone=z)
    def where(self):
        """How many documents of each region each shard has."""
        out = {}
        for s in servers.SHARDS:
            for d in self.c.primary(s).direct()[self.name].c.find({}, {"r": 1}): out.setdefault(s, {}).setdefault(d.get("r"), 0); out[s][d.get("r")] += 1
        return out

def shard_key_change_hangs(x):
    """A document gets a shard key whose chunk has moved, through a router that has not heard of the move. MongoDB refuses once, at once, and the router knows better the next time.
    KalkiDB tries for 20 seconds, refuses, and does so again for every such write, until something else makes that router look."""
    x.cmd("shardCollection", key={"r": 1, "_id": 1}); x.db.c.insert_many([{"_id": i, "r": i % 2} for i in range(8)]); x.cmd("split", middle={"r": 1, "_id": MIN})
    x.cmd("moveChunk", find={"r": 0, "_id": 1}, to="eu", _waitForDelete=True)
    list(x.B[x.name].c.find()); x.B[x.name].c.update_one({"_id": 0}, {"$set": {"y": 1}})        # router 2 learns where all is
    x.cmd("moveChunk", find={"r": 1, "_id": 1}, to="ap", _waitForDelete=True)                    # through router 1
    out = []
    for n, k in ((2, x.B), (2, x.B), (1, x.A)):
        i = [2, 4, 6][len(out)]; t = time.time(); r = told(lambda: k[x.name].c.update_one({"_id": i, "r": 0}, {"$set": {"r": 1}}).modified_count); r = r[:11] if isinstance(r, str) else r; out.append(f"router {n}: {r}{' after 20 seconds' if time.time() - t > 15 else ''}")
    return out

class Heard(monitoring.ServerListener):
    def __init__(self): self.unknown = 0
    def opened(self, e): pass
    def closed(self, e): pass
    def description_changed(self, e): self.unknown += e.new_description.server_type_name == "Unknown" and e.previous_description.server_type_name != "Unknown"
def router_says_not_primary(x):
    """A shard changes its primary while clients update many documents. The router hands 'not primary' on, so drivers give up the router itself, for everybody, for up to 10 seconds."""
    x.cmd("shardCollection", key={"_id": 1}); x.db.c.insert_many([{"_id": i} for i in range(3000)]); heard, stop, codes, wait = Heard(), [], set(), [0]
    k = MongoClient(x.c.uri, event_listeners=[heard], serverSelectionTimeoutMS=30000)
    def write():
        while not stop:
            try: k[x.name].c.update_many({}, {"$inc": {"n": 1}})
            except PyMongoError as e: codes.add((type(e).__name__, (getattr(e, "details", None) or {}).get("code")))
    def read():
        while not stop: t = time.time(); k[x.name].other.find_one(); wait[0] = max(wait[0], time.time() - t); time.sleep(.005)
    T = [threading.Thread(target=f) for f in (write, write, write, write, read)]; [t.start() for t in T]
    for _ in range(2):
        time.sleep(3)
        try: x.c.primary("us").direct().admin.command("replSetStepDown", 5, secondaryCatchUpPeriodSecs=3)
        except PyMongoError: pass
        time.sleep(4)
    stop.append(1); [t.join() for t in T]
    print(f"      {x.c.db}: errors {sorted(codes, key=str)}, the driver gave the router up {heard.unknown} times, somebody who only reads another collection waited up to {wait[0]:.1f} s")
    return {"the driver gave the router up": heard.unknown > 0, "a reader waited for more than 3 s": wait[0] > 3}

def reshard_drops_zones(x):
    """A collection with zones gets another shard key. MongoDB wants to be told the new zones. KalkiDB removes all ranges and spreads the regions over all shards."""
    x.zones(); x.cmd("shardCollection", key={"r": 1, "_id": 1}); 
    for z, s in (("EU", "eu"), ("US", "us"), ("AP", "ap")):
        try: x.cmd("split", middle={"r": z, "_id": MIN})
        except PyMongoError: pass
        x.cmd("moveChunk", find={"r": z, "_id": 1}, to=s, _waitForDelete=True)
    x.db.c.insert_many([{"_id": i, "r": ["EU", "US", "AP"][i % 3], "t": i % 7} for i in range(300)]); before = x.where()
    r = told(lambda: x.cmd("reshardCollection", key={"r": 1, "t": 1, "_id": 1})); time.sleep(2.5)
    return {"before": before, "resharding": r, "after": x.where(), "zone ranges left": x.A.config.tags.count_documents({"ns": x.ns})}

def zones_not_used_for_first_chunks(x):
    """Zones exist before the collection does. MongoDB makes a chunk for each, on its shard. KalkiDB makes one chunk on the primary shard, and what is inserted lies there until the balancer comes."""
    x.zones(); x.cmd("shardCollection", key={"r": 1, "_id": 1}); x.db.c.insert_many([{"_id": i, "r": ["EU", "US", "AP"][i % 3]} for i in range(300)]); return x.where()

def index_of_the_shard_key_dropped(x):
    """The only index that starts with the shard key can be dropped or hidden, and dropIndexes('*') takes it."""
    def fresh(): x.db.c.drop(); x.cmd("shardCollection", key={"r": 1, "k": 1}); x.db.c.insert_many([{"_id": i, "r": i % 3, "k": i} for i in range(300)]); x.db.c.create_index("k")
    out = {}; names = lambda: sorted(i["name"] for i in x.db.c.list_indexes())
    fresh(); out["dropped by name"] = told(lambda: x.db.command("dropIndexes", "c", index="r_1_k_1")), names()
    fresh(); out["all dropped"] = told(lambda: x.db.command("dropIndexes", "c", index="*")), names()
    out["then a split and a move"] = told(lambda: x.cmd("split", find={"r": 1, "k": 5})), told(lambda: x.cmd("moveChunk", find={"r": 0, "k": 1}, to="eu"))
    fresh(); out["hidden"] = told(lambda: x.db.command("collMod", "c", index={"name": "r_1_k_1", "hidden": True}))
    return out

def time_series_not_sharded(x):
    """A time series cannot be sharded. docs/ do not say so."""
    return told(lambda: x.cmd("shardCollection", key={"m.tenant": 1}, timeseries={"timeField": "at", "metaField": "m"}))

def move_range_moves_a_part(x):
    """moveRange over several chunks answers ok and moves the part in the first chunk. MongoDB refuses."""
    x.cmd("shardCollection", key={"_id": 1}); x.db.c.insert_many([{"_id": i} for i in range(100)]); x.cmd("split", middle={"_id": 10}); x.cmd("split", middle={"_id": 50})
    r = told(lambda: x.cmd("moveRange", min={"_id": 0}, max={"_id": 90}, toShard="eu")); time.sleep(2.5); return {"0 to 90 to eu": r, "documents there": x.c.primary("eu").direct()[x.name].c.count_documents({})}

def stages_do_not_name_the_shard(x):
    """$collStats and $indexStats have no `shard`, so nobody can tell whose numbers they are. $shardedDataDistribution with a $match behind it is refused at a router."""
    x.cmd("shardCollection", key={"_id": "hashed"}); x.db.c.insert_many([{"_id": i} for i in range(300)]); f = lambda p, db=x.db.c: told(lambda: sorted((sorted(d.keys() & {"shard", "host", "ns"}) for d in db.aggregate(p)), key=str))
    return {"$collStats": f([{"$collStats": {"count": {}}}]), "$indexStats": f([{"$indexStats": {}}]), "$shardedDataDistribution": told(lambda: len(list(x.a.aggregate([{"$shardedDataDistribution": {}}, {"$match": {"ns": x.ns}}])))), "and alone": told(lambda: any(d["ns"] == x.ns for d in x.a.aggregate([{"$shardedDataDistribution": {}}])))}

def reshard_options(x):
    """reshardCollection knows neither `zones` nor `shardDistribution`."""
    x.cmd("shardCollection", key={"k": 1}); x.db.c.insert_many([{"_id": i, "k": i, "z": i * 3} for i in range(2000)])
    return {"shardDistribution": told(lambda: x.cmd("reshardCollection", key={"k": 1}, forceRedistribution=True, shardDistribution=[{"shard": "ap", "min": {"k": MIN}, "max": {"k": 30}}, {"shard": "us", "min": {"k": 30}, "max": {"k": MAX}}])),
            "zones": told(lambda: x.cmd("reshardCollection", key={"z": 1}, numInitialChunks=2, zones=[{"min": {"z": MIN}, "max": {"z": 50}, "zone": "EU"}, {"min": {"z": 50}, "max": {"z": MAX}, "zone": "AP"}]))}

def refused_reshard_leaves_an_index(x):
    """A reshardCollection that is refused leaves the index it made for the new key."""
    x.db.c.insert_many([{"_id": i, "k": i, "l": [i, 1]} for i in range(500)]); x.db.c.create_index("k"); x.cmd("shardCollection", key={"k": 1})
    r = told(lambda: x.cmd("reshardCollection", key={"l": 1}, numInitialChunks=2)); return {"refused": r.startswith("error"), "indexes": sorted(i["name"] for i in x.db.c.list_indexes())}

def moved_collection_cannot_be_sharded(x):
    """An unsharded collection that moveCollection has moved cannot be sharded any more."""
    x.db.c.insert_many([{"_id": i, "k": i} for i in range(50)]); x.db.c.create_index("k"); x.cmd("moveCollection", toShard="eu"); return told(lambda: x.cmd("shardCollection", key={"k": 1}))

def split_again(x):
    """A split at a point where chunks already meet is an error (code 2). MongoDB says ok, so a script that prepares a cluster can run twice."""
    x.cmd("shardCollection", key={"_id": 1}); x.cmd("split", middle={"_id": 10}); return told(lambda: x.cmd("split", middle={"_id": 10}))[:7]

def wrong_options_accepted(x):
    """Options that MongoDB refuses are taken, and do nothing or something else."""
    out = {}; n = [0]
    def sh(what, key, **kw): n[0] += 1; out[what] = told(lambda: x.a.command("shardCollection", f"{x.name}.s{n[0]}", key=key, **kw))[:14]
    sh("presplitHashedZones without zones", {"k": "hashed"}, presplitHashedZones=True); sh("a collation other than simple", {"k": 1}, collation={"locale": "en"}); sh("implicitlyCreateIndex: false without an index", {"k": 1}, implicitlyCreateIndex=False)
    x.cmd("shardCollection", key={"k": 1}); out["split with find and middle"] = told(lambda: x.cmd("split", find={"k": 1}, middle={"k": 2}))[:5]; out["split at a list"] = told(lambda: x.cmd("split", middle={"k": [1]}))[:5]
    c = x.A.config; m = list(c.chunks.find({"uuid": c.collections.find_one({"_id": x.ns})["uuid"]}).sort("min", 1))[0]; out["moveChunk with find and bounds"] = told(lambda: x.cmd("moveChunk", find={"k": 1}, bounds=[m["min"], m["max"]], to="eu"))[:8]
    out["reshardCollection with a collation"] = told(lambda: x.cmd("reshardCollection", key={"_id": 1}, numInitialChunks=1, collation={"locale": "en"}))[:7]; return out

def duplicate_without_key_pattern(x):
    """The error for a change of the shard key onto an _id that the other shard has lacks keyPattern and keyValue."""
    x.cmd("shardCollection", key={"r": 1}); x.cmd("split", middle={"r": 5}); x.cmd("moveChunk", find={"r": 7}, to="eu"); x.db.c.insert_many([{"_id": 1, "r": 1}]); x.db.c.insert_one({"_id": 1, "r": 7})
    try: x.db.c.update_one({"_id": 1, "r": 1}, {"$set": {"r": 8}})
    except PyMongoError as e: return {k: e.details.get(k) for k in ("code", "keyPattern", "keyValue")}

ALL = [shard_key_change_hangs, router_says_not_primary, reshard_drops_zones, zones_not_used_for_first_chunks, index_of_the_shard_key_dropped, time_series_not_sharded, move_range_moves_a_part, stages_do_not_name_the_shard, reshard_options, refused_reshard_leaves_an_index, moved_collection_cannot_be_sharded, split_again, wrong_options_accepted, duplicate_without_key_pattern]
if __name__ == "__main__":
    todo = [f for f in ALL if not sys.argv[1:] or f.__name__ in sys.argv[1:]]; bad = 0
    for members in (1, 3):
        part = [f for f in todo if (f is router_says_not_primary) == (members == 3)]
        if not part: continue
        up = servers.both(members=members)
        for f in part:
            got, name = {}, f.__name__[:30]
            def one(d): got[d] = f(X(up[d], name))
            T = [threading.Thread(target=one, args=(d,)) for d in up]; [t.start() for t in T]; [t.join() for t in T]
            differ = repr(got.get("kalki")) != repr(got.get("mongo")); bad += differ
            print(f"\n{'DIFFERS' if differ else 'the same'}  {f.__name__}: {f.__doc__}\n      KalkiDB {got.get('kalki')}\n      MongoDB {got.get('mongo')}", flush=True)
        for c in up.values(): c.stop()
    print(f"\n{bad} of {len(todo)} differ"); sys.exit(bad > 0)
