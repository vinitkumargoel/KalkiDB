"""The disk of a primary stands still while nothing but files is stored: another member takes over, as it does when documents are written, every file that was confirmed
is there, and the old primary comes back when its disk does."""
from guarded import *
from common.shims import shim
try:
    import boto3
    from botocore.config import Config
except ImportError:
    skip("needs: pip install boto3")
if not sys.platform.startswith("linux"):
    skip("it puts a library between the server and the system, which works on Linux alone")

s, at = [], {}
for n in range(3):
    p = port()
    s.append(Server("--replSet", "rs0", "--keyFile", key_file(), "--s3", f"127.0.0.1:{p}", start=False))
    s[-1].flag = f"{HOME}/stands{n}"
    s[-1].env = {"LD_PRELOAD": shim("stall"), "STALL": s[-1].flag}
    at[s[-1]] = p
    if not s[-1].start():
        setup(f"the server did not start:\n{s[-1].log()[-2000:]}")
initiate(s, settings={"electionTimeoutMillis": 3000, "heartbeatIntervalMillis": 500})
s[0].c.admin.command("createUser", "root", pwd="pw", roles=["root"])
k = sign(s[0]).admin.command({"manageS3Keys": "create", "label": "all", "access": [{"bucket": None, "level": "manage"}]})
door = lambda m: boto3.client("s3", endpoint_url=f"http://127.0.0.1:{at[m]}", aws_access_key_id=k["id"], aws_secret_access_key=k["secret"], region_name="us-east-1",
                              config=Config(retries={"total_max_attempts": 1}, s3={"addressing_style": "path"}, read_timeout=5, connect_timeout=2))
door(s[0]).create_bucket(Bucket="bkt")
go, stored, leads, bad = True, {}, [s[0]], []


def upload(n):
    i = 0
    while go:
        i += 1
        b = os.urandom(20_000)
        try:
            door(leads[0]).put_object(Bucket="bkt", Key=f"{n}-{i}", Body=b)
            stored[f"{n}-{i}"] = b
        except Exception:
            time.sleep(.2)


t = [threading.Thread(target=upload, args=(n,)) for n in range(3)]
[x.start() for x in t]
until(lambda: len(stored) > 30, 30)
time.sleep(3)   # (what the set wrote when it began is on the disk)
open(s[0].flag, "w").close()
start = time.monotonic()
new = until(lambda: next((m for m in s[1:] if primary(m)), None), 40)
took = time.monotonic() - start
if not new:
    bad.append("the disk of the primary stands still while files are stored, and nobody takes over")
else:
    print(f"another member took over after {took:.1f} s")
    leads[0], before = new, len(stored)
    if not until(lambda: len(stored) > before + 20, 30):
        bad.append("no file is stored after another member took over")
go = False
[x.join() for x in t]
os.remove(s[0].flag)
if s[0].p.poll() is None and not until(lambda: s[0].run({"hello": 1}).get("secondary") or primary(s[0]), 40):
    bad.append("the old primary does not come back when its disk does")
if new:
    m = until(lambda: next((m for m in s if m.p.poll() is None and primary(m)), None), 40)
    lost = [k for k, b in stored.items() if attempt(lambda: door(m).get_object(Bucket="bkt", Key=k)["Body"].read()) != b]
    if lost:
        bad.append(f"{len(lost)} of {len(stored)} confirmed files are lost")
verdict(bool(bad), "; ".join(bad) or f"another member took over after {took:.1f} s, and all {len(stored)} files are there")
