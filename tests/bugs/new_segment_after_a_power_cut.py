"""The power goes while a new file of the log has not been flushed yet, and the disk has written its pages in another order: the server starts, and has all that was confirmed."""
from lab import *
from door_lab import check, done
from common.power import read, shadowed, some_pages
from common.shims import shim
if not sys.platform.startswith("linux"):
    skip("it puts a library between the server and the disk, which works on Linux alone")

os.makedirs(HOME, exist_ok=True)
data, shadow = f"{HOME}/data", f"{HOME}/shadow"
s = Server(dir=data)
s.c.t.get_collection("sure", write_concern=pymongo.WriteConcern(j=True)).insert_many([{"_id": i} for i in range(1000)])
s.kill()
old = set(f for f in os.listdir(data) if f.endswith(".seg"))
s = Server(dir=data, start=False)
s.env = {"LD_PRELOAD": shim("powercut"), "SLOWFLUSH": "1000000", **shadowed(data, shadow)}
if not s.start():
    setup(s.log()[-800:])
big = s.c.t.big
n = 0
new = lambda: sorted(f for f in os.listdir(data) if f.endswith(".seg") and f not in old)
while not new() and n < 200:
    big.insert_one({"_id": n, "x": "x" * 1_000_000})
    n += 1
for i in range(3):
    big.insert_one({"_id": n + i, "x": "y" * 1_000_000})
s.kill()
if not new():
    setup("the log has no new file")
name = new()[0]
live, kept = read(f"{data}/{name}"), read(f"{shadow}/{name}") if os.path.exists(f"{shadow}/{name}") else b""
# all pages made it but the first, which is there only if it was flushed
with open(f"{data}/{name}", "wb") as o:
    o.write(kept[:4096].ljust(4096, b"\0") + live[4096:])
s = Server(dir=data, start=False)
check(s.start(), f"it starts: {s.log().strip().splitlines()[-1][:200]}")
check(s.p.poll() is None and s.c.t.sure.count_documents({}) == 1000, "and has what was confirmed")
done()
