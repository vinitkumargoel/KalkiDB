"""Starts an empty KalkiDB and an empty MongoDB 9.0.9, each a replica set of one member, on free ports."""
import os, shutil, signal, socket, subprocess, sys, tempfile, time
from pymongo import MongoClient
HERE = os.path.dirname(os.path.abspath(__file__)); ROOT = os.path.join(HERE, "../../..")
sys.path.append(os.path.join(ROOT, "tests/harness"))
import mongodb

KALKIDB = os.environ.get("KALKIDB", os.path.join(ROOT, "target/release/kalkidb"))
class Server:
    def __init__(self, kind, extra=(), wrap=(), home=None):
        self.kind, self.home, self.wrap = kind, home or tempfile.mkdtemp(prefix=f"airline-{kind}-"), list(wrap); os.makedirs(f"{self.home}/data", exist_ok=True)
        with socket.socket() as s: s.bind(("127.0.0.1", 0)); self.port = s.getsockname()[1]
        cmd = [KALKIDB, "--dashboard", "off"] if kind == "kalkidb" else mongodb.program("mongod")
        self.cmd = [*self.wrap, *cmd, "--port", str(self.port), "--dbpath", f"{self.home}/data", "--bind_ip", "127.0.0.1", "--replSet", "rs", *extra]
        self.uri = f"mongodb://127.0.0.1:{self.port}/?replicaSet=rs"; self.start(); c = MongoClient(f"mongodb://127.0.0.1:{self.port}/?directConnection=true")
        try: c.admin.command("replSetInitiate", {"_id": "rs", "members": [{"_id": 0, "host": f"127.0.0.1:{self.port}"}]})
        except Exception as x:
            if "already" not in str(x): raise
        while not c.admin.command("hello").get("isWritablePrimary"): time.sleep(.05)
        c.close()
    def start(self):
        self.proc = subprocess.Popen(self.cmd, stdin=subprocess.DEVNULL, stdout=open(f"{self.home}/log", "ab"), stderr=subprocess.STDOUT)
        for _ in range(3000):
            if self.proc.poll() is not None: raise SystemExit(f"{self.kind} ended: " + open(f"{self.home}/log", errors="replace").read()[-2000:])
            try: socket.create_connection(("127.0.0.1", self.port), 1).close(); return
            except OSError: time.sleep(.02)
    def kill(self): self.proc.send_signal(signal.SIGKILL); self.proc.wait()
    def pid(self): return self.proc.pid
    def close(self, keep=False):
        self.proc.terminate()
        try: self.proc.wait(60)
        except subprocess.TimeoutExpired: self.proc.kill(); self.proc.wait()
        if not keep: shutil.rmtree(self.home, ignore_errors=True)

def pair(args=None):
    """The addresses in MONGODB and KALKIDB_URI, or two servers of our own."""
    a, b = os.environ.get("MONGODB"), os.environ.get("KALKIDB_URI")
    if a and b: return [a, b], []
    s = [Server("mongodb"), Server("kalkidb")]; return [x.uri for x in s], s

if __name__ == "__main__":
    uris, s = pair(); print(f"export MONGODB='{uris[0]}' KALKIDB_URI='{uris[1]}'", flush=True)
    try: signal.pause()
    except KeyboardInterrupt: pass
    for x in s: x.close()
