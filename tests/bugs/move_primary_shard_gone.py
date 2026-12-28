"""A movePrimary that gives up because the new shard is gone lets go of the database soon, not after 40 s for each collection."""
from lab import *

with Cluster(shards=2) as c:
    c.r.admin.command("enableSharding", "d", primaryShard="s0")
    for k in range(4):
        c.r.d[f"c{k}"].insert_many([{"_id": i, "t": "x" * 500} for i in range(8000)])
    out = []
    t = threading.Thread(target=lambda: out.append(attempt(c.r.admin.command, "movePrimary", "d", to="s1", maxTimeMS=2000)))
    t.start()
    until(lambda: c.shards[1].d.list_collection_names())
    c.servers["s1"].kill()
    t.join()
    print("movePrimary:", out[0][:100])
    if out[0].startswith("{"):
        setup("the move was over before the shard went")
    begun = time.time()

    def held():
        return [o for o in c.config.admin.command("currentOp", 1)["inprog"] if "movePrimary" in str(o.get("command", ""))[:300]]

    while held() and time.time() - begun < 60:
        time.sleep(.2)
    took = time.time() - begun
    c.r.d.c0.insert_one({"_id": -1})
    verdict(took > 25, f"it went on for {took:.0f} s after its client had the error")
