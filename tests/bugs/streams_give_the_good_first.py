"""A change stream gives the events in front of one that can't be given, and then says what is wrong. What a user may not read isn't in it."""
from lab import *
from door_lab import check, done

s = Server("--replSet", "rs0")
initiate([s])
start = s.c.admin.command("ping")["operationTime"] if "operationTime" in s.c.admin.command("ping") else s.run({"hello": 1})["operationTime"]


def read(ns, stages=(), size=1, **how):
    """The events from the start on, and the error after them."""
    got, cmd = [], {"aggregate": ns, "pipeline": [{"$changeStream": {"startAtOperationTime": start, **how}}, *stages], "cursor": {"batchSize": size}}
    w = Wire(s.port)
    r = w.run(cmd, "t")
    while r.get("ok") == 1:
        b = r["cursor"].get("firstBatch", r["cursor"].get("nextBatch"))
        got += b
        if not b and "nextBatch" in r["cursor"]:
            return got, None
        r = w.run({"getMore": r["cursor"]["id"], "collection": ns, "batchSize": size, "maxTimeMS": 300}, "t")
    return got, r.get("code")


t = s.c.t
t.create_collection("c", changeStreamPreAndPostImages={"enabled": True})
t.c.insert_many([{"_id": i, "n": i + 1} for i in range(6)])
for i in range(5):
    t.c.update_one({"_id": i}, {"$set": {"v": 1}})
t.command("collMod", "c", changeStreamPreAndPostImages={"enabled": False})
t.c.update_one({"_id": 5}, {"$set": {"v": 1}})
t.d.insert_many([{"_id": i, "n": 5 - i} for i in range(8)])
for size in (1, 100):
    got, code = read("c", size=size, fullDocumentBeforeChange="required")
    n = sum(e["operationType"] == "update" for e in got)
    check((n, code) == (5, 47), f"batches of {size}: {n} changes with their image, then error {code}")
    got, code = read("d", [{"$project": {"q": {"$divide": [10, "$fullDocument.n"]}}}], size)
    check((len(got), code) == (5, 2), f"batches of {size}: {len(got)} events, then error {code} of a stage")

# the server's own collections in a database are a right of their own
s.stop()
key = servers.folder() + "/key"
open(key, "w").write("k" * 64)
os.chmod(key, 0o600)
a = Server("--replSet", "rs0", "--keyFile", key)
a.run({"replSetInitiate": {"_id": "rs0", "members": [{"_id": 0, "host": f"127.0.0.1:{a.port}"}]}})
until(lambda: primary(a), 20) or setup("no primary")
a.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
con = lambda u: pymongo.MongoClient("127.0.0.1", a.port, directConnection=True, username=u, password="pw")
boss = con("boss")
for name, more in (("some", []), ("all", [{"resource": {"db": "t", "collection": "system.js"}, "actions": ["find", "changeStream"]}])):
    boss.admin.command("createRole", name, roles=[], privileges=[{"resource": {"db": "t", "collection": ""}, "actions": ["find", "changeStream"]}, *more])
    boss.admin.command("createUser", "u" + name, pwd="pw", roles=[name])
opens = lambda u, **how: attempt(lambda: con(u).t.command("aggregate", 1, pipeline=[{"$changeStream": how}], cursor={})["ok"])
check(opens("usome") == 1, "a user who may read a database follows it")
check("13" in str(opens("usome", showSystemEvents=True)), "but not the server's own collections in it")
check(opens("uall", showSystemEvents=True) == 1, "who may read those follows them too")
done()
