#!/usr/bin/env python3
"""Asks a server for every S3 action that content/guide/s3-compatibility.md names, and compares the answer with what the page says.

    pip install boto3 pymongo && python3 website/tools/check_s3.py target/release/kalkidb

"Works" has to be done, "Not there" has to be refused, and "Partly" has to do the one and refuse the other. Ends with 1 if the page is wrong.
"""
import datetime, json, os, pathlib, re, sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
os.environ["KALKIDB"] = str(pathlib.Path(sys.argv[1]).resolve())
sys.path.insert(0, str(ROOT / "tests/files"))
import boto3, botocore.config  # noqa: E402
from lab import code_of  # noqa: E402
from server import Server  # noqa: E402

PAGE = (ROOT / "website/content/guide/s3-compatibility.md").read_text()
said = {}
for actions, state in re.findall(r"^\| (`[^|]+) \| \*\*(Works|Partly|Not there)\.\*\*", PAGE, re.M):
    for action in re.findall(r"`([A-Z]\w+)`", actions):
        assert action not in said, f"{action} is named twice"
        said[action] = state

# What S3 itself answers when a bucket or a file has no such setting.
NONE_SET = {"ServerSideEncryptionConfigurationNotFoundError", "ReplicationConfigurationNotFoundError", "OwnershipControlsNotFoundError", "ObjectLockConfigurationNotFoundError", "NoSuchObjectLockConfiguration"}
wrong = []


def expect(good, what, got):
    if not good:
        wrong.append(f"{what}: {got}")


with Server("--bucketCopiesTo", "127.0.0.1") as s:
    s3 = s.client(inject_host_prefix=False)
    model, method = s3.meta.service_model, {v: k for k, v in s3.meta.method_to_api_mapping.items()}
    known = set(model.operation_names)
    expect(known == set(said), "the actions of the page and of boto3 differ", sorted(known ^ set(said)))
    expect(f"boto3 {boto3.__version__} " in PAGE, "the page names another version of boto3", boto3.__version__)

    B, K = {"Bucket": "box"}, {"Bucket": "box", "Key": "a.txt"}
    done = set()

    def does(name, **p):
        """This is carried out."""
        done.add(name)
        try:
            return getattr(s3, method[name])(**p)
        except Exception as e:  # noqa: BLE001
            wrong.append(f"{name} should be done: {e}")
            return {}

    def refuses(name, **p):
        got = code_of(lambda: getattr(s3, method[name])(**p))
        expect(got == "NotImplemented", f"{name} should be refused", got)

    policy = lambda **more: json.dumps({"Version": "2012-10-17", "Statement": [{"Effect": "Allow", "Principal": "*", "Action": "s3:GetObject", "Resource": "arn:aws:s3:::box/public/*", **more}]})
    rule = lambda **more: {"Rules": [{"ID": "a", "Status": "Enabled", "Filter": {"Prefix": "logs/"}, **more}]}

    does("CreateBucket", **B, CreateBucketConfiguration={"LocationConstraint": "eu-west-1"})
    does("HeadBucket", **B)
    expect([b["Name"] for b in does("ListBuckets")["Buckets"]] == ["box"], "ListBuckets", "other buckets")
    does("GetBucketLocation", **B)
    does("PutObject", **K, Body=b"0123456789")
    expect(does("GetObject", **K, Range="bytes=2-4")["Body"].read() == b"234", "GetObject", "another part")
    expect(does("HeadObject", **K)["ContentLength"] == 10, "HeadObject", "another size")
    does("CopyObject", Bucket="box", Key="b.txt", CopySource="box/a.txt")
    does("RenameObject", Bucket="box", Key="c.txt", RenameSource="/box/b.txt")
    expect([o["Key"] for o in does("ListObjectsV2", **B)["Contents"]] == ["a.txt", "c.txt"], "ListObjectsV2", "other files")
    expect([o["Key"] for o in does("ListObjects", **B)["Contents"]] == ["a.txt", "c.txt"], "ListObjects", "other files")
    does("GetObjectAttributes", **K, ObjectAttributes=["ObjectSize"])
    tags = {"TagSet": [{"Key": "project", "Value": "zoo"}]}
    does("PutObjectTagging", **K, Tagging=tags)
    expect(does("GetObjectTagging", **K)["TagSet"] == tags["TagSet"], "GetObjectTagging", "other tags")
    does("DeleteObjectTagging", **K)
    does("PutBucketTagging", **B, Tagging=tags)
    expect(does("GetBucketTagging", **B)["TagSet"] == tags["TagSet"], "GetBucketTagging", "other tags")
    does("DeleteBucketTagging", **B)

    up = {"Bucket": "box", "Key": "large", "UploadId": does("CreateMultipartUpload", Bucket="box", Key="large")["UploadId"]}
    parts = [{"PartNumber": 1, "ETag": does("UploadPart", **up, PartNumber=1, Body=bytes(5 << 20))["ETag"]}]
    parts += [{"PartNumber": 2, "ETag": does("UploadPartCopy", **up, PartNumber=2, CopySource="box/a.txt")["CopyPartResult"]["ETag"]}]
    expect(len(does("ListParts", **up)["Parts"]) == 2, "ListParts", "other parts")
    expect(len(does("ListMultipartUploads", **B)["Uploads"]) == 1, "ListMultipartUploads", "other uploads")
    does("CompleteMultipartUpload", **up, MultipartUpload={"Parts": parts})
    up["UploadId"] = s3.create_multipart_upload(Bucket="box", Key="large")["UploadId"]
    does("AbortMultipartUpload", **up)

    cors = {"CORSRules": [{"AllowedMethods": ["GET"], "AllowedOrigins": ["*"]}]}
    does("PutBucketCors", **B, CORSConfiguration=cors)
    does("GetBucketCors", **B)
    does("DeleteBucketCors", **B)
    does("PutPublicAccessBlock", **B, PublicAccessBlockConfiguration={"BlockPublicPolicy": True})
    does("GetPublicAccessBlock", **B)
    expect(code_of(lambda: s3.put_bucket_policy(**B, Policy=policy())) == "AccessDenied", "PutPublicAccessBlock", "a policy still opens the bucket")
    does("DeletePublicAccessBlock", **B)

    for version, (put, get) in enumerate([("PutBucketLifecycleConfiguration", "GetBucketLifecycleConfiguration"), ("PutBucketLifecycle", "GetBucketLifecycle")]):
        word = "LifecycleConfiguration"
        rules = rule(Expiration={"Days": 30})
        if version:
            rules = {"Rules": [{"ID": "a", "Status": "Enabled", "Prefix": "logs/", "Expiration": {"Days": 30}}]}
        does(put, **B, **{word: rules})
        does(get, **B)
        does("DeleteBucketLifecycle", **B)
    # (a rule moves files only to cheaper storage that somebody has named here)
    got = code_of(lambda: s3.put_bucket_lifecycle_configuration(**B, LifecycleConfiguration=rule(Transitions=[{"Days": 30, "StorageClass": "GLACIER"}])))
    expect(got == "InvalidStorageClass", "a rule that moves files to nowhere should be refused", got)

    does("PutBucketPolicy", **B, Policy=policy())
    does("GetBucketPolicy", **B)
    expect(does("GetBucketPolicyStatus", **B)["PolicyStatus"]["IsPublic"], "GetBucketPolicyStatus", "not public")
    does("DeleteBucketPolicy", **B)
    does("PutBucketPolicy", **B, Policy=policy(Effect="Deny", Condition={"IpAddress": {"aws:SourceIp": "10.0.0.0/8"}}))
    does("DeleteBucketPolicy", **B)
    for more in [{"Condition": {"IpAddress": {"aws:SourceIp": "10.0.0.0/8"}}}, {"Action": "s3:PutObject"}]:
        refuses("PutBucketPolicy", **B, Policy=policy(**more))
    for more in [{"NotPrincipal": "*"}, {"Principal": {"AWS": "arn:aws:iam::123456789012:root"}}]:
        got = code_of(lambda: s3.put_bucket_policy(**B, Policy=policy(**more)))
        expect(got in ("MalformedPolicy", "NotImplemented"), "PutBucketPolicy should be refused", got)

    does("PutBucketWebsite", **B, WebsiteConfiguration={"IndexDocument": {"Suffix": "index.html"}, "ErrorDocument": {"Key": "404.html"}})
    does("GetBucketWebsite", **B)
    does("DeleteBucketWebsite", **B)
    refuses("PutBucketWebsite", **B, WebsiteConfiguration={"RedirectAllRequestsTo": {"HostName": "example.com"}})
    for of, p in [("Bucket", B), ("Object", K)]:
        does(f"Get{of}Acl", **p)
        does(f"Put{of}Acl", **p, ACL="private")
        refuses(f"Put{of}Acl", **p, ACL="public-read")
    does("GetBucketNotification", **B)
    does("GetBucketNotificationConfiguration", **B)
    does("PutBucketNotificationConfiguration", **B, NotificationConfiguration={})
    does("PutBucketNotification", **B, NotificationConfiguration={})
    refuses("PutBucketNotificationConfiguration", **B, NotificationConfiguration={"QueueConfigurations": [{"QueueArn": "arn:aws:sqs:us-east-1:1:q", "Events": ["s3:ObjectCreated:*"]}]})

    for p in [{"ServerSideEncryption": "aws:kms"}, {"SSECustomerAlgorithm": "AES256", "SSECustomerKey": "k" * 32}, {"WriteOffsetBytes": 10}, {"WebsiteRedirectLocation": "/b"}]:
        refuses("PutObject", **K, Body=b"new", **p)
    expect("ServerSideEncryption" not in s3.put_object(**K, Body=b"x", ServerSideEncryption="AES256", StorageClass="STANDARD_IA"), "AES256", "the answer says that the file is encrypted")

    does("PutBucketVersioning", **B, VersioningConfiguration={"Status": "Enabled"})
    expect(does("GetBucketVersioning", **B)["Status"] == "Enabled", "GetBucketVersioning", "not on")
    s3.put_object(**K, Body=b"newer")
    expect(len([v for v in does("ListObjectVersions", **B)["Versions"] if v["Key"] == "a.txt"]) == 2, "ListObjectVersions", "other versions")
    refuses("RenameObject", Bucket="box", Key="d.txt", RenameSource="/box/c.txt")
    refuses("PutBucketVersioning", **B, VersioningConfiguration={"Status": "Enabled", "MFADelete": "Enabled"}, MFA="1 2")
    does("DeleteObject", **K)
    does("DeleteObjects", **B, Delete={"Objects": [{"Key": "c.txt"}]})

    csv, out = {"CSV": {"FileHeaderInfo": "USE"}}, {"JSON": {}}
    ask = dict(Bucket="box", Key="t.csv", Expression="SELECT s.n FROM S3Object s WHERE s.a = 'x'", ExpressionType="SQL")
    s3.put_object(Bucket="box", Key="t.csv", Body=b"a,n\nx,1\ny,2\n")
    rows = b"".join(e["Records"]["Payload"] for e in does("SelectObjectContent", **ask, InputSerialization=csv, OutputSerialization=out).get("Payload", []) if "Records" in e)
    expect(rows == b'{"n":"1"}\n', "SelectObjectContent", rows)
    refuses("SelectObjectContent", **ask, InputSerialization={"Parquet": {}}, OutputSerialization=out)

    locked, held = {"Bucket": "locked"}, {"Bucket": "locked", "Key": "a.txt"}
    s3.create_bucket(**locked, ObjectLockEnabledForBucket=True)
    by_default = {"ObjectLockEnabled": "Enabled", "Rule": {"DefaultRetention": {"Mode": "GOVERNANCE", "Days": 1}}}
    does("PutObjectLockConfiguration", **locked, ObjectLockConfiguration=by_default)
    expect(does("GetObjectLockConfiguration", **locked).get("ObjectLockConfiguration") == by_default, "GetObjectLockConfiguration", "another setting")
    version = s3.put_object(**held, Body=b"kept")["VersionId"]
    does("PutObjectRetention", **held, Retention={"Mode": "COMPLIANCE", "RetainUntilDate": datetime.datetime(2100, 1, 1)})
    expect(does("GetObjectRetention", **held).get("Retention", {}).get("Mode") == "COMPLIANCE", "GetObjectRetention", "another mode")
    does("PutObjectLegalHold", **held, LegalHold={"Status": "ON"})
    expect(does("GetObjectLegalHold", **held).get("LegalHold") == {"Status": "ON"}, "GetObjectLegalHold", "no hold")
    got = code_of(lambda: s3.delete_object(**held, VersionId=version, BypassGovernanceRetention=True))
    expect(got == "AccessDenied", "a locked version should stay", got)

    with Server() as other:
        other.s3.create_bucket(Bucket="copy")
        arn = s.db.admin.command("manageBucketCopies", "create", bucket="box", url=f"http://127.0.0.1:{other.s3_port}", to="copy", accessKey=other.key, secretKey=other.secret)["arn"]
        copies = lambda **more: {"Role": "", "Rules": [{"ID": "a", "Priority": 1, "Status": "Enabled", "Filter": {"Prefix": ""}, "DeleteMarkerReplication": {"Status": "Disabled"}, "Destination": {"Bucket": arn}, **more}]}
        does("PutBucketReplication", **B, ReplicationConfiguration=copies())
        expect(does("GetBucketReplication", **B).get("ReplicationConfiguration", {}).get("Rules", [{}])[0].get("Destination") == {"Bucket": arn}, "GetBucketReplication", "another place")
        refuses("PutBucketReplication", **B, ReplicationConfiguration=copies(SourceSelectionCriteria={"ReplicaModifications": {"Status": "Enabled"}}))
        does("DeleteBucketReplication", **B)

    s3.create_bucket(Bucket="gone")
    does("DeleteBucket", Bucket="gone")
    s3.put_object(**K, Body=b"there")

    # all others are not there: what reads may say so in S3's own words, or with an empty setting
    from_honest = (ROOT / "tests/files/honest.py").read_text().split("\nclass Actions")[0]
    space = {"__name__": "honest", "__file__": str(ROOT / "tests/files/honest.py")}
    exec(compile(from_honest, "honest.py", "exec"), space)  # its function that fills in what an action needs
    for name in sorted(n for n, state in said.items() if state == "Not there"):
        shape = model.operation_model(name).input_shape
        p = space["some"](shape) if shape else {}
        p.update({k: v for k, v in K.items() if k in p})
        got = code_of(lambda: getattr(s3, method[name])(**p))
        empty = name in ("GetBucketLogging", "GetBucketAccelerateConfiguration", "GetBucketRequestPayment", "DeleteBucketEncryption", "DeleteBucketReplication", "DeleteBucketOwnershipControls")
        # (boto3 signs these two for other services of Amazon, so they are refused before anybody looks at what they want)
        elsewhere = name in ("ListDirectoryBuckets", "WriteGetObjectResponse") and got == "AuthorizationHeaderMalformed"
        expect(elsewhere or got == "NotImplemented" or got in NONE_SET and name.startswith("Get") or empty and got is None, f"{name} should not be there", got)

    for name, state in said.items():
        if state != "Not there":
            expect(name in done, f"{name}: this program doesn't check it", state)

print("\n".join(wrong) if wrong else f"{len(said)} S3 actions: the server does what the page says")
sys.exit(bool(wrong))
