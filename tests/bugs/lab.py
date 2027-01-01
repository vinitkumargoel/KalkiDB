"""What the programs of this folder share: servers of their own, raw OP_MSG, replica sets, sharded clusters and how to end.

A program begins with `from lab import *` and takes the server program as its argument. It ends with verdict() (0: right,
1: the bug is there), setup() (2: could not test) or skip() (3: this build cannot show it). All servers are killed by their
own pid and their folders removed at the end, also after an exception."""
import os, shutil, signal, socket, struct, subprocess, sys, tempfile, threading, time, traceback, uuid
import bson, pymongo
from bson.binary import Binary
from bson.int64 import Int64
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from common import servers
from common.servers import until

PROGRAM = os.path.abspath(sys.argv[1]) if len(sys.argv) > 1 else None
HOME = servers.home()
ALL = servers.ALL
port = servers.free_port


def _leave(code):
    """Ends at once, from any thread."""
    sys.stdout.flush()
    sys.stderr.flush()
    servers.end()
    os._exit(code)


def _broken(kind, error, trace):
    traceback.print_exception(kind, error, trace)
    _leave(2)   # 1 is only for "the bug is there"


def _thread_ended(a):
    if a.exc_type is not SystemExit:
        _broken(a.exc_type, a.exc_value, a.exc_traceback)
    elif a.exc_value.code not in (None, 0):   # verdict() and the like, called in a thread
        _leave(a.exc_value.code)


sys.excepthook = _broken
threading.excepthook = _thread_ended


class Lost(OSError):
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


class Server(servers.Server):
    """A server of the program's own, and what lab adds to those of all tests: a client, and commands without a driver."""

    def __init__(self, *more, program=PROGRAM, port=None, dir=None, start=True):
        if not program:
            setup("no server program given")
        port = port or servers.free_port()
        super().__init__(program, *more, port=port, dir=dir or f"{HOME}/{port}", start=False)
        self.logfile = f"{HOME}/{port}.log"   # two on the same port write to the same one
        self.name, self._c = str(port), None
        if "--configdb" not in self.more:
            os.makedirs(self.dir, exist_ok=True)
        if start and not self.start():
            setup(f"the server did not start:\n{self.log()[-2000:]}")

    @property
    def c(self):
        if self._c is None:
            self._c = pymongo.MongoClient("127.0.0.1", self.port, directConnection=True, retryWrites=False, connectTimeoutMS=10000, serverSelectionTimeoutMS=15000, socketTimeoutMS=50000)
        return self._c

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
    """A config server, shards (sets of one member, or of `members`) and routers: r, routers, shards and config are clients; servers has
    them all by name (config, s0, s1, ..., router0, ..., and s0b, s0c for the other members)."""

    def __init__(self, shards=2, routers=1, members=1, *more):
        self.n, self.nr, self.members, self.more, self.servers = shards, routers, members, more, {}

    def _set(self, name, role):
        all = [Server(role, "--replSet", name, *self.more) for _ in range(1 if role == "--configsvr" else self.members)]
        for s, letter in zip(all, ["", "b", "c", "d"]):
            s.name = name + letter
            self.servers[s.name] = s
        initiate(all, name, **({"configsvr": True} if role == "--configsvr" else {}))
        return all[0]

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
            s.note_death()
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
