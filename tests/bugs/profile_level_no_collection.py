"""A profile command whose level is not 0, 1 or 2 must not make system.profile, as it leaves the profiler off."""
from lab import *

s = Server()
s.c.t.c.insert_one({})
for how in ({"slowms": 100}, {"sampleRate": 0.5}, {"filter": {"op": "query"}}):
    s.c.t.command("profile", 5, **how)
    if "system.profile" in s.c.t.list_collection_names():
        verdict(True, f"level 5 with {how} made system.profile")
s.c.t.command("profile", 1)
if "system.profile" not in s.c.t.list_collection_names():
    verdict(True, "level 1 did not make system.profile")
verdict(False, "only levels that turn the profiler on make system.profile")
