"""The change log has what was done to buckets over S3's protocol, and the commands of an administrator, and only the server's user can read it.
The log has one line for a sign-in that failed, whichever door it came to."""
import base64, http.client, stat
from lab import *
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(servers.__file__))), "security"))
import dashboard
try:
    import boto3
except ImportError:
    skip("boto3 is not here")

s3, dash, numbers = port(), port(), port()
d = servers.folder()
os.chmod(d, 0o755)
old = os.umask(0o022)
s = Server("--auth", "--s3", f"127.0.0.1:{s3}", "--dashboard", f"127.0.0.1:{dash}", "--metrics", f"127.0.0.1:{numbers}", dir=d)
os.umask(old)
s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
c = pymongo.MongoClient("127.0.0.1", s.port, username="boss", password="pw", directConnection=True)
k = attempt(c.admin.command, {"manageS3Keys": "create", "label": "shop", "access": [{"bucket": "photos", "level": "manage"}]})
if isinstance(k, str):
    setup(k)
b = boto3.client("s3", endpoint_url=f"http://127.0.0.1:{s3}", aws_access_key_id=k["id"], aws_secret_access_key=k["secret"], region_name="us-east-1")
b.create_bucket(Bucket="photos")
b.put_bucket_lifecycle_configuration(Bucket="photos", LifecycleConfiguration={"Rules": [{"ID": "a", "Status": "Enabled", "Filter": {"Prefix": ""}, "Expiration": {"Days": 1}}]})
b.put_object(Bucket="photos", Key="only-a-file", Body=b"x")
b.delete_object(Bucket="photos", Key="only-a-file")
b.delete_bucket(Bucket="photos")
c.admin.command({"applyOps": [{"op": "c", "ns": "shop.$cmd", "o": {"create": "v"}}]})
c.admin.command({"fsync": 1, "lock": True})
c.admin.command("fsyncUnlock")
c.admin.command("logRotate")
changes = d + "/changes"
time.sleep(.5)
said = b"".join(open(f"{changes}/{f}", "rb").read() for f in os.listdir(changes))
bad = [w for w in (b"photos", b"S3", b"lifecycle", b"applyOps", b"fsync", b"logRotate") if w not in said]
bad += ["a file is in it"] * (b"only-a-file" in said)
for p in [changes] + [f"{changes}/{f}" for f in os.listdir(changes)]:
    if stat.S_IMODE(os.stat(p).st_mode) & 0o077:
        bad.append(f"{p} can be read by others")
dashboard.Web(dash).sign_in("boss", "wrong-on-the-page")
h = http.client.HTTPConnection("127.0.0.1", numbers)
h.request("GET", "/metrics", headers={"Authorization": "Basic " + base64.b64encode(b"ann:wrong").decode()})
h.getresponse().read()
time.sleep(.3)
lines = [l for l in s.log().split("\n") if "sign-in failed" in l]
print(*lines, sep="\n")
bad += [f"no line for {w}" for w in ("boss", "ann") if not any(w in l for l in lines)]
bad += ["a password is in the log"] * ("wrong-on-the-page" in s.log())
verdict(bool(bad), f"{bad}" if bad else "all is there")
