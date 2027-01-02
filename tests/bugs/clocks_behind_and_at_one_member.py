"""What is locked or kept while the clock is days behind is so from the right day on, and a member whose clock leaps, one that only follows, doesn't date what the others write."""
import datetime
from s3_lab import *
from common.shims import shim
if not sys.platform.startswith("linux"):
    skip("it puts a library between the server and the system, which works on Linux alone")
os.makedirs(HOME, exist_ok=True)
CLOCK, DAY = f"{HOME}/ahead", 86400
JUMPS = {"LD_PRELOAD": shim("clock"), "CLOCK": CLOCK}


def ahead(seconds, wait=1.3):
    with open(CLOCK + ".new", "w") as o:
        o.write(str(seconds))
    os.replace(CLOCK + ".new", CLOCK)
    time.sleep(wait)


ahead(0, 0)
now = lambda: datetime.datetime.now(datetime.timezone.utc)
f = Files(env=JUMPS)
f.s3.create_bucket(Bucket="kept", ObjectLockEnabledForBucket=True)
f.s3.put_object_lock_configuration(Bucket="kept", ObjectLockConfiguration={"ObjectLockEnabled": "Enabled", "Rule": {"DefaultRetention": {"Mode": "COMPLIANCE", "Days": 30}}})
f.s3.put_object(Bucket="kept", Key="first", Body=b"1")
for restarted in (False, True):
    key = f"restarted {restarted}"
    if restarted:
        f.s.stop()
    ahead(-40 * DAY)
    if restarted:
        f.s.start()
    # (signed requests need the right time, so the file comes as the dashboard would store it)
    import botocore.auth
    real = getattr(botocore.auth, "get_current_datetime", None)
    if real:
        botocore.auth.get_current_datetime = lambda *a, **k: real(*a, **k) - datetime.timedelta(days=40)
    said = why(f.s3.put_object, Bucket="kept", Key=key, Body=b"2")
    if real:
        botocore.auth.get_current_datetime = real
    ahead(0)
    if said:
        print("not stored while behind:", said)
        continue
    h = f.s3.head_object(Bucket="kept", Key=key)
    left = (h["ObjectLockRetainUntilDate"] - now()).total_seconds() / DAY
    check(left > 29, f"{key}: what came while the clock was behind is locked for {left:.1f} more days")
f.s.kill()

# a member that only follows
ahead(0, 0)
s = [Server("--replSet", "rs0", start=False) for _ in range(3)]
s[2].env = JUMPS
for x in s:
    x.start() or setup(x.log()[-1000:])
initiate(s)
c = s[0].c.t.get_collection("c", write_concern=pymongo.WriteConcern(3, wtimeout=15000))
c.insert_one({})
ahead(3 * 365 * DAY, 4)
attempt(c.insert_one, {"while": "ahead"})
at = s[0].run({"hello": 1})["lastWrite"]["opTime"]["ts"].time - time.time()
check(at < DAY, f"the log of the primary is {at / DAY:.0f} days ahead")
ahead(0, 2)
said = attempt(c.insert_one, {"all": "well"})
check(not isinstance(said, str), f"and all go on: {str(said)[:100]}")
done()
