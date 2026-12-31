"""Two collMods at the same moment, one with a validator and one with something else: both were confirmed, so both have to hold."""
from lab import *

s = Server()
lost = 0
a, b = Wire(s.port), Wire(s.port)
ROUNDS = 3000
for i in range(ROUNDS):
    if i % 100 == 0:
        a.run({"drop": "c"}, "t")
        a.ok({"create": "c"}, "t")
    a.ok({"collMod": "c", "validator": {}, "validationAction": "error"}, "t")
    a.send({"collMod": "c", "validator": {"n": i}, "$db": "t"})
    b.send({"collMod": "c", "changeStreamPreAndPostImages": {"enabled": i % 2 == 0}, "$db": "t"})
    ra, rb = a.recv(), b.recv()
    if ra.get("ok") != 1 or rb.get("ok") != 1:
        setup(f"{ra} {rb}")
    o = a.ok({"listCollections": 1, "filter": {"name": "c"}}, "t")["cursor"]["firstBatch"][0]["options"]
    lost += o.get("validator") != {"n": i}
verdict(lost > 0, f"in {lost} of {ROUNDS} rounds the confirmed validator is gone")
