"""An error quotes the beginning of what it is about, and not megabytes of it."""
from lab import *

s = Server()
long = {}
for name, q in {"$where": {"$where": "(" * 2_000_000}, "an operator": {"a": {"$" + "x" * 2_000_000: 1}}, "a top operator": {"$" + "x" * 2_000_000: 1}}.items():
    s.c.t.c.insert_one({"a": 1})
    r = s.run({"find": "c", "filter": q}, "t")
    print(name, r["ok"], len(r.get("errmsg", "")))
    if r["ok"] or len(r["errmsg"]) > 3000:
        long[name] = len(r.get("errmsg", ""))
verdict(bool(long), f"errors of this many characters: {long}" if long else "errors are short")
