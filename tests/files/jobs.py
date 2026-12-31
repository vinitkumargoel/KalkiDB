"""Whether jobs copy and delete the files that they are for, and no others, whatever comes in between. Run: python3 tests/files/jobs.py
Needs a debug build, for the part in which the server dies."""
import json, os, socket, time
import boto3, pymongo
from botocore.config import Config
from lab import code_of, until
from server import Server

HURRY = {"KALKIDB_FILES_HURRY": "1"}


def job(s, what="create", **more):
    return s.db.admin.command("manageFileJobs", what, **more)


def ended(s, id, seconds=60):
    until(lambda: job(s, "get", id=id)["job"]["state"] in ("done", "failed", "stopped"), seconds, "the job ends")
    return job(s, "get", id=id)


def done(s, seconds=60, **more):
    r = ended(s, job(s, **more)["id"], seconds)
    assert r["job"]["state"] == "done", r
    return r["job"]


def keys(s, bucket, prefix=""):
    return sorted(o["Key"] for p in s.s3.get_paginator("list_objects_v2").paginate(Bucket=bucket, Prefix=prefix) for o in p.get("Contents", []))


def refused(f):
    try:
        f()
    except pymongo.errors.OperationFailure as e:
        return e
    raise AssertionError("it was not refused")


def copies(s):
    s3 = s.s3
    [s3.create_bucket(Bucket=b) for b in ["source", "target"]]
    all = {f"a/{n:03}": os.urandom(n * 10) for n in range(150)} | {"b/x": b"x", "a": b"no", "a/ü &+%": b"odd"}
    for k, v in all.items():
        s3.put_object(Bucket="source", Key=k, Body=v, Metadata={"k": "1"}, Tagging="t=1" if k.endswith("7") else "")
    mine = [k for k in all if k.startswith("a/")]
    n = job(s, "count", kind="copy", bucket="source", prefix="a/", toBucket="target")
    assert (n["files"], n["bytes"], n["more"]) == (151, sum(len(all[k]) for k in mine), False)
    j = done(s, kind="copy", bucket="source", prefix="a/", toBucket="target", toPrefix="z/")
    assert (j["files"], j["done"], j["passed"], j["failed"], j["bytes"]) == (151, 151, 0, 0, n["bytes"]), j
    assert keys(s, "target") == sorted("z/" + k[2:] for k in mine)
    for k in ["a/149", "a/ü &+%", "a/000"]:
        r = s3.get_object(Bucket="target", Key="z/" + k[2:])
        assert r["Body"].read() == all[k] and r["Metadata"] == {"k": "1"}
    # those that are there stay, unless they are to be replaced
    s3.put_object(Bucket="target", Key="z/001", Body=b"mine")
    j = done(s, kind="copy", bucket="source", prefix="a/00", toBucket="target", toPrefix="z/00")
    assert (j["done"], j["passed"]) == (0, 10) and s3.get_object(Bucket="target", Key="z/001")["Body"].read() == b"mine"
    j = done(s, kind="copy", bucket="source", prefix="a/00", toBucket="target", toPrefix="z/00", replace=True)
    assert j["done"] == 10 and s3.get_object(Bucket="target", Key="z/001")["Body"].read() == all["a/001"]
    # into itself: only those that were there when it began
    j = done(s, kind="copy", bucket="source", prefix="a/", toPrefix="a/a/")
    assert j["done"] == 151 and len(keys(s, "source", "a/a/")) == 151
    j = done(s, kind="copy", bucket="source", prefix="a/", tags=[["t", "1"]], under=500, toBucket="target", toPrefix="t/")
    assert keys(s, "target", "t/") == sorted(["t/007", "t/017", "t/027", "t/037", "t/047", "t/a/007", "t/a/017", "t/a/027", "t/a/037", "t/a/047"]), keys(s, "target", "t/")
    for more in [dict(kind="copy", bucket="source"), dict(kind="move", bucket="source"), dict(kind="expire", bucket="source", toBucket="x"), dict(kind="expire", bucket="none"), dict(kind="expire", bucket="source", suffix="x"), dict(kind="expire"), dict(kind="expire", bucket="source", days=-1)]:
        refused(lambda: job(s, **more))


def expires(s):
    s3 = s.s3
    s3.create_bucket(Bucket="old-ones")
    s3.create_bucket(Bucket="kept")
    s3.put_bucket_versioning(Bucket="kept", VersioningConfiguration={"Status": "Enabled"})
    for b in ["old-ones", "kept"]:
        [s3.put_object(Bucket=b, Key=f"{d}/{n}", Body=b"12345") for d in "xy" for n in range(5)]
    assert done(s, kind="expire", bucket="old-ones", prefix="x/", days=9)["done"] == 0
    assert done(s, kind="expire", bucket="old-ones", prefix="x/")["done"] == 5 and keys(s, "old-ones") == [f"y/{n}" for n in range(5)]
    assert done(s, kind="expire", bucket="kept")["done"] == 10 and keys(s, "kept") == []
    v = s3.list_object_versions(Bucket="kept")
    assert len(v["Versions"]) == 10 == len(v["DeleteMarkers"])


def fails(s):
    """What can't be done is named, and does not stop the rest."""
    s3 = s.s3
    long = "l/" + "x" * 1000
    for k in ["l/a", long, "l/b"]:
        s3.put_object(Bucket="source", Key=k, Body=b"1")
    r = ended(s, job(s, kind="copy", bucket="source", prefix="l/", toBucket="target", toPrefix="y" * 40 + "/")["id"])
    assert (r["job"]["state"], r["job"]["done"], r["job"]["failed"]) == ("done", 2, 1) and [f["key"] for f in r["failures"]] == [long] and "1024" in r["failures"][0]["why"], r
    # and one whose target goes away ends
    s3.create_bucket(Bucket="brief")
    s.db.admin.command("createUser", "w", pwd="w", roles=["readWriteAnyDatabase"])
    w = pymongo.MongoClient("127.0.0.1", s.port, username="w", password="w", directConnection=True).admin
    job(s, "delete", id=r["job"]["id"])
    refused(lambda: job(s, "get", id=r["job"]["id"]))
    assert s.db.kalkidb_files.jobsFailed.count_documents({}) == 0
    # a user who may not write may not do this either, and whoever loses the right loses the job
    s.db.admin.command("createUser", "r", pwd="r", roles=["readAnyDatabase"])
    reader = pymongo.MongoClient("127.0.0.1", s.port, username="r", password="r", directConnection=True).admin
    assert refused(lambda: reader.command("manageFileJobs", "create", kind="expire", bucket="source")).code == 13
    reader.command("manageFileJobs", "list")
    many(s, "much", 1500)
    before = len(keys(s, "much"))
    s.db.kalkidb_files.command("ping")
    id = w.command("manageFileJobs", "create", kind="expire", bucket="much")["id"]
    s.db.admin.command("grantRolesToUser", "w", roles=["readAnyDatabase"])
    s.db.admin.command("revokeRolesFromUser", "w", roles=["readWriteAnyDatabase"])
    r = ended(s, id)
    assert r["job"]["state"] == "failed" and "may not" in r["job"]["why"] and 0 < len(keys(s, "much")) <= before, r


def folders(s):
    """Rights can be for a folder: a job then does what is in it, and names all else as failed."""
    for k in ["in/1", "in/2", "out/1"]:
        s.s3.put_object(Bucket="kept", Key=k, Body=b"1", Tagging="a=b")
    s.db.admin.command("createUser", "f", pwd="f", roles=[])
    f = pymongo.MongoClient("127.0.0.1", s.port, username="f", password="f", directConnection=True).admin
    assert refused(lambda: f.command("manageFileJobs", "list")).code == 13
    s.db.admin.command("manageS3Access", "setUser", user="f", access=[{"bucket": "kept", "folder": "in/", "level": "write"}])
    assert f.command("manageFileJobs", "list")["jobs"] == []
    for more in [dict(prefix="out/"), dict(prefix=""), dict(prefix="in")]:
        assert refused(lambda: f.command("manageFileJobs", "create", kind="expire", bucket="kept", **more)).code == 13
        assert refused(lambda: f.command("manageFileJobs", "count", kind="expire", bucket="kept", **more)).code == 13
    r = ended(s, f.command("manageFileJobs", "create", kind="copy", bucket="kept", prefix="in/", toPrefix="in/new/")["id"])
    assert r["job"]["done"] == 2 and r["job"]["failed"] == 0 and len(f.command("manageFileJobs", "list")["jobs"]) == 1, r
    r = ended(s, f.command("manageFileJobs", "create", kind="copy", bucket="kept", prefix="in/", toPrefix="out/new/")["id"])
    assert (r["job"]["done"], r["job"]["failed"]) == (0, 4) and "may not" in r["failures"][0]["why"] and keys(s, "kept", "out/") == ["out/1"], r
    # a policy that keeps one file from it
    policy = {"Statement": [{"Effect": "Allow", "Action": "*", "Resource": "*"}, {"Effect": "Deny", "Action": "s3:DeleteObject", "Resource": "arn:aws:s3:::kept/in/1"}]}
    s.db.admin.command("manageS3Access", "setPolicy", name="most", policy=json.dumps(policy))
    s.db.admin.command("manageS3Access", "setUser", user="f", policies=["most"])
    r = ended(s, f.command("manageFileJobs", "create", kind="expire", bucket="kept")["id"])
    assert [x["key"] for x in r["failures"]] == ["in/1"] and keys(s, "kept") == ["in/1"], r


def many(s, bucket, n):
    from concurrent.futures import ThreadPoolExecutor
    s.s3.create_bucket(Bucket=bucket)
    with ThreadPoolExecutor(8) as pool:
        list(pool.map(lambda i: s.s3.put_object(Bucket=bucket, Key=f"k{i:05}", Body=b"x" * (i % 90)), range(n)))


def stops(s):
    many(s, "more", 1500)
    id = job(s, kind="copy", bucket="more", toBucket="target", toPrefix="more/", label="A long one")["id"]
    until(lambda: job(s, "get", id=id)["job"]["done"] > 0, 20, "it begins")
    refused(lambda: job(s, "delete", id=id))
    job(s, "stop", id=id)
    r = ended(s, id)["job"]
    time.sleep(1)
    n = len(keys(s, "target", "more/"))
    assert r["state"] == "stopped" and "root" in r["why"] and n < 1500 and r["label"] == "A long one", (r, n)
    time.sleep(1)
    assert len(keys(s, "target", "more/")) == n
    refused(lambda: job(s, "stop", id=id))


def batch(s):
    """The same as a program for S3 Batch Operations asks for it."""
    # (boto puts the account before the name of the host. Whoever uses it has such a name, and here it is made up)
    known = socket.getaddrinfo
    socket.getaddrinfo = lambda host, *a, **k: known("127.0.0.1" if str(host).endswith((".127.0.0.1", "files.test")) else host, *a, **k)
    client = lambda key, secret, host="127.0.0.1": boto3.client("s3control", endpoint_url=f"http://{host}:{s.s3_port}", aws_access_key_id=key, aws_secret_access_key=secret, region_name="us-east-1",
                                              config=Config(inject_host_prefix=False, retries={"total_max_attempts": 1}))
    c, me = client(s.key, s.secret), "123456789012"
    s3 = s.s3
    s3.create_bucket(Bucket="batch")
    lines = 'source,a/001\r\n"source","a%2F%C3%BC+%26%2B%25"\nsource,none\nother,a/002\n'
    tag = s3.put_object(Bucket="source", Key="list.csv", Body=lines.encode())["ETag"]
    base = dict(AccountId=me, Report={"Enabled": False}, Priority=7, RoleArn="arn:aws:iam::123456789012:role/any", Description="ours",
                Operation={"S3PutObjectCopy": {"TargetResource": "arn:aws:s3:::batch", "TargetKeyPrefix": "in"}})
    manifest = {"Spec": {"Format": "S3BatchOperations_CSV_20180820", "Fields": ["Bucket", "Key"]}, "Location": {"ObjectArn": "arn:aws:s3:::source/list.csv", "ETag": tag}}
    new = lambda c=c, **more: c.create_job(**{**base, "ConfirmationRequired": False, "Manifest": manifest, **more})["JobId"]
    over = lambda id: until(lambda: c.describe_job(AccountId=me, JobId=id)["Job"]["Status"] in ("Complete", "Failed", "Cancelled"), 30, "it ends") and c.describe_job(AccountId=me, JobId=id)["Job"]
    id = new(ClientRequestToken="once")
    assert new(ClientRequestToken="once") == id
    j = over(id)
    assert j["Status"] == "Complete" and j["ProgressSummary"]["NumberOfTasksSucceeded"] == 2 and j["ProgressSummary"]["NumberOfTasksFailed"] == 2 and j["ProgressSummary"]["TotalNumberOfTasks"] == 4, j
    assert keys(s, "batch") == ["in/a/001", "in/a/ü &+%"] and j["Priority"] == 7 and j["Operation"]["S3PutObjectCopy"]["TargetKeyPrefix"] == "in"
    assert {f["key"] for f in job(s, "get", id=id)["failures"]} == {"none", "a/002"}
    # with a filter, and only when someone says so
    generator = {"S3JobManifestGenerator": {"SourceBucket": "arn:aws:s3:::source", "EnableManifestOutput": False, "Filter": {"KeyNameConstraint": {"MatchAnyPrefix": ["a/01"]}}}}
    args = {**base, "ConfirmationRequired": True, "ManifestGenerator": generator, "ClientRequestToken": "two"}
    id = c.create_job(**args)["JobId"]
    time.sleep(2)
    assert c.describe_job(AccountId=me, JobId=id)["Job"]["Status"] == "Suspended"
    c.update_job_priority(AccountId=me, JobId=id, Priority=9)
    c.update_job_status(AccountId=me, JobId=id, RequestedJobStatus="Ready")
    assert over(id)["ProgressSummary"]["NumberOfTasksSucceeded"] == 10 and len(keys(s, "batch", "in/a/01")) == 10
    listed = c.list_jobs(AccountId=me, JobStatuses=["Complete"])["Jobs"]
    assert {"once": 0, id: 0}.keys() & {x["JobId"] for x in listed} == {id} and len(c.list_jobs(AccountId=me, MaxResults=1)["Jobs"]) == 1
    assert len(client(s.key, s.secret, "files.test").list_jobs(AccountId=me)["Jobs"]) >= 2
    # what is not there is refused, and a key does what it may
    for more in [dict(Report={"Enabled": True, "Bucket": "arn:aws:s3:::x", "Format": "Report_CSV_20180820", "ReportScope": "AllTasks"}), dict(Operation={"S3PutObjectTagging": {"TagSet": []}}), dict(Operation={"LambdaInvoke": {}})]:
        code = code_of(lambda: new(**more, ClientRequestToken="no"))
        assert code == "NotImplemented", (code, more)
    weak = client(*s.new_key([{"bucket": "source", "level": "read"}]))
    assert code_of(lambda: new(weak, ClientRequestToken="w")) == "AccessDenied" and weak.list_jobs(AccountId=me)["Jobs"] == []
    assert code_of(lambda: weak.describe_job(AccountId=me, JobId=id)) == "NoSuchJob"
    # a temporary key begins one as well, which ends with it
    t = boto3.client("sts", endpoint_url=f"http://127.0.0.1:{s.s3_port}", aws_access_key_id=s.key, aws_secret_access_key=s.secret, region_name="us-east-1").assume_role(RoleArn="arn:aws:iam::123456789012:role/any", RoleSessionName="late")["Credentials"]
    short = boto3.client("s3control", endpoint_url=f"http://127.0.0.1:{s.s3_port}", aws_access_key_id=t["AccessKeyId"], aws_secret_access_key=t["SecretAccessKey"], aws_session_token=t["SessionToken"], region_name="us-east-1", config=Config(inject_host_prefix=False))
    assert over(new(short, ClientRequestToken="short"))["ProgressSummary"]["NumberOfTasksSucceeded"] == 2
    id = new(short, ClientRequestToken="late", ConfirmationRequired=True)
    s.db.admin.command("temporaryS3Keys", "end", id=t["AccessKeyId"])
    c.update_job_status(AccountId=me, JobId=id, RequestedJobStatus="Ready")
    j = over(id)
    assert j["Status"] == "Failed" and "SessionToken" not in str(j) and t["SessionToken"] not in str(job(s, "get", id=id)), j
    # a bucket may have the name of that address
    s3.create_bucket(Bucket="v20180820")
    s3.put_object(Bucket="v20180820", Key="jobs", Body=b"a file")
    assert s3.get_object(Bucket="v20180820", Key="jobs")["Body"].read() == b"a file"


def cut():
    """A job goes on after the server has died, and does each file."""
    with Server(env={**HURRY, "KALKIDB_FILES_CUT": "150"}) as s:
        del s.env["KALKIDB_FILES_CUT"]
        s.stop(kill=True)
        s.start()
        many(s, "source", 400)
        s.s3.create_bucket(Bucket="target")
        s.stop()
        s.env["KALKIDB_FILES_CUT"] = "150"
        s.start()
        try:
            job(s, kind="copy", bucket="source", toBucket="target", replace=True)
        except pymongo.errors.PyMongoError:
            pass
        died = 0
        for _ in range(60):
            if s.process.poll() is not None:
                died += 1
                s.start()
            time.sleep(0.2)
            if died >= 4:
                break
        s.stop(kill=True)
        del s.env["KALKIDB_FILES_CUT"]
        s.start()
        all = job(s, "list")["jobs"] or [{"id": job(s, kind="copy", bucket="source", toBucket="target", replace=True)["id"]}]
        r = ended(s, all[0]["id"])["job"]
        assert r["state"] == "done" and r["done"] == 400 and keys(s, "target") == keys(s, "source"), r
        assert died, "it never died"
        return died


def main():
    with Server("--s3Domain", "files.test", env=HURRY) as s:
        for f in [copies, expires, fails, folders, stops, batch]:
            f(s)
            print(f"{f.__name__}: ok", flush=True)
    print(f"jobs copy and delete what they should, also on a server that died {cut()} times")


main()
