"""A small sharded cluster for the reproductions: a config server, shards (sets of one member) and routers.
with Cluster(program) as c: c.r is a pymongo client of the first router. Everything is killed by its own pid at the end."""
import os, shutil, socket, subprocess, tempfile, time
import pymongo

PORTS = iter(range(int(os.environ.get("REPRO_PORT", 31400)), 65000))


def port():
    for p in PORTS:
        with socket.socket() as s:
            if s.connect_ex(("127.0.0.1", p)):
                return p


class Cluster:
    def __init__(self, program, shards=2, routers=1):
        self.program, self.n, self.nr, self.procs = os.path.abspath(program), shards, routers, []
        self.home = tempfile.mkdtemp(prefix="c5-repro-")

    def start(self, name, *args, data=True):
        p = port()
        log = open(f"{self.home}/{name}.log", "wb")
        cmd = [self.program, "--port", str(p), "--dashboard", "off", *args]
        if data:
            cmd += ["--dbpath", f"{self.home}/{name}"]
            os.mkdir(f"{self.home}/{name}")
        self.procs.append(subprocess.Popen(cmd, stdout=log, stderr=log, stdin=subprocess.DEVNULL))
        c = pymongo.MongoClient("127.0.0.1", p, directConnection=True, serverSelectionTimeoutMS=15000, socketTimeoutMS=50000, retryWrites=False)
        c.admin.command("ping")
        return p, c

    def set(self, name, role):
        p, c = self.start(name, role, "--replSet", name)
        c.admin.command("replSetInitiate", {"_id": name, "members": [{"_id": 0, "host": f"127.0.0.1:{p}"}], **({"configsvr": True} if role == "--configsvr" else {})})
        end = time.time() + 20
        while not c.admin.command("hello").get("isWritablePrimary"):
            assert time.time() < end, "no primary"
            time.sleep(.05)
        return p, c

    def __enter__(self):
        try:
            p, self.config = self.set("config", "--configsvr")
            sets = [self.set(f"s{i}", "--shardsvr") for i in range(self.n)]
            self.shards = [c for _, c in sets]
            self.routers = [self.start(f"router{i}", "--configdb", f"config/127.0.0.1:{p}", data=False)[1] for i in range(self.nr)]
            self.r = self.routers[0]
            for i, (q, _) in enumerate(sets):
                self.r.admin.command("addShard", f"s{i}/127.0.0.1:{q}")
            return self
        except BaseException:
            self.__exit__()
            raise

    def log(self, name):
        with open(f"{self.home}/{name}.log", errors="replace") as f:
            return f.read()

    def __exit__(self, *_):
        for p in self.procs:
            p.kill()
        for p in self.procs:
            p.wait()
        shutil.rmtree(self.home, ignore_errors=True)


def attempt(f, *a, **k):
    """The answer, or the error as text."""
    try:
        return f(*a, **k)
    except pymongo.errors.PyMongoError as e:
        return f"{type(e).__name__} {getattr(e, 'code', None)}: {str(e)[:250]}"
