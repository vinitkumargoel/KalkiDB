"""Damage to the volumes of a single server, which nobody can mend: it takes only what it hits, the server starts, and says what is lost.
Run: python3 tests/files/damage.py"""
import glob, os, shutil, tempfile
from concurrent.futures import ThreadPoolExecutor
from botocore.exceptions import BotoCoreError, ClientError
from lab import until
from server import Server

QUICK = {"KALKIDB_FILES_HURRY": "1"}


def content(s, key):
    """What a reader gets: the bytes, or None if they don't come."""
    try:
        return s.s3.get_object(Bucket="docs", Key=key)["Body"].read()
    except ClientError as e:
        # never that the file isn't there, or that the reader has done something wrong
        assert e.response["ResponseMetadata"]["HTTPStatusCode"] == 500, e
    except BotoCoreError:
        pass


def volumes(dir):
    return sorted(glob.glob(os.path.join(dir, "files", "*.vol")))


def write(name, at, bytes):
    with open(name, "r+b") as f:
        f.seek(at)
        f.write(bytes)


def flip(dir):
    write(volumes(dir)[-1], 700_000, b"damage")


def header(dir):
    write(volumes(dir)[-1], 0, bytes(20))


def cut(dir):
    name = volumes(dir)[-1]
    os.truncate(name, os.path.getsize(name) // 2)


def gone(dir):
    os.remove(volumes(dir)[-1])


def unreadable(dir):
    name = volumes(dir)[-1]
    write(name, 0, os.urandom(min(os.path.getsize(name), 100_000)))


def one(what):
    dir = tempfile.mkdtemp()
    shutil.copytree(FULL, dir, dirs_exist_ok=True)
    before = len(volumes(dir))
    what(dir)
    with Server(dir=dir, env=QUICK) as s:
        s.made = KEY
        bad = {k for k, b in files.items() if content(s, k) != b}
        kept = {k for k in files if k not in bad}
        want = {flip: lambda: len(bad) == 1, header: lambda: not bad, cut: lambda: bad and kept, gone: lambda: bad, unreadable: lambda: bad}[what]
        assert want(), (what.__name__, sorted(bad))
        # new files find their place, and go on being there
        s.s3.put_object(Bucket="docs", Key="new", Body=b"n" * 100_000)
        # it is told which ones are lost, and nothing else is
        until(lambda: {h["key"] for h in s.db.admin.command("filesStatus")["hurt"]} == bad, 60, f"{what.__name__}: the lost ones are named")
        assert {f["Key"] for f in s.s3.list_objects_v2(Bucket="docs")["Contents"]} == {*files, "new"}
        s.stop()
        s.start()
        assert {k for k, b in files.items() if content(s, k) != b} == bad and content(s, "new") == b"n" * 100_000
        # stored once more, all is well
        for k in bad:
            s.s3.put_object(Bucket="docs", Key=k, Body=files[k])
        assert all(content(s, k) == b for k, b in files.items())
        until(lambda: not s.db.admin.command("filesStatus")["hurt"], 60, f"{what.__name__}: nothing is lost any more")
        assert "panicked" not in open(s.log.name, errors="replace").read()
    shutil.rmtree(dir)
    return f"{what.__name__} ({before} volumes, {len(bad)} of {len(files)} files lost)"


FULL = tempfile.mkdtemp()
files = {f"f{i}": os.urandom(150_000 + i) for i in range(20)}
with Server(dir=FULL, env=QUICK) as s:
    s.s3.create_bucket(Bucket="docs")
    KEY = s.made
    for k, b in files.items():
        s.s3.put_object(Bucket="docs", Key=k, Body=b)
with ThreadPoolExecutor(3) as pool:
    said = list(pool.map(one, [flip, header, cut, gone, unreadable]))
shutil.rmtree(FULL)
print("ok: " + ", ".join(said))
