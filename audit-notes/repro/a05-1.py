"""Keys of a wildcard index take time that is quadratic in the number of array paths."""
import shutil, subprocess, sys, tempfile, time
import pymongo

PORT = 31212
d = tempfile.mkdtemp(prefix="repro-", dir="/tmp")
p = subprocess.Popen([sys.argv[1], "--dbpath", d, "--port", str(PORT), "--dashboard", "off"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
bad = False
try:
    c = pymongo.MongoClient("127.0.0.1", PORT, directConnection=True, serverSelectionTimeoutMS=15000)
    c.admin.command("ping")
    db = c.t
    db.w.create_index([("$**", 1)])
    db.w.insert_one({"warm": 1})
    def took(name, v):
        t = time.time()
        db.w.insert_one({f"{name}{i}": v for i in range(40000)})
        return time.time() - t
    plain, arrays = took("b", 1), took("a", [])
    print(f"40000 numbers {plain:.2f} s, 40000 empty arrays {arrays:.2f} s")
    bad = arrays > .5 and arrays > 8 * plain
finally:
    p.kill()
    p.wait()
    shutil.rmtree(d, ignore_errors=True)
sys.exit(1 if bad else 0)
