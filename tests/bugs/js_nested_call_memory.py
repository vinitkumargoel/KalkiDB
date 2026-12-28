"""Compiling nested immediately invoked functions must not take memory of depth x size (here 100 x 2 MB)."""
from lab import *

import platform
if platform.system() != "Linux":
    skip("peak memory is read from /proc")
s = Server()


def peak():
    return int(next(l for l in open(f"/proc/{s.p.pid}/status") if l.startswith("VmHWM")).split()[1]) >> 10


def nested(depth):
    b = "var s='" + "a" * 2_000_000 + "';"
    for _ in range(depth):
        b = "(function(){" + b + "})()"
    return "function(){return 7;" + b + "}"


first = script(s.c, nested(1))
flat = peak()
second = script(s.c, nested(100))
deep = peak()
if (first, second) != (7, 7):
    setup(f"the scripts gave {first!r} and {second!r}")
verdict(deep - flat > 100, f"peak MB at depth 1 and 100: {flat}, {deep}")
