"""mongodump and mongorestore beside stored files, as docs/files.md says: the documents go and come back, those of files are left out, and the
files of the server that is restored to are as they were. Needs both programs. Run: python3 tests/files/dump.py"""
import os, shutil, subprocess, tempfile
from lab import keys_of, skip
from server import Server

if not (shutil.which("mongodump") and shutil.which("mongorestore")):
    skip("mongodump and mongorestore are not installed")
tmp = tempfile.mkdtemp(prefix="kalkidb-dump-")


def run(what, s, *more, ok=True):
    r = subprocess.run([what, f"--uri=mongodb://root:root@127.0.0.1:{s.port}/?authSource=admin&directConnection=true", *more], capture_output=True, text=True, timeout=120)
    assert not ok or r.returncode == 0, f"{what} {more}: {r.stderr[-1500:]}"
    return r


try:
    with Server() as a, Server() as b:
        for s, n in (a, 1), (b, 2):
            s.s3.create_bucket(Bucket="box")
            s.s3.put_object(Bucket="box", Key=f"of {n}", Body=os.urandom(300_000))
        a.db.shop.orders.insert_many([{"_id": i} for i in range(500)])
        who = b.s3
        run("mongodump", a, f"--out={tmp}/all")
        run("mongorestore", b, "--nsExclude=kalkidb_files.*", f"{tmp}/all")
        assert b.db.shop.orders.count_documents({}) == 500
        assert keys_of(who, "box") == ["of 2"] and len(who.get_object(Bucket="box", Key="of 2")["Body"].read()) == 300_000
        # without that it is refused, and changes no file
        r = run("mongorestore", b, "--drop", f"{tmp}/all", ok=False)
        assert r.returncode and "kalkidb_files" in r.stderr, r.stderr[-1500:]
        assert keys_of(who, "box") == ["of 2"] and len(who.get_object(Bucket="box", Key="of 2")["Body"].read()) == 300_000
        run("mongodump", a, f"--archive={tmp}/one", "--gzip")
        run("mongorestore", b, "--drop", "--gzip", "--nsExclude=kalkidb_files.*", f"--archive={tmp}/one")
        assert b.db.shop.orders.count_documents({}) == 500
finally:
    shutil.rmtree(tmp, ignore_errors=True)
print("ok: documents come back beside files, and the cards of files are refused")
