"""What files can do, all at once in one bucket: versions, tags, rules, forms, reading without a key, a website, events, renames and domains.
Each has a test of its own; this one looks at the seams. Run: python3 tests/files/together.py"""
import http.server, json, threading, urllib.error, urllib.parse, urllib.request
from botocore.exceptions import ClientError
from bson.int64 import Int64
from lab import code_of, refused, until
from server import Server

said = []


def step(text):
    said.append(text)
    print("ok ", text, flush=True)


class Hear(http.server.BaseHTTPRequestHandler):
    came = []

    def do_POST(self):
        b = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.came += [(r["eventName"], urllib.parse.unquote_plus(r["s3"]["object"]["key"])) for r in b.get("Records", [])]
        self.send_response(204)
        self.end_headers()

    def log_message(self, *_):
        pass


def get(url, **headers):
    try:
        with urllib.request.urlopen(urllib.request.Request(url, headers=headers), timeout=20) as r:
            return r.status, r.read(), r.headers
    except urllib.error.HTTPError as e:
        return e.code, e.read(), e.headers


def send(form, content, name="a.txt"):
    body = b"".join(b'--e\r\nContent-Disposition: form-data; name="%s"\r\n\r\n%s\r\n' % (k.encode(), v.encode()) for k, v in form["fields"].items())
    body += b'--e\r\nContent-Disposition: form-data; name="file"; filename="%s"\r\n\r\n%s\r\n--e--\r\n' % (name.encode(), content)
    with urllib.request.urlopen(urllib.request.Request(form["url"], body, {"Content-Type": "multipart/form-data; boundary=e"}), timeout=20) as r:
        return r.headers


h = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Hear)
threading.Thread(target=h.serve_forever, daemon=True).start()
with Server("--fileEventsTo", "127.0.0.1", "--s3Domain", "files.test", inside=True) as s:
    s3, box = s.s3, {"Bucket": "box"}
    at = f"http://127.0.0.1:{s.s3_port}/box/"
    s3.create_bucket(**box)
    s3.put_bucket_versioning(**box, VersioningConfiguration={"Status": "Enabled"})
    s3.put_bucket_policy(**box, Policy=json.dumps({"Version": "2012-10-17", "Statement": [{"Effect": "Allow", "Principal": "*", "Action": "s3:GetObject", "Resource": "arn:aws:s3:::box/open/*"}]}))
    s3.put_bucket_lifecycle_configuration(**box, LifecycleConfiguration={"Rules": [{"ID": "old", "Status": "Enabled", "Filter": {"Tag": {"Key": "keep", "Value": "no"}}, "Expiration": {"Days": 3}}]})
    s3.put_bucket_website(**box, WebsiteConfiguration={"IndexDocument": {"Suffix": "index.html"}, "ErrorDocument": {"Key": "open/404.html"}})
    s.db.admin.command("manageFileEvents", "create", bucket="box", url=f"http://127.0.0.1:{h.server_port}/")

    # a form brings a file with a tag: a version, public, told of, and with an end by the rule for its tag
    tags = "<Tagging><TagSet><Tag><Key>keep</Key><Value>no</Value></Tag></TagSet></Tagging>"
    form = s3.generate_presigned_post("box", "open/${filename}", Fields={"tagging": tags}, Conditions=[{"tagging": tags}, ["starts-with", "$key", "open/"]])
    one = send(form, b"one")["x-amz-version-id"]
    two = send(form, b"two")["x-amz-version-id"]
    assert one and two and one != two
    head = s3.head_object(**box, Key="open/a.txt")
    assert head["VersionId"] == two and 'rule-id="old"' in head["Expiration"]
    assert s3.get_object_tagging(**box, Key="open/a.txt", VersionId=one)["TagSet"] == [{"Key": "keep", "Value": "no"}]
    s3.put_object_tagging(**box, Key="open/a.txt", Tagging={"TagSet": []})
    assert "Expiration" not in s3.head_object(**box, Key="open/a.txt")
    assert s3.get_object_tagging(**box, Key="open/a.txt", VersionId=one)["TagSet"], "tags of the old version went with those of the new one"
    step("a form with a tag, versions and a rule by tag")

    # whoever has no key sees what is there now, and nothing of what was
    assert get(at + "open/a.txt")[:2] == (200, b"two") and get(at + "open/a.txt?versionId=" + one)[0] == 403
    assert get(f"http://127.0.0.1:{s.s3_port}/open/a.txt", Host=f"box.files.test:{s.s3_port}")[:2] == (200, b"two")
    s3.put_object(**box, Key="open/404.html", Body=b"not here", ContentType="text/html")
    mark = s3.delete_object(**box, Key="open/a.txt")["VersionId"]
    status, body, headers = get(at + "open/a.txt")
    assert (status, body) == (404, b"not here") and mark not in str(headers), (status, body, str(headers))
    s3.delete_object(**box, Key="open/a.txt", VersionId=mark)
    assert get(at + "open/a.txt")[1] == b"two"
    s3.copy_object(**box, Key="shut/a.txt", CopySource={"Bucket": "box", "Key": "open/a.txt", "VersionId": one})
    assert get(at + "shut/a.txt")[0] in (403, 404) and s3.get_object_tagging(**box, Key="shut/a.txt")["TagSet"]
    step("without a key only the current file, in the path and in the name of the host")

    want = ["ObjectCreated:Put", "ObjectCreated:Put", "ObjectRemoved:DeleteMarkerCreated"]
    until(lambda: any(k == "shut/a.txt" for _, k in Hear.came), 20, "the last event")
    mine = [e.replace("Post", "Put") for e, k in Hear.came if k == "open/a.txt"]
    assert mine[:3] == want, mine
    step("events of versions, in their order")

    # a bucket without versions: a rename takes tags along, and is told as a new file and one that is gone
    s3.delete_bucket_policy(**box)
    assert get(at + "open/404.html")[0] == 403
    s3.create_bucket(Bucket="plain")
    s.db.admin.command("manageFileEvents", "create", bucket="plain", url=f"http://127.0.0.1:{h.server_port}/")
    s3.put_object(Bucket="plain", Key="a", Body=b"a", Tagging="x=1", ContentType="text/plain", Metadata={"of": "me"})
    s3.rename_object(Bucket="plain", Key="b c", RenameSource="/plain/a")
    r = s3.head_object(Bucket="plain", Key="b c")
    assert r["ContentType"] == "text/plain" and r["Metadata"] == {"of": "me"} and s3.get_object_tagging(Bucket="plain", Key="b c")["TagSet"] == [{"Key": "x", "Value": "1"}]
    until(lambda: any(e.startswith("ObjectRemoved") and k == "a" for e, k in Hear.came) and any(e.startswith("ObjectCreated") and k == "b c" for e, k in Hear.came), 20, "both events of a rename")
    refused(lambda: s3.rename_object(**box, Key="n", RenameSource="/box/open/a.txt"), "NotImplemented", "InvalidRequest", "InvalidBucketState")
    step("a rename keeps tags and headers, and is told")

    # a limit counts old versions too, whichever way a file comes, and a delete by id gives room back
    s3.create_bucket(Bucket="small")
    s3.put_bucket_versioning(Bucket="small", VersioningConfiguration={"Status": "Enabled"})
    s.inside.kalkidb_files.buckets.update_one({"_id": "small"}, {"$set": {"most": {"bytes": Int64(1000)}}})
    first = s3.put_object(Bucket="small", Key="a", Body=b"1" * 400)["VersionId"]
    s3.put_object(Bucket="small", Key="a", Body=b"2" * 400)
    more = {"form": lambda: send(s3.generate_presigned_post("small", "b"), b"3" * 400), "copy": lambda: s3.copy_object(Bucket="small", Key="b", CopySource="small/a"),
            "put": lambda: s3.put_object(Bucket="small", Key="a", Body=b"3" * 400)}
    for way, f in more.items():
        try:
            f()
            raise AssertionError(f"over the limit by {way}")
        except urllib.error.HTTPError as e:
            assert e.code == 403 and b"QuotaExceeded" in e.read(), way
        except ClientError as e:
            assert e.response["Error"]["Code"] == "QuotaExceeded", (way, e)
    s3.delete_object(Bucket="small", Key="a", VersionId=first)
    until(lambda: code_of(more["put"]) is None, 10, "room after a version was deleted")
    now = next(b for b in s.db.admin.command("filesStatus")["buckets"] if b["name"] == "small")
    assert now["bytes"] + now.get("oldBytes", 0) == 800 and now["files"] == 1, now
    step("a limit with versions, forms and copies")

    # the search by tag, and a start: all of it is still there
    assert [d["k"] for d in s.db.kalkidb_files.objects.find({"b": "plain", "g": ["x", "1"]})] == ["b c"]
    s.stop(kill=True)
    s.start()
    s3 = s.s3
    assert s3.get_object(**box, Key="open/a.txt", VersionId=one)["Body"].read() == b"one" and s3.get_object_tagging(Bucket="plain", Key="b c")["TagSet"]
    assert code_of(lambda: s3.delete_bucket(**box)) == "BucketNotEmpty"
    assert get(at + "open/a.txt")[0] == 403
    step("the same after a kill")
    with open(s.dir + "/out.log", errors="replace") as f:
        assert "panicked" not in f.read()
h.shutdown()
print("ok:", "; ".join(said))
