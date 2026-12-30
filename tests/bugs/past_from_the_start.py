"""Where minSnapshotHistoryWindowInSeconds has been set, a moment ago can be read without a snapshot read before it."""
from lab import *

got = {}
for how in "at the start", "later":
    s = Server("--replSet", "rs0", *(["--setParameter", "minSnapshotHistoryWindowInSeconds=300"] if how == "at the start" else []))
    initiate([s])
    if how == "later":
        s.ok({"setParameter": 1, "minSnapshotHistoryWindowInSeconds": 300})
    db = s.c.t
    db.a.insert_one({"_id": 1, "n": 0})
    time.sleep(2)
    at = db.command({"update": "a", "updates": [{"q": {"_id": 1}, "u": {"$inc": {"n": 1}}}]})["operationTime"]
    time.sleep(1)
    for _ in range(5):
        db.a.update_one({"_id": 1}, {"$inc": {"n": 1}})
    r = attempt(lambda: db.command({"find": "a", "readConcern": {"level": "snapshot", "atClusterTime": at}})["cursor"]["firstBatch"])
    got[how] = r
    s.kill()
verdict(any(r != [{"_id": 1, "n": 1}] for r in got.values()), f"{got}")
