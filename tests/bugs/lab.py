"""What the programs of this folder share: servers of their own, raw OP_MSG, replica sets, sharded clusters and how to end.

A program begins with `from lab import *` and takes the server program as its argument. It ends with verdict() (0: right,
1: the bug is there), setup() (2: could not test) or skip() (3: this build cannot show it). All servers are killed by their
own pid and their folders removed at the end, also after an exception."""
import atexit, os, shutil, signal, socket, struct, subprocess, sys, tempfile, threading, time, traceback, uuid
import bson, pymongo
from bson.binary import Binary
from bson.int64 import Int64

PROGRAM = os.path.abspath(sys.argv[1]) if len(sys.argv) > 1 else None
HOME = tempfile.mkdtemp(prefix="lab-")
ALL = []


def _end():
    for s in ALL:
        s.kill()
    shutil.rmtree(HOME, ignore_errors=True)


def _leave(code):
    """Ends at once, from any thread."""
    sys.stdout.flush()
    sys.stderr.flush()
    _end()
    os._exit(code)


def _broken(kind, error, trace):
    traceback.print_exception(kind, error, trace)
    _leave(2)   # 1 is only for "the bug is there"


def _thread_ended(a):
    if a.exc_type is not SystemExit:
        _broken(a.exc_type, a.exc_value, a.exc_traceback)
    elif a.exc_value.code not in (None, 0):   # verdict() and the like, called in a thread
        _leave(a.exc_value.code)


atexit.register(_end)
sys.excepthook = _broken
threading.excepthook = _thread_ended

_given = set()


def port():
    """A port nobody listens on, never the same one twice in a process. Programs run side by side, so none are fixed."""
    while True:
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            p = s.getsockname()[1]
        if p not in _given:
            _given.add(p)
            return p


_port = port


def _listens(pid, p):
    """Is it this process that listens there? Another may have taken the port, and then ours ends a moment later."""
    wanted = set()
    for table in ("/proc/net/tcp", "/proc/net/tcp6"):
        if not os.path.exists(table):   # no IPv6 here
            continue
        with open(table) as f:
            for line in list(f)[1:]:
                x = line.split()
                if x[3] == "0A" and x[1].endswith(f":{p:04X}"):
                    wanted.add(f"socket:[{x[9]}]")
    try:
        for fd in os.listdir(f"/proc/{pid}/fd"):
            try:
                if os.readlink(f"/proc/{pid}/fd/{fd}") in wanted:
                    return True
            except OSError:
                pass
    except OSError:
        pass
    return False


class Lost(Exception):
    """The server closed the connection."""


def msg(n, db, cmd):
    """The bytes of one message, to send several in one go."""
    b = b"\0" * 5 + bson.encode({**cmd, "$db": db})
    return struct.pack("<iiii", 16 + len(b), n, 0, 2013) + b


class Wire:
    """A connection that speaks raw OP_MSG. s is the socket."""

    def __init__(self, port, timeout=20):
        self.s = socket.create_connection(("127.0.0.1", port), 5)
        self.s.settimeout(timeout)

    def send(self, cmd):
        """Sends a command as it is: with its $db."""
        b = b"\0" * 5 + bson.encode(cmd)
        self.s.sendall(struct.pack("<iiii", 16 + len(b), 1, 0, 2013) + b)

    def _get(self, n):
        o = b""
        while len(o) < n:
            d = self.s.recv(n - len(o))
            if not d:
                raise Lost()
            o += d
        return o

    def recv(self):
        n = struct.unpack("<i", self._get(4))[0]
        return bson.decode(self._get(n - 4)[17:])

    def run(self, cmd, db="admin"):
        self.send({**cmd, "$db": db})
        return self.recv()

    def ok(self, cmd, db="admin"):
        r = self.run(cmd, db)
        if r.get("ok") != 1 or r.get("writeErrors"):
            setup(f"{next(iter(cmd))}: {r}")
        return r

    def close(self):
        self.s.close()


class Server:
    """A server of the program's own, with --dashboard off unless `more` has --dashboard. A router (--configdb) has no data."""

    def __init__(self, *more, program=PROGRAM, port=None, dir=None, start=True):
        if not program:
            setup("no server program given")
        self.program, self.more = os.path.abspath(program), list(more)
        if "--dashboard" not in self.more:
            self.more += ["--dashboard", "off"]
        self.port = port or _port()
        self.name = str(self.port)
        self.dir = dir or f"{HOME}/{self.port}"
        self.p = self._c = None
        self.ended = self.died = False   # ended: by the program. died: by itself, at some time.
        if "--configdb" not in self.more:
            os.makedirs(self.dir, exist_ok=True)
        ALL.append(self)
        if start and not self.start():
            setup(f"the server did not start:\n{self.log()[-2000:]}")

    def start(self):
        """Is it listening? False: it has ended, or takes more than a minute."""
        self._note_death()
        data = [] if "--configdb" in self.more else ["--dbpath", self.dir]
        self.ended = False
        with open(f"{HOME}/{self.port}.log", "ab") as log:
            self.p = subprocess.Popen([self.program, *data, "--port", str(self.port), *self.more], stdin=subprocess.DEVNULL, stdout=log, stderr=log)
        end = time.time() + 60
        while time.time() < end and self.p.poll() is None:
            if _listens(self.p.pid, self.port):
                return True
            time.sleep(.02)
        return False

    def _note_death(self):
        if self.p and not self.ended and self.p.poll() is not None:
            self.died = True

    @property
    def c(self):
        if self._c is None:
            self._c = pymongo.MongoClient("127.0.0.1", self.port, directConnection=True, retryWrites=False, connectTimeoutMS=10000, serverSelectionTimeoutMS=15000, socketTimeoutMS=50000)
        return self._c

    def _signal(self, how, secs):
        if not self.p:
            return
        self._note_death()
        self.ended = True
        if self.p.poll() is None:
            self.p.send_signal(how)
        self.p.wait(secs)

    def stop(self):
        self._signal(signal.SIGTERM, 30)

    def kill(self):
        self._signal(signal.SIGKILL, None)

    def run(self, cmd, db="admin", timeout=20):
        w = Wire(self.port, timeout)
        try:
            return w.run(cmd, db)
        finally:
            w.close()

    def ok(self, cmd, db="admin"):
        w = Wire(self.port)
        try:
            return w.ok(cmd, db)
        finally:
            w.close()

    def log(self):
        with open(f"{HOME}/{self.port}.log", errors="replace") as f:
            return f.read()

    def panicked(self):
        return "panicked" in self.log()


def primary(s):
    return s.run({"hello": 1}).get("isWritablePrimary")


def initiate(servers, name="rs0", **more):
    """Makes one set of them, the first one its primary. `more` goes into the configuration."""
    members = [{"_id": i, "host": f"127.0.0.1:{s.port}", "priority": 2 if i == 0 else 1} for i, s in enumerate(servers)]
    servers[0].ok({"replSetInitiate": {"_id": name, "members": members, **more}})
    if not until(lambda: all(s.run({"hello": 1}).get("isWritablePrimary" if i == 0 else "secondary") for i, s in enumerate(servers)), 40):
        setup("no primary")


def replset(n, *more):
    servers = [Server("--replSet", "rs0", *more) for _ in range(n)]
    initiate(servers)
    return servers


class Cluster:
    """A config server, shards (sets of one member) and routers: r, routers, shards and config are clients; servers has
    them all by name (config, s0, s1, ..., router0, ...)."""

    def __init__(self, shards=2, routers=1):
        self.n, self.nr, self.servers = shards, routers, {}

    def _set(self, name, role):
        s = self.servers[name] = Server(role, "--replSet", name)
        s.name = name
        initiate([s], name, **({"configsvr": True} if role == "--configsvr" else {}))
        return s

    def __enter__(self):
        config = self._set("config", "--configsvr")
        sets = [self._set(f"s{i}", "--shardsvr") for i in range(self.n)]
        routers = []
        for i in range(self.nr):
            s = self.servers[f"router{i}"] = Server("--configdb", f"config/127.0.0.1:{config.port}")
            s.name = f"router{i}"
            routers.append(s)
        self.config, self.shards, self.routers = config.c, [s.c for s in sets], [s.c for s in routers]
        self.r = self.routers[0]
        for i, s in enumerate(sets):
            self.r.admin.command("addShard", f"s{i}/127.0.0.1:{s.port}")
        return self

    def __exit__(self, *_):
        for s in self.servers.values():
            s.kill()

    def log(self, name):
        return self.servers[name].log()


def until(f, secs=30):
    end = time.time() + secs
    while time.time() < end:
        try:
            if f():
                return True
        except (OSError, Lost, pymongo.errors.PyMongoError):
            pass
        time.sleep(.05)
    return False


def attempt(f, *a, **k):
    """The answer, or the error as text."""
    try:
        return f(*a, **k)
    except pymongo.errors.PyMongoError as e:
        return f"{type(e).__name__} {getattr(e, 'code', None)}: {str(e)[:250]}"


def lsid():
    return {"id": Binary(uuid.uuid4().bytes, 4)}


def script(c, body, args=()):
    """What a $function gives, or "ERROR ..."."""
    try:
        pipe = [{"$documents": [{"_id": 1}]}, {"$project": {"r": {"$function": {"body": body, "args": list(args), "lang": "js"}}}}]
        return list(c.t.aggregate(pipe))[0].get("r")
    except pymongo.errors.PyMongoError as e:
        return "ERROR " + str(e)[:160]


def expect(cases):
    """cases: (what, function, wanted), where wanted is a value or a test. Runs them on a server of its own, then verdict."""
    s = Server()
    bad = 0
    for what, body, want in cases:
        got = script(s.c, body)
        ok = want(got) if callable(want) else got == want
        bad += not ok
        print("ok " if ok else "BUG", what, "->", got)
    verdict(bad > 0, f"{bad} of {len(cases)} cases differ")


def setup(text):
    """Could not test."""
    print("setup failed:", text)
    raise SystemExit(2)


def verdict(bug, text, dead_ok=False):
    """Ends the program. A server that is dead though nobody ended it, or that panicked, is a bug too, unless `dead_ok`."""
    if not bug and not dead_ok:
        time.sleep(.2)   # one that the last command brought down may still be on its way
        for s in ALL:
            s._note_death()
            if s.died or s.p and s.panicked():
                print(s.log()[-2000:])
                bug, text = True, f"{text}; but server {s.name} {'died' if s.died else 'panicked'}"
                break
    print(("BUG: " if bug else "fixed: ") + text)
    raise SystemExit(1 if bug else 0)


def skip(text):
    """This build cannot show it."""
    print("skipped:", text)
    raise SystemExit(3)
