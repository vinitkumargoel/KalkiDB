"""A legal hold that the owner of the other server puts on a copy stays when the file's tags change here."""
from s3_lab import *

a, b = Files("--bucketCopiesTo", "127.0.0.1"), Files()
for f, n in ((a, "src"), (b, "dst")):
    f.s3.create_bucket(Bucket=n, ObjectLockEnabledForBucket=True)
k = b.key({"bucket": "dst", "level": "manage"})
a.a.command("manageBucketCopies", "create", bucket="src", url=f"http://127.0.0.1:{b.at}", to="dst", accessKey=k[0], secretKey=k[1])
idle = lambda: all(c["waiting"] == 0 and "compared" not in c for c in a.a.command("manageBucketCopies", "list", bucket="src")["copies"])
a.s3.put_object(Bucket="src", Key="k", Body=b"1")
until(lambda: why(b.s3.head_object, Bucket="dst", Key="k") is None, 30) or setup("no copy")
b.s3.put_object_legal_hold(Bucket="dst", Key="k", LegalHold={"Status": "ON"})
a.s3.put_object_tagging(Bucket="src", Key="k", Tagging={"TagSet": [{"Key": "a", "Value": "b"}]})
tags = lambda: b.s3.get_object_tagging(Bucket="dst", Key="k")["TagSet"]
check(until(tags, 30), "the tags come over")
check(b.s3.head_object(Bucket="dst", Key="k").get("ObjectLockLegalHoldStatus") == "ON", "and the hold stays")
a.s3.put_object_legal_hold(Bucket="src", Key="k", LegalHold={"Status": "ON"})
until(idle, 20)
done()
