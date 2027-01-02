"""An order between the servers of a cluster that was long on its way changes nothing once what it belonged to is over: no chunk is fetched again, no writes are let through, no collection is replaced."""
from lab import *
from door_lab import check, done

with Cluster(2) as c:
    A = c.r.admin
    A.command("balancerStop", 1)
    A.command("enableSharding", "t", primaryShard="s0")
    x = c.r.t.get_collection("x", write_concern=pymongo.WriteConcern("majority"))
    x.insert_many([{"_id": i, "k": i, "v": "old"} for i in range(400)])
    A.command("shardCollection", "t.x", key={"k": 1} if x.create_index("k") else {})
    A.command("split", "t.x", middle={"k": 200})
    id_of = lambda s, n: next(e["info"]["uuid"] for e in c.shards[s][n[0]].list_collections(filter={"name": n[1]}))
    take = {"_take": "t.x", "id": "7-late-1", "op": "late", "from": "s0", "uuid": id_of(0, "tx"), "_range": {"key": {"k": 1}, "min": {"k": 200}, "max": {"k": bson.MaxKey()}},
            "shards": [{"_id": f"s{i}", "host": f"s{i}/127.0.0.1:{c.servers[f's{i}'].port}"} for i in range(2)]}
    A.command("moveChunk", "t.x", find={"k": 300}, to="s1")
    x.update_many({"k": {"$gte": 200}}, {"$set": {"v": "new"}})
    x.insert_many([{"_id": i, "k": i, "v": "new"} for i in range(1000, 1100)])
    whole = lambda: (x.count_documents({}), x.count_documents({"v": "new"}))
    was = whole()
    print("an order to fetch:", str(c.servers["s1"].run(take))[:200])
    time.sleep(3)
    check(whole() == was == (500, 300), f"a late order to fetch a chunk takes nothing away: {was}, {whole()}")

    # writes that a change holds back are let go by nobody else
    r = c.servers["s1"].run({"_block": "t.x", "id": "late", "tell": {"id": "late"}})
    print("an order about writes:", str(r)[:200])
    check(r.get("ok") != 1, "a late word about who may write is refused")

    # a rename to another database that comes late
    a, b = c.r.a, c.r.b
    A.command("enableSharding", "a", primaryShard="s0")
    A.command("enableSharding", "b", primaryShard="s0")
    a.y.insert_one({"_id": 1})
    b.y.insert_many([{"_id": i} for i in range(50)])
    order = {"renameCollection": "a.y", "to": "b.y", "dropTarget": id_of(0, "by"), "collectionUUID": id_of(0, "ay"), "_op": "late"}
    r = c.servers["s0"].run(order)
    print("an order to rename:", str(r)[:200])
    check(r.get("ok") != 1 and b.y.count_documents({}) == 50 and a.y.count_documents({}) == 1, "a late rename replaces nothing")
done()
