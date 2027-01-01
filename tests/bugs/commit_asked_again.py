"""Whoever asks again how a commit over shards ended gets the same answer: after a restart, while it is still going on, and with a token that names another shard."""
from lab import *

bad = []
with Cluster(routers=2) as c:
    a = c.r.admin
    a.command("enableSharding", "app")
    a.command("shardCollection", "app.t", key={"k": 1})
    a.command("split", "app.t", middle={"k": 0})
    a.command("moveChunk", "app.t", find={"k": -1}, to="s0")
    a.command("moveChunk", "app.t", find={"k": 1}, to="s1")
    t = c.r.app.t
    t.insert_many([{"_id": -1, "k": -1, "v": 100}, {"_id": 0, "k": 0, "v": 0}] + [{"_id": i, "k": i, "v": 0} for i in range(1, 20001)])
    c.routers[1].app.t.find_one({"k": 1})
    at = [c.servers[f"router{i}"] for i in range(2)]

    # the first shard that is written to has nothing to change
    with c.r.start_session() as s:
        s.start_transaction()
        t.update_one({"k": -500}, {"$set": {"v": 9}}, session=s)
        t.update_one({"k": 1}, {"$inc": {"v": 1}}, session=s)
        s.commit_transaction()
        c.servers["s0"].kill()
        c.servers["s0"].start()
        until(lambda: primary(c.servers["s0"]), 30)
        again = until(lambda: attempt(s.commit_transaction) or "ok", 5)
    print("after a restart:", again)
    if again != "ok" and "NoSuchTransaction" in again or "251" in again:
        bad.append("after a restart a commit that was confirmed is unknown")

    # one shard, and the other router is asked while it commits
    for n in range(6):
        ids = {"lsid": lsid(), "txnNumber": Int64(1), "autocommit": False}
        r = at[0].run({"update": "t", "updates": [{"q": {"k": {"$gt": 0}}, "u": {"$inc": {"w": 1}}, "multi": True}], **ids, "startTransaction": True}, "app", 60)
        token = r.get("recoveryToken") or {"recoveryShardId": "s1"}
        said = []
        th = threading.Thread(target=lambda: said.append(at[0].run({"commitTransaction": 1, **ids}, "admin", 60)))
        th.start()
        time.sleep(.005 * (n + 1))
        other = at[1].run({"commitTransaction": 1, **ids, "recoveryToken": token}, "admin", 60)
        th.join()
        print("while it goes on:", said[0].get("ok"), other.get("ok"), other.get("codeName"))
        if said[0].get("ok") == 1 and other.get("code") == 251:
            bad.append("while it goes on a commit is said to be unknown")

    # a token that names the wrong shard
    for n in range(8):
        t.update_one({"k": -1}, {"$set": {"v": 100}})
        t.update_one({"k": 1}, {"$set": {"v": 0}})
        ids = {"lsid": lsid(), "txnNumber": Int64(1), "autocommit": False}
        at[0].ok({"update": "t", "updates": [{"q": {"k": -1}, "u": {"$inc": {"v": -100}}}], **ids, "startTransaction": True}, "app")
        at[0].ok({"update": "t", "updates": [{"q": {"k": 1}, "u": {"$inc": {"v": 100}}}], **ids}, "app")
        said = []
        th = threading.Thread(target=lambda: said.append(at[0].run({"commitTransaction": 1, **ids}, "admin", 60)))
        th.start()
        time.sleep(.001 * n)
        other = at[1].run({"commitTransaction": 1, **ids, "recoveryToken": {"recoveryShardId": "s1"}}, "admin", 60)
        th.join()
        now = until(lambda: [t.find_one({"k": k}, max_time_ms=5000)["v"] for k in (-1, 1)], 70)
        print("the wrong shard:", said[0].get("ok"), other.get("ok"), other.get("codeName"), now)
        if now not in ([100, 0], [0, 100]) or said[0].get("ok") == 1 and now != [0, 100]:
            bad.append(f"half of a transaction: {now}")
verdict(bool(bad), "; ".join(bad)[:400] if bad else "the same answer each time", dead_ok=True)
