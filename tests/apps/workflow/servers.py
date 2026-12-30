"""Starts, kills and freezes servers of either database: one member, a set of three, or a sharded cluster of two shards."""
import atexit, os, shutil, signal, socket, subprocess, time
import pymongo

KEEP = []                                                       # not empty: the servers go on when the program ends

class Server:
    def __init__(self, db, bins, dir, port, args):
        self.db, self.port, self.dir, self.p, self.starts = db, port, dir, None, 0
        os.makedirs(dir, exist_ok=True)
        self.router = "--configdb" in args
        exe = bins["router"] if self.router and db == "mongo" else bins[db]
        self.cmd = [exe, "--port", str(port), "--bind_ip", "127.0.0.1", *args]
        if not self.router: self.cmd += ["--dbpath", f"{dir}/data"]; os.makedirs(f"{dir}/data", exist_ok=True)
        if db == "kalki": self.cmd += ["--dashboard", "off"]
        elif not self.router: self.cmd += ["--wiredTigerCacheSizeGB", "0.7"]
        self.start()
    def start(self):
        self.starts += 1
        self.out = open(f"{self.dir}/out.{self.starts}", "w")
        self.p = subprocess.Popen(self.cmd, stdout=self.out, stderr=subprocess.STDOUT, cwd=self.dir)
        atexit.register(lambda p=self.p: KEEP or p.kill())
        for _ in range(1200):
            if self.p.poll() is not None: raise RuntimeError(f"{self.dir} ended with {self.p.returncode}: {open(self.out.name).read()[-800:]}")
            try: socket.create_connection(("127.0.0.1", self.port), 1).close(); return
            except OSError: time.sleep(0.05)
        raise RuntimeError("does not listen")
    def signal(self, s): self.p.send_signal(s)
    def kill(self):
        self.p.kill(); self.p.wait()
    def direct(self, **kw): return pymongo.MongoClient("127.0.0.1", self.port, directConnection=True, serverSelectionTimeoutMS=5000, **kw)

class Proxy:
    """proxy/main.go before every server: clients and other members come through it, at the server's port + 50."""
    def __init__(self, exe, ports):
        self.p = subprocess.Popen([exe, *(f"{x + 50}:{x}" for x in ports)], stdin=subprocess.PIPE, text=True); atexit.register(self.p.kill); time.sleep(0.3)
    def tell(self, what, server, n=0): self.p.stdin.write(f"{what} {server.port + 50} {n}\n"); self.p.stdin.flush()

def initiate(name, servers, config=False, far=0):
    c = servers[0].direct()
    conf = {"_id": name, "members": [{"_id": i, "host": f"127.0.0.1:{s.port + far}"} for i, s in enumerate(servers)], "settings": {"electionTimeoutMillis": 2000, "heartbeatIntervalMillis": 500}}
    if config: conf["configsvr"] = True
    c.admin.command("replSetInitiate", conf)
    for _ in range(300):
        for s in servers:
            try:
                if s.direct().admin.command("hello").get("isWritablePrimary"): return
            except pymongo.errors.PyMongoError: pass            # a new member starts itself again after its first copy
        time.sleep(0.1)
    raise RuntimeError("no primary")

class Cluster:
    def __init__(self, db, topo, dir, port, bins, proxy=None):
        shutil.rmtree(dir, ignore_errors=True)
        self.topo, self.routers, self.proxy = topo, [], None
        P = ["--setParameter", "transactionLifetimeLimitSeconds=30"]
        if topo in ("single", "set"):
            self.data = [Server(db, bins, f"{dir}/m{i}", port + i, ["--replSet", "rs", *P]) for i in range(1 if topo == "single" else 3)]
            far = 50 if proxy else 0
            if proxy: self.proxy = Proxy(proxy, [s.port for s in self.data])
            initiate("rs", self.data, far=far)
            self.uri = "mongodb://" + ",".join(f"127.0.0.1:{s.port + far}" for s in self.data) + "/?replicaSet=rs"
        else:
            self.config = Server(db, bins, f"{dir}/c", port, ["--configsvr", "--replSet", "conf"])
            initiate("conf", [self.config], True)
            self.data = []
            for k in "ab":
                s = Server(db, bins, f"{dir}/{k}", port + 1 + len(self.data), ["--shardsvr", "--replSet", k, *P])
                initiate(k, [s]); self.data.append(s)
            self.routers = [Server(db, bins, f"{dir}/r{i}", port + 5 + i, ["--configdb", f"conf/127.0.0.1:{port}"]) for i in range(2)]
            self.uri = "mongodb://" + ",".join(f"127.0.0.1:{s.port}" for s in self.routers) + "/"
            c = pymongo.MongoClient(self.uri)
            for k, s in zip("ab", self.data): c.admin.command("addShard", f"{k}/127.0.0.1:{s.port}")
    def primary(self):
        for s in self.data:
            try:
                if s.p.poll() is None and s.direct(socketTimeoutMS=1000).admin.command("hello").get("isWritablePrimary"): return s
            except pymongo.errors.PyMongoError: pass
    def all(self): return self.data + self.routers + ([self.config] if self.topo == "shards" else [])
    def stop(self):
        for s in self.all():
            if s.p.poll() is None: s.kill()
        if self.proxy: self.proxy.p.kill()
