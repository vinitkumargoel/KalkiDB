"""The programs that people have, with their default settings: aws cli, boto3, s3cmd, rclone and Amazon's kit for JavaScript. Run: python3 tests/files/tools.py
What isn't installed is left out, and said so. `pip install awscli s3cmd` and Node.js with npm bring most; npm fetches the kit."""
import filecmp, os, shutil, subprocess, sys, tempfile, time, urllib.error, urllib.request
import boto3
from botocore.config import Config
from lab import LONG, code_of, keys_of, kit, refused, secret
from server import Server

tmp = tempfile.mkdtemp(prefix="kalkidb-tools-")
MISSING, DONE = [], []
NAMES = ["a b+c&d=e?f#g%25.txt", "हिन्दी/फोटो 😀.jpg", "x//y", "quote'\"<>&.bin", "plus+plus", "tilde~!*()", " leading and trailing ", "a/" * 100 + "deep", "k" * 1000]


def step(name):
    DONE.append(name)
    print("ok ", name, flush=True)


def files():
    """A folder with small and large files, an empty one, and names that are not plain."""
    for name, n in {"a/b c/ü1.bin": 70_000, "a/b c/ü2 (copy).bin": 1 << 20, "a/plus+and&.txt": 5, "big.bin": 30_000_001, "empty.txt": 0}.items():
        os.makedirs(os.path.dirname(f"{tmp}/src/{name}"), exist_ok=True)
        with open(f"{tmp}/src/{name}", "wb") as f:
            f.write(os.urandom(n))


def same(a, b):
    """Two folders hold the same."""
    of = lambda d: {os.path.relpath(os.path.join(p, f), d) for p, _, fs in os.walk(d) for f in fs}
    assert of(a) == of(b), of(a) ^ of(b)
    assert all(filecmp.cmp(f"{a}/{f}", f"{b}/{f}", shallow=False) for f in of(a))


def shell(env):
    def sh(*words, ok=True, **more):
        r = subprocess.run([str(w) for w in words], env=env, capture_output=True, timeout=300, **more)
        assert not ok or r.returncode == 0, f"{' '.join(map(str, words))}: {r.stdout[-500:].decode(errors="replace")} {r.stderr[-3000:].decode(errors="replace")}"
        return r
    return sh


def aws(sh, s):
    a = lambda *w, **k: sh("aws", "--endpoint-url", f"http://127.0.0.1:{s.s3_port}", *w, **k)
    # version 1 of the program makes links with the old signature unless told
    os.makedirs(f"{tmp}/.aws")
    with open(f"{tmp}/.aws/config", "w") as f:
        f.write("[default]\ns3 =\n  signature_version = s3v4\n")
    a("s3", "mb", "s3://cli")
    assert b" cli" in a("s3", "ls").stdout
    time.sleep(1.1)   # sync goes by whole seconds
    a("s3", "sync", f"{tmp}/src", "s3://cli/x")
    a("s3", "sync", "s3://cli/x", f"{tmp}/back")
    same(f"{tmp}/src", f"{tmp}/back")
    assert not a("s3", "sync", f"{tmp}/src", "s3://cli/x").stdout, "sync sends again what is there"
    assert b"PRE a/" in a("s3", "ls", "s3://cli/x/").stdout
    step("aws: make a bucket, sync both ways, list folders")
    a("s3", "cp", "s3://cli/x/big.bin", "s3://cli/copy.bin")
    a("s3", "mv", "s3://cli/copy.bin", "s3://cli/moved.bin")
    with open(f"{tmp}/src/big.bin", "rb") as f:
        assert a("s3", "cp", "s3://cli/moved.bin", "-").stdout == f.read()
        f.seek(0)
        a("s3", "cp", "-", "s3://cli/stdin.bin", stdin=f)
    assert b"moved.bin" in a("s3", "ls", "s3://cli").stdout and b"copy.bin" not in a("s3", "ls", "s3://cli").stdout
    step("aws: copy and move a file of 30 MB in the store, from and to a pipe")
    link = a("s3", "presign", "s3://cli/x/a/plus+and&.txt").stdout.decode().strip()
    assert len(urllib.request.urlopen(link).read()) == 5
    a("s3", "rm", "s3://cli/x/empty.txt")
    a("s3", "sync", "s3://cli/x", f"{tmp}/back", "--delete")
    assert not os.path.exists(f"{tmp}/back/empty.txt")
    a("s3", "rb", "s3://cli", "--force")
    assert b" cli" not in a("s3", "ls").stdout
    step("aws: link, remove, sync --delete, rb --force")


def s3cmd(sh, s):
    who = secret(s)
    c = lambda *w: sh(shutil.which("s3cmd"), "-c", "/dev/null", "--no-ssl", f"--host=127.0.0.1:{s.s3_port}", f"--host-bucket=127.0.0.1:{s.s3_port}", f"--access_key={who[0]}", f"--secret_key={who[1]}", *w)
    c("mb", "s3://s3cmd")
    c("put", f"{tmp}/src/big.bin", "s3://s3cmd/big")       # in parts of 15 MB
    c("get", "s3://s3cmd/big", f"{tmp}/got")
    assert filecmp.cmp(f"{tmp}/got", f"{tmp}/src/big.bin", shallow=False)
    c("sync", f"{tmp}/src/", "s3://s3cmd/x/")
    c("sync", "s3://s3cmd/x/", f"{tmp}/s3cmd/")
    same(f"{tmp}/src", f"{tmp}/s3cmd")
    c("cp", "s3://s3cmd/x/a/plus+and&.txt", "s3://s3cmd/two")
    c("mv", "s3://s3cmd/two", "s3://s3cmd/three")
    assert b"three" in c("ls", "s3://s3cmd").stdout
    c("rb", "--recursive", "--force", "s3://s3cmd")
    step("s3cmd: put, get, sync both ways, copy, move, rb")


def rclone(sh, s):
    who = secret(s)
    to = f":s3,provider=Other,access_key_id={who[0]},secret_access_key={who[1]},endpoint='http://127.0.0.1:{s.s3_port}':rclone"
    c = lambda *w: sh("rclone", "--config", "/dev/null", *w)
    c("mkdir", to)
    c("sync", f"{tmp}/src", f"{to}/x")
    c("check", "--download", f"{tmp}/src", f"{to}/x")
    c("moveto", f"{to}/x/big.bin", f"{to}/big")
    assert b"big" in c("lsf", to).stdout
    c("purge", to)
    step("rclone: sync, check, move, purge")


def python(s):
    """boto3 as it is, but for the address: links need version 4 told."""
    who = secret(s)
    s3 = boto3.client("s3", endpoint_url=f"http://127.0.0.1:{s.s3_port}", aws_access_key_id=who[0], aws_secret_access_key=who[1], region_name="us-east-1", config=Config(signature_version="s3v4"))
    s3.create_bucket(Bucket="boto")
    for n in NAMES:
        s3.put_object(Bucket="boto", Key=n, Body=n.encode())
    assert all(s3.get_object(Bucket="boto", Key=n)["Body"].read() == n.encode() for n in NAMES)
    assert sorted(keys_of(s3, "boto")) == sorted(NAMES)
    step("boto3: odd names")
    size = (1 << 30) * 5 if LONG else 100_000_001
    with open(f"{tmp}/large", "wb") as f:
        for left in range(size, 0, -(1 << 20)):
            f.write(os.urandom(min(left, 1 << 20)))
    s3.upload_file(f"{tmp}/large", "boto", "large")
    s3.copy({"Bucket": "boto", "Key": "large"}, "boto", "large copy")
    s3.download_file("boto", "large copy", f"{tmp}/large2")
    assert filecmp.cmp(f"{tmp}/large", f"{tmp}/large2", shallow=False)
    step(f"boto3: {size / 1e6:.0f} MB in parts, copied and back")
    link = lambda what, key, seconds=60: s3.generate_presigned_url(what, Params={"Bucket": "boto", "Key": key}, ExpiresIn=seconds)
    def status(address, **more):
        try:
            return urllib.request.urlopen(urllib.request.Request(address, **more)).status
        except urllib.error.HTTPError as e:
            return e.code
    assert status(link("put_object", "by link"), method="PUT", data=b"x" * 100_000) == 200
    assert status(link("get_object", "by link")) == 200
    assert status(link("get_object", "by link").replace("by%20link", "large")) == 403, "a link opens another file"
    assert status(link("get_object", "by link"), method="DELETE") == 403, "a link to read deletes"
    assert status(f"http://127.0.0.1:{s.s3_port}/boto/large") == 403, "no signature is needed"
    short = link("get_object", "by link", 1)
    time.sleep(2.5)
    assert status(short) == 403, "a link never ends"
    refused(lambda: s3.delete_bucket(Bucket="boto"), "BucketNotEmpty")
    there = [{"Key": k} for k in keys_of(s3, "boto")]
    assert not s3.delete_objects(Bucket="boto", Delete={"Objects": there}).get("Errors")
    assert code_of(lambda: s3.delete_bucket(Bucket="boto")) is None
    step("boto3: links, what they don't open, deleting many")


SCRIPT = """
import {S3Client, CreateBucketCommand, PutObjectCommand, GetObjectCommand, DeleteObjectsCommand, ListObjectsV2Command} from "@aws-sdk/client-s3";
import {getSignedUrl} from "@aws-sdk/s3-request-presigner"; import {Upload} from "@aws-sdk/lib-storage"; import crypto from "crypto"; import {Readable} from "stream";
const c = new S3Client({endpoint: process.env.DOOR, forcePathStyle: true}), Bucket = "kit", b = crypto.randomBytes(25e6);
const must = (what, x) => { if (!x) throw new Error(what); }, bytes = async r => Buffer.from(await r.Body.transformToByteArray());
await c.send(new CreateBucketCommand({Bucket}));
await c.send(new PutObjectCommand({Bucket, Key: "small", Body: "hello", ContentType: "text/plain"}));
must("small", (await bytes(await c.send(new GetObjectCommand({Bucket, Key: "small"})))).toString() === "hello");
await new Upload({client: c, params: {Bucket, Key: "big", Body: Readable.from(b)}}).done();
must("a stream in parts", (await bytes(await c.send(new GetObjectCommand({Bucket, Key: "big"})))).equals(b));
const part = await c.send(new GetObjectCommand({Bucket, Key: "big", Range: "bytes=1000000-1000099"}));
must("a range", (await bytes(part)).equals(b.subarray(1e6, 1e6 + 100)));
const up = await fetch(await getSignedUrl(c, new PutObjectCommand({Bucket, Key: "direct"}), {expiresIn: 60}), {method: "PUT", body: b.subarray(0, 9e5)});
const down = await fetch(await getSignedUrl(c, new GetObjectCommand({Bucket, Key: "direct"}), {expiresIn: 60}));
must("links " + up.status + " " + down.status, up.ok && Buffer.from(await down.arrayBuffer()).equals(b.subarray(0, 9e5)));
await c.send(new DeleteObjectsCommand({Bucket, Delete: {Objects: ["small", "big", "direct"].map(Key => ({Key}))}}));
must("delete many", (await c.send(new ListObjectsV2Command({Bucket}))).KeyCount === 0);
"""


def javascript(sh, s):
    here = kit()
    # (it finds the kit from the folder that it is in)
    with open(f"{here}/test-{os.getpid()}.mjs", "w") as f:
        f.write(SCRIPT)
    try:
        sh("node", f.name)
    finally:
        os.remove(f.name)
    step("JavaScript: put, get, stream in parts, range, links, delete many")


try:
    files()
    with Server() as s:
        who = secret(s)
        env = {k: v for k, v in os.environ.items() if not k.startswith("AWS_")}
        # (no settings of whoever runs this)
        env |= {"HOME": tmp, "AWS_ACCESS_KEY_ID": who[0], "AWS_SECRET_ACCESS_KEY": who[1], "AWS_REGION": "us-east-1", "AWS_DEFAULT_REGION": "us-east-1", "DOOR": f"http://127.0.0.1:{s.s3_port}", "NO_PROXY": "127.0.0.1", "no_proxy": "127.0.0.1"}
        sh = shell(env)
        python(s)
        for name, needs, f in [("aws", "aws", aws), ("s3cmd", "s3cmd", s3cmd), ("rclone", "rclone", rclone), ("JavaScript", "npm", javascript)]:
            f(sh, s) if shutil.which(needs) else MISSING.append(name)
finally:
    shutil.rmtree(tmp, ignore_errors=True)
print(f"ok: {len(DONE)} parts" + (f", without {', '.join(MISSING)}, not installed" if MISSING else ""))
