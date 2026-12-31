"""Temporary keys: got with a lasting key, with a token of a provider of sign-ins that this test plays, and by a user with a command. What
they may do, when they end and why, and that nothing of the token can be changed. Run: python3 tests/files/temporary.py [part ...]"""
import base64, datetime, http.client, http.server, json, os, subprocess, shutil, sys, tempfile, threading, time, urllib.parse, urllib.request
import boto3, pymongo
from botocore.config import Config
from botocore.exceptions import ClientError
from lab import code_of, refused, until
from pymongo.errors import NotPrimaryError, OperationFailure
from server import Server

try:
    from cryptography.hazmat.primitives import hashes
    from cryptography.hazmat.primitives.asymmetric import ec, padding, rsa
    from cryptography.hazmat.primitives.asymmetric.utils import decode_dss_signature
except ImportError:
    print("needs: pip install cryptography")
    sys.exit(3)

b64 = lambda b: base64.urlsafe_b64encode(b).rstrip(b"=").decode()
num = lambda n: b64(n.to_bytes((n.bit_length() + 7) // 8, "big"))


class Provider:
    """What single sign-on needs of Google, Okta or Keycloak: its addresses, its keys, and tokens signed with them."""

    def __init__(self):
        self.rsa, self.ec, self.asked, self.away = rsa.generate_private_key(65537, 2048), ec.generate_private_key(ec.SECP256R1()), 0, False
        me = self

        class Page(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                me.asked += self.path == "/keys"
                body = json.dumps(me.keys() if self.path == "/keys" else {"authorization_endpoint": me.url + "/in", "token_endpoint": me.url + "/token", "jwks_uri": me.url + "/keys"}).encode()
                self.send_response(503 if me.away else 200)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *_):
                pass

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Page)
        self.url = f"http://127.0.0.1:{self.server.server_port}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def keys(self):
        r, e = self.rsa.public_key().public_numbers(), self.ec.public_key().public_numbers()
        return {"keys": [{"kty": "RSA", "kid": "r", "use": "sig", "n": num(r.n), "e": num(r.e)}, {"kty": "EC", "kid": "e", "crv": "P-256", "x": b64(e.x.to_bytes(32, "big")), "y": b64(e.y.to_bytes(32, "big"))}]}

    def token(self, email="anna@example.com", alg="RS256", kid=None, by=None, **more):
        claims = {"iss": self.url, "sub": "17", "aud": "dash", "exp": int(time.time()) + 300, "email": email, "email_verified": True, **more}
        text = b64(json.dumps({"alg": alg, "kid": kid or {"RS256": "r", "ES256": "e"}.get(alg, "r")}).encode()) + "." + b64(json.dumps({k: v for k, v in claims.items() if v is not None}).encode())
        if alg == "RS256":
            sign = (by or self.rsa).sign(text.encode(), padding.PKCS1v15(), hashes.SHA256())
        elif alg == "ES256":
            sign = b"".join(n.to_bytes(32, "big") for n in decode_dss_signature(self.ec.sign(text.encode(), ec.ECDSA(hashes.SHA256()))))
        else:
            sign = b""
        return text + "." + b64(sign)


def sts(s, id="x", secret="x", **more):
    return boto3.client("sts", endpoint_url=f"http://127.0.0.1:{s.s3_port}", region_name="us-east-1", aws_access_key_id=id, aws_secret_access_key=secret, config=Config(retries={"total_max_attempts": 1}), **more)


ROLE = {"RoleArn": "arn:aws:iam::000000000000:role/any", "RoleSessionName": "phone-7"}
assume = lambda s, who, **more: sts(s, *who).assume_role(**ROLE, **more)["Credentials"]
with_token = lambda s, token, **more: sts(s).assume_role_with_web_identity(**ROLE, WebIdentityToken=token, **more)["Credentials"]


def client(s, c, token=True, **more):
    """A client with these credentials. `token`: another one, or False for none."""
    more = {"signature_version": "s3v4", "s3": {"addressing_style": "path"}, "retries": {"total_max_attempts": 1}, **more}
    return boto3.client("s3", endpoint_url=f"http://127.0.0.1:{s.s3_port}", region_name="us-east-1", aws_access_key_id=c["AccessKeyId"], aws_secret_access_key=c["SecretAccessKey"],
                        aws_session_token=c["SessionToken"] if token is True else token or None, config=Config(**more))


def policy(*actions, on="*", effect="Allow"):
    return json.dumps({"Version": "2012-10-17", "Statement": [{"Effect": effect, "Action": list(actions), "Resource": f"arn:aws:s3:::{on}"}]})


def status(url, method="GET", body=None, headers={}):
    try:
        with urllib.request.urlopen(urllib.request.Request(url, body, headers, method=method)) as r:
            return r.status, r.read()
    except urllib.error.HTTPError as e:
        return e.code, e.read()


def fails(f, code, *words):
    try:
        f()
    except (OperationFailure, NotPrimaryError) as e:
        assert e.details["code"] == code and all(w in str(e) for w in words), e
    else:
        raise AssertionError(f"went well, and should not: {code} {words}")


def with_key(s):
    """It does what its parent does, and no more, in every way to sign a request."""
    who = s.new_key([{"bucket": "photos", "level": "write"}])
    t = assume(s, who)
    assert t["AccessKeyId"].startswith("KALKT") and 3590 < (t["Expiration"] - datetime.datetime.now(datetime.timezone.utc)).total_seconds() <= 3600, t
    c = client(s, t)
    c.put_object(Bucket="photos", Key="in/a", Body=b"x")
    assert c.get_object(Bucket="photos", Key="in/a")["Body"].read() == b"x"
    big = os.urandom(6 << 20)
    up = c.create_multipart_upload(Bucket="photos", Key="big")["UploadId"]
    part = c.upload_part(Bucket="photos", Key="big", UploadId=up, PartNumber=1, Body=big)["ETag"]
    c.complete_multipart_upload(Bucket="photos", Key="big", UploadId=up, MultipartUpload={"Parts": [{"PartNumber": 1, "ETag": part}]})
    refused(lambda: c.get_object(Bucket="papers", Key="a"), "AccessDenied")
    refused(lambda: c.delete_bucket(Bucket="photos"), "AccessDenied")
    # links and forms carry the token, and it is a part of what is signed
    link = c.generate_presigned_url("get_object", Params={"Bucket": "photos", "Key": "in/a"}, ExpiresIn=600)
    assert status(link) == (200, b"x")
    assert b"InvalidAccessKeyId" in status(link.replace("X-Amz-Security-Token", "x-other"))[1]
    form = c.generate_presigned_post("photos", "in/form", ExpiresIn=600)

    def send(fields):
        parts = "".join(f'--b\r\nContent-Disposition: form-data; name="{k}"\r\n\r\n{v}\r\n' for k, v in {**fields, "file": "hello"}.items()) + "--b--\r\n"
        return status(form["url"], "POST", parts.encode(), {"Content-Type": "multipart/form-data; boundary=b"})
    assert send(form["fields"])[0] == 204
    assert b"InvalidAccessKeyId" in send({k: v for k, v in form["fields"].items() if k != "x-amz-security-token"})[1]
    # the token has to be there, and be its own
    other = assume(s, who)
    get = lambda c: c.get_object(Bucket="photos", Key="in/a")
    refused(lambda: get(client(s, t, False)), "InvalidAccessKeyId")
    refused(lambda: get(client(s, t, other["SessionToken"])), "InvalidToken")
    refused(lambda: get(client(s, t, "AAAA")), "InvalidToken")
    refused(lambda: get(client(s, t, t["SessionToken"][:-6] + "AAAAAA")), "InvalidToken")
    refused(lambda: get(client(s, {**t, "SecretAccessKey": other["SecretAccessKey"]})), "SignatureDoesNotMatch")
    refused(lambda: get(client(s, {"AccessKeyId": who[0], "SecretAccessKey": who[1]}, t["SessionToken"])), "InvalidToken")
    # it makes no other, and so none that lasts longer
    refused(lambda: sts(s, t["AccessKeyId"], t["SecretAccessKey"], aws_session_token=t["SessionToken"]).assume_role(**ROLE), "AccessDenied")
    refused(lambda: sts(s, who[0], "wrong").assume_role(**ROLE), "SignatureDoesNotMatch")
    refused(lambda: sts(s, "KALKINONE", "wrong").assume_role(**ROLE), "InvalidAccessKeyId")
    for more, code in (({"DurationSeconds": 604801}, "ValidationError"), ({"ExternalId": "ab"}, "InvalidParameterValue"), ({"Tags": [{"Key": "a", "Value": "b"}]}, "InvalidParameterValue"),
                       ({"PolicyArns": [{"arn": "arn:aws:iam::aws:policy/ReadOnlyAccess"}]}, "InvalidParameterValue"), ({"Policy": "{"}, "MalformedPolicyDocument"),
                       ({"Policy": policy("s3:GetObject", on="*" * 2100)}, "PackedPolicyTooLarge"), ({"Policy": policy("s3:NoSuchThing")}, "MalformedPolicyDocument")):
        refused(lambda: assume(s, who, **more), code)
    return who


def narrowed(s):
    """A policy of its own takes rights away, and gives none."""
    who = s.new_key([{"bucket": "photos", "level": "write"}])
    c = client(s, assume(s, who, Policy=policy("s3:PutObject", on="photos/in/*")))
    c.put_object(Bucket="photos", Key="in/b", Body=b"y")
    for f in (lambda: c.put_object(Bucket="photos", Key="out/b", Body=b"y"), lambda: c.get_object(Bucket="photos", Key="in/b"), lambda: c.delete_object(Bucket="photos", Key="in/b"), lambda: c.list_objects_v2(Bucket="photos"),
              lambda: c.copy_object(Bucket="photos", Key="in/c", CopySource="photos/in/b")):
        refused(f, "AccessDenied")
    link = c.generate_presigned_url("put_object", Params={"Bucket": "photos", "Key": "out/b"}, ExpiresIn=600)
    assert status(link, "PUT", b"x")[0] == 403
    every = client(s, assume(s, who, Policy=policy("s3:*")))
    every.put_object(Bucket="photos", Key="in/b", Body=b"y")
    refused(lambda: every.put_object(Bucket="papers", Key="b", Body=b"y"), "AccessDenied")
    refused(lambda: every.create_bucket(Bucket="another"), "AccessDenied")
    assert [b["Name"] for b in every.list_buckets()["Buckets"]] == ["photos"]


def ends(s):
    """With its parent, whatever happens to that, from the next request on."""
    change = lambda id, what="update", **more: s.db.admin.command("manageS3Keys", what, id=id, **more)
    who = s.new_key([{"bucket": "photos", "level": "read"}])
    get = lambda c: c.get_object(Bucket="photos", Key="in/a")
    c = client(s, assume(s, who))
    link = c.generate_presigned_url("get_object", Params={"Bucket": "photos", "Key": "in/a"}, ExpiresIn=600)
    get(c)
    for away, back, code in (({"stopped": True}, {"stopped": False}, "AccessDenied"), ({"access": [{"bucket": "papers", "level": "read"}]}, {"access": [{"bucket": "photos", "level": "read"}]}, "AccessDenied"),
                             ({"from": ["10.0.0.0/8"]}, {"from": []}, "AccessDenied")):
        change(who[0], **away)
        refused(lambda: get(c), code)
        assert status(link)[0] == 403
        change(who[0], **back)
        get(c)
    new = change(who[0], "renew")["secret"]
    refused(lambda: get(c), "InvalidToken")
    assert status(link)[0] == 400
    # never later than the parent
    now = datetime.datetime.now(datetime.timezone.utc)
    change(who[0], expires=now + datetime.timedelta(seconds=2))
    t = assume(s, (who[0], new))
    assert t["Expiration"] < now + datetime.timedelta(seconds=3)
    get(client(s, t))
    time.sleep(2.2)
    refused(lambda: get(client(s, t)), "ExpiredToken")
    change(who[0], expires=None)
    refused(lambda: get(client(s, t)), "ExpiredToken")
    c = client(s, assume(s, (who[0], new)))
    change(who[0], "delete")
    refused(lambda: get(c), "InvalidToken")


def slow(s):
    """A request that takes long is asked again before it changes something."""
    who = s.new_key([{"bucket": "photos", "level": "write"}])
    t = assume(s, who)
    link = client(s, t).generate_presigned_url("put_object", Params={"Bucket": "photos", "Key": "slow"}, ExpiresIn=600)
    host, path = link.split("//")[1].split("/", 1)
    h = http.client.HTTPConnection(host, timeout=20)
    h.putrequest("PUT", "/" + path)
    h.putheader("Content-Length", "10")
    h.endheaders(b"hello")
    time.sleep(.5)
    s.db.admin.command("temporaryS3Keys", "end", id=t["AccessKeyId"])
    h.send(b"hello")
    assert h.getresponse().status == 403
    refused(lambda: s.s3.head_object(Bucket="photos", Key="slow"), "404")


def with_sign_in(s, p):
    """A token of the provider gives what the user in the database may do."""
    ext = s.db["$external"]
    refused(lambda: with_token(s, p.token()), "AccessDenied")
    ext.command("createUser", "anna@example.com", roles=[{"role": "readWrite", "db": "kalkidb_files"}])
    r = sts(s).assume_role_with_web_identity(**ROLE, WebIdentityToken=p.token(), DurationSeconds=900)
    assert r["SubjectFromWebIdentityToken"] == "17" and r["Audience"] == "dash" and r["Provider"] == p.url
    c = client(s, r["Credentials"])
    c.put_object(Bucket="photos", Key="in/anna", Body=b"x")
    client(s, with_token(s, p.token(alg="ES256", aud=["else", "phone"]))).get_object(Bucket="photos", Key="in/anna")
    asked = p.asked
    for bad, code in ((p.token(exp=int(time.time()) - 1), "ExpiredTokenException"), (p.token(aud="other"), "InvalidIdentityToken"), (p.token(iss="https://evil.example"), "InvalidIdentityToken"),
                      (p.token(email_verified=False), "InvalidIdentityToken"), (p.token(alg="none"), "InvalidIdentityToken"), (p.token(by=rsa.generate_private_key(65537, 2048)), "InvalidIdentityToken"),
                      (p.token(kid="new"), "InvalidIdentityToken"), ("a.b.c", "InvalidIdentityToken"), ("nonsense", "InvalidIdentityToken"), (p.token(email="nobody@example.com"), "AccessDenied")):
        refused(lambda: with_token(s, bad), code)
    assert p.asked == asked, "strangers have the server ask the provider"
    refused(lambda: with_token(s, p.token(), DurationSeconds=43201), "ValidationError")
    # as MinIO's own documentation asks: all in the address. A page of any site may read the answer
    q = urllib.parse.urlencode({"Action": "AssumeRoleWithWebIdentity", "Version": "2011-06-15", "WebIdentityToken": p.token()})
    with urllib.request.urlopen(urllib.request.Request(f"http://127.0.0.1:{s.s3_port}/?{q}", b"", {"Origin": "https://shop.example"}, method="POST")) as r:
        assert r.headers["Access-Control-Allow-Origin"] == "*" and b"<SessionToken>" in r.read()
    # the rights are those of now
    ext.command("updateUser", "anna@example.com", roles=[{"role": "read", "db": "kalkidb_files"}])
    refused(lambda: c.put_object(Bucket="photos", Key="in/anna", Body=b"x"), "AccessDenied")
    c.get_object(Bucket="photos", Key="in/anna")
    ext.command("updateUser", "anna@example.com", roles=[])
    refused(lambda: c.get_object(Bucket="photos", Key="in/anna"), "AccessDenied")
    ext.command("updateUser", "anna@example.com", roles=[{"role": "read", "db": "kalkidb_files"}])
    s.stop(), s.start()
    c = client(s, r_ := with_token(s, p.token()))
    c.get_object(Bucket="photos", Key="in/anna")
    ext = s.db["$external"]
    ext.command("dropUser", "anna@example.com")
    refused(lambda: c.get_object(Bucket="photos", Key="in/anna"), "InvalidToken")
    # another user of that name is another one
    ext.command("createUser", "anna@example.com", roles=[{"role": "read", "db": "kalkidb_files"}])
    refused(lambda: client(s, r_).get_object(Bucket="photos", Key="in/anna"), "InvalidToken")


def with_command(s):
    """What the dashboard does for whoever is signed in."""
    s.db.admin.command("createUser", "ben", pwd="b", roles=[{"role": "readWrite", "db": "kalkidb_files"}])
    s.db.admin.command("createUser", "eve", pwd="e", roles=["readWriteAnyDatabase"])
    run = lambda who, what, **more: pymongo.MongoClient("127.0.0.1", s.port, username=who, password=who[0]).admin.command("temporaryS3Keys", what, **more)
    creds = lambda r: {"AccessKeyId": r["id"], "SecretAccessKey": r["secret"], "SessionToken": r["token"]}
    a, b = run("ben", "create", label="phone", seconds=900, policy=policy("s3:GetObject", on="photos/*")), run("ben", "create", label="build")
    get = lambda c: c.get_object(Bucket="photos", Key="in/a")
    ca, cb = client(s, creds(a)), client(s, creds(b))
    get(ca), get(cb), get(ca)
    refused(lambda: ca.put_object(Bucket="photos", Key="in/a", Body=b""), "AccessDenied")
    cb.put_object(Bucket="photos", Key="in/ben", Body=b"")
    k = next(k for k in run("ben", "list")["keys"] if k["id"] == a["id"])
    assert k["label"] == "phone" and k["of"] == "ben@admin" and k["calls"] == 3 and k["from"] == "127.0.0.1", k
    assert not {a["secret"], a["token"]} & set(map(str, k.values())) and len(run("ben", "list")["keys"]) == 2 and not run("eve", "list")["keys"]
    assert {a["id"], b["id"]} <= {k["id"] for k in s.db.admin.command("temporaryS3Keys", "list")["keys"]}
    fails(lambda: run("eve", "end", id=a["id"]), 13)
    fails(lambda: run("eve", "end", of="ben@admin"), 13)
    fails(lambda: run("eve", "end", id="KALKTNONE"), 13)
    run("ben", "end", id=a["id"])
    refused(lambda: get(ca), "InvalidToken")
    get(cb)
    run("ben", "end", of="ben@admin")
    refused(lambda: get(cb), "InvalidToken")
    c = client(s, creds(run("ben", "create", label="later")))
    get(c)
    s.stop(), s.start()
    get(c), refused(lambda: get(cb), "InvalidToken")
    # a lasting key's, all at once: those that come later hold
    who = s.new_key([{"bucket": "photos", "level": "read"}])
    old = client(s, assume(s, who))
    s.db.admin.command("temporaryS3Keys", "end", of=who[0])
    refused(lambda: get(old), "InvalidToken")
    get(client(s, assume(s, who)))
    # a new password ends them
    s.db.admin.command("updateUser", "ben", pwd="b", mechanisms=["SCRAM-SHA-256"])
    refused(lambda: get(c), "InvalidToken")
    for more in ({}, {"label": ""}, {"label": "x", "seconds": 60}, {"label": "x", "seconds": 43201}, {"label": "x", "policy": "{"}, {"label": "x", "key": "KALKIX"}, {"label": "x", "seconds": "900"}):
        fails(lambda: run("ben", "create", **more), 2)
    for more in ({}, {"id": "KALKIX"}, {"id": a["id"], "of": "ben@admin"}, {"of": ""}):
        fails(lambda: run("ben", "end", **more), 2)
    fails(lambda: s.db.admin.command("temporaryS3Keys", "end", of="nobody@admin"), 11)
    # nothing shows the secret behind the tokens
    said = str(s.db["$external"].command("usersInfo", 1, showCredentials=True)) + str(s.db.admin.command("manageS3Keys", "list")) + str(list(s.db.admin["system.users"].find()))
    assert "temporary" in said and "'secret'" not in said and a["secret"] not in said
    log = open(os.path.join(s.dir, "out.log")).read()
    assert a["id"] in log and a["secret"] not in log and a["token"] not in log


def tools(s):
    """The aws command, and MinIO's library for Python, by themselves."""
    who = s.new_key([{"bucket": "photos", "level": "read"}])
    env = {**os.environ, "AWS_ACCESS_KEY_ID": who[0], "AWS_SECRET_ACCESS_KEY": who[1], "AWS_REGION": "us-east-1", "AWS_DEFAULT_REGION": "us-east-1", "AWS_ENDPOINT_URL": f"http://127.0.0.1:{s.s3_port}"}
    try:
        out = subprocess.run(["aws", "sts", "assume-role", "--role-arn", ROLE["RoleArn"], "--role-session-name", "build", "--duration-seconds", "900"], env=env, capture_output=True, text=True, check=True).stdout
        t = json.loads(out)["Credentials"]
        env |= {"AWS_ACCESS_KEY_ID": t["AccessKeyId"], "AWS_SECRET_ACCESS_KEY": t["SecretAccessKey"], "AWS_SESSION_TOKEN": t["SessionToken"]}
        assert "in/a" in subprocess.run(["aws", "s3", "ls", "--recursive", "s3://photos"], env=env, capture_output=True, text=True, check=True).stdout
    except FileNotFoundError:
        print("without the aws command")
    try:
        from minio import Minio
        from minio.credentials import AssumeRoleProvider
    except ImportError:
        return print("without MinIO's library")
    url = f"http://127.0.0.1:{s.s3_port}"
    got = AssumeRoleProvider(sts_endpoint=url, access_key=who[0], secret_key=who[1], policy=policy("s3:GetObject", on="photos/in/*"), duration_seconds=900, region="us-east-1")
    m = Minio(endpoint=url[7:], credentials=got, secure=False, region="us-east-1")
    r = m.get_object(bucket_name="photos", object_name="in/a")
    assert r.read() == b"x"
    r.close()


def members():
    """Every member knows a key, whoever made it, and that one was ended. One that only reads makes them too, but for what has to be written."""
    home = [tempfile.mkdtemp(prefix="kalkidb-files-") for _ in range(2)]
    all = []
    try:
        for d in home:
            all.append(Server("--replSet", "rs", dir=d, inside=True))
        a, b = all
        a.inside.admin.command("replSetInitiate", {"_id": "rs", "members": [{"_id": i, "host": f"127.0.0.1:{s.port}", "priority": 1 - i} for i, s in enumerate(all)]})
        until(lambda: a.inside.admin.command("hello")["isWritablePrimary"], 40, "a primary")
        a.inside.admin.command("createUser", "root", pwd="root", roles=["root"])
        until(lambda: b.inside.admin.command("replSetGetStatus")["myState"] == 2, 40, "a secondary")
        a.s3.create_bucket(Bucket="photos")
        a.s3.put_object(Bucket="photos", Key="a", Body=b"x")
        who = a.new_key([{"bucket": "photos", "level": "read"}])
        get = lambda s, t: client(s, t).get_object(Bucket="photos", Key="a")["Body"].read()
        until(lambda: b.inside.admin.command("manageS3Keys", "list")["keys"][-1]["id"] and any(k["id"] == who[0] for k in b.inside.admin.command("manageS3Keys", "list")["keys"]), 20, "the key is there")
        until(lambda: code_of(lambda: b.client(*who).get_object(Bucket="photos", Key="a")) is None, 40, "the other member has the newest files and keys")
        first, second = assume(a, who), assume(b, who)
        for t in (first, second):
            assert get(a, t) == b"x" and get(b, t) == b"x"
        own = lambda s, what, **more: s.db.admin.command("temporaryS3Keys", what, **more)
        fails(lambda: own(b, "create", label="x"), 10107)
        r = own(a, "create", label="x")
        mine = {"AccessKeyId": r["id"], "SecretAccessKey": r["secret"], "SessionToken": r["token"]}
        assert until(lambda: code_of(lambda: get(b, mine)) is None, 20, "the other member takes it")
        own(b, "create", label="y")   # (the secret for these is there now)
        own(a, "end", id=first["AccessKeyId"])
        refused(lambda: get(a, first), "InvalidToken")
        until(lambda: code_of(lambda: get(b, first)) == "InvalidToken", 20, "it has ended on the other member")
        assert get(b, second) == b"x" and first["AccessKeyId"] not in [k["id"] for k in own(b, "list")["keys"]]
        a.db.admin.command("manageS3Keys", "update", id=who[0], stopped=True)
        until(lambda: code_of(lambda: get(b, second)) == "AccessDenied", 20, "the parent was stopped")
    finally:
        for s in all:
            s.stop(kill=True)
        for d in home:
            shutil.rmtree(d, ignore_errors=True)


def main():
    p = Provider()
    with Server(env={"KALKIDB_SSO_ISSUER": p.url, "KALKIDB_SSO_CLIENT_ID": "dash", "KALKIDB_SSO_AUDIENCE": "phone, tablet"}) as s:
        for b in ("photos", "papers"):
            s.s3.create_bucket(Bucket=b)
            s.s3.put_object(Bucket=b, Key="a", Body=b"x")
        s.s3.put_object(Bucket="photos", Key="in/a", Body=b"x")
        parts = [f for f in (with_key, narrowed, ends, slow, with_command, tools, with_sign_in) if f.__name__ in sys.argv[1:] or not sys.argv[1:]]
        for f in parts:
            f(s, p) if f is with_sign_in else f(s)
        # the provider signs with a new key, and is asked for it, but not each time
        p.rsa = rsa.generate_private_key(65537, 2048)
        p.away = True
        refused(lambda: with_token(s, p.token()), "InvalidIdentityToken", "IDPCommunicationError")
    with Server() as s:
        refused(lambda: with_token(s, p.token()), "InvalidIdentityToken")
    if not sys.argv[1:] or "members" in sys.argv:
        members()
    print(f"ok: temporary keys from keys, sign-ins and the command, {len(parts)} parts")


if __name__ == "__main__":
    main()
