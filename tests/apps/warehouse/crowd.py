"""Many analysts ask for heavy reports over the millions of rows of big.py at once; every answer must be what one alone gets.
usage: crowd.py mongo|kalki [seconds] [analysts]   (after big.py, with little memory: KEEP=1 ./servers.sh start 2g 2)"""
import multiprocessing as mp, random, sys, time
from collections import Counter
from compare import *
import big
NAMES = ["sessions", "bought_again", "running_total", "thirty_days", "rank_all", "sort_all", "per_order", "histogram", "distinct_buyers", "big_facet", "rfm", "cube", "two_groups", "join_all"]
def ask(s, n):
    c, p, order = big.heavy()[n]; r, t = run(lambda d: list(d[c].aggregate(p, allowDiskUse=True, maxTimeMS=170000)), database(s, "wh_big"))
    return (sorted(r, key=key) if isinstance(r, list) else r), t
def one(s, i, end, right, q):
    r = random.Random(i)
    while time.time() < end:
        n = r.choice(NAMES); x, t = ask(s, n)
        bad = x["error"] if isinstance(x, dict) else "wrong" if n != "sessions" and same(right[n], x) else "ok"
        q.put((n, bad, t, str(x)[:300] if bad != "ok" else ""))
if __name__ == "__main__":
    s, secs, k = sys.argv[1], float(sys.argv[2]) if len(sys.argv) > 2 else 60, int(sys.argv[3]) if len(sys.argv) > 3 else 16
    right = {n: ask(s, n)[0] for n in NAMES}; q = mp.Queue(); end = time.time() + secs
    ps = [mp.Process(target=one, args=(s, i, end, right, q)) for i in range(k)]; [p.start() for p in ps]; c = Counter(); slow = Counter(); told = set()
    while any(p.is_alive() for p in ps) or not q.empty():
        try: n, bad, t, x = q.get(timeout=1)
        except Exception: continue
        c[bad] += 1; slow[n] = max(slow[n], round(t, 1))
        if bad != "ok" and (n, bad) not in told: told.add((n, bad)); print(n, bad, x)
    print(s, dict(c), "slowest", slow.most_common(4))
