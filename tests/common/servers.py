"""Servers of a test's own: on free ports, in directories of their own, killed and cleaned up at the end whatever happens.

    s = Server(sys.argv[1], "--replSet", "rs")      it listens now, or the program ended with the server's last words
    s.initiate(); s.client().shop.orders.insert_one({})
    s.kill(); s.start(); s.stop()                   the same directory, port and options each time
    s.finish()                                      it lives, ends when told to, and nothing in it has panicked: else Failed

The files stay, and it is said where, if the program ends with an exception, fail() or keep_files()."""
import atexit, os, shutil, signal, socket, subprocess, sys, tempfile, time
import pymongo

ALL = []        # every Server, to be killed at the end
_home = None
_failed = False
_given = set()


class Failed(Exception):
    """A server did what no server may do, whatever the test is about."""


def home():
    """The directory of this program, in which each server gets one of its own."""
    global _home
    if not _home:
        _home = tempfile.mkdtemp(prefix=os.path.basename(sys.argv[0]).removesuffix(".py") + "-")
    return _home


def folder():
    """A new directory in there."""
    return tempfile.mkdtemp(dir=home())


def keep_files():
    """For a program that finds a failure and goes on: its files stay at the end."""
    global _failed
    _failed = True


def fail(text):
    """Ends the program with 1. Its files stay."""
    keep_files()
    sys.exit(text)


def _uncaught(*error):
    keep_files()
    sys.__excepthook__(*error)


sys.excepthook = _uncaught


def end():
    """Kills all servers and removes their files. Runs by itself at the end of the program."""
    global _home
    for s in ALL:
        s.kill()
    ALL.clear()
    if _home and os.path.exists(_home):
        if _failed:
            print("the files are in", _home, flush=True)
        else:
            shutil.rmtree(_home, ignore_errors=True)
    _home = None


atexit.register(end)


def free_port(n=1):
    """The first of n ports in a row that nobody uses, and that this program was not given before."""
    while True:
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            first = s.getsockname()[1]
        ports = range(first, first + n)
        if first + n < 65536 and not _given.intersection(ports) and all(_free(p) for p in ports):
            _given.update(ports)
            return first


def _free(port):
    with socket.socket() as s:
        try:
            s.bind(("127.0.0.1", port))
            return True
        except OSError:
            return False


def _listens(pid, port):
    """Is it this process that listens there? Another may have taken the port, and then ours ends a moment later."""
    if not os.path.exists("/proc/net/tcp"):
        try:
            socket.create_connection(("127.0.0.1", port), 1).close()
            return True
        except OSError:
            return False
    wanted = set()
    for table in ("/proc/net/tcp", "/proc/net/tcp6"):
        if not os.path.exists(table):   # no IPv6 here
            continue
        with open(table) as f:
            for line in list(f)[1:]:
                x = line.split()
                if x[3] == "0A" and x[1].endswith(f":{port:04X}"):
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


def until(f, secs=30, pause=.05):
    """Waits until f() is true, and gives what it gave. False: it did not become so. An error of a server or connection counts as "not yet"."""
    end = time.monotonic() + secs
    while time.monotonic() < end:
        try:
            if got := f():
                return got
        except (OSError, pymongo.errors.PyMongoError):
            pass
        time.sleep(pause)
    return False


class Server:
    """`more`: its options; --dashboard is off unless they name it, and a router (--configdb) gets no data directory.
    `env`: more variables. `limits`: {resource.RLIMIT_...: value}. `wrap`: a command that starts it, such as unshare.
    `log`: where its words go, if a file beside its directory would be on a disk that is full or goes away."""

    def __init__(self, program, *more, port=None, dir=None, log=None, env=None, limits=None, wrap=(), start=True):
        self.program, self.more, self.port = os.path.abspath(program), list(more), port or free_port()
        if "--dashboard" not in self.more:
            self.more += ["--dashboard", "off"]
        self.dir = dir or folder()
        self.logfile = log or self.dir.rstrip("/") + ".log"
        self.env, self.limits, self.wrap = dict(env or {}), dict(limits or {}), list(wrap)
        self.p, self.said_before = None, 0
        self.ended = self.died = False   # ended: by the test. died: by itself, at some time.
        ALL.append(self)
        if start and not self.start():
            fail(f"the server did not start: {self.last_words()}")

    def start(self, secs=60):
        """Is it listening? False: it has ended, or takes too long."""
        self.note_death()
        self.said_before = os.path.getsize(self.logfile) if os.path.exists(self.logfile) else 0
        self.ended = False
        data = [] if "--configdb" in self.more else ["--dbpath", self.dir]
        command = [*self.wrap, self.program, *data, "--port", str(self.port), *map(str, self.more)]
        # what the person who runs the test has set for a server of their own is not for this one
        env = {k: v for k, v in os.environ.items() if not k.startswith("KALKIDB_")} | self.env
        with open(self.logfile, "ab") as log:
            self.p = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env, preexec_fn=self._limit if self.limits else None)
        end = time.monotonic() + secs
        while time.monotonic() < end and self.p.poll() is None:
            if _listens(self.p.pid, self.port):
                return True
            time.sleep(.01)
        return False

    def _limit(self):
        import resource
        for what, most in self.limits.items():
            resource.setrlimit(what, (most, most))

    def note_death(self):
        if self.p and not self.ended and self.p.poll() is not None:
            self.died = True

    def alive(self):
        return self.p is not None and self.p.poll() is None

    def signal(self, how, secs=60):
        """Sends it and waits. Gives the exit code: 0 after SIGTERM, minus the signal's number after others."""
        self.note_death()
        self.ended = True
        if self.alive():
            self.p.send_signal(how)
        return self.p.wait(secs)

    def stop(self, secs=60):
        return self.signal(signal.SIGTERM, secs)

    def kill(self):
        return self.signal(signal.SIGKILL) if self.p else None

    def client(self, **options):
        """A new pymongo client that talks to this server alone and never repeats anything by itself."""
        given = {"directConnection": True, "retryReads": False, "retryWrites": False, "serverSelectionTimeoutMS": 15000}
        return pymongo.MongoClient("127.0.0.1", self.port, **{**given, **options})

    def initiate(self, name="rs", **more):
        """Makes a replica set of it alone, and waits until it is the primary."""
        with self.client() as c:
            c.admin.command("replSetInitiate", {"_id": name, "members": [{"_id": 0, "host": f"127.0.0.1:{self.port}"}], **more})
            if not until(lambda: c.admin.command("hello")["isWritablePrimary"]):
                raise Failed("a set of one has no primary")

    def log(self):
        """All that it ever said."""
        with open(self.logfile, errors="replace") as f:
            return f.read()

    def said(self):
        """What it said since it was started last."""
        with open(self.logfile, "rb") as f:
            f.seek(self.said_before)
            return f.read().decode(errors="replace")

    def last_words(self):
        code = self.p.poll()
        return ("it still runs" if code is None else f"it ended with {code}") + f" and said\n{self.said()[-2000:]}"

    def panicked(self):
        return "panicked" in self.log()

    def memory(self, what="VmRSS"):
        """MB, by the kernel's count: VmRSS, RssAnon, or VmHWM for the most it ever had."""
        with open(f"/proc/{self.p.pid}/status") as f:
            return next(int(line.split()[1]) >> 10 for line in f if line.startswith(what + ":"))

    def finish(self, secs=30):
        """Ends it and removes its files. Raises Failed unless it was alive, ended in time and without a panic."""
        if not self.alive():
            raise Failed(f"the server on port {self.port} died: {self.last_words()}")
        try:
            code = self.signal(signal.SIGTERM, secs)
        except subprocess.TimeoutExpired:
            self.kill()
            raise Failed(f"the server does not stop within {secs} s") from None
        if code:
            raise Failed(f"the server did not end well: {self.last_words()}")
        if self.panicked():
            raise Failed("internal failure: " + "\n".join(x for x in self.log().splitlines() if "panicked" in x)[:600])
        ALL.remove(self)
        shutil.rmtree(self.dir, ignore_errors=True)
        os.unlink(self.logfile)
