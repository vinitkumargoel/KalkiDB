"""Who may change what: settings and old versions take a key that manages the bucket, opening a bucket on the dashboard a user who manages the
database of the files, and one sign-in is not taken for another. Run: python3 tests/files/rights.py"""
import http.client, json
import bson
from lab import code_of, refused
from server import Server, free_port


def settings(s):
    """What a bucket is set to is for whoever manages it, to see and to change."""
    b = {"Bucket": "box"}
    s.s3.create_bucket(**b)
    s.s3.put_bucket_versioning(**b, VersioningConfiguration={"Status": "Enabled"})
    s.s3.put_bucket_tagging(**b, Tagging={"TagSet": [{"Key": "team", "Value": "a"}]})
    c = {level: s.client(*s.new_key([{"bucket": "box", "level": level}])) for level in ("read", "write", "manage")}
    for see in "get_bucket_tagging", "get_bucket_policy", "get_bucket_cors", "get_bucket_lifecycle_configuration", "get_public_access_block", "get_bucket_website":
        for level in "read", "write":
            assert code_of(lambda: getattr(c[level], see)(**b)) == "AccessDenied", (see, level)
        assert code_of(lambda: getattr(c["manage"], see)(**b)) != "AccessDenied", see
    # programs ask for this before they store anything
    assert c["read"].get_bucket_versioning(**b)["Status"] == "Enabled"
    refused(lambda: c["write"].put_bucket_versioning(**b, VersioningConfiguration={"Status": "Suspended"}), "AccessDenied")

    # what is there now can be replaced and deleted with the level write, but what it was stays
    at = {**b, "Key": "a"}
    one = c["write"].put_object(**at, Body=b"1")["VersionId"]
    c["write"].put_object(**at, Body=b"2")
    mark = c["write"].delete_object(**at)["VersionId"]
    for v in one, mark:
        refused(lambda: c["write"].delete_object(**at, VersionId=v), "AccessDenied")
        r = c["write"].delete_objects(**b, Delete={"Objects": [{"Key": "a", "VersionId": v}, {"Key": "none"}]})
        assert [e["Code"] for e in r["Errors"]] == ["AccessDenied"] and [d["Key"] for d in r["Deleted"]] == ["none"], r
    assert c["read"].get_object(**at, VersionId=one)["Body"].read() == b"1"
    c["manage"].delete_object(**at, VersionId=mark)
    assert c["read"].get_object(**at)["Body"].read() == b"2"
    c["manage"].delete_object(**at, VersionId=one)
    refused(lambda: c["read"].get_object(**at, VersionId=one), "NoSuchVersion")


class Page:
    """Someone at the dashboard."""

    def __init__(self, port, cookies=()):
        self.port, self.cookies = port, list(cookies)

    def ask(self, path, **body):
        c = http.client.HTTPConnection("127.0.0.1", self.port, timeout=20)
        c.request("POST", path, bson.encode(body), {"Content-Type": "application/bson", "Cookie": "; ".join(self.cookies)})
        r = c.getresponse()
        self.cookies += [v.split(";")[0] for k, v in r.getheaders() if k.lower() == "set-cookie" and "Max-Age=0" not in v]
        text = r.read()
        return r.status, bson.decode(text) if r.headers["Content-Type"] == "application/bson" else text

    def enter(self, user):
        status, said = self.ask("/api/signin", user=user, pwd="pw", db="admin")
        assert status == 200, said
        return self


def dashboard(s, port):
    s.s3.create_bucket(Bucket="house")
    s.s3.put_object(Bucket="house", Key="a", Body=b"for some")
    on = lambda role: {"role": role, "db": "kalkidb_files"}
    for user, roles in ("files", [on("readWrite")]), ("app", ["readWriteAnyDatabase"]), ("owner", [on("readWrite"), on("dbAdmin")]):
        s.db.admin.command("createUser", user, pwd="pw", roles=roles)

    def visit():
        c = http.client.HTTPConnection("127.0.0.1", s.s3_port, timeout=20)
        c.request("GET", "/house/a")
        return c.getresponse().status

    def open_to(who, read, list):
        now = who.ask("/api/bucket", do="settings", bucket="house")[1]
        return who.ask("/api/bucket", do="set", bucket="house", setting="public", to={"read": read, "list": list}, stamp=now["settings"]["public"]["stamp"], sure="house")

    for user in "files", "app":
        status, said = open_to(Page(port).enter(user), [""], True)
        assert "manages the database kalkidb_files" in str(said) and visit() == 403, (user, status, said)
    owner = Page(port).enter("owner")
    said = open_to(owner, [""], False)
    assert visit() == 200, said
    # whoever may change files may close it again, but not open more of it
    files = Page(port).enter("files")
    said = open_to(files, [""], True)
    assert "manages the database kalkidb_files" in str(said), said
    said = open_to(files, [], False)
    assert visit() == 403, said

    # Two sign-ins at once: nobody can tell whose page it is
    both = Page(port, owner.cookies + files.cookies)
    one = lambda who: who.ask("/api/bucket", do="settings", bucket="house")[0]
    assert one(owner) == one(files) == 200 and one(both) == 401, (one(owner), one(files), one(both))


if __name__ == "__main__":
    port = free_port()
    with Server("--dashboard", port) as s:
        settings(s)
        dashboard(s, port)
        log = open(s.log.name, errors="replace").read()
        assert "panicked" not in log, log[-3000:]
    print("ok")
