"""What is written to a new collection while movePrimary copies must still be there afterwards."""
import sys, threading, time
from _cluster import Cluster, attempt
with Cluster(sys.argv[1]) as c:
    adm = c.r.admin
    adm.command("enableSharding", "d", primaryShard="s0")
    for i in range(20):
        c.r.d.big.insert_many([{"_id": i * 1000 + j, "t": "x" * 500} for j in range(1000)])
    out = []
    t = threading.Thread(target=lambda: out.append(attempt(adm.command, "movePrimary", "d", to="s1")))
    t.start()
    ok = []
    while t.is_alive() and len(ok) < 200:
        n = f"new{len(ok)}"
        r = attempt(c.r.d[n].insert_one, {"_id": 1})
        if isinstance(r, str):
            print("refused:", r)
            time.sleep(.05)
            continue
        ok.append(n)
        time.sleep(.02)
    t.join()
    print("movePrimary:", out[0].get("ok") if isinstance(out[0], dict) else out[0], "- primary now:", c.config.config.databases.find_one({"_id": "d"})["primary"])
    gone = [n for n in ok if c.r.d[n].count_documents({}) != 1]
    left = [n for n in c.shards[0].d.list_collection_names() if n in gone]
    print(f"acknowledged inserts into new collections: {len(ok)}; not to be seen afterwards: {len(gone)}; still on the old shard: {len(left)}; big: {c.r.d.big.count_documents({})}")
print("BUG" if gone else "fixed")
sys.exit(bool(gone))
