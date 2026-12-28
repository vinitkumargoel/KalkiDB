"""A RegExp with a NUL in its source must not be written as broken BSON."""
import bson.errors
from lab import *

refused = lambda r: str(r).startswith("ERROR")
CASES = [
    ("inside an object", "function(){return {r: new RegExp('a\\u0000b'), z: 1}}", refused),
    ("the whole value", "function(){return new RegExp('a\\u0000b')}", refused),
    ("without NUL", "function(){return {r: /ab/i.source}}", {"r": "ab"}),
]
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
