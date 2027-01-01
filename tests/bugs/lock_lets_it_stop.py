"""A server whose files are locked by fsync ends when it is told to, also while it was deleting what had expired; and a second request for
the lock keeps to its time limit and can be ended."""
from lab import *
import datetime, signal
s = Server()
c, bad = s.c, []
c.admin.command("setParameter", 1, ttlMonitorEnabled=False)
c.admin.command("setParameter", 1, ttlMonitorSleepSecs=1)
c.t.a.create_index("d", expireAfterSeconds=1)
old = datetime.datetime(2020, 1, 1)
for i in range(10):
    c.t.a.insert_many([{"d": old} for _ in range(20000)])
# a write that goes on holds up the first lock
def slow():
    w = Wire(s.port, 60)
    w.run({"update": "b", "updates": [{"q": {"$expr": {"$function": {"body": "function(){const e=Date.now()+8000;while(Date.now()<e){};return true}", "args": [], "lang": "js"}}}, "u": {"$set": {"x": 1}}}]}, "t")
def lock(ms, out):
    t = time.time()
    out.append(Wire(s.port, 60).run({"fsync": 1, "lock": True, "fsyncLockAcquisitionTimeoutMillis": ms}))
    out.append(time.time() - t)
c.t.b.insert_one({"_id": 1})
first, second = [], []
th = [threading.Thread(target=slow), threading.Thread(target=lock, args=(30000, first)), threading.Thread(target=lock, args=(1000, second))]
for t in th:
    t.start()
    time.sleep(.5)
[t.join() for t in th[1:]]
print("first", first, "second", second)
if second[1] > 4:
    bad.append(f"the second lock waited {second[1]:.0f} s with one second allowed")
while s.run({"fsyncUnlock": 1}).get("lockCount", 0) > 0:
    pass
th[0].join()
c.admin.command("setParameter", 1, ttlMonitorEnabled=True)
n = c.t.a.estimated_document_count()
end = time.time() + 20
while c.t.a.estimated_document_count() == n and time.time() < end:
    time.sleep(.01)
c.admin.command("fsync", lock=True)
print("locked with", c.t.a.estimated_document_count(), "left")
time.sleep(1)
s.p.send_signal(signal.SIGTERM)
try:
    s.p.wait(15)
except Exception:
    bad.append("it did not end within 15 s of SIGTERM")
    s.p.kill()
verdict(bad, "; ".join(bad) or "it ends", dead_ok=True)
