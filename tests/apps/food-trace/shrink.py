"""Makes a case that differs as small as it gets. The fuzzers call smaller()."""
import os
from both import *

def smaller(colls, cmd, order=False, secs=20):
    """colls: {name: {"docs": [...], "indexes": [...], "create": {...}}}. Gives back the least collections and command that still differ."""
    import time; end = time.time() + secs; name = f"shrink{os.getpid()}"; x = Both(name)
    def bad(cs, c):
        x.each(lambda d: d.client.drop_database(name)); x.diffs.clear()
        for n, k in cs.items():
            if any("reply" not in s.run(name, {"create": n, **k.get("create", {})}) for s in (x.a, x.b)): return False
            if k.get("docs"): [s.run(name, {"insert": n, "documents": k["docs"]}) for s in (x.a, x.b)]
            if k.get("indexes"): [s.run(name, {"createIndexes": n, "indexes": k["indexes"]}) for s in (x.a, x.b)]
        return x.differ(x.a.run(name, c), x.b.run(name, c), order)
    first = bad(colls, cmd)
    if not first: return None
    kind = first[0]; same = lambda cs, c: (lambda d: d and d[0] == kind)(bad(cs, c))
    def cuts(v, keep=()):
        """Copies of a value with one thing less, large pieces first."""
        if isinstance(v, list):
            n = len(v); s = n
            while s:
                for i in range(0, n, s): yield v[:i] + v[i + s:]
                s //= 2
            for i, y in enumerate(v):
                for z in cuts(y, keep): yield v[:i] + [z] + v[i + 1:]
        elif isinstance(v, dict):
            for k in v:
                if k not in keep: yield {a: b for a, b in v.items() if a != k}
            for k in v:
                if k in ("aggregate", "cursor"): continue
                for z in cuts(v[k]): yield {**v, k: z}
    for n in list(colls):
        t = {a: k for a, k in colls.items() if a != n}
        if n not in str(cmd) and same(t, cmd): colls = t
    going = True
    while going and time.time() < end:
        going = False
        for n in list(colls):
            for part in ("docs", "indexes"):
                again = True
                while again and time.time() < end:
                    again = False
                    for z in cuts(colls[n].get(part, []), ("_id",)):
                        if time.time() > end: break
                        t = {**colls, n: {**colls[n], part: z}}
                        if same(t, cmd): colls = t; again = going = True; break
        again = True
        while again and time.time() < end:
            again = False
            for z in cuts(cmd):
                if time.time() > end: break
                if same(colls, z): cmd = z; again = going = True; break
    d = bad(colls, cmd); x.each(lambda d: d.client.drop_database(name)); return colls, cmd, d or first
