"""A commit over two shards is not confirmed while one of them can't make its part safe, and what the client is told is what holds in the end."""
from lab import *


class Wide(Cluster):
    """The second shard has three members."""

    def _set(self, name, role):
        if name != "s1":
            return super()._set(name, role)
        self.members = [Server(role, "--replSet", name) for _ in range(3)]
        initiate(self.members, name, settings={"electionTimeoutMillis": 8000})
        for i, s in enumerate(self.members):
            s.name = self.servers[name if i == 0 else f"{name}-{i}"] = s
            s.name = f"{name}-{i}"
        return self.members[0]


with Wide() as c:
    a = c.r.admin
    a.command("enableSharding", "app")
    a.command("shardCollection", "app.t", key={"k": 1})
    a.command("split", "app.t", middle={"k": 0})
    a.command("moveChunk", "app.t", find={"k": -1}, to="s0")
    a.command("moveChunk", "app.t", find={"k": 1}, to="s1")
    t = c.r.app.t
    t.insert_many([{"_id": 1, "k": -1, "v": 0}, {"_id": 2, "k": 1, "v": 0}])
    first, *others = c.members
    until(lambda: all(s.c.app.t.with_options(read_preference=pymongo.ReadPreference.SECONDARY_PREFERRED).find_one({"_id": 2}) for s in others), 20)
    with c.r.start_session() as s:
        s.start_transaction()
        t.update_one({"k": -1}, {"$set": {"v": 1}}, session=s)
        t.update_one({"k": 1}, {"$set": {"v": 1}}, session=s)
        for m in others:
            m.p.send_signal(signal.SIGSTOP)
        said = attempt(s.commit_transaction)
    print("the commit:", said)
    first.kill()
    for m in others:
        m.p.send_signal(signal.SIGCONT)
    if not until(lambda: any(primary(m) for m in others), 60):
        setup("no new primary")
    first.start()
    look = lambda: [d["v"] for d in t.find({}, max_time_ms=5000).sort("k", 1)]
    now = until(look, 60)
    time.sleep(3)
    now = until(look, 60)
    print("now:", now)
verdict(now not in ([0, 0], [1, 1]) or said is None and now != [1, 1], f"the client was told {said or 'that it is safe'}, and now the documents have {now}", dead_ok=True)
