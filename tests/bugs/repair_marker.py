"""--repairTo gets past a deletion marker of which one bit has flipped, and saves the rest."""
import struct, subprocess
from lab import *

s = Server()
db = s.c.t
db.a.insert_many([{"_id": i} for i in range(100)])
db.a.delete_many({"_id": {"$gte": 50}})
db.a.insert_one({"_id": "last"})
s.stop()
with open(s.dir + "/00000.seg", "rb") as f:
    b = bytearray(f.read())
pos, markers = 64, []
while pos + 16 <= len(b):
    a = struct.unpack_from("<I", b, pos)[0]
    if a == 0:
        break
    if a == 2 << 28:
        markers.append(pos)
    pos += (16 + (a & 0xFFFFFFF) + 7) // 8 * 8
if len(markers) < 11:
    setup(f"{len(markers)} deletion markers found")
b[markers[10] + 3] ^= 0x40  # now it claims to have a trailer, in a record of length 0
with open(s.dir + "/00000.seg", "wb") as f:
    f.write(b)
r = subprocess.run([PROGRAM, "--dbpath", s.dir, "--repairTo", s.dir + "-new"], capture_output=True, text=True, timeout=60)
print((r.stdout + r.stderr)[-1200:])
if "panicked" in r.stderr or r.returncode < 0 or r.returncode == 101:
    verdict(True, f"--repairTo ended with {r.returncode}")
n = Server(dir=s.dir + "-new")
left = n.c.t.a.count_documents({})
verdict(n.c.t.a.find_one({"_id": "last"}) is None or left < 51, f"{left} documents saved")
