"""A copy job goes no further once the key that made it has a new secret; a policy that keeps a file from being read keeps its attributes too; and programs that rewrite large files with new headers can begin to."""
import json
from lab import *
try:
    import boto3
    from botocore.config import Config
    from botocore.exceptions import ClientError
except ImportError:
    skip("needs: pip install boto3")

at, bad = port(), []
s = Server("--auth", "--s3", f"127.0.0.1:{at}")
s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
a = pymongo.MongoClient("127.0.0.1", s.port, username="boss", password="pw", directConnection=True).admin
ask = socket.getaddrinfo
socket.getaddrinfo = lambda host, *x, **k: ask("127.0.0.1" if str(host).endswith(".127.0.0.1") else host, *x, **k)


def key(level="manage"):
    r = a.command({"manageS3Keys": "create", "label": level, "access": [{"bucket": None, "level": level}]})
    return r["id"], r["secret"]


def client(k, what="s3", **more):
    return boto3.client(what, endpoint_url=f"http://127.0.0.1:{at}", aws_access_key_id=k[0], aws_secret_access_key=k[1], region_name="us-east-1", config=Config(retries={"total_max_attempts": 1}, **more))


def code(f):
    try:
        f()
    except ClientError as e:
        return e.response["Error"]["Code"]


k = key()
b = client(k)
for name in ("src", "loot"):
    b.create_bucket(Bucket=name)
for i in range(5):
    b.put_object(Bucket="src", Key=f"a/{i}", Body=b"x")
gen = {"S3JobManifestGenerator": {"SourceBucket": "arn:aws:s3:::src", "EnableManifestOutput": False}}
who = {"AccountId": "123456789012"}
control = lambda k: client(k, "s3control", inject_host_prefix=False)
for new in (False, True):
    old = key()
    job = control(old).create_job(**who, Report={"Enabled": False}, Priority=1, RoleArn="arn:aws:iam::123456789012:role/any", Operation={"S3PutObjectCopy": {"TargetResource": "arn:aws:s3:::loot", "TargetKeyPrefix": str(new)}}, ManifestGenerator=gen, ConfirmationRequired=True, ClientRequestToken=str(new))["JobId"]
    if new:
        a.command("manageS3Keys", "renew", id=old[0])
    c = control(k)
    c.update_job_status(**who, JobId=job, RequestedJobStatus="Ready")
    state = lambda: c.describe_job(**who, JobId=job)["Job"]["Status"]
    until(lambda: state() in ("Complete", "Failed", "Cancelled"), 40)
    n = b.list_objects_v2(Bucket="loot", Prefix=str(new)).get("KeyCount")
    print("new secret" if new else "same secret", state(), n)
    if (n > 0) == new:
        bad.append(f"{n} files are copied for a key with {'a new' if new else 'the same'} secret")

b.put_object(Bucket="src", Key="private/s", Body=b"pin=4711")
b.put_bucket_policy(Bucket="src", Policy=json.dumps({"Version": "2012-10-17", "Statement": [{"Effect": "Deny", "Principal": "*", "Action": "s3:GetObject", "Resource": "arn:aws:s3:::src/private/*"}]}))
r = client(key("read"))
of = lambda key: code(lambda: r.get_object_attributes(Bucket="src", Key=key, ObjectAttributes=["ETag", "ObjectSize"]))
if of("private/s") != "AccessDenied":
    bad.append(f"the attributes of a file that can't be read: {of('private/s')}")
if of("a/1"):
    bad.append(f"no attributes: {of('a/1')}")


def begin(value):
    b.meta.events.register("before-sign.s3.CreateMultipartUpload", f := lambda request, **_: request.headers.add_header("x-amz-metadata-directive", value))
    r = code(lambda: b.create_multipart_upload(Bucket="src", Key="large"))
    b.meta.events.unregister("before-sign.s3.CreateMultipartUpload", f)
    return r


if r := begin("REPLACE"):
    bad.append(f"an upload in parts with x-amz-metadata-directive: {r}")
if not begin("NONSENSE"):
    bad.append("a directive that there is not is taken")
verdict(bool(bad), "; ".join(bad) or "as it should be")
