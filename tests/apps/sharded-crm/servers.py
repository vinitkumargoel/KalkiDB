"""A sharded cluster of either database: three shards in three regions, one config server, two routers.

python3 servers.py            starts both, on ports 27400 and up (KalkiDB) and 27500 and up (MongoDB), until Ctrl-C. --members 3 for shards of three.
"""
import argparse, atexit, os, shutil, signal, socket, subprocess, sys, time
import concurrent.futures as cf
import pymongo
from pymongo.errors import PyMongoError

HERE = os.path.dirname(os.path.abspath(__file__)); REPO = os.path.abspath(f"{HERE}/../../..")
sys.path.append(f"{REPO}/tests/harness")
PORTS = {"kalki": 27400, "mongo": 27500} if not os.environ.get("CRM_PORT") else {"kalki": int(os.environ["CRM_PORT"]), "mongo": int(os.environ["CRM_PORT"]) + 100}
SHARDS = {"eu": "EU", "us": "US", "ap": "AP"}                       # shard: its zone
KEEP = []
signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))                # so that the servers end with the program

def program(db, router=False):
    if db == "kalki": return [os.environ.get("KALKIDB", f"{REPO}/target/release/kalkidb")]
    import mongodb
    return mongodb.program("mongos" if router else "mongod")

class Server:
    def __init__(self, db, dir, port, args):
        self.db, self.dir, self.port, self.p, self.n = db, dir, port, None, 0
        self.router = "--configdb" in args
        os.makedirs(f"{dir}/data", exist_ok=True)
        self.cmd = [*program(db, self.router), "--port", str(port), "--bind_ip", "127.0.0.1", *args]
        if not self.router: self.cmd += ["--dbpath", f"{dir}/data"]
        if db == "kalki": self.cmd += ["--dashboard", "off"]
        elif not self.router: self.cmd += ["--wiredTigerCacheSizeGB", "0.4"]
        self.start()
    def start(self):
        self.n += 1
        out = open(f"{self.dir}/log.{self.n}", "w"); cores = os.environ.get("CRM_CORES")       # such as 0,1: the servers share these
        self.p = subprocess.Popen([*(["taskset", "-c", cores] if cores else []), *self.cmd], stdin=subprocess.DEVNULL, stdout=out, stderr=out)
        atexit.register(lambda p=self.p: KEEP or p.kill())
        end = time.time() + 60
        while time.time() < end:
            if self.p.poll() is not None: raise RuntimeError(f"{self.dir} ended with {self.p.returncode}: {open(out.name).read()[-1500:]}")
            try: socket.create_connection(("127.0.0.1", self.port), 1).close(); return
            except OSError: time.sleep(.03)
        raise RuntimeError(f"{self.dir} does not listen")
    def kill(self): self.p.kill(); self.p.wait()
    def freeze(self, seconds): self.p.send_signal(signal.SIGSTOP); time.sleep(seconds); self.p.send_signal(signal.SIGCONT)
    def direct(self, **kw): return pymongo.MongoClient("127.0.0.1", self.port, directConnection=True, serverSelectionTimeoutMS=5000, **kw)

def initiate(name, servers, config=False):
    conf = {"_id": name, "members": [{"_id": i, "host": f"127.0.0.1:{s.port}"} for i, s in enumerate(servers)], "settings": {"electionTimeoutMillis": 2000, "heartbeatIntervalMillis": 500}}
    if config: conf["configsvr"] = True
    servers[0].direct().admin.command("replSetInitiate", conf)
    for _ in range(600):
        for s in servers:
            try:
                if s.direct().admin.command("hello").get("isWritablePrimary"): return
            except PyMongoError: pass
        time.sleep(.05)
    raise RuntimeError(f"{name}: no primary")

class Cluster:
    def __init__(self, db, dir=None, members=1, base=None, params=(), shards=SHARDS, undo=True):
        self.db, self.dir, base = db, dir or f"/tmp/crm-{db}-{base or PORTS[db]}", base or PORTS[db]
        shutil.rmtree(self.dir, ignore_errors=True)
        params = ["orphanCleanupDelaySecs=1", *params]
        if db == "mongo": params = [*params, *(["allowMigrationsToDropRecipientPITHistory=true"] if undo else []), "reshardingMinimumOperationDurationMillis=0"]     # it refuses some moves that undo recent ones
        P = [x for p in params for x in ("--setParameter", p)]
        self.shards = {}
        def config():
            self.config = Server(db, f"{self.dir}/config", base + 9, ["--configsvr", "--replSet", "conf", *(["--setParameter", "reshardingMinimumOperationDurationMillis=0", "--setParameter", "reshardingDelayBeforeRemainingOperationTimeQueryMillis=0"] if db == "mongo" else [])]); initiate("conf", [self.config], True)
        def shard(i, name):
            self.shards[name] = [Server(db, f"{self.dir}/{name}{m}", base + 10 * (i + 1) + m, ["--shardsvr", "--replSet", name, *P]) for m in range(members)]
            initiate(name, self.shards[name])
        with cf.ThreadPoolExecutor() as pool:
            for f in [pool.submit(config), *(pool.submit(shard, i, n) for i, n in enumerate(shards))]: f.result()
        self.routers = [Server(db, f"{self.dir}/router{i}", base + i, ["--configdb", f"conf/127.0.0.1:{base + 9}"]) for i in range(2)]
        self.uri = f"mongodb://127.0.0.1:{base}/"; self.uris = [f"mongodb://127.0.0.1:{base + i}/" for i in range(2)]
        c = self.client()
        for n, z in shards.items():
            c.admin.command("addShard", f"{n}/127.0.0.1:{self.shards[n][0].port}", name=n)
            if z: c.admin.command("addShardToZone", n, zone=z)
        c.admin.command("balancerStop")
    def client(self, router=0, **kw): return pymongo.MongoClient(self.uris[router], **{"serverSelectionTimeoutMS": 20000, **kw})
    def primary(self, name):
        for s in self.shards[name]:
            try:
                if s.p.poll() is None and s.direct(socketTimeoutMS=1500).admin.command("hello").get("isWritablePrimary"): return s
            except PyMongoError: pass
    def all(self): return [*(s for m in self.shards.values() for s in m), *self.routers, self.config]
    def stop(self):
        for s in self.all():
            if s.p.poll() is None: s.kill()

def both(**kw):
    with cf.ThreadPoolExecutor(2) as pool: return dict(zip(PORTS, pool.map(lambda d: Cluster(d, **kw), PORTS)))

if __name__ == "__main__":
    a = argparse.ArgumentParser(); a.add_argument("--members", type=int, default=1); a.add_argument("--only"); a = a.parse_args()
    up = both(members=a.members) if not a.only else {a.only: Cluster(a.only, members=a.members)}
    print("ready", {d: c.uri for d, c in up.items()}, flush=True)
    try: signal.pause()
    except KeyboardInterrupt: pass
