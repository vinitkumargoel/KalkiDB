"""A wildcard index takes about as long for a document with many arrays as for one with as many numbers."""
from lab import *

s = Server()
db = s.c.t
db.w.create_index([("$**", 1)])
db.w.insert_one({"warm": 1})


def took(names, v):
    t = time.time()
    db.w.insert_one({n: v for n in names})
    return time.time() - t


N = 60000
plain = took([f"n{i:06}" for i in range(N)], 1)
new = took([f"a{2 * i + 1:06}" for i in range(N)], [])  # paths the index has not seen
between = took([f"a{2 * i:06}" for i in range(N)], [])  # new ones that fall between the old
known = took([f"a{2 * i:06}" for i in range(N)], [])
print(f"{N} numbers {plain:.2f} s; empty arrays: new paths {new:.2f} s, between old ones {between:.2f} s, known ones {known:.2f} s")
worst = max(new, between, known)
verdict(worst > 1 and worst > 6 * plain, f"the slowest of the inserts with arrays took {worst:.2f} s, numbers took {plain:.2f} s")
