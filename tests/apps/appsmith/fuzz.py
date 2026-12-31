"""usage: fuzz.py <mongodb port> <kalkidb port> [<seconds>] [<seed>]   Random finds, counts, updates and reports of the shape that Appsmith gives them: $and in $and, "not deleted",
"has a role that may", dotted fields, case-insensitive names, with Appsmith's own kind of overlapping indexes. Compares the answers and what is stored, and lists reads that look at many more documents on KalkiDB."""
import collections, datetime, json, random, re, sys, time
import bson, pymongo
from pymongo import ReturnDocument

ports, secs, seed = sys.argv[1:3], float((sys.argv + [0, 0, 0, 40])[3] or 40) if len(sys.argv) > 3 else 40, int(sys.argv[4]) if len(sys.argv) > 4 else 1
D = [pymongo.MongoClient("127.0.0.1", int(p), directConnection=True).appsmith_fuzz for p in ports]
r = random.Random(seed)
T = datetime.datetime(2026, 1, 1)
oid = lambda n: bson.ObjectId(f"{0x65000000 + n:08x}{n:016x}")  # noqa: E731
APPS, PAGES, ROLES = [str(oid(i)) for i in range(150)], [str(oid(1000 + i)) for i in range(400)], [str(oid(5000 + i)) for i in range(60)]
N = 6000


def doc(i):
    app = r.choice(APPS[:10] if r.random() < 0.4 else APPS)
    side = lambda: {"name": r.choice(["getUsers", "Api", "myFun", "Query", "übung", "a.b(c)"]) + str(r.randrange(60)), "pageId": r.choice(PAGES), "datasource": {"_id": r.choice(APPS), "name": "ds"} if r.random() < 0.6 else {"name": "UNUSED"},  # noqa: E731
                    **({"collectionId": r.choice(PAGES)} if r.random() < 0.3 else {}), **({"deletedAt": T} if r.random() < 0.05 else {"deletedAt": None} if r.random() < 0.1 else {}), "tags": r.sample(["a", "b", "c", "d"], r.randrange(4)), "body": "x" * r.choice([10, 10, 3000])}
    d = {"_id": oid(100000 + i), "applicationId": app, "pluginType": r.choice(["JS", "DB", "API", "API", "SAAS"]), "unpublishedAction": side(), "updatedAt": T + datetime.timedelta(seconds=r.randrange(5000)), "n": r.choice([1, 2.5, bson.Int64(7), None, "7"])}
    if r.random() < 0.5:
        d["publishedAction"] = side()
    if r.random() < 0.8:
        d["deleted"] = r.random() < 0.15
    if r.random() < 0.3:
        d["deletedAt"] = r.choice([None, T])
    if r.random() < 0.9:
        d["policyMap"] = {p: {"permission": p, "permissionGroups": r.sample(ROLES, r.randrange(4))} for p in ("read:actions", "manage:actions") if r.random() < 0.95}
    return d


KEYS = [["applicationId"], ["deleted"], ["unpublishedAction.pageId", "deleted"], ["publishedAction.pageId", "deleted"], ["applicationId", "pluginType", "deletedAt"], ["unpublishedAction.datasource._id", "deleted", "deletedAt"], ["publishedAction.datasource._id", "deleted", "deletedAt"],
        ["unpublishedAction.collectionId", "deletedAt"], ["unpublishedAction.name", "deleted", "deletedAt"], ["policyMap.read:actions.permissionGroups", "deleted", "deletedAt"], ["unpublishedAction.datasource._id", "pluginType", "deletedAt", "deleted", "unpublishedAction.deletedAt"]]
A = lambda *v: {"$and": list(v)}  # noqa: E731
live = lambda: A(A(A({"$or": [A({"deleted": {"$exists": False}}), A({"deleted": False})]}), A({"deletedAt": None})))  # noqa: E731


def atom():
    s = r.choice(["unpublishedAction", "publishedAction"])
    f = r.randrange(14)
    some = lambda v, n=4: r.sample(v, r.randrange(1, n))  # noqa: E731
    return [lambda: {"applicationId": r.choice(APPS)}, lambda: {"applicationId": {"$in": some(APPS)}}, lambda: {f"{s}.pageId": r.choice(PAGES)}, lambda: {f"{s}.pageId": {"$in": some(PAGES, 9)}}, lambda: {f"{s}.datasource._id": r.choice(APPS + [None])},
            lambda: {"pluginType": r.choice(["JS", {"$ne": "JS"}, {"$in": ["DB", "API"]}, {"$nin": ["DB", None]}])}, lambda: {f"{s}.deletedAt": r.choice([None, {"$ne": None}, {"$exists": False}])},
            lambda: {f"{s}.name": {"$regex": r.choice([".*\\QUsers1\\E.*", "^get", "^\\QApi1\\E$", "Ü", "1$", "\\Qa.b(\\E"]), "$options": r.choice(["", "i"])}}, lambda: {f"{s}.collectionId": r.choice([{"$in": some(PAGES)}, None, {"$ne": None}, {"$exists": True}])},
            lambda: {"$or": [atom(), atom()]}, lambda: {f"policyMap.{r.choice(['read', 'manage'])}:actions.permissionGroups": {"$in": some(ROLES)}}, lambda: {f"{s}.tags": r.choice(["a", {"$all": ["a", "b"]}, {"$size": 2}, {"$elemMatch": {"$gt": "b"}}])},
            lambda: {"n": r.choice([1, 7, None, {"$gt": 1}, {"$type": "number"}, "7"])}, lambda: {"updatedAt": {r.choice(["$gt", "$lte"]): T + datetime.timedelta(seconds=r.randrange(5000))}}][f]()


def filt():
    f = [A(*[atom() for _ in range(r.randrange(1, 4))])]
    if r.random() < 0.8:
        f.append(live())
    if r.random() < 0.3:
        f.append({"policyMap.read:actions.permissionGroups": {"$in": r.sample(ROLES, r.randrange(1, 20))}})
    return A(*f)


def tidy(x):
    return bson.encode({"v": x})


def looked(d, f, sort):
    c = d.newAction.find(f)
    s = (c.sort(sort) if sort else c).explain()["executionStats"]
    return s["totalDocsExamined"], s["totalKeysExamined"], s["nReturned"]


docs = [doc(i) for i in range(N)]
for d in D:
    d.newAction.drop(), d.newAction.insert_many(docs)
    for k in KEYS:
        d.newAction.create_index([(x, 1) for x in k])
n, bad, slow, end = collections.Counter(), [], {}, time.time() + secs
while time.time() < end:
    f, k = filt(), r.random()
    sort = r.choice([None, [("updatedAt", -1), ("_id", 1)], [("unpublishedAction.name", 1), ("_id", 1)], [("_id", -1)]])
    if k < 0.6:
        what, lim, pro = "find", r.choice([0, 0, 2, 10]) if sort else 0, r.choice([None, {"unpublishedAction.name": 1}, {"policyMap": 1, "_id": 1}, {"unpublishedAction.body": 0}])
        do = lambda d: sorted(tidy(x) for x in d.newAction.find(f, pro)) if not sort else [tidy(x) for x in d.newAction.find(f, pro).sort(sort).limit(lim)]  # noqa: E731
    elif k < 0.75:
        what, do = "aggregate", lambda d: [tidy(x) for x in d.newAction.aggregate([{"$match": f}, {"$group": {"_id": "$pluginType", "n": {"$sum": 1}, "apps": {"$addToSet": "$applicationId"}}}, {"$set": {"apps": {"$size": "$apps"}}}, {"$sort": {"_id": 1}}])]
    elif k < 0.8:
        what, do = "distinct", lambda d: sorted(map(str, d.newAction.distinct("unpublishedAction.pageId", f)))
    elif k < 0.9:
        what = "update"
        u = r.choice([{"$set": {"deleted": True, "deletedAt": T}}, {"$set": {"unpublishedAction.pageId": r.choice(PAGES), "deleted": False}}, {"$unset": {"unpublishedAction.deletedAt": 1, "deletedAt": 1}}, {"$pull": {"policyMap.read:actions.permissionGroups": r.choice(ROLES)}},
                      {"$addToSet": {"policyMap.read:actions.permissionGroups": {"$each": r.sample(ROLES, 2)}}}, [{"$set": {"publishedAction": "$unpublishedAction"}}], [{"$set": {"policyMap.manage:actions.permissionGroups": {"$setUnion": [{"$ifNull": ["$policyMap.manage:actions.permissionGroups", []]}, [r.choice(ROLES)]]}}}]])
        f = A({"applicationId": r.choice(APPS)}, f)
        do = lambda d: (lambda x: (x.matched_count, x.modified_count))(d.newAction.update_many(f, u))  # noqa: E731
    else:
        what, s2 = "findAndModify", sort or [("_id", 1)]
        do = lambda d: tidy(d.newAction.find_one_and_update(f, {"$set": {"n": 7}, "$inc": {"count": 1}}, sort=s2, return_document=ReturnDocument.AFTER))  # noqa: E731
    got = []
    for d in D:
        try:
            got.append(do(d))
        except pymongo.errors.OperationFailure as e:
            got.append(("error", e.code))
    n[what] += 1
    if got[0] != got[1]:
        bad.append((what, f, sort))
        print("DIFFERENT", what, f, sort, str(got[0])[:300], str(got[1])[:300], sep="\n   ")
    if what == "find" and n[what] % 3 == 0:
        m, o = looked(D[0], f, sort), looked(D[1], f, sort)
        n["looked: mongodb"] += m[0]
        n["looked: kalkidb"] += o[0]
        if o[0] > 3 * m[0] + 100:
            shape = re.sub(r"'[0-9a-f]{24}'|datetime\([^)]*\)", "?", str(f))
            slow.setdefault(o[0] / (m[0] + 1), (m, o, shape, sort))
a, b = ([tidy(x) for x in d.newAction.find().sort("_id", 1)] for d in D)
print(json.dumps(n), f"{len(bad)} different answers; stored data {'the same' if a == b else 'DIFFERS'}")
for k in sorted(slow, reverse=True)[:8]:
    print(f"(documents, keys, results) MongoDB {slow[k][0]}, KalkiDB {slow[k][1]}: {slow[k][2][:700]} {slow[k][3]}")
