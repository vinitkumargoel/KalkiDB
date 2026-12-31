"""Starting with stored files, after a stop, a crash and damage, and saving them with --repairTo. Run: python3 tests/files/open.py
A server built with --features tiny-segments has volumes of 4 MB, so that some are full."""
import glob, os, random, shutil, subprocess, tempfile
from server import EXE, Server

root = tempfile.mkdtemp(prefix="kalkidb-open-")
data, saved = root + "/data", root + "/saved"
os.mkdir(data)
q = random.Random(1)
files = {f"dir/{i}.bin": q.randbytes(q.choice([0, 10, 5_000, 300_000])) for i in range(150)}


def same(s, but=()):
    for k, b in files.items():
        if k not in but:
            assert s.s3.get_object(Bucket="box", Key=k)["Body"].read() == b, k


def status(s):
    r = s.db.admin.command("serverStatus")["files"]
    del r["traffic"]
    return r


try:
    with Server(dir=data) as s:
        assert set(status(s).values()) == {0} and not os.path.exists(data + "/files")
        s.s3.create_bucket(Bucket="box")
        for k, b in files.items():
            s.s3.put_object(Bucket="box", Key=k, Body=b)
        before = status(s)
        assert before["blobs"] == sum(map(bool, files.values())) and before["bytes"] == sum(map(len, files.values())) and before["damaged"] == before["deadBytes"] == 0, before
        for kill in (False, True):
            s.stop(kill=kill)
            s.start()
            same(s)
            assert status(s) == before, (status(s), before)
        if before["volumes"] > 1:
            assert all(open(v, "rb").read()[-48:-40] in (b"KALKILST", b"KALKILS2") for v in sorted(glob.glob(data + "/files/*.vol"))[:-1])
    # damage in the content of one file, in the first volume
    volume = sorted(glob.glob(data + "/files/*.vol"))[0]
    bad = next(k for k, b in files.items() if len(b) == 5_000)
    with open(volume, "r+b") as f:
        at = f.read().index(files[bad])
        f.seek(at + 100)
        f.write(b"damage")
    r = subprocess.run([EXE, "--dbpath", data, "--repairTo", saved], capture_output=True, text=True)
    assert r.returncode == 2 and f"the file {bad} in the bucket box" in r.stdout and r.stdout.count("the file dir/") == 1, r.stdout + r.stderr
    for d in (data, saved):
        with Server(dir=d) as s:
            same(s, but=[bad])
            try:
                s.s3.get_object(Bucket="box", Key=bad)["Body"].read()
            except Exception as e:
                assert not isinstance(e, AssertionError)
            else:
                raise AssertionError("a damaged file was read")
            s.s3.put_object(Bucket="box", Key=bad, Body=files[bad])
            same(s)
finally:
    shutil.rmtree(root)
print("ok")
