"""Every command and every piece of code in docs/files.md, run as it stands there, with only the keys and the port of this server put in.
A new one that has no check here fails the test. Run: python3 tests/files/docs.py. Those for aws need its program, those for JavaScript npm."""
import hashlib, hmac, html.parser, http.server, json, os, re, shutil, subprocess, sys, tempfile, threading, time, types, urllib.error, urllib.request
import boto3, pymongo
from botocore.config import Config
from lab import EXE, kit, refused, sign, until
from server import Server, free_port

HERE = os.path.dirname(os.path.abspath(__file__))
with open(f"{HERE}/../../docs/files.md", encoding="utf-8") as f:
    TEXT = f.read()
BLOCKS = re.findall(r"^( *)```(\w+)\n(.*?)^ *```$", TEXT, re.M | re.S)
BLOCKS = [(lang, "".join(line[len(space):] or "\n" for line in text.splitlines(True))) for space, lang, text in BLOCKS]
CAT = os.urandom(50_000)
work = tempfile.mkdtemp(prefix="kalkidb-docs-")
CHECKS, MISSING = [], []


def check(lang, words, needs=None):
    """The function below looks after the one block in this language that has these words."""
    def keep(f):
        CHECKS.append((lang, words, needs, f))
        return f
    return keep


def fill(text, s):
    """The text with this server's port and keys in place of those in the docs."""
    for a, b in {"localhost:31017": f"127.0.0.1:{s.s3_port}", "AWS_SECRET_ACCESS_KEY=…": f"AWS_SECRET_ACCESS_KEY={s.secret}", 'secretAccessKey: "…"': f'secretAccessKey: "{s.secret}"',
                 'aws_secret_access_key="…"': f'aws_secret_access_key="{s.secret}"', "KALKI…": s.key}.items():
        text = text.replace(a, b)
    assert "…" not in text, text
    return text


def bash(text, s, ok=True):
    env = {**os.environ, "HOME": work, "AWS_ACCESS_KEY_ID": s.key, "AWS_SECRET_ACCESS_KEY": s.secret, "AWS_REGION": "us-east-1", "AWS_ENDPOINT_URL_S3": f"http://127.0.0.1:{s.s3_port}"}
    r = subprocess.run(["bash", "-ec", text], cwd=work, env=env, capture_output=True, text=True, timeout=120)
    assert not ok or r.returncode == 0, f"{text}\n{r.stdout[-1000:]}\n{r.stderr[-3000:]}"
    return r.stdout


def shell(text, s):
    r = subprocess.run([EXE, "shell", f"mongodb://root:root@127.0.0.1:{s.port}/admin", "--quiet", "--eval", text], capture_output=True, text=True, timeout=120)
    assert r.returncode == 0, f"{text}\n{r.stdout[-1000:]}\n{r.stderr[-3000:]}"
    return r.stdout


def node(text, s, after):
    os.path.exists(f"{work}/node_modules") or os.symlink(f"{kit()}/node_modules", f"{work}/node_modules")
    with open(f"{work}/one.mjs", "w") as f:
        f.write(text + after)
    r = subprocess.run(["node", "one.mjs"], cwd=work, capture_output=True, text=True, timeout=120)
    assert r.returncode == 0, f"{text}\n{r.stderr[-3000:]}"
    return r.stdout.strip()


def fresh(s, *files):
    """The bucket photos, private and with just these files."""
    names = [b["Name"] for b in s.s3.list_buckets()["Buckets"]]
    for b in names:
        all = s.s3.list_object_versions(Bucket=b)
        for v in all.get("Versions", []) + all.get("DeleteMarkers", []):
            s.s3.delete_object(Bucket=b, Key=v["Key"], VersionId=v["VersionId"])
        s.s3.delete_bucket(Bucket=b)
    if files:
        s.s3.create_bucket(Bucket="photos")
    for k in files:
        s.s3.put_object(Bucket="photos", Key=k, Body=CAT)


def get(url, **headers):
    try:
        with urllib.request.urlopen(urllib.request.Request(url, headers=headers), timeout=20) as r:
            return r.status, r.read()
    except urllib.error.HTTPError as e:
        return e.code, e.read()


def db_key(port):
    pymongo.MongoClient("127.0.0.1", port, directConnection=True).admin.command("createUser", "root", pwd="root", roles=["root"])
    r = pymongo.MongoClient("127.0.0.1", port, username="root", password="root", directConnection=True).admin.command("manageS3Keys", "create", label="t", access=[{"bucket": None, "level": "manage"}])
    return r["id"], r["secret"]


def running(text, then):
    """A server that is started as the docs say, only on ports that are free, and with its files in a folder of the test."""
    door, port, home = free_port(), free_port(), tempfile.mkdtemp(dir=work)
    words = text.strip().replace("31017", str(door)).split()
    assert words[0] == "kalkidb", text
    p = subprocess.Popen([EXE, *words[1:], "--port", str(port), "--dbpath", home, "--dashboard", "off"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        def up():
            assert p.poll() is None, f"it ended: {text}"
            try:
                return get(f"http://127.0.0.1:{door}/")[0]
            except OSError:
                return None
        assert until(up, 20, "the server answers") == 403
        then(door, port)
    finally:
        p.terminate()
        p.wait(30)


@check("python", "s3.upload_file(")
def first(text, s):
    fresh(s)
    names = {}
    exec(fill(text, s), names)
    assert get(names["link"]) == (200, CAT)


@check("bash", "kalkidb --auth --s3 31017\n")
def start(text, s):
    running(text, lambda door, port: None)


@check("js", 'label: "photo upload"')
def make_key(text, s):
    assert re.search(r"id: 'KALKI\w+', secret: '[^']+', ok: 1", " ".join(shell(text, s).split()))


@check("js", 'manageS3Keys: "list"')
def keys(text, s):
    id, secret = s.new_key()
    out = shell(text.replace("KALKI…", id), s)
    assert secret not in out and id not in [k["id"] for k in s.db.admin.command("manageS3Keys", "list")["keys"]]


@check("js", 'label: "scanner"')
def one_folder(text, s):
    id, secret = re.search(r"id: '(KALKI\w+)', secret: '([^']+)'", " ".join(shell(text, s).split())).groups()
    fresh(s, "a.jpg", "scans/a.jpg")
    c = s.client(id, secret)
    c.put_object(Bucket="photos", Key="scans/b.jpg", Body=CAT)
    assert c.get_object(Bucket="photos", Key="scans/b.jpg")["Body"].read() == CAT
    refused(lambda: c.get_object(Bucket="photos", Key="a.jpg"), "AccessDenied")
    refused(lambda: c.delete_object(Bucket="photos", Key="scans/b.jpg"), "AccessDenied")


@check("js", 'manageS3Access: "setPolicy"')
def own_folder(text, s):
    fresh(s, "a.jpg")
    id, secret = re.search(r"id: '(KALKI\w+)', secret: '([^']+)'", " ".join(shell(text, s).split())).groups()
    c = s.client(id, secret)
    c.put_object(Bucket="photos", Key=f"{id}/a.jpg", Body=CAT)
    assert [o["Key"] for o in c.list_objects_v2(Bucket="photos", Prefix=f"{id}/")["Contents"]] == [f"{id}/a.jpg"]
    refused(lambda: c.get_object(Bucket="photos", Key="a.jpg"), "AccessDenied")


@check("js", 'manageS3Access: "setUser"')
def team(text, s):
    s.db.admin.command("createUser", "ann", pwd="ann", roles=[])
    out = shell(text, s)
    assert "photo-team" in out and "ann" in out, out
    may = lambda file, action: s.db.admin.command("manageS3Access", "check", user="ann", action=action, bucket="photos", file=file)["allowed"]
    assert may("a.jpg", "s3:DeleteObject") and not may("a.jpg", "s3:DeleteObjectVersion")


@check("python", "sts.assume_role(")
def temporary(text, s):
    fresh(s, "cat.jpg")
    names = {"boto3": boto3, "Config": Config}
    exec(fill(text, s), names)
    assert s.s3.get_object(Bucket="photos", Key="phone-7/cat.jpg")["Body"].read() == b"..."
    try:
        names["phone"].get_object(Bucket="photos", Key="phone-7/cat.jpg")
    except names["phone"].exceptions.ClientError:
        return
    raise AssertionError("it reads, too")


@check("bash", "aws sts assume-role-with-web-identity", "aws")
def temporary_of_sign_in(text, s):
    # (temporary.py plays the provider; here the server has none, and says so)
    try:
        bash("export AWS_DEFAULT_REGION=us-east-1 ID_TOKEN=a.b.c; " + fill(text, s), s)
    except (AssertionError, subprocess.CalledProcessError) as e:
        assert "InvalidIdentityToken" in str(e) + str(getattr(e, "stderr", "")), e


@check("js", 'temporaryS3Keys: "create"')
def temporary_by_hand(text, s):
    make, see, end = text.strip().split("\n")
    id = re.search(r"KALKT\w{15}", shell(make, s)).group()
    assert id in shell(see, s)
    shell(end.replace("KALKT…", id), s)
    assert id not in str(s.db.admin.command("temporaryS3Keys", "list")["keys"])


@check("bash", "aws s3 sync ./pictures", "aws")
def cli(text, s):
    fresh(s)
    assert "cat.jpg" in bash(fill(text, s), s)


@check("js", "new S3Client(", "npm")
def javascript(text, s):
    fresh(s, "x")
    link = node('const bytes = Buffer.from("a cat");\n' + fill(text, s), s, "\nconsole.log(upload);")
    assert s.s3.get_object(Bucket="photos", Key="cat.jpg")["Body"].read() == b"a cat"
    put = next(t for lang, t in BLOCKS if "fetch(uploadLink" in t)
    node(f'const uploadLink = {link!r}, file = new Blob(["a dog"]);\n' + put, s, "")
    assert s.s3.get_object(Bucket="photos", Key="dog.jpg")["Body"].read() == b"a dog"


@check("js", "fetch(uploadLink", "npm")
def upload(text, s):
    """See `javascript`, which makes the link."""


@check("bash", "put-bucket-cors", "aws")
def cors(text, s):
    fresh(s, "x")
    bash(text, s)
    assert s.s3.get_bucket_cors(Bucket="photos")["CORSRules"][0]["AllowedOrigins"] == ["https://www.example.com"]


@check("python", "generate_presigned_post(")
def form(text, s):
    names = {"s3": s.s3}
    exec(text, names)
    names = names["form"]
    page = next(t for lang, t in BLOCKS if lang == "html" and "<form" in t).replace("{form.url}", names["url"])
    one = next(line for line in page.splitlines() if "{name}" in line)
    page = page.replace(one, "\n".join(one.replace("{name}", k).replace("{value}", v) for k, v in names["fields"].items()))
    fields, where = [], []

    class Page(html.parser.HTMLParser):
        def handle_starttag(self, tag, attrs):
            a = dict(attrs)
            where.append(a["action"]) if tag == "form" else fields.append(a) if tag == "input" else None
    Page().feed(page)
    fresh(s, "x")
    body = b""
    for a in fields:
        body += b'--edge\r\nContent-Disposition: form-data; name="%s"' % a["name"].encode()
        body += b'; filename="cat.jpg"\r\nContent-Type: image/jpeg\r\n\r\n' + CAT + b"\r\n" if a["type"] == "file" else b"\r\n\r\n" + a["value"].encode() + b"\r\n"
    asked = urllib.request.Request(where[0], body + b"--edge--\r\n", {"Content-Type": "multipart/form-data; boundary=edge"})

    class Stay(urllib.request.HTTPRedirectHandler):
        def redirect_request(self, *_):
            return None
    try:
        urllib.request.build_opener(Stay).open(asked, timeout=20)
        raise AssertionError("no way to the next page")
    except urllib.error.HTTPError as e:
        assert e.code == 303 and e.headers["Location"].startswith("https://www.example.com/thanks?"), (e.code, e.read())
    assert s.s3.get_object(Bucket="photos", Key="uploads/cat.jpg")["Body"].read() == CAT


@check("html", "<form")
def html_form(text, s):
    """See `form`."""


@check("bash", "put-bucket-versioning", "aws")
def versions(text, s):
    fresh(s, "x")
    on, _, back, gone = text.splitlines()
    bash(on, s)
    old = s.s3.put_object(Bucket="photos", Key="cat.jpg", Body=CAT)["VersionId"]
    new = s.s3.put_object(Bucket="photos", Key="cat.jpg", Body=b"a dog")["VersionId"]
    assert bash("\n".join([on, text.splitlines()[1]]), s).count('"VersionId"') == 2
    bash(back.replace("…", old), s)
    assert s.s3.get_object(Bucket="photos", Key="cat.jpg")["Body"].read() == CAT
    bash(gone.replace("…", new), s)
    left = s.s3.list_object_versions(Bucket="photos")
    assert new not in [v["VersionId"] for v in left["Versions"]]
    # a mark is what a delete leaves, only a key that manages takes versions away, and a bucket with versions stays
    mark = s.s3.delete_object(Bucket="photos", Key="cat.jpg")["VersionId"]
    refused(lambda: s.s3.get_object(Bucket="photos", Key="cat.jpg"), "NoSuchKey")
    writes = s.client(*s.new_key([{"bucket": "photos", "level": "write"}]))
    refused(lambda: writes.delete_object(Bucket="photos", Key="cat.jpg", VersionId=mark), "AccessDenied")
    s.s3.delete_object(Bucket="photos", Key="cat.jpg", VersionId=mark)
    assert s.s3.get_object(Bucket="photos", Key="cat.jpg")["Body"].read() == CAT
    s.s3.delete_object(Bucket="photos", Key="cat.jpg")
    refused(lambda: s.s3.delete_bucket(Bucket="photos"), "BucketNotEmpty")


@check("bash", "put-object-lock-configuration", "aws")
def locks(text, s):
    # (its bucket could never be emptied, so it is on a server of its own)
    with Server() as own:
        assert "COMPLIANCE" in bash(text, own)
        v = own.s3.head_object(Bucket="records", Key="2026.pdf")
        assert v["ObjectLockLegalHoldStatus"] == "ON"
        refused(lambda: own.s3.delete_object(Bucket="records", Key="2026.pdf", VersionId=v["VersionId"], BypassGovernanceRetention=True), "AccessDenied")
        v = own.s3.put_object(Bucket="records", Key="x", Body=b"")["VersionId"]
        refused(lambda: own.s3.delete_object(Bucket="records", Key="x", VersionId=v), "AccessDenied")
        own.s3.delete_object(Bucket="records", Key="x", VersionId=v, BypassGovernanceRetention=True)


@check("bash", "put-object-tagging", "aws")
def tags(text, s):
    fresh(s, "x")
    bash(text, s)
    assert s.s3.get_object_tagging(Bucket="photos", Key="cat.jpg")["TagSet"] == [{"Key": "project", "Value": "zoo"}, {"Key": "state", "Value": "done"}]
    find = next(t for lang, t in BLOCKS if lang == "js" and "g: [" in t)
    assert "cat.jpg" in (out := shell(find, s)) and "'x'" not in out, out


@check("python", '"ID": "logs"')
def rules(text, s):
    fresh(s, "logs/a", "x")
    exec(text, {"s3": s.s3})
    assert [r["ID"] for r in s.s3.get_bucket_lifecycle_configuration(Bucket="photos")["Rules"]] == ["logs", "tidy"]
    goes = lambda k: s.s3.head_object(Bucket="photos", Key=k).get("Expiration", "")
    assert 'rule-id="logs"' in goes("logs/a") and not goes("x")


@check("js", 'manageFileTiers: "create"')
def tiers(text, s):
    """All blocks about cheaper storage. The other end is a KalkiDB, too."""
    with Server() as there:
        there.s3.create_bucket(Bucket="old-files")
        fresh(s, "2024/a.jpg")
        for a, b in {"https://s3.eu-central-1.example.com": f"http://127.0.0.1:{there.s3_port}", "AKIA…": there.key, 'secret: "…"': f'secret: "{there.secret}"'}.items():
            text = text.replace(a, b)
        shell(text, s)
        exec(next(t for lang, t in BLOCKS if lang == "python" and '"StorageClass": "COLD"' in t), {"s3": s.s3})
        assert s.s3.get_bucket_lifecycle_configuration(Bucket="photos")["Rules"][0]["Transitions"] == [{"Days": 90, "StorageClass": "COLD"}]
        s.s3.delete_bucket_lifecycle(Bucket="photos")
        out = shell(next(t for lang, t in BLOCKS if lang == "js" and 'manageFileTiers: "list"' in t), s)
        assert not s.db.admin.command("manageFileTiers", "list")["tiers"], out


@check("python", '"StorageClass": "COLD"')
@check("js", 'manageFileTiers: "list"')
def with_tiers(text, s):
    """See `tiers`."""


@check("js", 'manageFileJobs: "create"')
def jobs(text, s):
    fresh(s, "2024/a.jpg", "2024/b.jpg", "tmp/x", "tmp/new")
    s.s3.create_bucket(Bucket="archive")
    shell(text, s)
    all = lambda: s.db.admin.command("manageFileJobs", "list")["jobs"]
    until(lambda: all() and {j["state"] for j in all()} == {"done"}, 60, "the jobs end")
    assert [o["Key"] for o in s.s3.list_objects_v2(Bucket="archive")["Contents"]] == ["photos/2024/a.jpg", "photos/2024/b.jpg"]
    assert s.s3.list_objects_v2(Bucket="photos")["KeyCount"] == 4   # (no file is 30 days old)


@check("js", 'g: ["project", "zoo"]')
def by_tag(text, s):
    """See `tags`."""


@check("bash", "user/KALKI…", "aws")
def policy_for_some(text, s):
    fresh(s, "a.jpg", "private/a.jpg")
    id, secret = s.new_key([{"bucket": "elsewhere", "level": "read"}])
    c = s.client(id, secret)
    refused(lambda: c.get_object(Bucket="photos", Key="a.jpg"), "AccessDenied")
    bash(text.replace("KALKI…", id), s)
    assert c.get_object(Bucket="photos", Key="a.jpg")["Body"].read() == CAT
    for who in c, s.s3:
        refused(lambda: who.get_object(Bucket="photos", Key="private/a.jpg"), "AccessDenied")
    s.s3.delete_bucket_policy(Bucket="photos")


@check("bash", "aws s3api delete-bucket-policy", "aws")
def policy(text, s):
    fresh(s, "public/cat.jpg", "cat.jpg")
    begin, end = text.split("aws s3api delete-bucket-policy")
    at = f"http://127.0.0.1:{s.s3_port}/photos/"
    assert get(at + "public/cat.jpg")[0] == 403
    bash(begin, s)
    assert get(at + "public/cat.jpg") == (200, CAT) and get(at + "cat.jpg")[0] == 403
    bash("aws s3api delete-bucket-policy" + end, s)
    assert get(at + "public/cat.jpg")[0] == 403


@check("bash", "aws s3 website", "aws")
def website(text, s):
    fresh(s, "x")
    s.s3.create_bucket(Bucket="www")
    for k in ["index.html", "404.html", "a/index.html"]:
        s.s3.put_object(Bucket="www", Key=k, Body=k.encode(), ContentType="text/html")
    bash(text, s)
    bash(next(t for lang, t in BLOCKS if "delete-bucket-policy" in t).split("aws s3api delete")[0].replace("photos/public", "www").replace("photos", "www"), s)
    at = f"http://127.0.0.1:{s.s3_port}/www/"
    assert get(at) == (200, b"index.html") and get(at + "a/") == (200, b"a/index.html") and get(at + "none") == (404, b"404.html")


@check("js", 'manageFileEvents: "create"')
def events(text, s):
    """All blocks about events: the address is made as it is there, and then moved to a program here, which checks who sends."""
    fresh(s, "x")
    secret = re.search(r"secret: '([^']+)'", shell(text, s))[1]
    id = s.db.admin.command("manageFileEvents", "list", bucket="photos")["addresses"][0]["id"]
    came, look = [], next(t for lang, t in BLOCKS if lang == "python" and "X-KalkiDB-Signature" in t)

    class Hear(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            names = {"request": self, "body": self.rfile.read(int(self.headers["Content-Length"])), "secret": secret, "hmac": hmac, "hashlib": hashlib, "time": time}
            exec(look, names)
            came.append((names["ok"], names["body"]))
            self.send_response(204)
            self.end_headers()

        def log_message(self, *_):
            pass
    h = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Hear)
    threading.Thread(target=h.serve_forever, daemon=True).start()
    s.db.admin.command("manageFileEvents", "update", bucket="photos", id=id, url=f"http://127.0.0.1:{h.server_port}/new")
    s.s3.put_object(Bucket="photos", Key="2026/my cat.jpg", Body=CAT)
    until(lambda: came, 20, "the message")
    assert came[0][0] and b'"2026/my+cat.jpg"' in came[0][1] and b"ObjectCreated:Put" in came[0][1], came
    rest = next(t for lang, t in BLOCKS if 'manageFileEvents: "list"' in t)
    lines = rest.replace("4f0c…", id).splitlines()
    assert "told: true" in shell(lines[1], s)
    for line in [lines[0], *lines[2:]]:
        shell(line, s)
    assert not s.db.admin.command("manageFileEvents", "list", bucket="photos")["addresses"]
    h.shutdown()


@check("bash", "select-object-content", "aws")
def ask_with_sql(text, s):
    fresh(s, "x")
    bash(text, s)
    with open(f"{work}/found.json") as f:
        assert f.read() == '{"name":"Ann"}\n'


@check("js", 'manageFileFunctions: "create"')
def functions(text, s):
    """All blocks about functions: the service there runs with stand-ins for its packages, and the link leads through it."""
    fresh(s, "x")
    s.s3.put_object(Bucket="photos", Key="note.txt", Body=b"hello")
    assert re.search(r"secret: '([^']+)'", shell(text, s))

    class Hear(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            r = self.rfile.read(int(self.headers["Content-Length"]))
            said, code = [], next(t for lang, t in BLOCKS if lang == "python" and "outputToken" in t)
            app = types.SimpleNamespace(post=lambda path: said.append)
            flask = types.SimpleNamespace(Flask=lambda _: app, request=types.SimpleNamespace(json=json.loads(r)), make_response=lambda t: types.SimpleNamespace(text=t, headers={}))
            web = types.SimpleNamespace(get=lambda url: types.SimpleNamespace(text=urllib.request.urlopen(url).read().decode()))
            before = {n: sys.modules.get(n) for n in ("flask", "requests")}
            sys.modules.update(flask=flask, requests=web)
            try:
                exec(code, {"__name__": "docs"})
            finally:
                for n, m in before.items():
                    sys.modules.pop(n) if m is None else sys.modules.update({n: m})
            a = said[0]()
            self.send_response(200)
            for k, v in a.headers.items():
                self.send_header(k, v)
            self.end_headers()
            self.wfile.write(a.text.encode())

        def log_message(self, *_):
            pass
    h = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Hear)
    threading.Thread(target=h.serve_forever, daemon=True).start()
    s.db.admin.command("manageFileFunctions", "update", name="upper", url=f"http://127.0.0.1:{h.server_port}/upper")
    try:
        import minio  # noqa: F401
    except ImportError:
        MISSING.append("minio")
        return
    said = []
    reads = next(t for lang, t in BLOCKS if lang == "python" and "from minio" in t)
    exec(fill(reads.replace('"…"', f'"{s.secret}"'), s), {"print": said.append})
    assert urllib.request.urlopen(said[0]).read() == b"HELLO"
    h.shutdown()


@check("python", "outputToken")
@check("python", "from minio import")
def with_functions(text, s):
    """See `functions`."""


@check("json", '"Records"')
@check("python", "X-KalkiDB-Signature")
@check("js", 'manageFileEvents: "list"')
def with_events(text, s):
    """See `events`."""


@check("js", 'manageBucketCopies: "create"')
def copies(text, s):
    """All blocks about copies: to a second server here, in place of the one of the text."""
    fresh(s, "x")
    with Server() as far:
        far.s3.create_bucket(Bucket="photos-copy")
        for was, now in [("https://files.eu.example.com", f"http://127.0.0.1:{far.s3_port}"), ("KALKI…", far.key), ('"…"', f'"{far.secret}"')]:
            assert was in text, was
            text = text.replace(was, now)
        id = re.search(r"\bid: '([^']+)'", shell(text, s))[1]
        s.s3.put_object(Bucket="photos", Key="cat.jpg", Body=CAT)
        until(lambda: s.s3.head_object(Bucket="photos", Key="cat.jpg")["ReplicationStatus"] == "COMPLETED", 20, "the copy")
        assert far.s3.get_object(Bucket="photos-copy", Key="cat.jpg")["Body"].read() == CAT
        s.s3.put_bucket_replication(Bucket="photos", ReplicationConfiguration={"Role": "", "Rules": [{"Status": "Enabled", "Prefix": "", "Destination": {"Bucket": "arn:aws:s3:::photos-copy"}}]})
        lines = next(t for lang, t in BLOCKS if 'manageBucketCopies: "list"' in t).replace("4f0c…", id).splitlines()
        for line, said in [(lines[0], "waiting: "), (lines[1], "reached: true")]:
            out = shell(line, s)
            assert said in out, out
        for line in lines[2:]:
            shell(line, s)
        assert not s.db.admin.command("manageBucketCopies", "list", bucket="photos")["copies"]


@check("js", 'manageBucketCopies: "list"')
def with_copies(text, s):
    """See `copies`."""


@check("python", "client.kalkidb_files.objects.watch(")
def watch(text, s):
    with Server("--replSet", "one", inside=True) as r:
        c = r.inside
        c.admin.command("replSetInitiate")
        until(lambda: c.admin.command("hello")["isWritablePrimary"], 30, "a primary")
        c.admin.command("createUser", "root", pwd="root", roles=["root"])
        said = []

        class Enough(Exception):
            pass

        def tell(*words):
            said.append(words)
            raise Enough

        def listen():
            try:
                exec(text, {"client": r.db, "print": tell})
            except Enough:
                pass
        r.s3.create_bucket(Bucket="photos")
        t = threading.Thread(target=listen, daemon=True)
        t.start()
        n = 0
        while t.is_alive() and n < 100:
            r.s3.put_object(Bucket="photos", Key="new.jpg", Body=CAT)
            t.join(.2)
            n += 1
        assert said == [("new.jpg", len(CAT))], said


@check("bash", "--s3Domain")
def domain(text, s):
    def there(door, port):
        at = f"http://127.0.0.1:{door}/"
        k = db_key(port)
        headers, address = sign(k, "PUT", f"127.0.0.1:{door}", "/photos")
        urllib.request.urlopen(urllib.request.Request(at.rstrip("/") + address, method="PUT", headers=headers), timeout=20).close()
        for name, path in {f"photos.files.example.com:{door}": "/cat.jpg", f"files.example.com:{door}": "/photos/cat.jpg"}.items():
            headers, address = sign(k, "GET", name, path)
            assert b"NoSuchKey" in (got := get(at.rstrip("/") + address, **headers))[1], got
    running(text, there)


@check("nginx", "proxy_pass")
@check("apache", "ProxyPass")
def front(text, s):
    """front.py takes them from there."""


@check("js", "objects.find({ b: \"photos\", n:")
def query(text, s):
    fresh(s, "x")
    s.s3.put_object(Bucket="photos", Key="large", Body=b"1" * 100_000_001)
    out = shell(text, s)
    assert "large" in out and "'x'" not in out, out


def main():
    with open(f"{work}/cat.jpg", "wb") as f:
        f.write(CAT)
    os.mkdir(f"{work}/pictures")
    shutil.copy(f"{work}/cat.jpg", f"{work}/pictures")
    os.chdir(work)
    without = {None: False, "aws": not shutil.which("aws"), "npm": not kit()}
    seen = {}
    with Server("--fileEventsTo", "127.0.0.1", "--bucketCopiesTo", "127.0.0.1", "--backupTo", f"{work}/backup") as s:
        for lang, text in BLOCKS:
            its = [c for c in CHECKS if c[0] == lang and c[1] in text]
            assert len(its) == 1, f"{len(its)} checks for this {lang} in docs/files.md:\n{text}"
            _, words, needs, f = its[0]
            seen[words] = True
            if without[needs]:
                MISSING.append(needs)
                continue
            f(text, s)
            print("ok ", lang, text.strip().splitlines()[0][:100], flush=True)
        for text in (short := sorted(set(re.findall(r"`(db\.[^`]+)`", TEXT)))):
            out = shell(f"printjson({text})", s)
            assert "undefined" not in out and "ok: 0" not in out, f"{text}: {out}"
            print("ok ", text, flush=True)
        known = subprocess.run([EXE, "--help"], capture_output=True, text=True).stdout
        for option in sorted(set(re.findall(r"--(?:s3|file|bucket|backup|repair|comp|repl|key|tls)[A-Z]\w*", TEXT))):
            assert re.search(rf"^ *{option}\b", known, re.M), f"{option} is not in --help"
    gone = [w for _, w, _, _ in CHECKS if w not in seen]
    assert not gone, f"no longer in docs/files.md: {gone}"
    print(f"{len(BLOCKS) + len(short)} pieces of docs/files.md do what it says" + (f"; not tried, without {' and '.join(sorted(set(MISSING)))}: {len(MISSING)}" if MISSING else ""))


try:
    EXE = os.path.abspath(EXE)
    import server
    server.EXE = EXE
    main()
finally:
    os.chdir("/")
    shutil.rmtree(work, ignore_errors=True)
