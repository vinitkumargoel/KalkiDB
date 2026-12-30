"""Makes a report of fuzz.py as short as it goes while KalkiDB still takes many times as long as MongoDB.
usage: shrink.py <seed> <number> [times slower, 5] [what else fuzz.py was given] (fuzz.py's data of that seed must be there)"""
import subprocess, sys, copy, time, pprint
seed, num, ratio = sys.argv[1], sys.argv[2], float(sys.argv[3]) if len(sys.argv) > 3 else 5
sys.argv = ["fuzz.py", "--seed", seed, "--only", num, "--seconds", "100", "--keep"] + sys.argv[4:]
import io, contextlib
with contextlib.redirect_stdout(io.StringIO()):
    import fuzz
    c, p = fuzz.main()[:2]
def t(d, p):
    best = 9
    for _ in range(3):
        a = time.perf_counter()
        try: list(d[c].aggregate(p, maxTimeMS=3000)); 
        except Exception as e:
            if getattr(e, "code", 0) != 50: return None
        best = min(best, time.perf_counter() - a)
        if best > .5: break
    return best
def slow(p):
    b = t(fuzz.K, p)
    if b is None or b < .015: return None
    a = t(fuzz.M, p)
    return a and (a, b) if a and b / a > ratio else None
def smaller(x):
    """Every way to leave one thing out."""
    if isinstance(x, list):
        for i in range(len(x)):
            yield x[:i] + x[i + 1:]
        for i in range(len(x)):
            for y in smaller(x[i]): yield x[:i] + [y] + x[i + 1:]
    elif isinstance(x, dict):
        for k in x:
            if len(x) > 1: yield {a: b for a, b in x.items() if a != k}
        for k in x:
            for y in smaller(x[k]): yield {**x, k: y}
got = slow(p); assert got, "not slower now"
end = time.time() + 50
again = True
while again and time.time() < end:
    again = False
    for q in smaller(p):
        if time.time() > end: break
        if s := slow(q): p, got, again = q, s, True; break
print(seed, num, "MongoDB %.4f s, KalkiDB %.4f s" % got, c, p)
