import subprocess, sys, tempfile, shutil, time, os, atexit
import pymongo
PORT = int(os.environ.get("REPRO_PORT", "31100"))
os.makedirs("/tmp/c2", exist_ok=True)
class Server:
    def __init__(self, prog, port=PORT, repl=False, dir=None, more=()):
        self.prog, self.port, self.repl, self.more = prog, port, repl, list(more)
        self.root = dir or tempfile.mkdtemp(dir="/tmp/c2")
        self.dir = self.root + "/db"
        os.makedirs(self.dir, exist_ok=True)
        self.p = None
        atexit.register(self.end)
        self.start()
        if repl:
            self.c.admin.command("replSetInitiate", {"_id": "rs0", "members": [{"_id": 0, "host": f"127.0.0.1:{port}"}]})
            while not self.c.admin.command("hello").get("isWritablePrimary"):
                time.sleep(0.05)
    def start(self):
        a = [self.prog, "--dbpath", self.dir, "--port", str(self.port), "--dashboard", "off", "--threads", "4"]
        if self.repl: a += ["--replSet", "rs0"]
        a += self.more
        self.log = open(self.root + "/log", "ab")
        self.p = subprocess.Popen(a, stdout=self.log, stderr=self.log)
        self.c = pymongo.MongoClient("127.0.0.1", self.port, directConnection=True, serverSelectionTimeoutMS=15000)
        self.c.admin.command("ping")
    def stop(self):
        self.c.close()
        self.p.terminate()
        self.p.wait(30)
    def end(self):
        if self.p and self.p.poll() is None:
            self.p.kill(); self.p.wait()
        shutil.rmtree(self.root, ignore_errors=True)
def verdict(bug, msg):
    print(("BUG: " if bug else "ok: ") + msg)
    sys.exit(1 if bug else 0)
