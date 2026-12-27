"""Starts servers and replica sets, ours or MongoDB's, and does to them what machines and networks do: kills, power cuts,
failing and full disks, pauses and network splits. Needs root on Linux: every server runs under its own group, so
iptables can cut single links, and gets its own small file system when a test wants to cut its power."""
import asyncio, atexit, ctypes, errno, fcntl, os, shutil, signal, socket, struct, subprocess, sys, tempfile, threading, time, urllib.parse
import pymongo
from pymongo.errors import PyMongoError

sys.path.append(os.path.join(os.path.dirname(os.path.abspath(__file__)), "../harness"))
from wire import Lost, Wire  # noqa: E402

ROOT = tempfile.mkdtemp(prefix="chaos")
GROUP = 50000 + os.getpid() % 10000 * 10  # a range of group ids and connection marks of this run alone
CHAIN = f"CHAOS{os.getpid()}"
SHUTDOWN, NO_FLUSH = 0x8004587D, struct.pack("I", 2)  # EXT4_IOC_SHUTDOWN without writing anything more
_groups = iter(range(GROUP, GROUP + 100000))
_servers, _mounts = [], []


def sh(*a, ok=False):
    r = subprocess.run(a, capture_output=True, text=True)
    if r.returncode and not ok:
        raise RuntimeError(f"{' '.join(map(str, a))}: {r.stderr.strip()}")
    return r.stdout


def free_port():
    while True:
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            p = s.getsockname()[1]
        if p not in free_port.given:
            free_port.given.add(p)
            return p


free_port.given = set()


class Net:
    """Cuts links between servers. A connection is marked by who opened it and to whom, so both of its directions can be told apart."""

    def __init__(self):
        self.links, self.on = {}, False

    def start(self):
        if not self.on:
            self.on = True
            for table in ("mangle", "filter"):
                sh("iptables", "-w", "-t", table, "-N", CHAIN)
                sh("iptables", "-w", "-t", table, "-I", "OUTPUT", "-j", CHAIN)

    def link(self, a, b):
        if (a.group, b.group) not in self.links:
            self.start()
            mark = GROUP * 1000 + len(self.links) + 1
            self.links[a.group, b.group] = mark
            sh("iptables", "-w", "-t", "mangle", "-A", CHAIN, "-p", "tcp", "--syn", "-m", "owner", "--gid-owner", a.group_name, "--dport", str(b.port), "-j", "CONNMARK", "--set-mark", str(mark))
        return str(self.links[a.group, b.group])

    def join(self, servers):
        for a in servers:
            for b in servers:
                if a is not b:
                    self.link(a, b)

    def drop(self, a, b, chance=None):
        """Loses what a sends to b, in connections opened by either side; with chance, only that share of the packets."""
        some = ["-m", "statistic", "--mode", "random", "--probability", str(chance)] if chance else []
        for mark, way in ((self.link(a, b), "ORIGINAL"), (self.link(b, a), "REPLY")):
            sh("iptables", "-w", "-A", CHAIN, "-m", "connmark", "--mark", mark, "-m", "conntrack", "--ctdir", way, *some, "-j", "DROP")

    def split(self, left, right):
        for a in left:
            for b in right:
                self.drop(a, b)
                self.drop(b, a)

    def heal(self):
        if self.on:
            sh("iptables", "-w", "-F", CHAIN)

    def stop(self):
        if self.on:
            for table in ("mangle", "filter"):
                sh("iptables", "-w", "-t", table, "-D", "OUTPUT", "-j", CHAIN, ok=True)
                sh("iptables", "-w", "-t", table, "-F", CHAIN, ok=True)
                sh("iptables", "-w", "-t", table, "-X", CHAIN, ok=True)
            self.on = False


class Disk:
    """A file system of its own. power_cut() drops whatever the server had not flushed, as the machine losing power does."""

    def __init__(self, name, mb=3000):
        self.image, self.path = f"{ROOT}/{name}.img", f"{ROOT}/{name}"
        with open(self.image, "wb") as f:
            f.truncate(mb << 20)
        sh("mkfs.ext4", "-q", "-E", "lazy_itable_init=0,lazy_journal_init=0", "-m", "0", self.image)
        os.mkdir(self.path)
        self.mount()

    def mount(self):
        sh("mount", "-o", "loop", self.image, self.path)
        _mounts.append(self.path)

    def fail(self):
        """From now on every read that isn't cached and every write and flush gives an input/output error."""
        fd = os.open(self.path, os.O_RDONLY)
        try:
            fcntl.ioctl(fd, SHUTDOWN, NO_FLUSH)
        finally:
            os.close(fd)

    def remount(self):
        for _ in range(100):
            if subprocess.run(["umount", self.path], capture_output=True).returncode == 0:
                break
            time.sleep(0.05)
        else:
            raise RuntimeError(f"cannot unmount {self.path}")
        _mounts.remove(self.path)
        self.mount()

    def write_some_back(self, rnd):
        """The kernel writes pages of its own accord, in any order: force some, so recovery meets writes that overtook others."""
        for d, _, files in os.walk(self.path):
            for f in files:
                try:
                    fd = os.open(f"{d}/{f}", os.O_RDONLY)
                except OSError:
                    continue
                try:
                    size = os.fstat(fd).st_size
                    for _ in range(rnd.randrange(4)):
                        at = rnd.randrange(max(size, 1)) & ~4095
                        _sync_range(fd, at, rnd.choice([4096, 65536, 1 << 22]))
                finally:
                    os.close(fd)


_libc = ctypes.CDLL(None, use_errno=True)


def _sync_range(fd, at, n):
    _libc.sync_file_range(fd, ctypes.c_int64(at), ctypes.c_int64(n), 7)


def key_file(text="c2FuZHBpcGVyIGtleSBmaWxlIGZvciB0ZXN0cw==", mode=0o400):
    """The path of a key file with this text."""
    path = tempfile.mktemp(prefix="key", dir=ROOT)
    with open(path, "w") as f:
        f.write(text)
    os.chmod(path, mode)
    return path


USER = ("admin", "a long password")  # the first user of every set with a key file


class Server:
    """binary is ours, or the folder of an unpacked MongoDB image."""

    def __init__(self, binary, args=(), disk_mb=None, name=None, program="mongod"):
        self.binary, self.args, self.program = str(binary), list(args), program
        self.real = os.path.isdir(self.binary)
        self.group = next(_groups)
        self.group_name = str(self.group)
        self.port = free_port()
        self.name = name or f"s{self.group}"
        self.address = f"127.0.0.1:{self.port}"
        self.log = f"{ROOT}/{self.name}.log"
        self.disk = Disk(self.name, disk_mb) if disk_mb else None
        self.dir = f"{ROOT}/{self.name}/data"
        os.makedirs(self.dir, exist_ok=True)
        self.process = self._client = None
        self.user = USER if "--keyFile" in self.args else None
        _servers.append(self)

    @property
    def signed(self):
        return dict(username=self.user[0], password=self.user[1]) if self.user else {}

    def stranger(self, cmd, db="admin", user=None):
        """Sends a command without signing in, or as another user."""
        w = Wire(self.port, user, timeout=20)
        try:
            return w.run({**cmd, "$db": db})
        finally:
            w.close()

    def command(self):
        net = ["--port", str(self.port), "--bind_ip", "127.0.0.1"]
        data = [] if self.program == "mongos" else ["--dbpath", self.dir]
        if not self.real:
            return [self.binary, *net, *data, *self.args]
        r = self.binary
        lib = f"{r}/usr/lib/x86_64-linux-gnu"
        cache = [] if self.program == "mongos" else ["--wiredTigerCacheSizeGB", "1", "--setParameter", "shutdownTimeoutMillisForSignaledShutdown=300"]
        return [f"{lib}/ld-linux-x86-64.so.2", "--library-path", lib, f"{r}/usr/bin/{self.program}", *net, *data, *cache, *self.args]

    def start(self, wait=True, env=None):
        with open(self.log, "ab") as log:
            self.process = subprocess.Popen(self.command(), stdout=log, stderr=log, stdin=subprocess.DEVNULL, group=self.group, extra_groups=[], start_new_session=True, env={**os.environ, **(env or {})})
        if wait:
            self.wait_up()
        return self

    def wait_up(self, seconds=60):
        end = time.time() + seconds
        while time.time() < end:
            if self.process.poll() is not None:
                raise RuntimeError(f"{self.name} stopped while starting, code {self.process.returncode}: {self.tail()}")
            try:
                with socket.create_connection(("127.0.0.1", self.port), 1):
                    pass
                self.stranger({"ping": 1})
                return
            except (OSError, Lost):
                time.sleep(0.05)
        raise RuntimeError(f"{self.name} did not answer within {seconds} s: {self.tail()}")

    def tail(self, n=900):
        with open(self.log, "rb") as f:
            return f.read()[-n:].decode("utf8", "replace")

    @property
    def up(self):
        return self.process is not None and self.process.poll() is None

    def client(self, **o):
        """A connection to this very server, whatever its state in the set."""
        if o:
            return pymongo.MongoClient("127.0.0.1", self.port, directConnection=True, **{"serverSelectionTimeoutMS": 5000, **self.signed, **o})
        if self._client is None:
            self._client = pymongo.MongoClient("127.0.0.1", self.port, directConnection=True, serverSelectionTimeoutMS=3000, socketTimeoutMS=60000, **self.signed)
        return self._client

    def raw(self, cmd, db="admin"):
        """Sends a command exactly as given: a driver puts its own session into it. An error is an answer here, a lost connection raises Lost."""
        w = Wire(self.port, self.user, timeout=20)
        try:
            return w.run({**cmd, "$db": db})
        finally:
            w.close()

    def signal(self, s):
        if self.up:
            os.kill(self.process.pid, s)

    def pause(self):
        self.signal(signal.SIGSTOP)

    def resume(self):
        self.signal(signal.SIGCONT)

    def kill(self):
        self.signal(signal.SIGKILL)
        if self.process:
            self.process.wait()

    def stop(self, seconds=60):
        """Asks it to stop. Returns its exit code."""
        self.resume()
        self.signal(signal.SIGTERM)
        try:
            return self.process.wait(seconds)
        except subprocess.TimeoutExpired:
            self.kill()
            raise RuntimeError(f"{self.name} did not stop within {seconds} s of being asked to")

    def power_cut(self, rnd=None):
        if rnd and rnd.random() < 0.7:
            self.disk.write_some_back(rnd)
        self.pause()
        self.disk.fail()
        self.kill()
        self.disk.remount()


class Far:
    """An address from which a server is far away: what comes in there goes on after half of `trip`, and so do the answers.
    Questions for records take `slow` longer. Net can cut it off like a server."""

    def __init__(self, server, trip):
        self.trip, self.server, self.port, self.asked, self.pulls, self.slow = trip, server, free_port(), 0, 0, 0
        self.group, self.group_name = next(_groups), server.group_name
        self.address = f"127.0.0.1:{self.port}"
        self.loop = asyncio.new_event_loop()
        self.loop.run_until_complete(asyncio.start_server(self.come, "127.0.0.1", self.port))
        threading.Thread(target=self.loop.run_forever, daemon=True).start()

    async def come(self, r, w):
        try:
            await asyncio.sleep(self.trip)
            there, back = await asyncio.open_connection("127.0.0.1", self.server.port)
        except OSError:
            return w.close()
        await asyncio.gather(self.carry(r, back, 1), self.carry(there, w, 0))

    async def carry(self, r, w, asks):
        q = asyncio.Queue()

        async def read():
            b = b"-"
            while b:
                try:
                    b = await r.read(1 << 20)
                except OSError:
                    b = b""
                pulls = asks and b.count(b"\x10_pullRecords\0")
                self.pulls += pulls
                q.put_nowait((self.loop.time() + self.trip / 2 + (self.slow if pulls else 0), b))
        reader = asyncio.ensure_future(read())
        try:
            while (x := await q.get())[1]:
                await asyncio.sleep(x[0] - self.loop.time())
                w.write(x[1])
                await w.drain()
                self.asked += asks  # questions are small and come in one piece
        except OSError:
            pass
        reader.cancel()
        w.close()


class ReplicaSet:
    """A set whose members notice each other's failure within a second or two instead of ten."""

    def __init__(self, binary, n=3, disk_mb=None, args=(), settings=None, members=None, name="chaos", net=True):
        self.binary, self.name, self.net = binary, name, Net() if net else None
        self.args = ["--replSet", name, *args]
        if "--oplogSize" not in self.args:
            self.args += ["--oplogSize", "400"]
        self.servers = [Server(binary, self.args, disk_mb, f"{name}{GROUP}-{len(_servers)}") for _ in range(n)]
        for s in self.servers:
            s.start(wait=False)
        for s in self.servers:
            s.wait_up()
        if self.net and n > 1:
            self.net.join(self.servers)
        extra = members or [{} for _ in range(n)]
        self.settings = {"electionTimeoutMillis": 1500, "heartbeatIntervalMillis": 300, "catchUpTimeoutMillis": 5000, **(settings or {})}
        self.config = {"_id": name, **({"configsvr": True} if "--configsvr" in args else {}), "version": 1, "members": [{"_id": i, "host": s.address, **extra[i]} for i, s in enumerate(self.servers)], "settings": self.settings}
        self.first_steps(self.servers[0].stranger)
        self.wait_healthy()

    def first_steps(self, ask):
        """What the first administrator does, on the same machine and before there is any user."""
        r = ask({"replSetInitiate": self.config})
        if not r["ok"]:
            raise RuntimeError(f"replSetInitiate: {r}")
        if self.servers[0].user:
            end = time.time() + 40
            while not ask({"hello": 1})["isWritablePrimary"] and time.time() < end:
                time.sleep(0.05)
            r = ask({"createUser": USER[0], "pwd": USER[1], "roles": ["root"]})
            if not r["ok"]:
                raise RuntimeError(f"the first user: {r}")

    @property
    def uri(self):
        who = "{}:{}@".format(*map(urllib.parse.quote, USER)) if self.servers[0].user else ""
        return f"mongodb://{who}{','.join(s.address for s in self.servers)}/?replicaSet={self.name}" + ("&authSource=admin" if who else "")

    def client(self, **o):
        return pymongo.MongoClient(self.uri, **{"serverSelectionTimeoutMS": 20000, **o})

    def primary(self, seconds=40, among=None):
        """The primary with the highest term: a primary that was cut off may still think it is one."""
        end = time.time() + seconds
        while time.time() < end:
            best = None
            for s in among or self.servers:
                if s.up:
                    try:
                        with s.client(serverSelectionTimeoutMS=500, socketTimeoutMS=800, connectTimeoutMS=500) as c:
                            h = c.admin.command("hello")
                    except PyMongoError:
                        continue
                    if h.get("isWritablePrimary") and (best is None or h["electionId"] > best[0]):
                        best = h["electionId"], s
            if best:
                return best[1]
            time.sleep(0.1)
        raise RuntimeError(f"no primary within {seconds} s; states: {self.states()}")

    def secondaries(self):
        p = self.primary()
        return [s for s in self.servers if s is not p]

    def states(self):
        out = {}
        for s in self.servers:
            try:
                out[s.name] = s.client().admin.command("replSetGetStatus")["myState"] if s.up else "down"
            except PyMongoError as e:
                out[s.name] = str(e)[:80]
        return out

    def wait_healthy(self, seconds=90, lag=0):
        """One primary, everybody else a secondary (or arbiter) that has applied everything the primary has, or all but the last lag seconds."""
        end, why = time.time() + seconds, ""
        while time.time() < end:
            p = self.primary(max(1, end - time.time()))
            try:
                m = p.client().admin.command("replSetGetStatus")["members"]
                states = [x["state"] for x in m]
                last = [x["optime"]["ts"] for x in m if x["state"] in (1, 2) and "optime" in x]
                if states.count(1) == 1 and all(x in (1, 2, 7) for x in states) and max(last).time - min(last).time <= lag and (lag or len(set(last)) == 1):
                    return p
                why = str([(x["name"], x["stateStr"], str(x.get("optime", {}).get("ts"))) for x in m])
            except (PyMongoError, KeyError) as e:
                why = repr(e)[:300]
            time.sleep(0.15)
        raise RuntimeError(f"the set was not healthy again within {seconds} s: {why}")

    def heal(self):
        """Ends every trouble: links work, everybody runs."""
        if self.net:
            self.net.heal()
        for s in self.servers:
            s.resume()
            if not s.up:
                s.start(wait=False)
        for s in self.servers:
            s.wait_up()

    def close(self):
        for s in self.servers:
            s.resume()
            s.kill()
        if self.net:
            self.net.stop()


class Sharded:
    """Two shards, a config server and two routers. A router is mongos, or our server started with --configdb."""

    def __init__(self, binary, disk_mb=None, members=1, extra=None, args=()):
        self.binary, self.net, self.name = binary, None, "sharded"
        fast = ["--setParameter", "orphanCleanupDelaySecs=1", *args]
        quick = ["--setParameter", "reshardingMinimumOperationDurationMillis=0"] if os.path.isdir(binary) else []
        self.sets = [ReplicaSet(binary, members, disk_mb, ["--shardsvr", *fast], members=extra, name=f"shard{i}", net=False) for i in range(2)] + [ReplicaSet(binary, 1, disk_mb, ["--configsvr", *quick], name="config", net=False)]
        where = "{}/{}".format("config", self.sets[2].servers[0].address)
        self.routers = [Server(binary, ["--configdb", where], program="mongos", name=f"router{GROUP}-{i}").start() for i in range(2)]
        for s in self.sets[:2]:
            self.admin({"addShard": f"{s.name}/{','.join(x.address for x in s.servers)}"})

    def admin(self, cmd):
        return self.routers[0].client().admin.command(cmd)

    @property
    def servers(self):
        return [s for r in self.sets for s in r.servers] + self.routers

    @property
    def uri(self):
        return f"mongodb://{','.join(s.address for s in self.routers)}/"

    def client(self, **o):
        return pymongo.MongoClient(self.uri, **{"serverSelectionTimeoutMS": 20000, **o})

    def spread(self, *names):
        """Shards empty collections by a hash of _id, two pieces on each shard."""
        for n in names:
            self.admin({"shardCollection": n, "key": {"_id": "hashed"}, "numInitialChunks": 4})

    def primary(self, *_, **__):
        return [r.primary() for r in self.sets][0]

    def wait_healthy(self, seconds=90, lag=0):
        for r in self.sets:
            r.wait_healthy(seconds, lag)
        end = time.time() + seconds
        while True:  # routers find the new primaries by themselves
            try:
                for r in self.routers:
                    list(r.client().app.la0.find(max_time_ms=3000))
                return self.sets[0].primary()
            except PyMongoError:
                if time.time() > end:
                    raise
                time.sleep(0.2)

    def heal(self):
        for r in self.sets:
            r.heal()
        for s in self.routers:
            s.resume()
            if not s.up:
                s.start(wait=False)
        for s in self.routers:
            s.wait_up()

    def close(self):
        for s in self.servers:
            s.resume()
            s.kill()


class Alone(ReplicaSet):
    """One server that is no replica set, used in the same way."""

    def __init__(self, binary, disk_mb=None, args=()):
        self.binary, self.net, self.servers = binary, None, [Server(binary, args, disk_mb)]
        self.servers[0].start()

    @property
    def uri(self):
        return f"mongodb://{self.servers[0].address}/?retryWrites=false"

    def primary(self, *_, **__):
        self.servers[0].wait_up()
        return self.servers[0]

    wait_healthy = primary


def full(path):
    """Fills a file system to the last byte. Returns the file to delete to make room again."""
    name = f"{path}/filler"
    with open(name, "wb", buffering=0) as f:
        for size in (1 << 20, 4096, 1):
            try:
                while True:
                    f.write(b"\1" * size)
            except OSError as e:
                if e.errno != errno.ENOSPC:
                    raise
        try:
            os.fsync(f.fileno())
        except OSError:
            pass
    return name


@atexit.register
def clean():
    for s in _servers:
        s.signal(signal.SIGKILL)
        if s.process:
            s.process.wait()
    for t in ("mangle", "filter"):
        for a in (["-D", "OUTPUT", "-j", CHAIN], ["-F", CHAIN], ["-X", CHAIN]):
            sh("iptables", "-w", "-t", t, *a, ok=True)
    for m in list(_mounts):
        sh("umount", "-l", m, ok=True)
    if os.environ.get("KEEP"):
        print(f"files kept in {ROOT}", flush=True)
    else:
        shutil.rmtree(ROOT, ignore_errors=True)
