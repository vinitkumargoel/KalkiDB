"""explain of an $or on many fields takes time in proportion to their number, not to its square."""
from lab import *

s = Server()
s.c.t.a.insert_one({"_id": 1})


def took(n):
    f = {"$or": [{f"f{i}": 1} for i in range(n)]}
    best = 1e9
    for _ in range(2):
        t = time.time()
        s.c.t.command("explain", {"find": "a", "filter": f}, verbosity="queryPlanner")
        best = min(best, time.time() - t)
    return best


small, large = took(4000), took(16000)
# four times the fields: about 4 times the time when linear, 16 when it grows with the square
verdict(large > 8 * small and large > 1, f"4000 fields {small:.2f} s, 16000 fields {large:.2f} s")
