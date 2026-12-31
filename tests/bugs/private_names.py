"""Who has no right to a collection gets the same answer whatever it is, also when it is not there: a view, one with a collation of
its own, a time series and so on. A refusal that says more tells what is there, so every command that takes a name is tried."""
from lab import *

key = f"{HOME}/key"
with open(key, "w") as f:
    f.write("abcdef")
os.chmod(key, 0o600)
s = Server("--auth", "--replSet", "rs0", "--keyFile", key)
s.c.admin.command("replSetInitiate", {"_id": "rs0", "members": [{"_id": 0, "host": f"127.0.0.1:{s.port}"}]})
until(lambda: s.c.admin.command("hello")["isWritablePrimary"], 40) or setup("no primary")
s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])


def client(user, db="admin"):
    return pymongo.MongoClient("127.0.0.1", s.port, username=user, password="pw", authSource=db, directConnection=True, retryWrites=False)


boss = client("boss")
d = boss.p
turkish, french = {"locale": "tr"}, {"locale": "fr"}
KINDS = {"plain": {}, "collated": {"collation": turkish}, "capped": {"capped": True, "size": 4096}, "series": {"timeseries": {"timeField": "t"}}, "clustered": {"clusteredIndex": {"key": {"_id": 1}, "unique": True}},
         "ruled": {"validator": {"x": 1}}, "view": {"viewOn": "plain", "pipeline": []}, "viewfr": {"viewOn": "plain", "pipeline": [], "collation": french}, "viewnone": {"viewOn": "nothing", "pipeline": []}}
for n, o in KINDS.items():
    d.create_collection("private" + n, **{**o, **({"viewOn": "private" + o["viewOn"]} if "viewOn" in o else {})})
for i in range(21):
    try:
        d.create_collection(f"privatedeep{i}", viewOn=f"privatedeep{i - 1}" if i else "privateplain", pipeline=[])
    except pymongo.errors.OperationFailure:
        break
d.mine.insert_many([{"x": i} for i in range(5)])
d.command("createRole", "own", privileges=[{"resource": {"db": "p", "collection": "mine"}, "actions": ["find", "insert", "update", "remove", "createIndex", "collMod", "dropCollection", "listIndexes", "renameCollectionSameDB", "createCollection"]},
                                          {"resource": {"db": "p", "collection": "made"}, "actions": ["createCollection", "insert", "find", "dropCollection"]}], roles=[])
d.command("createUser", "u", pwd="pw", roles=["own"])
u = client("u", "p")


def stage(st, n):
    return {"aggregate": "mine", "pipeline": [st], "cursor": {}}


def lookup(n):
    return {"$lookup": {"from": n, "pipeline": [], "as": "y"}}


on = {
    "find": lambda n: {"find": n}, "find sorted": lambda n: {"find": n, "collation": french, "sort": {"x": 1}}, "find hinted": lambda n: {"find": n, "hint": "nope"}, "tailable": lambda n: {"find": n, "tailable": True},
    "oplog": lambda n: {"find": n, "filter": {"$text": {"$search": "x"}}}, "count": lambda n: {"count": n, "collation": french}, "distinct": lambda n: {"distinct": n, "key": "x", "collation": french},
    "aggregate": lambda n: {"aggregate": n, "pipeline": [], "cursor": {}}, "aggregate collated": lambda n: {"aggregate": n, "pipeline": [], "cursor": {}, "collation": french},
    "aggregate hinted": lambda n: {"aggregate": n, "pipeline": [], "cursor": {}, "hint": "nope"}, "aggregate for a uuid": lambda n: {"aggregate": n, "pipeline": [], "cursor": {}, "collectionUUID": bson.Binary(b"0" * 16, 4)},
    "stream": lambda n: {"aggregate": n, "pipeline": [{"$changeStream": {}}], "cursor": {}}, "collStats stage": lambda n: {"aggregate": n, "pipeline": [{"$collStats": {"count": {}}}], "cursor": {}},
    "indexStats": lambda n: {"aggregate": n, "pipeline": [{"$indexStats": {}}], "cursor": {}}, "planCacheStats": lambda n: {"aggregate": n, "pipeline": [{"$planCacheStats": {}}], "cursor": {}},
    "geoNear": lambda n: {"aggregate": n, "pipeline": [{"$geoNear": {"near": [0, 0], "distanceField": "d"}}], "cursor": {}},
    "lookup": lambda n: stage(lookup(n), n), "lookup by field": lambda n: stage({"$lookup": {"from": n, "localField": "x", "foreignField": "x", "as": "y"}}, n),
    "lookup collated": lambda n: {**stage(lookup(n), n), "collation": french}, "lookup in facet": lambda n: stage({"$facet": {"a": [lookup(n)]}}, n), "lookup in lookup": lambda n: stage({"$lookup": {"from": "mine", "pipeline": [lookup(n)], "as": "y"}}, n),
    "graphLookup": lambda n: stage({"$graphLookup": {"from": n, "startWith": "$x", "connectFromField": "x", "connectToField": "x", "as": "y"}}, n),
    "unionWith": lambda n: stage({"$unionWith": n}, n), "unionWith pipeline": lambda n: stage({"$unionWith": {"coll": n, "pipeline": [{"$match": {"x": 1}}]}}, n), "union in union": lambda n: stage({"$unionWith": {"coll": "mine", "pipeline": [{"$unionWith": n}]}}, n),
    "out": lambda n: stage({"$out": n}, n), "out series": lambda n: stage({"$out": {"db": "p", "coll": n, "timeseries": {"timeField": "t"}}}, n), "merge": lambda n: stage({"$merge": n}, n),
    "merge on": lambda n: stage({"$merge": {"into": n, "on": "x"}}, n), "merge with a pipeline": lambda n: stage({"$merge": {"into": n, "whenMatched": [{"$set": {"a": 1}}]}}, n),
    "explain find": lambda n: {"explain": {"find": n, "collation": french}}, "explain aggregate": lambda n: {"explain": {"aggregate": n, "pipeline": [], "cursor": {}, "collation": french}},
    "explain lookup": lambda n: {"explain": stage(lookup(n), n)}, "explain union": lambda n: {"aggregate": "mine", "pipeline": [{"$unionWith": n}], "explain": True}, "explain count": lambda n: {"explain": {"count": n, "collation": french}},
    "explain update": lambda n: {"explain": {"update": n, "updates": [{"q": {}, "u": {"$set": {"a": 1}}}]}}, "explain mapReduce": lambda n: {"explain": {"mapReduce": n, "map": "function(){}", "reduce": "function(){}", "out": {"inline": 1}}},
    "mapReduce": lambda n: {"mapReduce": n, "map": "function(){}", "reduce": "function(){}", "out": {"inline": 1}}, "mapReduce out": lambda n: {"mapReduce": "mine", "map": "function(){}", "reduce": "function(){}", "out": n},
    "mapReduce merge": lambda n: {"mapReduce": "mine", "map": "function(){}", "reduce": "function(){}", "out": {"merge": n}},
    "insert": lambda n: {"insert": n, "documents": [{"x": 1}]}, "update": lambda n: {"update": n, "updates": [{"q": {}, "u": {"$set": {"a": 1}}, "collation": french}]}, "upsert": lambda n: {"update": n, "updates": [{"q": {}, "u": {"$set": {"a": 1}}, "upsert": True}]},
    "delete": lambda n: {"delete": n, "deletes": [{"q": {}, "limit": 0, "hint": "nope"}]}, "findAndModify": lambda n: {"findAndModify": n, "query": {}, "update": {"$set": {"a": 1}}}, "findAndRemove": lambda n: {"findAndModify": n, "query": {}, "remove": True},
    "create": lambda n: {"create": n}, "create other": lambda n: {"create": n, "capped": True, "size": 9999}, "create view on": lambda n: {"create": "made", "viewOn": n, "pipeline": []}, "create view that joins": lambda n: {"create": "made", "viewOn": "mine", "pipeline": [lookup(n)]},
    "create collated view on": lambda n: {"create": "made", "viewOn": n, "pipeline": [], "collation": french}, "collMod to a view": lambda n: {"collMod": "mine", "viewOn": n, "pipeline": []},
    "collMod": lambda n: {"collMod": n, "validator": {}}, "createIndexes": lambda n: {"createIndexes": n, "indexes": [{"key": {"x": 1}, "name": "x_1"}]}, "dropIndexes": lambda n: {"dropIndexes": n, "index": "*"}, "listIndexes": lambda n: {"listIndexes": n},
    "drop": lambda n: {"drop": n}, "validate": lambda n: {"validate": n}, "compact": lambda n: {"compact": n}, "collStats": lambda n: {"collStats": n}, "dataSize": lambda n: {"dataSize": f"p.{n}"}, "reIndex": lambda n: {"reIndex": n},
    "planCacheClear": lambda n: {"planCacheClear": n}, "planCacheClearFilters": lambda n: {"planCacheClearFilters": n}, "planCacheListFilters": lambda n: {"planCacheListFilters": n}, "convertToCapped": lambda n: {"convertToCapped": n, "size": 4096},
    "cloneCollectionAsCapped": lambda n: {"cloneCollectionAsCapped": n, "toCollection": "made", "size": 4096}, "clone to": lambda n: {"cloneCollectionAsCapped": "mine", "toCollection": n, "size": 4096}, "filemd5": lambda n: {"filemd5": 1, "root": n},
    "dbHash": lambda n: {"dbHash": 1, "collections": [n]}, "getMore": lambda n: {"getMore": Int64(77), "collection": n}, "killCursors": lambda n: {"killCursors": n, "cursors": [Int64(77)]},
}
admin = {
    "rename": lambda n: {"renameCollection": f"p.{n}", "to": "p.made"}, "rename to": lambda n: {"renameCollection": "p.mine", "to": f"p.{n}"}, "rename over": lambda n: {"renameCollection": "p.mine", "to": f"p.{n}", "dropTarget": True},
    "bulkWrite": lambda n: {"bulkWrite": 1, "ops": [{"insert": 0, "document": {"x": 1}}], "nsInfo": [{"ns": f"p.{n}"}]}, "bulk update": lambda n: {"bulkWrite": 1, "ops": [{"update": 0, "filter": {}, "updateMods": {"$set": {"a": 1}}}], "nsInfo": [{"ns": f"p.{n}"}]},
    "shardCollection": lambda n: {"shardCollection": f"p.{n}", "key": {"_id": 1}}, "top": lambda n: {"top": 1}, "analyzeShardKey": lambda n: {"analyzeShardKey": f"p.{n}", "key": {"_id": 1}}, "configureQueryAnalyzer": lambda n: {"configureQueryAnalyzer": f"p.{n}", "mode": "off"},
}
DEEP = [f"privatedeep{i}" for i in (18, 19, 20)]


def said(db, cmd, name):
    try:
        r = u[db].command(cmd)
        r = {k: v for k, v in r.items() if k not in ("$clusterTime", "operationTime")}
        code = 0
    except pymongo.errors.OperationFailure as e:
        code, r = e.code, {k: v for k, v in e.details.items() if k not in ("$clusterTime", "operationTime")}
    text = str(r).replace(name, "NAME")
    return code, text


bad = []
for db, all in [("p", on), ("admin", admin)]:
    for what, make in all.items():
        missing = said(db, make("privatenope00"), "privatenope00")
        for n in ["private" + k for k in KINDS] + DEEP:
            got = said(db, make(n), n)
            if got != missing:
                bad.append(f"{what} on {n}: {got[0]} {got[1][:150]}\n   but of a missing one: {missing[0]} {missing[1][:150]}")
print("\n".join(bad))
verdict(bool(bad), f"{len(bad)} answers tell what is there" if bad else f"{len(on) + len(admin)} commands say the same of all")
