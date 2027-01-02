"""A copy of a shard's or of the config servers' data that is started, to look at it or by mistake, does not take their place in the cluster: neither one that was made a set of its own by
force nor one that was begun anew, as after a restore, whether the real one is there or not. Members that were all replaced one by one are followed, and addShard takes what is named to it."""
from lab import *
from door_lab import check, done

at = lambda s: f"127.0.0.1:{s.port}"
lead = lambda s: until(lambda: primary(s), 30) or setup("no primary")


def copy(of, *role):
    """A server on a copy of this one's folder."""
    was = of.p is not None
    of.stop()
    new = Server(*role, start=False)
    shutil.rmtree(new.dir)
    shutil.copytree(of.dir, new.dir)
    of.start()
    lead(of)
    return new


def force(s, name):
    s.start()
    c = s.ok({"replSetGetConfig": 1})["config"]
    c["version"] += 1
    c["members"] = [{"_id": 0, "host": at(s)}]
    s.ok({"replSetReconfig": c, "force": True})
    lead(s)


def anew(s, name, **more):
    os.unlink(s.dir + "/replset")   # a restored folder has none
    s.start()
    s.ok({"replSetInitiate": {"_id": name, "members": [{"_id": 0, "host": at(s)}], **more}})
    lead(s)


with Cluster(2) as k:
    config, s0, s1 = (k.servers[x] for x in ("config", "s0", "s1"))
    where = lambda: {d["_id"]: d["host"] for d in k.config.config.shards.find()}
    known = lambda s: s.c.config.shardIdentity.find_one()["config"]
    k.r.t.c.insert_many([{"_id": i} for i in range(50)])
    real, own = where(), known(s0)
    until(lambda: k.config.config.shards.count_documents({"setId": {"$exists": True}}) == 2 and "setId" in s0.c.config.shardIdentity.find_one(), 15)
    check(not any("setId" in d for d in k.r.admin.command("listShards")["shards"]), "listShards shows what it always did")
    shard, role = ("--shardsvr", "--replSet", "s1"), ("--configsvr", "--replSet", "config")
    forced, restored = copy(s1, *shard), copy(s1, *shard)
    force(forced, "s1")
    anew(restored, "s1")
    time.sleep(3)
    check(where() == real, f"copies of a shard change nothing while it is there: {where()}")
    said = restored.log()
    check("addShard" in said and "is not taken for the new address" in said, "the copy says what would make it the shard")
    forced.stop(), restored.stop()
    s1.stop()
    forced.start(), restored.start()
    lead(forced), lead(restored)
    time.sleep(12)
    check(where() == real, f"nor while it is away: {where()}")
    check(restored.log().count("is not taken for the new address") <= 6, "which is not said again and again")
    forced.kill()
    r = k.r.admin.command("addShard", f"s1/{at(restored)}", name="s1")
    check(r["ok"] == 1 and where()["s1"] == f"s1/{at(restored)}", f"whoever runs the cluster can say that it is the shard now: {where()}")
    s1.start()
    lead(s1)
    time.sleep(4)
    check(where()["s1"] == f"s1/{at(restored)}", "the old machine doesn't come back in its place")
    s1.kill()

    # the config servers
    forced, restored = copy(config, *role), copy(config, *role)
    force(forced, "config")
    anew(restored, "config", configsvr=True)
    time.sleep(3)
    check(known(s0) == own, f"copies of the config servers change nothing at the shards: {known(s0)}")
    config.stop()
    time.sleep(12)
    check(known(s0) == own, f"nor while those are away: {known(s0)}")
    forced.kill(), restored.kill()
    config.start()
    lead(config)

    # all members of a shard are others by and by, while no config server runs
    time.sleep(3)
    config.stop()
    new = Server("--shardsvr", "--replSet", "s0")
    c = s0.ok({"replSetGetConfig": 1})["config"]
    c["version"] += 1
    c["members"].append({"_id": 9, "host": at(new), "priority": 1})
    s0.ok({"replSetReconfig": c})
    until(lambda: new.run({"hello": 1}).get("secondary") and not any(m.get("newlyAdded") for m in s0.ok({"replSetGetConfig": 1})["config"]["members"]) and s0.ok({"replSetGetStatus": 1})["votingMembersCount"] == 2, 40) or setup("no second member")
    time.sleep(1)
    attempt(s0.c.admin.command, {"replSetStepDown": 60, "secondaryCatchUpPeriodSecs": 20})
    lead(new)
    c = new.ok({"replSetGetConfig": 1})["config"]
    c["version"] += 1
    c["members"] = [m for m in c["members"] if m["host"] == at(new)]
    new.ok({"replSetReconfig": c})
    s0.kill()
    config.start()
    lead(config)
    check(until(lambda: where()["s0"] == f"s0/{at(new)}", 30), f"a shard whose members were all replaced meanwhile is found: {where()}")
    check(until(lambda: attempt(k.r.t.c.count_documents, {}) == 50, 30), "with its data")
    new.kill()
done()
