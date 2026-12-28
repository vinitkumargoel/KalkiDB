"""Code with a scope that is no object must not be written as broken BSON."""
import bson.errors
from lab import *

refused = lambda r: str(r).startswith("ERROR")
CASES = [
    (f"scope {x}", "function(){return {c: Code('x', %s), z: 1}}" % x, refused) for x in ("5", "null", "'s'")
] + [(f"scope {x}", "function(){return {c: Code('x', %s), z: 1}}" % x, lambda r: not str(r).startswith("ERROR")) for x in ("{a: 1}", "[1]")]
s = Server()
bad = 0
for what, body, want in CASES:
    try:
        got = script(s.c, body)
    except bson.errors.InvalidBSON as e:
        got = f"broken BSON: {e}"
    ok = not str(got).startswith("broken") and (want(got) if callable(want) else got == want)
    bad += not ok
    print("ok " if ok else "BUG", what, "->", got)
verdict(bad > 0, f"{bad} of {len(CASES)} cases differ")
