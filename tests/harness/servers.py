"""Starts the servers that cases run on, ours and MongoDB's, on free ports with empty directories."""
import itertools, os, resource, shutil, signal, socket, subprocess, tempfile, time
import mongodb
from wire import Lost, Refused, Wire

ADMIN = ("boss", "pw", "admin")

def free_port():
    with socket.socket() as s: s.bind(("127.0.0.1", 0)); return s.getsockname()[1]

class Process:
    def __init__(self, name, cmd, home):
        self.name, self.cmd, self.home, self.port, self.crashes = name, cmd, home, free_port(), []
        os.makedirs(f"{home}/data", exist_ok=True)
        self.start()
    def start(self):
        cmd = [a.format(port=self.port, data=f"{self.home}/data") for a in self.cmd]
        with open(f"{self.home}/log", "ab") as log: self.proc = subprocess.Popen(cmd, stdin=subprocess.DEVNULL, stdout=log, stderr=log)
        self.wait()
    def wait(self):
        end = time.time() + 60
        while time.time() < end:
            if self.proc.poll() is not None: raise SystemExit(f"{self.name} did not start:\n{self.log()}")
            try: socket.create_connection(("127.0.0.1", self.port), 1).close(); return
            except OSError: time.sleep(.02)
        raise SystemExit(f"{self.name} did not listen in time")
    def log(self, lines=15):
        with open(f"{self.home}/log", errors="replace") as f: return "".join(f.readlines()[-lines:])
    def stop(self, how=signal.SIGTERM):
        if self.proc.poll() is None: self.proc.send_signal(how)
        try: self.proc.wait(60)
        except subprocess.TimeoutExpired: self.proc.kill(); self.proc.wait()
    def restart(self, how): self.stop(signal.SIGKILL if how == "kill" else signal.SIGTERM); self.start(); self.tune()
    def revive(self):
        """Starts the server again if it has crashed, and remembers how it ended. One that was told to shut down stays down."""
        if not self.proc.poll(): return False
        self.crashes.append(f"exit code {self.proc.returncode}: {self.log(5).strip()}")
        self.start(); self.tune(); return True
    def tune(self, user=None):
        """Looks for expired documents every second, not every minute. A server that can't is left as it is."""
        self.user = user or getattr(self, "user", None)
        try: w = Wire(self.port, self.user); w.run({"setParameter": 1, "ttlMonitorSleepSecs": 1, "$db": "admin"}); w.close()
        except (Lost, Refused): pass

class Pair:
    """Two servers, or two groups of servers, that a case runs on: ours first."""
    def __init__(self, ours, real, auth=False, ca=None, client_pem=None): self.ours, self.real, self.auth, self.ca, self.client_pem = ours, real, auth, ca, client_pem

class Lab:
    """All servers of one run."""
    def __init__(self, binary, keep=False):
        self.binary, self.keep, self.procs, self.pairs, self.numbers = binary, keep, [], {}, itertools.count()
        base = "/dev/shm" if os.path.isdir("/dev/shm") and shutil.disk_usage("/dev/shm").free > 3 << 30 else None
        self.home = tempfile.mkdtemp(prefix="harness-", dir=base)
        soft, hard = resource.getrlimit(resource.RLIMIT_NOFILE); resource.setrlimit(resource.RLIMIT_NOFILE, (hard, hard))
        self.flags = subprocess.run([binary, "--help"], capture_output=True, text=True).stdout
        self.ca = self.server_pem = self.client_pem = None
    def close(self):
        for p in self.procs:
            if p.proc.poll() is None: p.proc.kill()
        for p in self.procs: p.proc.wait()
        if not self.keep: shutil.rmtree(self.home, ignore_errors=True)
    def add(self, name, cmd):
        p = Process(name, cmd, f"{self.home}/{next(self.numbers)}-{name}"); self.procs.append(p); return p
    def mongod(self, name, *more):
        return self.add(name, [*mongodb.program("mongod"), "--dbpath", "{data}", "--port", "{port}", "--bind_ip", "127.0.0.1", "--wiredTigerCacheSizeGB", "0.25", *more])
    def sandpiper(self, name, *more):
        """Ours, without the options that it doesn't know yet: cases that need them then show as missing."""
        known, i = [], 0
        while i < len(more):
            n = 2 if i + 1 < len(more) and not more[i + 1].startswith("--") else 1
            if more[i] in self.flags: known += more[i:i + n]
            i += n
        return self.add(name, [self.binary, "--dbpath", "{data}", "--port", "{port}", *known])
    def both(self, name, *more):
        return self.sandpiper(f"ours-{name}", *more), self.mongod(f"mongodb-{name}", *more)
    def pair(self, on, lane=None):
        if (on, lane) not in self.pairs: 
            pair = self.pairs[on, lane] = getattr(self, "make_" + on)()
            for s in (pair.ours, pair.real): s.tune(ADMIN if pair.auth else None)
        return self.pairs[on, lane]
    def make_single(self): return Pair(*self.both("single"))
    def make_replset(self):
        pair = Pair(*self.both("replset", "--replSet", "rs", "--oplogSize", "990"))
        if "--replSet" in self.flags: initiate([pair.ours])
        initiate([pair.real]); return pair
    def make_replset3(self):
        real = [self.mongod(f"mongodb-member{i}", "--replSet", "rs", "--oplogSize", "990") for i in range(3)]; initiate(real)
        if "--replSet" not in self.flags: return Pair(self.sandpiper("ours-member"), real[0])
        ours = [self.sandpiper(f"ours-member{i}", "--replSet", "rs", "--oplogSize", "990") for i in range(3)]; initiate(ours)
        return Pair(ours[0], real[0])
    def make_sharded(self):
        quick = [a for p in ("reshardingMinimumOperationDurationMillis=0", "reshardingDelayBeforeRemainingOperationTimeQueryMillis=0", "reshardingMaxDelayBetweenRemainingOperationTimeQueriesMillis=200") for a in ("--setParameter", p)]   # not five minutes
        config = self.mongod("mongodb-config", "--configsvr", "--replSet", "config", *quick); initiate([config], "config", configsvr=True)
        shards = [self.mongod(f"mongodb-shard{i}", "--shardsvr", "--replSet", f"shard{i}", "--setParameter", "orphanCleanupDelaySecs=1") for i in range(2)]
        for i, s in enumerate(shards): initiate([s], f"shard{i}")
        router = self.add("mongodb-router", [*mongodb.program("mongos"), "--port", "{port}", "--bind_ip", "127.0.0.1", "--configdb", f"config/127.0.0.1:{config.port}"])
        for i, s in enumerate(shards): command(router, {"addShard": f"shard{i}/127.0.0.1:{s.port}"})
        return Pair(self.sandpiper("ours-router"), router)
    def make_auth(self):
        if not self.ca: self.certificates()
        pair = Pair(*self.both("auth", "--auth", "--tlsMode", "preferTLS", "--tlsCertificateKeyFile", self.server_pem, "--tlsCAFile", self.ca, "--tlsAllowConnectionsWithoutCertificates"), auth=True, ca=self.ca, client_pem=self.client_pem)
        for s in (pair.ours, pair.real): command(s, {"createUser": ADMIN[0], "pwd": ADMIN[1], "roles": ["root"]})
        return pair
    def certificates(self):
        """An authority, a server certificate for this machine and a client certificate, all thrown away with the run."""
        d = f"{self.home}/tls"; os.makedirs(d)
        def openssl(*a): subprocess.run(["openssl", *a], check=True, capture_output=True, cwd=d)
        openssl("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "30", "-subj", "/CN=harness authority", "-keyout", "ca.key", "-out", "ca.pem")
        for name, subject, use in (("server", "/O=harness/CN=localhost", "serverAuth,clientAuth"), ("client", "/CN=parity-client", "clientAuth")):
            with open(f"{d}/{name}.ext", "w") as f: f.write(f"subjectAltName=DNS:localhost,IP:127.0.0.1\nextendedKeyUsage={use}\n")
            openssl("req", "-newkey", "rsa:2048", "-nodes", "-subj", subject, "-keyout", f"{name}.key", "-out", f"{name}.csr")
            openssl("x509", "-req", "-in", f"{name}.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial", "-days", "30", "-extfile", f"{name}.ext", "-out", f"{name}.crt")
            with open(f"{d}/{name}.pem", "w") as f: f.write(open(f"{d}/{name}.key").read() + open(f"{d}/{name}.crt").read())
        self.ca, self.server_pem, self.client_pem = (f"{d}/{n}.pem" for n in ("ca", "server", "client"))

def command(server, cmd, db="admin"):
    w = Wire(server.port); r = w.run({**cmd, "$db": db}); w.close()
    if r.get("ok") != 1: raise SystemExit(f"{server.name}: {next(iter(cmd))} failed: {r.get('errmsg')}")
    return r
def initiate(members, name="rs", **more):
    """Makes a replica set whose first member is the primary."""
    hosts = [{"_id": i, "host": f"127.0.0.1:{m.port}", "priority": 2 if i == 0 else 1} for i, m in enumerate(members)]
    command(members[0], {"replSetInitiate": {"_id": name, "members": hosts, **more}})
    end = time.time() + 60
    while time.time() < end:
        try:
            if all(command(m, {"hello": 1}).get("isWritablePrimary" if i == 0 else "secondary") for i, m in enumerate(members)): return
        except Lost: pass
        time.sleep(.05)
    raise SystemExit(f"{members[0].name}: no primary after 60 seconds")
