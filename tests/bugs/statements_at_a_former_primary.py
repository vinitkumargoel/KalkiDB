"""The primary of a shard loses the other members in the middle of transactions over two shards: what waits there for the outcome of one ends soon, so that the client can begin again."""
import signal
from lab import *
from door_lab import check, done

with Cluster(2, 1, 3) as c:
    a, r = c.r.admin, c.r
    a.command("balancerStop")
    a.command("enableSharding", "t", primaryShard="s0")
    a.command("shardCollection", "t.c", key={"k": 1})
    a.command("split", "t.c", middle={"k": 50})
    a.command("moveChunk", "t.c", find={"k": 70}, to="s1")
    r.t.c.insert_many([{"_id": i, "k": i, "n": 0} for i in range(100)])
    s0 = [c.servers[x] for x in ("s0", "s0b", "s0c")]
    over = [False]

    def work(n):
        i = n
        while not over[0]:
            i = (i + 7) % 50
            with r.start_session() as s:
                def both():
                    with s.start_transaction(max_commit_time_ms=5000):
                        r.t.c.update_one({"k": i}, {"$inc": {"n": 1}}, session=s)
                        r.t.c.update_one({"k": 50 + i}, {"$inc": {"n": 1}}, session=s)
                attempt(both)
            time.sleep(.01)
    threads = [threading.Thread(target=work, args=(n,), daemon=True) for n in range(8)]
    [t.start() for t in threads]
    time.sleep(3)
    for x in s0[1:]:
        x.p.send_signal(signal.SIGSTOP)
    down = until(lambda: not primary(s0[0]), 40)
    check(down, "it is no longer primary")
    time.sleep(8)
    ops = s0[0].c.admin.command({"currentOp": 1, "$all": True})["inprog"]
    long = [(o.get("secs_running"), str(o.get("command"))[:120]) for o in ops if o.get("secs_running", 0) > 5 and {"startTransaction", "autocommit"} & set(o.get("command") or {}) and not {"commitTransaction", "coordinateCommitTransaction"} & set(o["command"])]
    check(not long, f"no statement of a transaction waits there: {long[:3]}")
    for x in s0[1:]:
        x.p.send_signal(signal.SIGCONT)
    until(lambda: any(primary(x) for x in s0), 40)
    time.sleep(2)
    over[0] = True
    [t.join(60) for t in threads]
    check(not any(t.is_alive() for t in threads), "all clients go on")
    d = {x["k"]: x["n"] for x in r.t.c.find(max_time_ms=20000)}
    check(all(d[k] == d[k + 50] for k in range(50)) and sum(d.values()) > 20, f"each transaction is there as a whole: {sum(d.values())}")
done()
