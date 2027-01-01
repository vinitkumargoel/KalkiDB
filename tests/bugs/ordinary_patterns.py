"""Patterns that people write to check a form answer for every text, in little time."""
from lab import *

s = Server()
c = s.c.t.c
CASES = [(r"^(\w+\s?)*$", "this is a fairly ordinary sentence!", "ok value"), ("^(a+)+$", "a" * 30 + "!", "aaa"), ("^(a|aa)+$", "a" * 40 + "!", "aaa"),
         (r"^(\d+\s?)*$", "1" * 30 + "x", "12 3"), (r"^([a-z]+)*\d", "a" * 30 + "!", "ab1"),
         (r"(?=a)(?:[^a])??((?:(?:(?:(?:\d)*+|[ab]))?((?:\w)+))+?)\d$", "abaababbbbbb", "ab1")]
bad = []
for i, (p, no, yes) in enumerate(CASES):
    c.insert_many([{"i": i, "s": no}, {"i": i, "s": yes}])
    t = time.time()
    r = attempt(lambda: [d["s"] for d in c.find({"i": i, "s": {"$regex": p}})])
    print(p, r, round(time.time() - t, 2), "s")
    if r != [yes] or time.time() - t > 5:
        bad.append(p)
verdict(bool(bad), f"no answer for {bad}" if bad else "all are answered")
