"""Storing, reading, replacing and deleting files, and whether they are there after a crash. Run: python3 tests/files/basic.py"""
import hashlib, os, urllib.request
from botocore.exceptions import ClientError
from server import Server


def refused(f, code):
    try:
        f()
    except ClientError as e:
        assert e.response["Error"]["Code"] == code or str(e.response["ResponseMetadata"]["HTTPStatusCode"]) == code, e
    else:
        raise AssertionError(f"not refused: {code}")


with Server() as s:
    # (checksums in trailers have a test of their own)
    s3 = s.client(request_checksum_calculation="when_required", response_checksum_validation="when_required")
    s3.create_bucket(Bucket="photos")
    refused(lambda: s3.put_object(Bucket="none", Key="a", Body=b"x"), "NoSuchBucket")
    refused(lambda: s3.get_object(Bucket="photos", Key="a"), "NoSuchKey")
    files = {k: os.urandom(n) for k, n in {"empty": 0, "a": 1, "dir/ü $&+ %41.txt": 70_000, "big": 9_000_001}.items()}
    for k, b in files.items():
        r = s3.put_object(Bucket="photos", Key=k, Body=b, ContentType="image/png", Metadata={"by": "me"}, CacheControl="no-store")
        assert r["ETag"].strip('"') == hashlib.md5(b).hexdigest()

    def check():
        for k, b in files.items():
            r = s3.get_object(Bucket="photos", Key=k)
            assert r["Body"].read() == b and r["ContentType"] == "image/png" and r["Metadata"] == {"by": "me"} and r["CacheControl"] == "no-store", k
            assert s3.head_object(Bucket="photos", Key=k)["ContentLength"] == len(b)

    check()
    files["a"] = b"another"
    s3.put_object(Bucket="photos", Key="a", Body=files["a"], ContentType="image/png", Metadata={"by": "me"}, CacheControl="no-store")
    link = s3.generate_presigned_url("get_object", Params={"Bucket": "photos", "Key": "a"}, ExpiresIn=60)
    assert urllib.request.urlopen(link).read() == b"another"
    refused(lambda: s.client(secret="wrong").head_object(Bucket="photos", Key="a"), "403")
    refused(lambda: s.client(key="NOBODY").list_buckets(), "InvalidAccessKeyId")
    s3.delete_object(Bucket="photos", Key="empty")
    del files["empty"]
    refused(lambda: s3.get_object(Bucket="photos", Key="empty"), "NoSuchKey")
    s.stop(kill=True)
    s.start()
    check()
    assert s.db.kalkidb_files.objects.count_documents({}) == len(files)
print("ok")
