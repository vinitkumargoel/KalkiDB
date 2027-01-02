"""One key can't take all connections for files over SFTP: another still gets in, and the sessions that are open fit in the memory there is."""
import resource
from s3_lab import *

f = Files(limits={resource.RLIMIT_DATA: 1 << 30})
f.s3.create_bucket(Bucket="box")
one, two = (f.key({"bucket": "box", "level": "read"}) for _ in range(2))
held = []


def hold(k, want):
    """Opens so many connections with a session each; how many it got."""
    n = 0
    while n < want:
        try:
            c = f.sftp(k)
            c.listdir("/")
        except Exception:
            break
        held.append(c)
        n += 1
    return n


first = hold(one, 600)
second = hold(two, 20)
print(f"one key has {first} connections, the other {second} beside them, {f.memory()} MB")
check(0 < first < 384, f"one key doesn't get all connections: {first}")
check(second > 0, "another key still gets in")
check(f.s.run({"ping": 1}).get("ok") == 1, "and the server goes on")
for c in held:
    c.one.close()
check(until(lambda: hold(one, 1) == 1, 20), "once they are closed the key gets in again")
done()
