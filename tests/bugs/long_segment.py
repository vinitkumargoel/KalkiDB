"""A data file that is longer than a data file can be is reported at the start, or what is too much is ignored. It does not crash the server."""
from lab import *

s = Server()
Wire(s.port).ok({"insert": "c", "documents": [{"_id": i} for i in range(100)]}, "db")
s.stop()
f = f"{s.dir}/00000.seg"
os.truncate(f, 65 << 20)   # a segment has 64 MB, or 1 MB with tiny-segments
up = s.start(30)
code = s.p.poll()
print("started:", up, "exit:", code, s.log()[-400:])
verdict(not up and code is not None and code < 0, f"killed by signal {-(code or 0)} at the start")
