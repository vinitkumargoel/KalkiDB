"""With 128 MB of memory, a server whose data files are compressed answers many clients, and the system doesn't have to end it."""
import random
from lab import *

new = os.path.exists("/sys/fs/cgroup/cgroup.controllers")
group = ("/sys/fs/cgroup" if new else "/sys/fs/cgroup/memory") + f"/kalkidb-test-{os.getpid()}"
try:
    os.mkdir(group)
    with open(group + ("/memory.max" if new else "/memory.limit_in_bytes"), "w") as f:
        f.write(str(128 << 20))
except OSError as e:
    skip(f"can't limit the memory: {e}")
s = None
try:
    s = Server("--compress")
    c = s.c.t.c
    try:
        c.insert_one({"_id": -1, "p": os.urandom(3 << 20)})
    except pymongo.errors.WriteError as e:
        if "File too large" not in str(e):
            raise
        skip("this build keeps hardly any blocks")
    n = 60000
    for i in range(0, n, 500):
        c.insert_many([{"_id": j, "k": j % 1000, "v": f"item {j:08d} " + "x" * 10000} for j in range(i, i + 500)])
    size = lambda: sum(os.stat(os.path.join(s.dir, f)).st_blocks * 512 for f in os.listdir(s.dir) if f.endswith(".seg"))
    until(lambda: size() < 150 << 20, 60)
    print(size() >> 20, "MB of files")
    s.stop()
    procs = os.path.join(group, "cgroup.procs")
    p = subprocess.Popen([PROGRAM, "--dbpath", s.dir, "--port", str(s.port), "--dashboard", "off"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, preexec_fn=lambda: open(procs, "w").write(str(os.getpid())))
    until(lambda: attempt(lambda: pymongo.MongoClient("127.0.0.1", s.port, serverSelectionTimeoutMS=500).admin.command("ping")["ok"]) == 1, 60)
    stop = threading.Event()
    def client(k):
        t, r = pymongo.MongoClient("127.0.0.1", s.port, serverSelectionTimeoutMS=3000).t, random.Random(k)
        while not stop.is_set():
            try:
                if k % 3 == 0:
                    t.c.count_documents({"k": r.randrange(1000)})
                elif k % 3 == 1:
                    [t.c.find_one({"_id": r.randrange(n)}) for _ in range(50)]
                else:
                    list(t.c.aggregate([{"$sort": {"k": 1, "v": -1}}, {"$limit": 100}], allowDiskUse=True))
            except pymongo.errors.PyMongoError:
                time.sleep(0.2)
    all = [threading.Thread(target=client, args=(k,), daemon=True) for k in range(12)]
    [t.start() for t in all]
    died = until(lambda: p.poll() is not None, 15)
    stop.set()
    p.kill()
    p.wait()
finally:
    if s:
        s.kill()
    until(lambda: attempt(os.rmdir, group) is None, 5)
verdict(bool(died), "the system had to end it" if died else "it answers and lives")
