"""Commits over two shards are on both or on none, also when the primary of one freezes, another takes its place, and it wakes up and answers what it was asked before. Its answer that it has promised to commit, but not on a majority, counted as a promise."""
from lab import *

MANY, FAR = 24, 10**6


class Quick(Cluster):
    """The second shard has three members, which soon elect another primary."""

    def _set(self, name, role):
        if name != "s1":
            return super()._set(name, role)
        self.asleep = [Server(role, "--replSet", name) for _ in range(3)]
        initiate(self.asleep, name, settings={"heartbeatIntervalMillis": 500, "electionTimeoutMillis": 2000})
        for i, s in enumerate(self.asleep):
            s.name = f"{name}-{i}"
            self.servers[s.name] = s
        return self.asleep[0]


with Quick() as k:
    a, t = k.r.admin, k.r.app.t
    a.command("enableSharding", "app", primaryShard="s0")
    a.command("shardCollection", "app.t", key={"_id": 1})
    a.command("split", "app.t", middle={"_id": FAR})
    a.command("moveChunk", "app.t", find={"_id": FAR}, to="s1")
    stop, safe, next_id, lock = [], [], [0], threading.Lock()

    def work():
        c = pymongo.MongoClient("127.0.0.1", k.servers["router0"].port, directConnection=True).get_database("app", write_concern=pymongo.WriteConcern("majority"))
        while not stop:
            with lock:
                n = next_id[0] = next_id[0] + 1

            def both(s):
                # the one that is written first is in charge, and the other one freezes
                c.t.insert_one({"_id": n}, session=s)
                c.t.insert_one({"_id": FAR + n}, session=s)
            with c.client.start_session() as s:
                if not isinstance(attempt(lambda: s.with_transaction(both)), str):
                    safe.append(n)

    all = [threading.Thread(target=work) for _ in range(MANY)]
    [x.start() for x in all]
    for _ in range(10):
        time.sleep(.5)
        old = until(lambda: next((m for m in k.asleep if primary(m)), None), 30)
        if not old:
            setup("no primary")
        old.p.send_signal(signal.SIGSTOP)
        new = until(lambda: any(primary(m) for m in k.asleep if m is not old), 30)
        time.sleep(.5)
        old.p.send_signal(signal.SIGCONT)
        if not new:
            setup("no new primary")
    time.sleep(.5)
    stop.append(1)
    [x.join() for x in all]

    def look():
        """What is on one shard only, and what was confirmed and is not on both. Nothing, at the latest when all shards know what was decided."""
        have = {d["_id"] for d in t.find({}, max_time_ms=5000)}
        return [n for n in range(1, next_id[0] + 1) if (n in have) != (FAR + n in have) or n in safe and n not in have]

    until(lambda: not look(), 15)
    bad = until(lambda: (look(),), 30)
    if not bad or len(safe) < 100:
        setup(f"{len(safe)} commits, and what is there: {bad}")
verdict(bool(bad[0]), f"{len(bad[0])} of {len(safe)} confirmed transactions are not on both shards: {bad[0][:5]}")
