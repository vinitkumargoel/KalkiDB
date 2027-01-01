"""The doors for files: a page opened with a link runs no scripts, a job made over S3 is in the change log, a query that compares for ever ends, and a short SFTP session fills no disk."""
import urllib.request
from lab import *
try:
    import boto3, botocore, paramiko
    from botocore.config import Config
except ImportError:
    skip("needs: pip install boto3 paramiko")

bad = []
def check(good, what):
    print("ok  " if good else "BUG ", what)
    if not good:
        bad.append(what)
s3, sftp, d = port(), port(), servers.folder()
s = Server("--auth", "--s3", f"127.0.0.1:{s3}", "--sftp", f"127.0.0.1:{sftp}", dir=d)
s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
c = pymongo.MongoClient("127.0.0.1", s.port, username="boss", password="pw", directConnection=True)
k = c.admin.command({"manageS3Keys": "create", "label": "all", "access": [{"bucket": None, "level": "manage"}]})
client = lambda what="s3", **more: boto3.client(what, endpoint_url=f"http://127.0.0.1:{s3}", aws_access_key_id=k["id"], aws_secret_access_key=k["secret"], region_name="us-east-1", config=Config(retries={"total_max_attempts": 1}, **{"signature_version": "s3v4", **more}))
b = client()
b.create_bucket(Bucket="site")
b.put_bucket_website(Bucket="site", WebsiteConfiguration={"IndexDocument": {"Suffix": "index.html"}})
b.put_object(Bucket="site", Key="x.html", Body=b"<script>1</script>", ContentType="text/html")
with urllib.request.urlopen(b.generate_presigned_url("get_object", Params={"Bucket": "site", "Key": "x.html"})) as r:
    check("sandbox" in (r.headers["Content-Security-Policy"] or ""), "a page that is opened with a link has no scripts")

tag = b.put_object(Bucket="site", Key="list.csv", Body=b"site,x.html\n")["ETag"]
b.create_bucket(Bucket="target")
# (some versions of boto3 put the account before the address)
ask = socket.getaddrinfo
socket.getaddrinfo = lambda host, *a, **k: ask("127.0.0.1" if str(host).endswith(".127.0.0.1") else host, *a, **k)
job = client("s3control", inject_host_prefix=False, signature_version=None).create_job(AccountId="123456789012", ConfirmationRequired=False, Report={"Enabled": False}, Priority=1, RoleArn="arn:aws:iam::123456789012:role/any", ClientRequestToken="a",
    Operation={"S3PutObjectCopy": {"TargetResource": "arn:aws:s3:::target"}}, Manifest={"Spec": {"Format": "S3BatchOperations_CSV_20180820", "Fields": ["Bucket", "Key"]}, "Location": {"ObjectArn": "arn:aws:s3:::site/list.csv", "ETag": tag.strip('"')}})["JobId"]
noted = lambda: b"".join(open(f"{d}/changes/{f}", "rb").read() for f in os.listdir(d + "/changes"))
check(until(lambda: b"job" in noted(), 5), "the change log tells of a job")

t = paramiko.Transport(("127.0.0.1", sftp))
t.connect(username=k["id"], password=k["secret"])
f = paramiko.SFTPClient.from_transport(t)
from paramiko.sftp import CMD_WRITE
h = f.open("/target/gaps", "wb")
said = None
for i in range(1, 9):
    try:
        f._request(CMD_WRITE, h.handle, paramiko.sftp.int64(i * (60 << 20)), b"")
    except OSError as e:
        said = str(e)
        break
print("   after", i, "gaps:", said)
h.close()   # (it says nothing of an error)
time.sleep(1)
size = sum(o["Size"] for o in b.list_objects_v2(Bucket="target", Prefix="gaps").get("Contents", []))
check(size < 100 << 20, f"{size >> 20} MB: what was not sent does not fill the disk")
t.close()

b.put_object(Bucket="site", Key="long.csv", Body=b"a" * 1_000_000 + b"\n")
t0 = time.time()
said = None
try:
    r = client(read_timeout=60).select_object_content(Bucket="site", Key="long.csv", ExpressionType="SQL", Expression=f"select count(*) from s3object where _1 like '%{'a' * 100_000}b'", InputSerialization={"CSV": {}}, OutputSerialization={"CSV": {}})
    list(r["Payload"])
except Exception as e:
    said = f"{type(e).__name__}: {e}"
print("  ", round(time.time() - t0), "s:", said)
check(time.time() - t0 < 50, "a query that compares for very long ends")
verdict(bool(bad), "; ".join(bad) if bad else "all as it should be")
