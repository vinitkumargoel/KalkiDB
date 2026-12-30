"""usage: replay.py <mongodb port> <kalkidb port> <file> [<other name>]   Repeats each kind of read that Appsmith made on the large database, asked about people who are in it.
<file> comes from ../rocketchat/record.py. Prints the reads whose answers differ and those that take longer, or look at more documents, on KalkiDB."""
import collections, json, sys, time
import bson, pymongo
from bson import json_util

D = [pymongo.MongoClient("127.0.0.1", int(p), directConnection=True).appsmith for p in sys.argv[1:3]]
SRC = D[0]
# one person of the large database, and everything of theirs, to put in the place of recorded ids
app = SRC.application.find().sort("_id", 1).skip(4321).limit(1)[0]
one = {"applicationId": str(app["_id"]), "workspaceId": app["workspaceId"]}
page = SRC.newPage.find_one({"applicationId": one["applicationId"]})
act = SRC.newAction.find_one({"applicationId": one["applicationId"], "unpublishedAction.collectionId": {"$ne": None}}) or SRC.newAction.find_one({"applicationId": one["applicationId"]})
col = SRC.actionCollection.find_one({"applicationId": one["applicationId"]})
ds = SRC.datasource.find_one({"workspaceId": one["workspaceId"]})
groups = list(SRC.permissionGroup.find({"defaultDomainId": one["workspaceId"]}))
user = SRC.user.find_one({"_id": bson.ObjectId(next(g for g in groups if g["assignedToUserIds"])["assignedToUserIds"][0])})
gids = [str(g["_id"]) for g in SRC.permissionGroup.find({"assignedToUserIds": str(user["_id"])})]
IDS = {"application": app, "newPage": page, "newAction": act, "actionCollection": col, "datasource": ds, "user": user, "permissionGroup": groups[0], "workspace": {"_id": bson.ObjectId(one["workspaceId"])}, "datasourceStorage": SRC.datasourceStorage.find_one({"datasourceId": str(ds["_id"])})}


def hexid(s):
    return isinstance(s, str) and len(s) == 24 and bson.ObjectId.is_valid(s)


def sub(v, key, coll):
    k = key.split(".")[-1]
    if isinstance(v, dict):
        return {a: sub(b, key if a.startswith("$") else (key + "." + a).strip("."), coll) for a, b in v.items()}
    if isinstance(v, list):
        if "permissionGroups" in key and v and hexid(v[0]):
            return gids
        return [sub(x, key, coll) for x in v]
    if isinstance(v, bson.ObjectId) and k == "_id" and coll in IDS:
        return IDS[coll]["_id"]
    if hexid(v):
        new = {"applicationId": one["applicationId"], "workspaceId": one["workspaceId"], "pageId": str(page["_id"]), "collectionId": str(col["_id"]) if col else v, "userId": str(user["_id"]), "assignedToUserIds": str(user["_id"]),
               "datasourceId": str(ds["_id"]), "baseId": str(IDS[coll]["_id"]) if coll in IDS else v, "defaultDomainId": one["workspaceId"], "defaultApplicationId": one["applicationId"], "defaultArtifactId": one["applicationId"]}.get(k)
        if key.endswith("datasource._id"):
            new = str(ds["_id"])
        return new or v
    if k == "email" and isinstance(v, str) and "@" in v:
        return user["email"]
    return v


def norm(v):
    if isinstance(v, dict):
        return {k: norm(x) for k, x in v.items()}
    if isinstance(v, list):
        return [norm(x) for x in v]
    return int(v) if isinstance(v, float) and v == v and abs(v) < 1e15 and v == int(v) else v


def run(d, c):
    t = time.perf_counter()
    try:
        r = d.command(c, maxTimeMS=20000)
        if "cursor" in r:
            x = r["cursor"]["firstBatch"]
            if r["cursor"]["id"]:
                d.command("killCursors", c[next(iter(c))], cursors=[r["cursor"]["id"]])
        else:
            x = [{k: r.get(k) for k in ("n", "values") if k in r}]
    except pymongo.errors.PyMongoError as e:
        x = [{"error": getattr(e, "code", None) or str(e)[:200]}]
    return x, 1000 * (time.perf_counter() - t)


def looked(d, c):
    e = d.command("explain", {k: v for k, v in c.items() if k not in ("lsid",)}, verbosity="executionStats")
    s = json.dumps(e, default=str)
    total = lambda f: max([int(x) for x in __import__("re").findall(rf'"{f}": (\d+)', s)] or [0])  # noqa: E731
    return total("totalDocsExamined"), total("totalKeysExamined"), sorted(set(__import__("re").findall(r'"indexName": "([^"]*)"', s.split('"rejectedPlans"')[0])))


rows, n, seen = [], collections.Counter(), set()
for line in open(sys.argv[3]):
    c = json_util.loads(line, json_options=json_util.JSONOptions(tz_aware=False))
    c = sub(c, "", c[next(iter(c))])
    s = json_util.dumps(c)
    if s in seen or c[next(iter(c))] == 1:
        continue
    seen.add(s)
    got, ms = [], []
    for d in D:
        runs = [run(d, c) for _ in range(5)]
        got.append(norm(runs[0][0])), ms.append(min(r[1] for r in runs))
    a, b = got
    key = lambda x: sorted(json_util.dumps(i, sort_keys=True) for i in x)  # noqa: E731
    verdict = "same" if a == b else "other order" if key(a) == key(b) else "DIFFERENT"
    n[verdict] += 1
    rows.append((verdict, *ms, len(a), len(b), s, c))
print(dict(n), f"in all: MongoDB {sum(r[1] for r in rows):.0f} ms, KalkiDB {sum(r[2] for r in rows):.0f} ms")
for r in rows:
    m, k = (looked(d, r[6]) for d in D)
    if r[0] == "DIFFERENT" or k[0] > 2 * m[0] + 50 or k[1] > 2 * m[1] + 200 or r[2] > 1.5 * r[1] + 0.5:
        print(f"{r[0]}: MongoDB {r[1]:.1f} ms, KalkiDB {r[2]:.1f} ms; {r[3]} and {r[4]} documents; (documents, keys, indexes) MongoDB {m}, KalkiDB {k}\n   {r[5][:900]}")
