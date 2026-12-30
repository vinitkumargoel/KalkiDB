"""One message with an impossible term must not keep a set from having a primary."""
from guarded import *

s = guarded_set(3)
member_wire(s[0]).run({"replSetHeartbeat": "rs0", "term": Int64(2**63 - 1), "fromId": Int64(1)})
time.sleep(1)
up = lambda x: x.p is not None and x.p.poll() is None
there = until(lambda: any(up(x) and attempt(lambda: primary(x)) is True for x in s), 25)
print("alive:", [up(x) for x in s])
verdict(not there, "no primary any more" if not there else "there is a primary", dead_ok=False)
