"""One key or user can't take for itself what the doors for files have for all: places for jobs, for queries and for lists in memory, room for temporary keys that were ended, and zips that are ready. Nor do its jobs all go before those of others."""
import base64, hashlib, importlib.util
from lab import *
try:
    import boto3
    from botocore.config import Config
except ImportError:
    skip("needs: pip install boto3")
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(servers.__file__))), "security"))
import dashboard
# (the folder of the tests for files has a lab of its own, and a module that starts its servers)
sys.modules["server"] = type(sys)("server")
sys.modules["server"].EXE = PROGRAM
kit = importlib.util.spec_from_file_location("files_lab", os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(servers.__file__))), "files/lab.py"))
files = importlib.util.module_from_spec(kit)
kit.loader.exec_module(files)
code_of, signed = files.code_of, files.sign

bad = []
def check(good, what):
    print("ok  " if good else "BUG ", what, flush=True)
    if not good:
        bad.append(what)


at, dash = port(), port()
s = Server("--auth", "--s3", f"127.0.0.1:{at}", "--dashboard", f"127.0.0.1:{dash}")
s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
a = pymongo.MongoClient("127.0.0.1", s.port, username="boss", password="pw", directConnection=True).admin
ask = socket.getaddrinfo
socket.getaddrinfo = lambda host, *x, **k: ask("127.0.0.1" if str(host).endswith(".127.0.0.1") else host, *x, **k)


def key(bucket):
    r = a.command({"manageS3Keys": "create", "label": str(bucket), "access": [{"bucket": bucket, "level": "manage"}]})
    return r["id"], r["secret"]


def client(k, what="s3", **more):
    return boto3.client(what, endpoint_url=f"http://127.0.0.1:{at}", aws_access_key_id=k[0], aws_secret_access_key=k[1], region_name="us-east-1", config=Config(retries={"total_max_attempts": 1}, **more))


all_ = client(key(None))
for b in ("one", "two"):
    all_.create_bucket(Bucket=b)
one, two = key("one"), key("two")
client(two).put_object(Bucket="two", Key="small.csv", Body=b"h,i\n1,2\n")

# jobs: each has its own share, and somebody else's turn comes
def job(k, bucket, n, confirm=True, first=0):
    gen = {"S3JobManifestGenerator": {"SourceBucket": f"arn:aws:s3:::{bucket}", "EnableManifestOutput": False}}
    return code_of(lambda: client(k, "s3control", inject_host_prefix=False).create_job(AccountId="000000000000", ConfirmationRequired=confirm, Operation={"S3PutObjectCopy": {"TargetResource": f"arn:aws:s3:::{bucket}", "TargetKeyPrefix": f"c{n}"}}, Report={"Enabled": False}, ManifestGenerator=gen, Priority=first, RoleArn="arn:aws:iam::000000000000:role/x", ClientRequestToken=f"{bucket}{n}"))


said = [job(one, "one", i) for i in range(101)]
check(any(said), "a key has only so many jobs that wait")
check(job(two, "two", 0) is None, "another key still gets one")
r = attempt(lambda: a.command({"manageFileJobs": "create", "kind": "copy", "bucket": "two", "toBucket": "two", "toPrefix": "x/"}))
check(not isinstance(r, str), f"and so does the administrator: {str(r)[:100]}")

# queries whose answers nobody reads
client(one).put_object(Bucket="one", Key="big.csv", Body=b"h,i\n" + (b"a," * 500 + b"\n") * 30000)
body = b'<SelectObjectContentRequest xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Expression>SELECT * FROM S3Object</Expression><ExpressionType>SQL</ExpressionType><InputSerialization><CSV/></InputSerialization><OutputSerialization><CSV/></OutputSerialization></SelectObjectContentRequest>'
held = []


def hold(k, path, query, body, sent):
    h, address = signed(k, "POST", f"127.0.0.1:{at}", path, query, {"content-md5": base64.b64encode(hashlib.md5(body).digest()).decode()})
    c = socket.socket()
    c.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4096)
    c.connect(("127.0.0.1", at))
    c.sendall((f"POST {address} HTTP/1.1\r\n" + "".join(f"{n}: {v}\r\n" for n, v in h.items()) + f"content-length: {len(body)}\r\n\r\n").encode() + body[:sent])
    held.append(c)


for _ in range(2 * (os.cpu_count() or 1) + 8):
    hold(one, "/one/big.csv", {"select": "", "select-type": "2"}, body, len(body))
time.sleep(1)


def select():
    r = client(two).select_object_content(Bucket="two", Key="small.csv", ExpressionType="SQL", Expression="SELECT * FROM S3Object", InputSerialization={"CSV": {}}, OutputSerialization={"CSV": {}})
    return b"".join(e["Records"]["Payload"] for e in r["Payload"] if "Records" in e)


check(code_of(select) is None, "one key's queries leave places for another's")
[c.close() for c in held]
held.clear()

# lists of names that never end
names = [{"Key": "n" * 900 + f"{i:04}"} for i in range(1000)]
xml = b"<Delete>" + b"".join(b"<Object><Key>%s</Key></Object>" % o["Key"].encode() for o in names) + b" " * (1 << 20) + b"</Delete>"
for _ in range(150):
    try:
        hold(one, "/one", {"delete": ""}, xml, len(xml) - 1)
    except OSError:
        pass
check(code_of(lambda: client(two).delete_objects(Bucket="two", Delete={"Objects": names})) is None, "one key's unfinished lists leave room for another's")
[c.close() for c in held]

# zips on the dashboard
a.command("createUser", "dana", pwd="pw", roles=[])
a.command({"manageS3Access": "setUser", "user": "dana", "db": "admin", "access": [{"bucket": "one", "level": "read"}]})
client(one).put_object(Bucket="one", Key="f", Body=b"x")
boss, dana = dashboard.Web(dash), dashboard.Web(dash)
if boss.sign_in("boss", "pw") != "ok" or dana.sign_in("dana", "pw") != "ok":
    setup("no sign-in")
pack = lambda w, b, k: w.ask("files", {"do": "zip", "bucket": b, "base": "", "keys": [k]})
r = pack(boss, "two", "small.csv")
z = r.get("zip") or r.get("id")
if not z:
    setup(f"no zip: {r}")
for _ in range(20):
    pack(dana, "one", "f")
check(boss.send(f"/file?zip={z}")[0] == 200, "a zip is there until it is fetched, though another user makes more")

# temporary keys that were ended: each user's count for that user alone
a.command("createUser", "mallory", pwd="pw", roles=[])
m = pymongo.MongoClient("127.0.0.1", s.port, username="mallory", password="pw", directConnection=True).admin
own = a.command({"temporaryS3Keys": "create", "label": "laptop", "seconds": 3600})
stop, ended = time.time() + 60, 0
for i in range(5100):
    r = attempt(lambda: m.command({"temporaryS3Keys": "end", "id": m.command({"temporaryS3Keys": "create", "label": "x", "seconds": 900})["id"]}))
    if isinstance(r, str) or time.time() > stop:
        break
    ended += 1
r = attempt(lambda: a.command({"temporaryS3Keys": "end", "id": own["id"]}))
check(not isinstance(r, str), f"the administrator can end a temporary key after another user has ended {ended}: {str(r)[:100]}")
verdict(bool(bad), "; ".join(bad) or "there is room for all")
