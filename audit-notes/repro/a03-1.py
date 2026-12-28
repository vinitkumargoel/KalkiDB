"""--repairTo panics on a deletion marker of which one bit has flipped (the trailer flag)."""
import struct
from c2_common import *
s = Server(sys.argv[1]); db = s.c.t
db.a.insert_many([{"_id": i} for i in range(100)])
db.a.delete_many({"_id": {"$gte": 50}})
db.a.insert_one({"_id": "last"})
s.stop()
f = s.dir + "/00000.seg"; b = bytearray(open(f, "rb").read())
pos, dels = 64, []
while pos + 16 <= len(b):
    a = struct.unpack_from("<I", b, pos)[0]
    if a == 0: break
    if a == 2 << 28: dels.append(pos)
    pos += (16 + (a & 0xFFFFFFF) + 7) // 8 * 8
print(len(dels), "markers"); b[dels[10] + 3] ^= 0x40
open(f, "wb").write(b)
r = subprocess.run([sys.argv[1], "--dbpath", s.dir, "--repairTo", s.root + "/new"], capture_output=True, text=True, timeout=60)
print((r.stdout + r.stderr)[-700:])
verdict("panicked" in r.stderr or r.returncode < 0 or r.returncode == 101, f"--repairTo ended with {r.returncode}")
