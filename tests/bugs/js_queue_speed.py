"""A Map or Set used as a queue, walked and emptied over and over, must not get slower with every entry that has been."""
from lab import *

s = Server()
bad = 0
for what, body in (
    ("set, for of", "const q=new Set([0]);let n=0;while(n<120000){for(const x of q){q.delete(x);q.add(x+1);n++;break}}return n"),
    ("set, keys().next()", "const q=new Set([0]);let n=0;while(n<120000){const x=q.keys().next().value;q.delete(x);q.add(x+1);n++}return n"),
    ("map, forEach and clear", "const q=new Map;let n=0;while(n<120000){q.set(n,1);q.forEach(()=>{});q.clear();n++}return n"),
):
    start = time.time()
    got = script(s.c, "function(){" + body + "}")
    took = time.time() - start
    ok = got == 120000 and took < 4
    bad += not ok
    print("ok " if ok else "BUG", f"{what}: {took:.1f} s", str(got)[:80])
verdict(bad > 0, f"{bad} scripts took too long")
