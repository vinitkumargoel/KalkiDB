"""Web servers in front of the door, set up as docs/files.md says: nginx and Apache, which also do the encryption. And the door's own TLS, alone
and in a replica set. What isn't installed is left out, and said so. Needs cryptography. Run: python3 tests/files/front.py"""
import glob, hashlib, http.client, os, re, shutil, ssl, subprocess, sys, tempfile, time, urllib.error, urllib.request
import boto3, pymongo
from botocore.config import Config
from lab import code_of, keys_of, refused, sha, sign, until
from server import Server, free_port

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "../security"))
import certs

HOME = tempfile.mkdtemp(prefix="kalkidb-front-")
os.chmod(HOME, 0o755)   # Apache's workers are another user
NAMES = ["plain.txt", "a b+c&d=e?f#g%25.txt", "हिन्दी/फोटो 😀.jpg", "x//y", "a/../b", "./c", "semi;colon", "quote'\"<>&", "back\\slash", "%2F%2e", "end/", "k" * 1000]
DOCS = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../docs/files.md")).read()
done, missing = [], []


def block(language):
    """What files.md says to put into the settings."""
    return re.search(rf"```{language}\n(.*?)```", DOCS, re.S)[1]


def client(address, who, **more):
    return boto3.client("s3", endpoint_url=address, aws_access_key_id=who[0], aws_secret_access_key=who[1], region_name="us-east-1", verify=CA,
                        config=Config(signature_version="s3v4", s3={"addressing_style": "path"}, retries={"total_max_attempts": 1}, **more))


def all_of_it(name, s3):
    """What a program does, through this address."""
    s3.create_bucket(Bucket="box")
    for k in NAMES:
        s3.put_object(Bucket="box", Key=k, Body=k.encode(), Metadata={"from": name})
    assert sorted(keys_of(s3, "box")) == sorted(NAMES), keys_of(s3, "box")
    for k in NAMES:
        r = s3.get_object(Bucket="box", Key=k)
        assert r["Body"].read() == k.encode() and r["Metadata"] == {"from": name}, k
    large = os.urandom(1 << 20) * 120
    s3.put_object(Bucket="box", Key="one request", Body=large)
    s3.upload_file(LARGE, "box", "in parts")
    assert hashlib.sha256(s3.get_object(Bucket="box", Key="one request")["Body"].read()).digest() == hashlib.sha256(large).digest()
    s3.download_file("box", "in parts", HOME + "/back")
    assert open(HOME + "/back", "rb").read() == open(LARGE, "rb").read()
    assert s3.get_object(Bucket="box", Key="one request", Range="bytes=1000000-1000009")["Body"].read() == large[1000000:1000010]
    s3.copy_object(Bucket="box", Key="copy", CopySource={"Bucket": "box", "Key": NAMES[1]})
    assert s3.head_object(Bucket="box", Key="copy")["ContentLength"] == len(NAMES[1].encode())
    refused(lambda: s3.get_object(Bucket="box", Key="nowhere"), "NoSuchKey")
    refused(lambda: s3.put_object(Bucket="box", Key="plain.txt", Body=b"x", IfNoneMatch="*"), "PreconditionFailed")
    open_ = lambda link, **more: urllib.request.urlopen(urllib.request.Request(link, **more), context=ssl.create_default_context(cafile=CA) if link.startswith("https") else None)
    link = lambda what, key: s3.generate_presigned_url(what, Params={"Bucket": "box", "Key": key}, ExpiresIn=60)
    assert open_(link("put_object", "by link"), method="PUT", data=b"x" * 100_000).status == 200
    assert len(open_(link("get_object", "by link")).read()) == 100_000
    try:
        open_(link("get_object", "by link").replace("by%20link", "copy"))
    except urllib.error.HTTPError as e:
        assert e.code == 403
    else:
        raise AssertionError("a link opens another file")
    s3.delete_objects(Bucket="box", Delete={"Objects": [{"Key": k} for k in keys_of(s3, "box")]})
    s3.delete_bucket(Bucket="box")
    done.append(name)
    print("ok ", name, flush=True)


def bound(s, port):
    """Keys that only one address may use: the web server has to tell where a request comes from."""
    def status(who, **claim):
        c = http.client.HTTPSConnection("127.0.0.1", port, timeout=20, source_address=("127.0.0.5", 0), context=ssl._create_unverified_context())
        h, path = sign(who, "GET", f"localhost:{port}", "/")
        c.request("GET", path, headers={**h, **claim})
        return c.getresponse().status
    here, there = s.new_key(**{"from": ["127.0.0.5"]}), s.new_key(**{"from": ["192.0.2.0/24"]})
    assert status(here) == 200, "the address of the sender does not arrive"
    assert status(there) == 403 == status(there, **{"X-Forwarded-For": "192.0.2.7"}), "whoever claims to be somebody else is believed"


def nginx(s):
    port = free_port()
    with open(HOME + "/nginx.conf", "w") as f:
        f.write(f"""daemon off; worker_processes 2; pid {HOME}/nginx.pid; error_log {HOME}/nginx.log;
events {{ worker_connections 1000; }}
http {{ access_log off; {' '.join(f'{x}_temp_path {HOME}/{x};' for x in ('client_body', 'proxy', 'fastcgi', 'uwsgi', 'scgi'))}
{block('nginx').replace('listen 443 ssl;', f'listen 127.0.0.1:{port} ssl;').replace('files.example.com', 'localhost').replace('/etc/ssl/files.pem', C['server']).replace('/etc/ssl/files.key', C['server']).replace(':31017', f':{s.s3_port}')}
}}""")
    return port, [shutil.which("nginx"), "-c", HOME + "/nginx.conf", "-e", HOME + "/nginx.log"]


def apache(s):
    port, modules = free_port(), next(iter(glob.glob("/usr/lib/apache2/modules") + glob.glob("/usr/lib*/httpd/modules")), None)
    have = lambda m: os.path.exists(f"{modules}/mod_{m}.so")
    text = block("apache").replace("*:443", f"127.0.0.1:{port}").replace("files.example.com", "localhost").replace("/etc/ssl/files.pem", C["server"]).replace("/etc/ssl/files.key", C["server"]).replace(":31017", f":{s.s3_port}")
    with open(HOME + "/apache.conf", "w") as f:
        f.write(f"""ServerRoot {HOME}
ServerName localhost
Listen 127.0.0.1:{port}
PidFile {HOME}/apache.pid
ErrorLog {HOME}/apache.log
User nobody
{chr(10).join(f'LoadModule {m}_module {modules}/mod_{m}.so' for m in ('mpm_event', 'unixd', 'authz_core', 'ssl', 'proxy', 'proxy_http', 'socache_shmcb') if have(m))}
{text}""")
    return port, [shutil.which("apache2") or shutil.which("httpd"), "-DFOREGROUND", "-f", HOME + "/apache.conf"]


def behind(name, how):
    with Server("--s3Proxy", "127.0.0.1") as s:
        who = s.key, s.secret
        port, command = how(s)
        p = subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        try:
            c = client(f"https://localhost:{port}", who)
            end = time.time() + 15
            while code_of(c.list_buckets):
                assert p.poll() is None and time.time() < end, f"{name} does not work: {code_of(c.list_buckets)} {p.stderr.read().decode() if p.poll() is not None else ''} {open(HOME + '/' + name.lower() + '.log').read()[-1500:]}"
                time.sleep(.1)
            all_of_it(name, c)
            bound(s, port)
        finally:
            p.terminate()
            p.wait(20)


def own(more=()):
    return "--tlsMode", "requireTLS", "--tlsCertificateKeyFile", C["server"], "--tlsCAFile", CA, "--tlsAllowConnectionsWithoutCertificates", *more


class Tls(Server):
    """One whose database takes encrypted connections only."""

    def start(self):
        real = pymongo.MongoClient
        pymongo.MongoClient = lambda host, port, **o: real("localhost", port, tls=True, tlsCAFile=CA, **o)
        try:
            super().start()
        finally:
            pymongo.MongoClient = real


def tls():
    with Tls(*own()) as s:
        who = s.key, s.secret
        address = f"https://localhost:{s.s3_port}"
        all_of_it("the door's own TLS", client(address, who))
        c = client(address, who, read_timeout=20)
        c.create_bucket(Bucket="box")
        b = os.urandom(30 << 20)
        c.put_object(Bucket="box", Key="kept", Body=b)
        # an upload that is cut off in the middle, and a plain connection
        raw = ssl.create_default_context(cafile=CA).wrap_socket(__import__("socket").create_connection(("127.0.0.1", s.s3_port)), server_hostname="localhost")
        link = c.generate_presigned_url("put_object", Params={"Bucket": "box", "Key": "kept"}, ExpiresIn=60)[len(address):]
        raw.sendall(f"PUT {link} HTTP/1.1\r\nHost: localhost:{s.s3_port}\r\nContent-Length: {len(b)}\r\n\r\n".encode() + b[:10 << 20])
        raw.close()
        time.sleep(.5)
        assert sha(c.get_object(Bucket="box", Key="kept")["Body"].read()) == sha(b), "a cut upload has changed the file"
        plain = client(f"http://127.0.0.1:{s.s3_port}", who)
        assert code_of(lambda: plain.get_object(Bucket="box", Key="kept")), "it answers without encryption"
        s.stop(kill=True)
        s.start()
        assert sha(client(address, who).get_object(Bucket="box", Key="kept")["Body"].read()) == sha(b)


def members():
    """The content goes from member to member encrypted, too."""
    key = HOME + "/member.key"
    with open(os.open(key, os.O_WRONLY | os.O_CREAT, 0o600), "w") as f:
        f.write("c2VjcmV0" * 4)
    all = [Tls(*own(("--replSet", "rs", "--keyFile", key))) for _ in range(3)]
    try:
        bare = lambda m: pymongo.MongoClient("localhost", m.port, directConnection=True, tls=True, tlsCAFile=CA)
        first = all[0]
        bare(first).admin.command("replSetInitiate", {"_id": "rs", "members": [{"_id": i, "host": f"localhost:{m.port}", "priority": 2 - bool(i)} for i, m in enumerate(all)]})
        until(lambda: bare(first).admin.command("hello")["isWritablePrimary"], 40, "a primary")
        bare(first).admin.command("createUser", "root", pwd="root", roles=["root"])
        who = first.key, first.secret
        door = lambda m: client(f"https://localhost:{m.s3_port}", who)
        door(first).create_bucket(Bucket="box")
        b = os.urandom(21 << 20)
        door(first).put_object(Bucket="box", Key="k", Body=b)
        for m in all:
            until(lambda: not code_of(lambda: door(m).head_object(Bucket="box", Key="k")), 20, "the file on each member")
            assert sha(door(m).get_object(Bucket="box", Key="k")["Body"].read()) == sha(b)
        done.append("members with TLS")
        print("ok  members with TLS", flush=True)
    finally:
        for m in all:
            m.stop(kill=True)
            shutil.rmtree(m.dir)


try:
    C = certs.Certificates(HOME + "/certs")
    C.make("ca", [("CN", "authority")], ca=True)
    C.make("server", [("O", "servers"), ("CN", "localhost")], by="ca")
    C, CA = C.files, C.path("ca.pem")
    LARGE = HOME + "/large"
    with open(LARGE, "wb") as f:
        f.write(os.urandom(41 << 20))
    behind("nginx", nginx) if shutil.which("nginx") else missing.append("nginx")
    behind("Apache", apache) if shutil.which("apache2") or shutil.which("httpd") else missing.append("Apache")
    tls()
    members()
finally:
    shutil.rmtree(HOME, ignore_errors=True)
print(f"ok: {', '.join(done)}" + (f"; without {', '.join(missing)}, not installed" if missing else ""))
