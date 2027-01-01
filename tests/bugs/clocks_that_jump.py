"""A server's clock goes ahead, by seconds, hours or years, and back. What was ended stays ended, what is locked stays locked, a second step of the sign-in goes on with the right code, and a restore to a time has all that was written before it."""
import base64, datetime, hashlib, hmac
from s3_lab import *
from common.shims import shim
import dashboard
if not sys.platform.startswith("linux"):
    skip("it puts a library between the server and the system, which works on Linux alone")

os.makedirs(HOME, exist_ok=True)
CLOCK, TO = f"{HOME}/ahead", f"{HOME}/backup"
os.makedirs(TO)


def ahead(seconds, wait=1.3):
    with open(CLOCK + ".new", "w") as o:
        o.write(str(seconds))
    os.replace(CLOCK + ".new", CLOCK)
    time.sleep(wait)


ahead(0, 0)
DAY = 86400
s = Server("--replSet", "one", "--backupTo", TO, "--backupEvery", "1", start=False)
s.env = {"LD_PRELOAD": shim("clock"), "CLOCK": CLOCK}
if not s.start():
    setup(s.log()[-1500:])
s.initiate("one")
c = s.client().t.a
c.insert_one({"_id": "before"})
time.sleep(2.5)
ahead(40 * DAY)
c.insert_one({"_id": "while ahead"})
ahead(0, 3)
c.insert_one({"_id": "corrected"})
time.sleep(3)
at = datetime.datetime.now(datetime.timezone.utc)
time.sleep(2)
c.insert_one({"_id": "later"})
time.sleep(3)
s.stop()
out = f"{HOME}/restored"
r = subprocess.run([PROGRAM, "restore", "--from", TO, "--dbpath", out, "--before", at.strftime("%Y-%m-%dT%H:%M:%SZ")], capture_output=True, text=True)
if r.returncode == 0:
    back = Server("--replSet", "one", dir=out)
    got = {d["_id"] for d in back.client().t.a.find({}, max_time_ms=8000)} if until(lambda: back.run({"hello": 1}).get("isWritablePrimary") or back.run({"hello": 1}).get("secondary") is not None, 10) else set()
    check("corrected" in got and "later" not in got, f"a restore to a time has what was written before it: {sorted(got)}")
    back.kill()
else:
    check("--before 1" in r.stderr, f"a restore to a time that came twice says how to name the moment: {r.stderr.strip()[-250:]}")

f = Files(env={"LD_PRELOAD": shim("clock"), "CLOCK": CLOCK})
# temporary keys
f.s3.create_bucket(Bucket="one")
k = f.key({"bucket": "one", "level": "manage"})
new = lambda: f.a.command({"temporaryS3Keys": "create", "label": "v", "seconds": 7 * 3600})
works = lambda t: code_of(f.client((t["id"], t["secret"]), token=t["token"]).list_objects_v2, Bucket="one") is None
a, b = new(), new()
if not works(a):
    setup("a temporary key doesn't work")
ahead(-3)
f.a.command({"temporaryS3Keys": "end", "of": "boss@admin"})
ahead(0)
check(not works(a), "keys that were ended together are ended, though the clock was behind then")
a = new()
if works(a):
    f.a.command({"temporaryS3Keys": "end", "id": a["id"]})
ahead(8 * 3600)
f.admin()
attempt(f.a.command, {"temporaryS3Keys": "end", "id": b["id"]})
ahead(0)
f.admin()
check(not works(a), "a key that was ended stays so after the clock was ahead")

# the second step of the sign-in
def code(secret, off=0):
    h = hmac.new(base64.b32decode(secret + "=" * (-len(secret) % 8)), struct.pack(">Q", int((time.time() + off) // 30)), hashlib.sha1).digest()
    return str((struct.unpack(">I", h[h[19] & 15:][:4])[0] & 0x7FFFFFFF) % 10**6).zfill(6)


w = dashboard.Web(f.dash)
until(lambda: w.sign_in(pwd="pw") == "ok")
secret = w.ask("twostep", {"do": "begin", "pwd": "pw"})["secret"]
w.ask("twostep", {"do": "on", "code": code(secret), "pwd": "pw"})
ahead(3600)
dashboard.Web(f.dash).sign_in(pwd="pw", code=code(secret, 3600))
ahead(0)
said = until(lambda: dashboard.Web(f.dash).sign_in(pwd="pw", code=code(secret)) == "ok", 65, 5)
check(said, "the right code opens again after the clock was ahead")

# locks: steps that are small one by one
f.s3.create_bucket(Bucket="locked", ObjectLockEnabledForBucket=True)
v = f.s3.put_object(Bucket="locked", Key="a", Body=b"1", ObjectLockMode="COMPLIANCE", ObjectLockRetainUntilDate=datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(seconds=300))["VersionId"]
for i in range(1, 9):
    ahead(i * 55)
import botocore.auth
botocore.auth.get_current_datetime = lambda remove_tzinfo=True: datetime.datetime.now(datetime.timezone.utc).replace(tzinfo=None) + datetime.timedelta(seconds=440)
said = code_of(f.s3.delete_object, Bucket="locked", Key="a", VersionId=v)
check(said == "AccessDenied", f"a locked file stays while the clock goes ahead in small steps: {said}")
done()
