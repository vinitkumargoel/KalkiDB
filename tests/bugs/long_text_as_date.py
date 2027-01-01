"""Reading a long text as a date takes time with its length, not with the square of it."""
from lab import *

s = Server()
bad = []
for what, unit in (("spaces", " "), ("letters", "a"), ("digits", "1"), ("zone", "+"), ("words", "mon ")):
    took = []
    for n in (20_000, 200_000):
        text = (unit * n)[:n]   # alone, and behind a date
        at = time.time()
        said = attempt(lambda: list(s.c.t.aggregate([{"$documents": [{"s": text}, {"s": "2020-01-01" + text}]}, {"$project": {"d": {"$dateFromString": {"dateString": "$s", "onError": None}}}}], maxTimeMS=20000)))
        took.append(time.time() - at)
    print(what, [round(t, 3) for t in took])
    if took[1] > 2:
        bad.append(f"{what}: {took[1]:.1f} s")
verdict(bool(bad), "; ".join(bad) if bad else "quick")
