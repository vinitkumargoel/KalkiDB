"""Files that are cut, damaged or from another state, a full disk, and a log that nobody takes: what the server and --repairTo say then."""
import stat
from lab import *

bad = []
def check(good, what):
    print("ok  " if good else "BUG ", what)
    if not good:
        bad.append(what)
def filled(n, crash=True):
    s = Server()
    c = s.c.t.get_collection("c", write_concern=pymongo.WriteConcern(j=True))
    for i in range(0, n, 10):
        c.insert_many([{"_id": i + j, "v": "x" * 100} for j in range(10)])
    s.kill() if crash else s.stop()
    return s
def cut(s):
    """The second half of what is there is gone, and zeros stand in its place."""
    at = os.path.join(s.dir, "00000.seg")
    b = open(at, "rb").read()
    n = len(b.rstrip(b"\0"))
    with open(at, "r+b") as f:
        f.seek(n // 2)
        f.write(b"\0" * (len(b) - n // 2))
def starts(s, **more):
    p = subprocess.Popen([PROGRAM, "--dbpath", s.dir, "--port", str(s.port)], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, **more) if not more else subprocess.Popen([PROGRAM, "--dbpath", s.dir, "--port", str(s.port)], **more)
    up = until(lambda: p.poll() is not None or attempt(lambda: pymongo.MongoClient("127.0.0.1", s.port, serverSelectionTimeoutMS=300).admin.command("ping")["ok"]) == 1, 20) and p.poll() is None
    p.kill()
    return up, (p.communicate()[0] or "")

s = filled(500)
check(stat.S_IMODE(os.stat(os.path.join(s.dir, "lock")).st_mode) == 0o600, "the lock is for this user only")
cut(s)
to = servers.folder() + "/r"
r = subprocess.run([PROGRAM, "--dbpath", s.dir, "--repairTo", to], capture_output=True, text=True, timeout=60)
print((r.stdout + r.stderr)[-600:])
check(r.returncode != 0, f"a repair says that the end is missing: it ends with {r.returncode}")
at = os.path.join(s.dir, "reached")
if os.path.exists(at):
    with open(at, "r+b") as f:
        x = f.read(1)
        f.seek(0)
        f.write(bytes([x[0] ^ 1]))
    up, said = starts(s)
    check("reached" in said, f"a damaged file is told of: {said[-300:]}")

# one that is from another state of the data, as an older version leaves it
small, large = filled(100, crash=False), filled(2000)
if os.path.exists(os.path.join(large.dir, "reached")):
    shutil.copy(os.path.join(large.dir, "reached"), small.dir)
    up, said = starts(small)
    check(up, f"what an older version left behind keeps no good data from being used: {said[-300:]}")

s = filled(10, crash=False)
with open("/dev/full", "w") as full:
    up, _ = starts(s, stdout=full, stderr=full)
check(up, "the server starts where nothing of what it says can be written")

# a disk that is full after a clean stop
disk = servers.folder()
if subprocess.run(["mount", "-t", "tmpfs", "-o", "size=80m", "none", disk], capture_output=True).returncode == 0:
    try:
        os.mkdir(disk + "/d")
        s = Server(dir=disk + "/d")
        s.c.t.c.insert_many([{"_id": i, "v": "x" * 1000} for i in range(2000)])
        s.stop()
        with open(disk + "/fill", "wb", buffering=0) as f:
            try:
                while True:
                    f.write(b"\0" * 4096)
            except OSError:
                pass
        s.start()
        said = attempt(lambda: s.c.t.c.delete_one({"_id": 1}).deleted_count), attempt(s.c.t.c.drop)
        check(said == (1, None), f"on a full disk something can be deleted: {said}")
        s.kill()
    finally:
        subprocess.run(["umount", "-l", disk])
verdict(bool(bad), f"{len(bad)} things are not as they should be" if bad else "all as it should be")
