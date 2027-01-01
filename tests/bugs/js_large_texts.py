"""A script that has functions of the library read a text many times over, or one very long one, is held to its memory and its time."""
from lab import *

s = Server()
rss = lambda: int(next(l for l in open(f"/proc/{s.p.pid}/status") if l.startswith("VmHWM")).split()[1]) >> 10
if not os.path.exists("/proc/self/status"):
    skip("peak memory is read from /proc")
bad, before = [], None
make = "var s='ab'.repeat(5e6), a=[]; for (var i=0;i<%d;i++) a.push(s+i);"
script(s.c, "function(){return 1}")
before = rss()
for what in ("a.sort().length", "Math.max.apply(null,a)", "new Set(a).size", "a.map(x=>Object.freeze(new String(x))).length", "a.indexOf('x')", "a.join('').length"):
    r = script(s.c, "function(){" + make % 150 + "return " + what + "}")
    peak = rss()
    print(f"{what}: {str(r)[:80]}, peak {peak} MB")
    if peak - before > 1500:
        bad.append(f"{what} takes {peak - before} MB")
        break
digits = "var d='1'.repeat(3e7); "
for what in ("Number(d)", "BigInt(d)", "parseFloat(d)", "Date.parse(d)", "NumberLong(d)", "NumberDecimal(d)", "new Date(d)"):
    start = time.time()
    r = attempt(lambda: list(s.c.t.aggregate([{"$documents": [{"_id": 1}]}, {"$project": {"r": {"$function": {"body": "function(){" + digits + "for(;;) { try { " + what + " } catch (e) {} }}", "args": [], "lang": "js"}}}}], maxTimeMS=1000)))
    took = time.time() - start
    print(f"{what}: {took:.1f} s, {str(r)[:80]}")
    if took > 12:
        bad.append(f"{what} goes on for {took:.0f} s with a limit of 1 s")
verdict(bool(bad), "; ".join(bad) or "held to both")
