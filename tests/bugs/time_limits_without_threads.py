"""Where no more threads can be started, currentOp and killOp still come first, and maxTimeMS still counts while a command waits."""
import resource
from lab import *

if os.getuid() == 0:
    # the system's limit for a user doesn't hold for root
    import pwd
    nobody = pwd.getpwnam("nobody")
    def as_nobody():
        os.setgroups([])
        os.setgid(nobody.pw_gid)
        os.setuid(nobody.pw_uid)
else:
    skip("needs root, to run the server as a user without other programs")
d = tempfile.mkdtemp(dir="/tmp")   # where the other user gets to
os.chmod(d, 0o777)
p = port()
limit = lambda: (resource.setrlimit(resource.RLIMIT_NPROC, (MOST, MOST)), as_nobody())
MOST = 60
q = subprocess.Popen([PROGRAM, "--dbpath", d, "--port", str(p), "--dashboard", "off"], preexec_fn=limit, stdout=open(d + "/log", "wb"), stderr=subprocess.STDOUT)
try:
    c = lambda: pymongo.MongoClient("127.0.0.1", p, directConnection=True, serverSelectionTimeoutMS=15000, socketTimeoutMS=60000)
    me, other = c(), c()
    if not until(lambda: me.admin.command("ping"), 20):
        setup(open(d + "/log").read()[-500:])
    for i in range(8):
        me.t[f"c{i}"].insert_one({})
    other.admin.command("ping")
    slow = [threading.Thread(target=lambda i=i: attempt(lambda: list(c().t[f"c{i % 8}"].find({"$where": "sleep(12000)||true"}))), daemon=True) for i in range(80)]
    [t.start() for t in slow]
    time.sleep(3)
    took = {}
    for what, f in (("maxTimeMS", lambda: other.t.c0.find_one({"$where": "sleep(1)||true"}, max_time_ms=1000)), ("currentOp", lambda: me.admin.command("currentOp"))):
        at = time.time()
        said = attempt(f)
        took[what] = time.time() - at
        print(what, f"{took[what]:.1f} s", str(said)[:100])
    print("threads:", len(os.listdir(f"/proc/{q.pid}/task")))
    dead = q.poll() is not None
finally:
    q.kill()
    q.wait()
    shutil.rmtree(d, ignore_errors=True)
late = [f"{w} takes {t:.1f} s" for w, t in took.items() if t > 5]
verdict(bool(late) or dead, "; ".join(late) or ("the server ended" if dead else "both in time"))
