"""Somebody who sends wrong passwords for a user all the time, from the same address, does not keep that user from the numbers for monitoring: the right password waits, and gets its turn."""
import base64, http.client
from lab import *

m = port()
s = Server("--auth", "--metrics", f"127.0.0.1:{m}")
s.c.admin.command("createUser", "mon", pwd="pw", roles=["root"])

def get(pwd, timeout=20):
    h = http.client.HTTPConnection("127.0.0.1", m, timeout=timeout)
    try:
        h.request("GET", "/metrics", headers={"Authorization": "Basic " + base64.b64encode(f"mon:{pwd}".encode()).decode()})
        return h.getresponse().status
    except (OSError, http.client.HTTPException) as e:
        return type(e).__name__
    finally:
        h.close()

if get("pw") != 200:
    setup("no numbers")
s.stop()   # afterwards no sign-in of late is remembered
if not s.start():
    setup("no second start")
over, wrong = threading.Event(), []
def noise():
    while not over.is_set():
        wrong.append((time.time(), get("bad")))
all_ = [threading.Thread(target=noise) for _ in range(4)]
[t.start() for t in all_]
time.sleep(8)
got = []
for _ in range(5):
    t = time.time()
    got.append((get("pw"), round(time.time() - t, 1)))
since = time.time()
time.sleep(5)
over.set()
[t.join() for t in all_]
n = sum(t > since and r == 401 for t, r in wrong)
print("the right one:", got, "and", n, "wrong ones were looked at in 5 s")
if n > 15:
    setup(f"guessing is not slow: {n}")
verdict(any(g[0] != 200 for g in got), f"the right password: {got}")
