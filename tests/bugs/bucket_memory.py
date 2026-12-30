"""A small bucket whose readings take far more memory than it does is refused before it is unpacked."""
from bucket_lab import *

s = Server()
w = Wire(s.port)
w.ok({"create": "s", "timeseries": {"timeField": "t"}}, "db")
before = peak(s)
# one value of 2 MB, 961 times
size = 2 << 20
r = insert(w, bucket(8, {"v": column(5, struct.pack("<I", size) + b"\0" + b"x" * size, 8)}))
one = peak(s) - before
print(f"a bucket of 2 MB took {one} MB:", str(r)[:150])
s = Server()
w = Wire(s.port)
w.ok({"create": "s", "timeseries": {"timeField": "t"}}, "db")
before = peak(s)
# many columns, each of which says one number 2,400,001 times
b = bucket(20000, {f"f{i}": column(16, struct.pack("<i", 1), 20000) for i in range(25)}, n=1)
r = insert(w, b)
two = peak(s) - before
print(f"a bucket of {len(bson.encode(b)) >> 10} KB took {two} MB:", str(r)[:150])
verdict(one > 300 or two > 300, f"{one} and {two} MB of memory for buckets of 2 MB and 256 KB")
