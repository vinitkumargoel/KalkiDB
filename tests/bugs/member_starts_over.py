"""A member that has made way for a copy of the others, or was ended early in one, has nothing but its place in the set. It took that for damaged
data, made way again, and so on for ever."""
from lab import *
a, b = replset(2)
a.c.t.c.insert_many([{"_id": i} for i in range(100)])
until(lambda: b.run({"count": "c", "$readPreference": {"mode": "secondaryPreferred"}}, "t").get("n") == 100, 20)
b.stop()
for f in os.listdir(b.dir):
    if f != "replset":
        p = f"{b.dir}/{f}"
        shutil.rmtree(p) if os.path.isdir(p) else os.remove(p)
up = b.start(20)
n = up and until(lambda: b.run({"count": "c", "$readPreference": {"mode": "secondaryPreferred"}}, "t").get("n") == 100, 20)
verdict(not n, f"started: {bool(up)}, has the others' documents: {bool(n)}")
