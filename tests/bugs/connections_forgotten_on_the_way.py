"""Something between the servers of a cluster forgets the connections that are open, as firewalls do, and nobody is told: new ones work. A router notices by itself, and so does a change stream."""
from lab import *
import lab, select
from door_lab import check, done


class Way:
    """Brings connections to a server."""

    def __init__(self, to):
        self.to, self.open = to, []
        self.l = socket.create_server(("127.0.0.1", 0))
        self.port = self.l.getsockname()[1]
        threading.Thread(target=self.come, daemon=True).start()

    def come(self):
        while True:
            try:
                a = self.l.accept()[0]
                b = socket.create_connection(("127.0.0.1", self.to))
            except OSError:
                a.close()
                continue
            lost = threading.Event()
            self.open.append(lost)
            for x, y in ((a, b), (b, a)):
                x.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                threading.Thread(target=self.bring, args=(x, y, lost), daemon=True).start()

    def bring(self, x, y, lost):
        try:
            while d := x.recv(1 << 16):
                if lost.is_set():
                    while x.recv(1 << 16):   # taken, and never given on
                        pass
                    return
                y.sendall(d)
            if not lost.is_set():
                y.shutdown(socket.SHUT_WR)
        except OSError:
            if not lost.is_set():
                x.close(), y.close()

    def forget(self):
        for o in self.open:
            o.set()
        self.open = []


ways = {}


def initiate(servers, name, **more):
    """One member, which everybody reaches by its way alone."""
    s = servers[0]
    ways[name] = Way(s.port)
    s.ok({"replSetInitiate": {"_id": name, "members": [{"_id": 0, "host": f"127.0.0.1:{ways[name].port}"}], **more}})
    if not until(lambda: primary(s), 40):
        setup("no primary")


lab.initiate = initiate
c = Cluster(shards=2)
c._set("config", "--configsvr")
for s in ("s0", "s1"):
    c._set(s, "--shardsvr")
router = Server("--configdb", f"config/127.0.0.1:{ways['config'].port}")
r = router.client(socketTimeoutMS=60000)
for s in ("s0", "s1"):
    r.admin.command("addShard", f"{s}/127.0.0.1:{ways[s].port}")
r.admin.command("shardCollection", "t.c", key={"_id": "hashed"})
r.t.c.insert_many([{"_id": i} for i in range(100)])
with r.t.c.watch(max_await_time_ms=500) as stream:
    # many connections, which then lie there
    import concurrent.futures as f
    with f.ThreadPoolExecutor(12) as pool:
        list(pool.map(lambda i: list(r.t.c.find({"$where": "sleep(20) || true"}, limit=5)), range(24)))
    while stream.try_next():
        pass
    time.sleep(6)
    for w in ways.values():
        w.forget()
    slow = []
    for i in range(8):
        t = time.monotonic()
        e = attempt(r.t.c.find_one, {"_id": i}, max_time_ms=8000)
        took = time.monotonic() - t
        if isinstance(e, str) or e is None or took > 4:
            slow.append((round(took, 1), str(e)[:80]))
    check(not slow, f"reads go on over new connections: {slow[:3]}")
    said = attempt(r.t.c.insert_many, [{"_id": f"new{i}"} for i in range(20)])
    check(not isinstance(said, str), f"so do writes: {str(said)[:80] if isinstance(said, str) else 'yes'}")
    seen, end = 0, time.monotonic() + (60 if not isinstance(said, str) else 0)
    while seen < 20 and time.monotonic() < end:
        seen += stream.try_next() is not None
    check(seen == 20, f"the change stream goes on: {seen} of 20")
done()
