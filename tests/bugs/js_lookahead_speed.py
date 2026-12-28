"""The look-ahead for an async arrow must take time in step with the script, also over what opens and never closes."""
from lab import *

s = Server()
bad = 0
for what, part in (("comments", "/* "), ("backticks", "\\`"), ("patterns", "=/["), ("quotes", "\\'")):
    body = "function(){return async (a " + ("`" if what == "backticks" else "'" if what == "quotes" else "") + part * 150_000 + "}"
    start = time.time()
    got = script(s.c, body)
    took = time.time() - start
    ok = str(got).startswith("ERROR") and took < 5
    bad += not ok
    print("ok " if ok else "BUG", f"{what}: {took:.1f} s", str(got)[:60])
verdict(bad > 0, f"{bad} scripts took too long")
