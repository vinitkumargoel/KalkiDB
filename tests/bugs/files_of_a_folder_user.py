"""Someone who was given one folder of the stored files hears on the dashboard of that folder, and not how much all others store. And where a file is refused for a lock that is asked for with it, the error names that right."""
import datetime as dt
from s3_lab import *
import dashboard

f = Files()
f.s3.create_bucket(Bucket="mine")
f.s3.create_bucket(Bucket="held", ObjectLockEnabledForBucket=True)
f.a.command("createUser", "ann", pwd="pw", roles=[])
f.a.command("createUser", "reads", pwd="pw", roles=[{"role": "read", "db": "kalkidb_files"}])
f.a.command({"manageS3Access": "setUser", "user": "ann", "access": [{"bucket": "mine", "folder": "ann/", "level": "read"}]})
f.s3.put_object(Bucket="held", Key="x", Body=b"x" * 3_000_000)
said = {}
for who in ("ann", "reads", "boss"):
    web = dashboard.Web(f.dash)
    until(lambda: web.sign_in(who, "pw") == "ok")
    said[who] = web.ask("files", {"do": "buckets"})
    print("    ", who, said[who])
check([b["name"] for b in said["ann"]["buckets"]] == ["mine"] and not {"live", "used"} & said["ann"].keys(), "a user of one folder is told of it and of no sizes")
check(all(said[w]["live"] >= 3_000_000 and len(said[w]["buckets"]) == 2 for w in ("reads", "boss")), "who may read all files is told how much there is")

until_ = dt.datetime.now(dt.timezone.utc) + dt.timedelta(minutes=5)
def why(level, **more):
    try:
        f.client(f.key({"bucket": "held", "level": level})).put_object(Bucket="held", Key=level, Body=b"x", **more)
        return "stored"
    except Exception as e:
        return e.response["Error"]["Message"]
got = {"plain": why("write"), "until": why("write", ObjectLockMode="GOVERNANCE", ObjectLockRetainUntilDate=until_), "hold": why("write", ObjectLockLegalHoldStatus="ON"), "reader": why("read"), "reader, hold": why("read", ObjectLockLegalHoldStatus="ON"), "manager": why("manage", ObjectLockLegalHoldStatus="ON")}
print("    ", got)
check(got["plain"] == got["until"] == got["manager"] == "stored", "what the key may do is done")
check("needs s3:PutObjectLegalHold." in got["hold"], "a key that may not hold files hears that this is missing")
check("needs s3:PutObject." in got["reader"] and "needs s3:PutObject." in got["reader, hold"], "one that may not store any hears that")
done()
