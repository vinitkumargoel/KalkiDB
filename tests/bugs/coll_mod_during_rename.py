"""A validator that a collMod has confirmed while the collection was being renamed has to be there under the new name."""
from lab import *

s = Server()
stop, lost, done = False, 0, 0


def others(k):
    """They want the catalog too, which makes the gap in the rename longer."""
    w, n = Wire(s.port), 0
    while not stop:
        w.run({"create": f"o{k}"}, "u")
        w.run({"drop": f"o{k}"}, "u")


ts = [threading.Thread(target=others, args=(k,)) for k in range(6)]
[t.start() for t in ts]
a, b = Wire(s.port), Wire(s.port)
end = time.time() + 45
while time.time() < end and lost < 3:
    for n in "xy":
        a.run({"drop": n}, "t")
    a.ok({"create": "x"}, "t")
    b.send({"renameCollection": "t.x", "to": "t.y", "$db": "admin"})
    a.send({"collMod": "x", "validator": {"n": 1}, "$db": "t"})
    ra, rb = a.recv(), b.recv()
    if rb.get("ok") != 1:
        setup(f"{rb}")
    if ra.get("ok") != 1:
        continue    # the rename came first
    done += 1
    lost += a.ok({"listCollections": 1, "filter": {"name": "y"}}, "t")["cursor"]["firstBatch"][0]["options"].get("validator") != {"n": 1}
stop = True
[t.join() for t in ts]
verdict(lost > 0, f"in {lost} of {done} cases the confirmed validator is gone")
