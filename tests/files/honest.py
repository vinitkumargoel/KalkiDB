"""No request is answered as if it were done when it wasn't. Goes through every action of S3 that boto3 knows, and through every single
parameter of those that change files, and wants each done or refused. Run: python3 tests/files/honest.py"""
import datetime, hashlib, http.client, json
from lab import code_of, refused, secret, sign
from server import Server

BOX = {"Bucket": "box"}
UTC = datetime.timezone.utc

# Actions that are done. Another test, or a check below, says that they are; here they only have to be answered without an error.
DONE = """AbortMultipartUpload CompleteMultipartUpload CopyObject CreateBucket CreateMultipartUpload DeleteBucket DeleteBucketCors DeleteObject DeleteObjects
GetBucketAccelerateConfiguration GetBucketAcl GetBucketCors GetBucketLocation GetBucketLogging GetBucketNotification GetBucketNotificationConfiguration
GetBucketRequestPayment GetBucketVersioning GetObject GetObjectAcl GetObjectAttributes GetObjectTagging HeadBucket HeadObject ListBuckets
ListMultipartUploads ListObjectVersions ListObjects ListObjectsV2 ListParts PutBucketCors PutBucketLifecycle PutBucketLifecycleConfiguration PutBucketPolicy PutBucketTagging PutBucketVersioning PutBucketWebsite
PutObject PutObjectTagging PutPublicAccessBlock RenameObject SelectObjectContent UploadPart UploadPartCopy""".split()
# Taking away what a bucket doesn't have: it is gone afterwards.
NOTHING_THERE = """DeleteBucketEncryption DeleteBucketLifecycle DeleteBucketOwnershipControls DeleteBucketPolicy DeleteBucketReplication DeleteBucketTagging
DeleteBucketWebsite DeleteObjectTagging DeletePublicAccessBlock""".split()

# Parameters that change what is asked for, and are refused; the others of the same requests are done or change nothing. A parameter that is
# in neither list is new in boto3: it has to be refused until somebody has looked at it.
CRYPT = "SSECustomerAlgorithm SSECustomerKey SSECustomerKeyMD5".split()
LOCK = "ObjectLockMode ObjectLockRetainUntilDate ObjectLockLegalHoldStatus".split()
GRANTS = "GrantFullControl GrantRead GrantReadACP GrantWriteACP".split()
NEW_FILE = CRYPT + LOCK + GRANTS + "WebsiteRedirectLocation SSEKMSKeyId SSEKMSEncryptionContext".split()
SOURCE_CRYPT = ["CopySource" + c for c in CRYPT]
REFUSED = {
    "PutObject": NEW_FILE + ["WriteOffsetBytes"],
    "CopyObject": NEW_FILE + SOURCE_CRYPT,
    "CreateMultipartUpload": NEW_FILE,
    "UploadPart": CRYPT,
    "UploadPartCopy": CRYPT + SOURCE_CRYPT,
    "CompleteMultipartUpload": CRYPT,
    "CreateBucket": GRANTS + ["GrantWrite", "ObjectLockEnabledForBucket"],
}
COMMON = "ExpectedBucketOwner ExpectedSourceBucketOwner RequestPayer".split()
SUMS = "ChecksumAlgorithm ChecksumCRC32 ChecksumCRC32C ChecksumCRC64NVME ChecksumSHA1 ChecksumSHA256 ChecksumSHA512 ChecksumMD5 ContentMD5 ContentLength".split()
FILE = COMMON + "ACL CacheControl ContentDisposition ContentEncoding ContentLanguage ContentType Expires Metadata ServerSideEncryption StorageClass BucketKeyEnabled".split()
SOURCE = "CopySourceIfMatch CopySourceIfModifiedSince CopySourceIfNoneMatch CopySourceIfUnmodifiedSince".split()
FINE = {
    "PutObject": FILE + SUMS + ["IfMatch", "IfNoneMatch", "Tagging"],
    "CopyObject": FILE + SOURCE + "ChecksumAlgorithm IfMatch IfNoneMatch MetadataDirective Tagging TaggingDirective AnnotationDirective ObjectAnnotationDirective".split(),
    "CreateMultipartUpload": FILE + ["ChecksumAlgorithm", "ChecksumType", "Tagging"],
    "UploadPart": COMMON + SUMS,
    "UploadPartCopy": COMMON + SOURCE + ["CopySourceRange"],
    "CompleteMultipartUpload": COMMON + SUMS + "ChecksumType MpuObjectSize IfMatch IfNoneMatch".split(),
    "DeleteObject": COMMON + "MFA VersionId BypassGovernanceRetention IfMatch IfMatchLastModifiedTime IfMatchSize".split(),
    "DeleteObjects": COMMON + "MFA BypassGovernanceRetention ChecksumAlgorithm".split(),
    "AbortMultipartUpload": COMMON + ["IfMatchInitiatedTime"],
    "CreateBucket": "ACL CreateBucketConfiguration ObjectOwnership BucketNamespace".split(),
    "RenameObject": "DestinationIfMatch DestinationIfNoneMatch DestinationIfModifiedSince DestinationIfUnmodifiedSince SourceIfMatch SourceIfNoneMatch SourceIfModifiedSince SourceIfUnmodifiedSince ClientToken".split(),
}


def some(shape, depth=0):
    """A value of this shape, with all that has to be in it."""
    kind = shape.type_name
    if kind == "structure":
        must = shape.required_members or (list(shape.members)[:1] if depth else [])
        return {k: some(shape.members[k], depth + 1) for k in must}
    if kind == "list":
        return [some(shape.member, depth + 1)]
    if kind == "map":
        return {"a": "b"}
    if kind == "string":
        return shape.enum[0] if getattr(shape, "enum", None) else "a" * max(shape.metadata.get("min", 1), 1)
    return {"boolean": True, "integer": 1, "long": 1, "float": 1.0, "double": 1.0, "blob": b"abc", "timestamp": datetime.datetime(2030, 1, 1, tzinfo=UTC)}[kind]


class Actions:
    def __init__(self, s):
        self.s3 = s.client(inject_host_prefix=False)
        self.model, self.n = self.s3.meta.service_model, 0
        self.call = {v: k for k, v in self.s3.meta.method_to_api_mapping.items()}

    def fresh(self):
        self.n += 1
        return f"new{self.n}"

    def basics(self, name):
        """Parameters with which this action can be carried out."""
        s3 = self.s3
        at = {**BOX, "Key": self.fresh()}
        there = lambda: s3.put_object(**at, Body=b"abc") and at
        upload = lambda **more: {**at, "UploadId": s3.create_multipart_upload(**at, **more)["UploadId"]}
        if name in ("PutObject",):
            return {**at, "Body": b"abc"}
        if name == "CreateMultipartUpload":
            return at
        if name == "CopyObject":
            return {**at, "CopySource": "box/there"}
        if name == "RenameObject":
            there()
            return {**BOX, "Key": self.fresh(), "RenameSource": f"/box/{at['Key']}"}
        if name == "UploadPart":
            return {**upload(), "PartNumber": 1, "Body": b"abc"}
        if name == "UploadPartCopy":
            return {**upload(), "PartNumber": 1, "CopySource": "box/there"}
        if name == "CompleteMultipartUpload":
            up = upload()
            return {**up, "MultipartUpload": {"Parts": [{"PartNumber": 1, "ETag": s3.upload_part(**up, PartNumber=1, Body=b"abc")["ETag"]}]}}
        if name in ("AbortMultipartUpload", "ListParts"):
            return upload()
        if name == "CreateBucket":
            return {"Bucket": f"made{self.n}"}
        if name == "DeleteBucket":
            s3.create_bucket(Bucket=f"gone{self.n}")
            return {"Bucket": f"gone{self.n}"}
        if name == "DeleteObjects":
            return {**BOX, "Delete": {"Objects": [{"Key": there()["Key"]}]}}
        if name == "GetObjectAttributes":
            return {**there(), "ObjectAttributes": ["ETag"]}
        shape = self.model.operation_model(name).input_shape
        p = some(shape) if shape else {}
        if "Bucket" in p:
            p["Bucket"] = "box"
        if "Key" in p:
            p["Key"] = there()["Key"]
        # (settings that would change what the others find have a bucket of their own)
        own = {
            "PutBucketVersioning": {"VersioningConfiguration": {"Status": "Enabled"}},
            "PutBucketWebsite": {"WebsiteConfiguration": {"IndexDocument": {"Suffix": "index.html"}}},
            "PutBucketPolicy": {"Policy": json.dumps({"Version": "2012-10-17", "Statement": [{"Effect": "Allow", "Principal": "*", "Action": "s3:GetObject", "Resource": f"arn:aws:s3:::own{self.n}/*"}]})},
            "PutPublicAccessBlock": {},
            **{f"PutBucketLifecycle{c}": {f"{c and 'Lifecycle'}{c or 'LifecycleConfiguration'}": {"Rules": [{"ID": "a", "Status": "Enabled", "Prefix": "", "Expiration": {"Days": 1}}]}} for c in ("", "Configuration")},
        }
        if name in own:
            s3.create_bucket(Bucket=f"own{self.n}")
            p = {**p, **own[name], "Bucket": f"own{self.n}"}
        if name == "SelectObjectContent":
            p |= {"Expression": "SELECT * FROM S3Object", "ExpressionType": "SQL", "InputSerialization": {"CSV": {}}, "OutputSerialization": {"CSV": {}}}
        if name == "PutBucketCors":
            p["CORSConfiguration"] = {"CORSRules": [{"AllowedMethods": ["GET"], "AllowedOrigins": ["*"]}]}
        return p

    def go(self, name, **more):
        """Carries it out. The code of the refusal, or None."""
        p = {**self.basics(name), **more}
        return code_of(lambda: getattr(self.s3, self.call[name])(**p))


def all_actions(a):
    names = a.model.operation_names
    wrong = []
    for name in names:
        try:
            got = a.go(name)
        except Exception as e:  # noqa: BLE001  (boto3 would not send it: then this test knows too little of it)
            wrong.append(f"{name}: {e!r}")
            continue
        if name in DONE + NOTHING_THERE:
            if got and not (name == "GetBucketCors" and got == "NoSuchCORSConfiguration"):
                wrong.append(f"{name} is refused: {got}")
        elif not got or got in ("InternalError", "500", "lost"):
            wrong.append(f"{name} is answered as if it were done: {got}")
    assert not wrong, "\n".join(wrong)
    print(f"ok  {len(names)} actions of S3: each done or refused")


VALUES = {"IfNoneMatch": "*", "Tagging": "a=b", "ServerSideEncryption": "AES256", "ACL": "private", "BucketKeyEnabled": False, "ObjectOwnership": "BucketOwnerEnforced", "BucketNamespace": "global", "CreateBucketConfiguration": {"LocationConstraint": "eu-west-1"},
          "ObjectLockLegalHoldStatus": "ON", "SSECustomerAlgorithm": "AES256", "CopySourceSSECustomerAlgorithm": "AES256", "SSECustomerKey": "k" * 32, "CopySourceSSECustomerKey": "k" * 32}


def all_parameters(a):
    wrong, n = [], 0
    for name in FINE:
        members, base = a.model.operation_model(name).input_shape.members, a.basics(name)
        for p, shape in members.items():
            if p in base:
                continue
            n += 1
            value = VALUES.get(p) if p in VALUES else some(shape)
            try:
                got = a.go(name, **{p: value})
            except Exception as e:  # noqa: BLE001
                wrong.append(f"{name} {p}: {e!r}")
                continue
            if p in REFUSED.get(name, []) or p not in FINE[name]:
                if got != "NotImplemented":
                    wrong.append(f"{name} with {p}={value!r} is not refused: {got}")
            # (some of them say what the file should be, and it isn't)
            elif got and got not in ("PreconditionFailed", "BadDigest", "InvalidArgument", "InvalidDigest", "InvalidRequest", "NoSuchVersion", "NoSuchKey", "IncompleteBody"):
                wrong.append(f"{name} with {p}={value!r}: {got}")
    assert not wrong, "\n".join(wrong)
    print(f"ok  {n} parameters of what changes files: each heeded, refused, or without a meaning here")


def values(a):
    """Parameters that can be done with some values only, and that a refused request leaves all as it was."""
    s3 = a.s3
    key = {**BOX, "Key": "kept"}
    s3.put_object(**key, Body=b"old")
    no = lambda f, **p: refused(lambda: f(**{**key, **p}), "NotImplemented")
    for p in [{"ACL": "public-read"}, {"ServerSideEncryption": "aws:kms"}, {"ServerSideEncryption": "aws:kms:dsse"}, {"BucketKeyEnabled": True}, {"SSECustomerAlgorithm": "AES256", "SSECustomerKey": "k" * 32},
              {"ObjectLockMode": "GOVERNANCE", "ObjectLockRetainUntilDate": datetime.datetime(2030, 1, 1, tzinfo=UTC)}, {"GrantRead": "uri=http://acs.amazonaws.com/groups/global/AllUsers"}]:
        no(s3.put_object, Body=b"new", **p)
        no(s3.copy_object, CopySource="box/there", **p)
        no(s3.create_multipart_upload, **p)
    no(s3.put_object, Body=b"new", WriteOffsetBytes=3)
    assert s3.get_object(**key)["Body"].read() == b"old"
    r = s3.put_object(**key, Body=b"old", ServerSideEncryption="AES256", ACL="private", StorageClass="STANDARD_IA", ObjectLockLegalHoldStatus="OFF")
    assert "ServerSideEncryption" not in r and "ServerSideEncryption" not in s3.head_object(**key)
    crypt = {"SSECustomerAlgorithm": "AES256", "SSECustomerKey": "k" * 32}
    refused(lambda: s3.get_object(**key, **crypt), "InvalidRequest")
    refused(lambda: s3.head_object(**key, **crypt), "400")
    refused(lambda: s3.get_object_attributes(**key, **crypt, ObjectAttributes=["ETag"]), "InvalidRequest")
    for p in [{"ObjectOwnership": "ObjectWriter"}, {"ACL": "public-read"}, {"CreateBucketConfiguration": {"Bucket": {"Type": "Directory", "DataRedundancy": "SingleAvailabilityZone"}}}]:
        refused(lambda: s3.create_bucket(Bucket="other", **p), "NotImplemented")
    refused(lambda: s3.create_bucket(Bucket="other", CreateBucketConfiguration={"Tags": [{"Key": "aws:a", "Value": "b"}]}), "InvalidTag")
    refused(lambda: s3.head_bucket(Bucket="other"), "404")
    s3.create_bucket(Bucket="other", CreateBucketConfiguration={"Tags": [{"Key": "a", "Value": "b"}]})
    assert s3.get_bucket_tagging(Bucket="other")["TagSet"] == [{"Key": "a", "Value": "b"}]
    # the rights that everything has can be written back, and no others
    acl = {k: v for k, v in s3.get_bucket_acl(**BOX).items() if k in ("Owner", "Grants")}
    s3.put_bucket_acl(**BOX, AccessControlPolicy=acl)
    acl["Grants"][0]["Grantee"]["ID"] = "ab" * 32
    refused(lambda: s3.put_bucket_acl(**BOX, AccessControlPolicy=acl), "NotImplemented")
    assert [b["Name"] for b in s3.list_buckets(BucketRegion="us-east-1")["Buckets"]] and not s3.list_buckets(BucketRegion="eu-west-1")["Buckets"]
    print("ok  values that can't be done are refused, and leave the file as it was")


def deletes(a):
    s3 = a.s3
    key = {**BOX, "Key": "careful"}
    s3.put_object(**key, Body=b"abc")
    at = s3.head_object(**key)["LastModified"]
    hour = datetime.timedelta(hours=1)
    refused(lambda: s3.delete_object(**key, IfMatchSize=4), "PreconditionFailed")
    refused(lambda: s3.delete_object(**key, IfMatchLastModifiedTime=at - hour), "PreconditionFailed")
    refused(lambda: s3.delete_object(**key, IfMatch="*", IfMatchSize=4), "PreconditionFailed")
    for bad in [{"Size": 4}, {"LastModifiedTime": at + hour}, {"ETag": "x"}, {"ETag": hashlib.md5(b"abc").hexdigest(), "Size": 2}]:
        r = s3.delete_objects(**BOX, Delete={"Objects": [{"Key": "careful", **bad}]})
        assert [e["Code"] for e in r["Errors"]] == ["PreconditionFailed"], (bad, r)
    s3.head_object(**key)
    r = s3.delete_objects(**BOX, Delete={"Objects": [{"Key": "careful", "Size": 3, "LastModifiedTime": at, "ETag": hashlib.md5(b"abc").hexdigest()}]})
    assert [d["Key"] for d in r["Deleted"]] == ["careful"]
    refused(lambda: s3.head_object(**key), "404")
    s3.put_object(**key, Body=b"abc")
    s3.delete_object(**key, IfMatch="*", IfMatchSize=3, IfMatchLastModifiedTime=s3.head_object(**key)["LastModified"])
    refused(lambda: s3.head_object(**key), "404")
    up = {**key, "UploadId": s3.create_multipart_upload(**key)["UploadId"]}
    begun = s3.list_multipart_uploads(**BOX, Prefix="careful")["Uploads"][0]["Initiated"]
    refused(lambda: s3.abort_multipart_upload(**up, IfMatchInitiatedTime=begun - hour), "PreconditionFailed")
    s3.abort_multipart_upload(**up, IfMatchInitiatedTime=begun)
    print("ok  deleting only what has a size, a time and a tag")


def attributes(a):
    s3 = a.s3
    key, every = {**BOX, "Key": "parts"}, ["ETag", "Checksum", "ObjectParts", "StorageClass", "ObjectSize"]
    up = {**key, "UploadId": s3.create_multipart_upload(**key, ChecksumAlgorithm="CRC32")["UploadId"]}
    parts = [{"PartNumber": n, **{k: v for k, v in s3.upload_part(**up, PartNumber=n, Body=bytes(size), ChecksumAlgorithm="CRC32").items() if k in ("ETag", "ChecksumCRC32")}} for n, size in [(1, 5 << 20), (2, 5 << 20), (3, 7)]]
    done = s3.complete_multipart_upload(**up, MultipartUpload={"Parts": parts})
    r = s3.get_object_attributes(**key, ObjectAttributes=every)
    assert r["ETag"] == done["ETag"].strip('"') and r["ObjectSize"] == (10 << 20) + 7 and r["StorageClass"] == "STANDARD"
    assert r["Checksum"] == {"ChecksumCRC32": done["ChecksumCRC32"], "ChecksumType": "COMPOSITE"}, r["Checksum"]
    p = r["ObjectParts"]
    assert (p["TotalPartsCount"], p["IsTruncated"], [(x["PartNumber"], x["Size"]) for x in p["Parts"]]) == (3, False, [(1, 5 << 20), (2, 5 << 20), (3, 7)]), p
    p = s3.get_object_attributes(**key, ObjectAttributes=["ObjectParts"], MaxParts=1, PartNumberMarker=1)
    assert "ETag" not in p and (p["ObjectParts"]["NextPartNumberMarker"], p["ObjectParts"]["IsTruncated"], len(p["ObjectParts"]["Parts"])) == (2, True, 1), p
    s3.put_object(**key, Body=b"abc", ChecksumAlgorithm="SHA256")
    r = s3.get_object_attributes(**key, ObjectAttributes=every)
    assert r["Checksum"]["ChecksumType"] == "FULL_OBJECT" and r["Checksum"]["ChecksumSHA256"] and "ObjectParts" not in r
    refused(lambda: s3.get_object_attributes(**key, ObjectAttributes=["Colour"]), "InvalidArgument")
    print("ok  attributes: checksums and parts too")


def by_hand(s):
    """What boto3 doesn't send: words that nobody knows, and headers in a link."""
    s3, who = s.s3, secret(s)

    def ask(method, path, query=None, headers=None, body=b""):
        host = f"127.0.0.1:{s.s3_port}"
        h, address = sign(who, method, host, path, query, headers)
        c = http.client.HTTPConnection(host, timeout=20)
        c.request(method, address, body, h)
        r = c.getresponse()
        text = r.read().decode(errors="replace")
        return r.status, text.partition("<Code>")[2].partition("<")[0]

    s3.put_object(**BOX, Key="hand", Body=b"old")
    for query, headers in [({"new-thing": ""}, {}), ({"position": "3", "append": ""}, {}), ({"partNumber": "1"}, {}), ({"versionId": "null"}, {}), ({"uploads": ""}, {}), ({}, {"x-amz-new-thing": "1"}), ({}, {"Content-Range": "bytes 0-2/9"}),
                           ({}, {"If-Unmodified-Since": "Wed, 21 Oct 2015 07:28:00 GMT"}), ({}, {"x-amz-checksum-xxhash64": "AAAAAAAAAAA="}), ({"x-amz-acl": "public-read"}, {}), ({"x-amz-website-redirect-location": "/a"}, {})]:
        assert ask("PUT", "/box/hand", query, headers, b"new") == (501, "NotImplemented"), (query, headers)
    assert ask("PUT", "/box/hand", {"acl": "", "tagging": ""}, {}, b"new")[0] == 400
    for method, query in [("DELETE", {"new-thing": ""}), ("DELETE", {"partNumber": "1"}), ("POST", {"new-thing": ""}), ("GET", {"new-thing": ""})]:
        for path in ["/box/hand", "/box"]:
            assert ask(method, path, query) == (501, "NotImplemented"), (method, path, query)
    assert ask("DELETE", "/box/hand", {}, {"If-Unmodified-Since": "Wed, 21 Oct 2015 07:28:00 GMT"})[0] == 501
    assert s3.get_object(**BOX, Key="hand")["Body"].read() == b"old"
    assert ask("GET", "/box/hand", {"x-id": "GetObject", "utm_source": "mail"})[0] == 200
    # Amazon's kit for JavaScript puts headers into the query of a link: they count as if they were sent
    link = {"x-id": "PutObject", "x-amz-meta-by": "me", "x-amz-storage-class": "STANDARD", "x-amz-checksum-crc32": "AAAAAA==", "x-amz-sdk-checksum-algorithm": "CRC32"}
    assert ask("PUT", "/box/hand", link, {}, b"by link")[0] == 200
    r = s3.get_object(**BOX, Key="hand")
    assert r["Body"].read() == b"by link" and r["Metadata"] == {"by": "me"}, r
    assert ask("PUT", "/box/hand", {"x-amz-checksum-crc32": "AAAAAQ=="}, {}, b"new") == (400, "BadDigest")
    print("ok  words that nobody knows are refused where something changes, and headers in links count")


with Server() as s:
    a = Actions(s)
    a.s3.create_bucket(**BOX)
    a.s3.put_object(**BOX, Key="there", Body=b"abc")
    all_actions(a)
    all_parameters(a)
    values(a)
    deletes(a)
    attributes(a)
    by_hand(s)
print("ok")
