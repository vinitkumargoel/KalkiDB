"""The server deletes a foreign file named <number of 8192 or more>.seg at startup."""
from c2_common import *
s = Server(sys.argv[1]); s.c.t.a.insert_one({}); s.stop()
f = s.dir + "/20250101.seg"; open(f, "wb").write(b"somebody's data " * 1000)
try: s.start(); s.stop()
except Exception as e: print("start:", type(e).__name__)
print(open(s.root + "/log").read()[-400:])
verdict(not os.path.exists(f), "20250101.seg is " + ("still there" if os.path.exists(f) else "gone"))
