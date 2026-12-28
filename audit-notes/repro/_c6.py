"""Small helpers of the c6 reproduction scripts: servers on ports 31500-31599, raw OP_MSG, replica sets."""
import atexit, os, shutil, signal, socket, struct, subprocess, sys, tempfile, time, uuid
import bson
from bson.binary import Binary
os.makedirs("/tmp/c6", exist_ok=True)
HOME = tempfile.mkdtemp(prefix="run-", dir="/tmp/c6"); ALL = []
def _end():
    for s in ALL: s.kill()
    shutil.rmtree(HOME, ignore_errors=True)
atexit.register(_end)
_next = [31500 + os.getpid() % 90]
def port():
    while True:
        _next[0] = 31500 + (_next[0] + 1 - 31500) % 100
        with socket.socket() as s:
            try: s.bind(("127.0.0.1", _next[0])); return _next[0]
            except OSError: pass
class Lost(Exception): pass
def _broken(t, e, tb): sys.__excepthook__(t, e, tb); sys.stdout.flush(); sys.stderr.flush(); _end(); os._exit(2)
sys.excepthook = _broken   # 1 is only for "the bug is there"
class Wire:
    def __init__(self, p, timeout=20): self.s = socket.create_connection(("127.0.0.1", p), 5); self.s.settimeout(timeout)
    def send(self, cmd):
        b = b"\0\0\0\0\0" + bson.encode(cmd); self.s.sendall(struct.pack("<iiii", 16 + len(b), 1, 0, 2013) + b)
    def _get(self, n):
        o = b""
        while len(o) < n:
            d = self.s.recv(n - len(o))
            if not d: raise Lost()
            o += d
        return o
    def recv(self):
        n = struct.unpack("<i", self._get(4))[0]; return bson.decode(self._get(n - 4)[17:])
    def run(self, cmd, db="admin"): self.send({**cmd, "$db": db}); return self.recv()
    def ok(self, cmd, db="admin"):
        r = self.run(cmd, db)
        if r.get("ok") != 1 or r.get("writeErrors"): setup(f"{next(iter(cmd))}: {r}")
        return r
    def close(self): self.s.close()
class Server:
    def __init__(self, program, *more, p=None, dir=None):
        self.program, self.more, self.port = program, more, p or port()
        self.dir = dir or f"{HOME}/{self.port}"; os.makedirs(self.dir, exist_ok=True); ALL.append(self); self.start()
    def start(self, wait=True):
        with open(self.dir + ".log", "ab") as log:
            self.p = subprocess.Popen([self.program, "--dbpath", self.dir, "--port", str(self.port), "--dashboard", "off", *self.more], stdin=subprocess.DEVNULL, stdout=log, stderr=log)
        for _ in range(500):
            if self.p.poll() is not None: return False
            try: Wire(self.port).close(); return True
            except OSError: time.sleep(.02)
        return False
    def kill(self):
        if self.p.poll() is None: self.p.kill()
        self.p.wait()
    def stop(self):
        self.p.send_signal(signal.SIGTERM); self.p.wait(30)
    def run(self, cmd, db="admin", timeout=20):
        w = Wire(self.port, timeout)
        try: return w.run(cmd, db)
        finally: w.close()
    def ok(self, cmd, db="admin"):
        w = Wire(self.port); r = w.ok(cmd, db); w.close(); return r
    def log(self): return open(self.dir + ".log", errors="replace").read()
def until(f, secs=30):
    end = time.time() + secs
    while time.time() < end:
        try:
            if f(): return True
        except (OSError, Lost): pass
        time.sleep(.05)
    return False
def primary(s): return s.run({"hello": 1}).get("isWritablePrimary")
def initiate(ms, name="rs0", **more):
    ms[0].ok({"replSetInitiate": {"_id": name, "members": [{"_id": i, "host": f"127.0.0.1:{m.port}", "priority": 2 if i == 0 else 1} for i, m in enumerate(ms)], **more}})
    if not until(lambda: all(m.run({"hello": 1}).get("isWritablePrimary" if i == 0 else "secondary") for i, m in enumerate(ms)), 40): setup("no primary")
def replset(program, n, *more):
    ms = [Server(program, "--replSet", "rs0", *more) for _ in range(n)]; initiate(ms); return ms
def lsid(): return {"id": Binary(uuid.uuid4().bytes, 4)}
def setup(text): print("setup failed:", text); raise SystemExit(2)
def verdict(bug, text):
    print(("BUG: " if bug else "fixed: ") + text); raise SystemExit(1 if bug else 0)
