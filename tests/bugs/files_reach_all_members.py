"""Files in a replica set: a member that was behind gets the content of files that came in parts, and a change that is sent again is not
confirmed before a majority has the first one."""
from guarded import *
try:
    import boto3
    from botocore.config import Config
    from botocore.exceptions import ClientError
except ImportError:
    skip("needs: pip install boto3")
import glob

s, at = [], {}
for _ in range(3):
    p = port()
    s.append(Server("--replSet", "rs0", "--keyFile", key_file(), "--s3", f"127.0.0.1:{p}"))
    at[s[-1]] = p
initiate(s, settings={"electionTimeoutMillis": 15000, "heartbeatIntervalMillis": 500})
s[0].c.admin.command("createUser", "root", pwd="pw", roles=["root"])
k = sign(s[0]).admin.command({"manageS3Keys": "create", "label": "all", "access": [{"bucket": None, "level": "manage"}]})
door = lambda m: boto3.client("s3", endpoint_url=f"http://127.0.0.1:{at[m]}", aws_access_key_id=k["id"], aws_secret_access_key=k["secret"], region_name="us-east-1",
                              config=Config(retries={"total_max_attempts": 1}, s3={"addressing_style": "path"}, read_timeout=60, connect_timeout=3))
a, bad = door(s[0]), []
a.create_bucket(Bucket="bkt")
a.create_bucket(Bucket="old")
a.put_bucket_versioning(Bucket="old", VersioningConfiguration={"Status": "Enabled"})
late = s[2]
stop = lambda m: m.p.send_signal(signal.SIGSTOP)
go = lambda m: m.p.send_signal(signal.SIGCONT)

parts = [os.urandom(5 << 20), os.urandom(1 << 20)]
stop(late)
for n in range(3):
    up = a.create_multipart_upload(Bucket="bkt", Key=f"large{n}")["UploadId"]
    tags = [{"PartNumber": i + 1, "ETag": a.upload_part(Bucket="bkt", Key=f"large{n}", UploadId=up, PartNumber=i + 1, Body=parts[i])["ETag"]} for i in range(2)]
    a.complete_multipart_upload(Bucket="bkt", Key=f"large{n}", UploadId=up, MultipartUpload={"Parts": tags})
go(late)


def has():
    """How many of the three files are there whole, by samples of their content."""
    all_ = b"".join(open(f, "rb").read() for f in glob.glob(late.dir + "/files/*") if os.path.isfile(f))
    return min(all_.count(p[1000:1032]) for p in parts)


there = until(lambda: has() >= 1, 40, 1)
says = sign(late).admin.command("replSetGetStatus").get("files")
print("a member that was behind:", "has them" if there else "lacks them", "| it says", says)
if not there and not says:
    bad.append("a member lacks files and says that it has all")

a.put_object(Bucket="bkt", Key="gone", Body=b"x")
v = a.put_object(Bucket="old", Key="a", Body=b"x")["VersionId"]
time.sleep(2)
[stop(m) for m in s[1:]]
time.sleep(1)
said = {}


def ask(what, f):
    try:
        f(door(s[0]))
        said[what] = "done"
    except Exception as e:
        said[what] = type(e).__name__ + " " + str(e)[:100]


change = {"delete several": lambda c: c.delete_objects(Bucket="bkt", Delete={"Objects": [{"Key": "gone"}]}),
          "delete a version": lambda c: c.delete_object(Bucket="old", Key="a", VersionId=v),
          "versioning": lambda c: c.put_bucket_versioning(Bucket="bkt", VersioningConfiguration={"Status": "Enabled"})}
ts = []
for n in ("first", "again"):
    for what, f in change.items():
        ts.append(threading.Thread(target=ask, args=((what, n), f), daemon=True))
        ts[-1].start()
    time.sleep(1.5)
time.sleep(4)
early = [what for (what, n), r in said.items() if r == "done"]
print("without a majority:", said)
if early:
    bad.append(f"confirmed without a majority: {early}")
[go(m) for m in s[1:]]
[t.join(60) for t in ts]
verdict(bool(bad), "; ".join(bad) if bad else "all members have all, and nothing is confirmed early", dead_ok=True)
