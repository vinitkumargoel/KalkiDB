"""A small disk is filled with files: uploads are refused in the right words, all else goes on, and room comes back after deletes.
Needs root, for a disk of its own in memory. Run: python3 tests/files/full_disk.py [MB]"""
import atexit, os, subprocess, sys, tempfile, time
import pymongo
from lab import code_of, refused, sha, skip
from server import DRIVES, Server

MB = int(sys.argv[1]) if len(sys.argv) > 1 else 700
disk = tempfile.mkdtemp(prefix="kalkidb-full-")
if os.name != "posix" or os.geteuid() or subprocess.run(["mount", "-t", "tmpfs", "-o", f"size={MB}m", "tmpfs", disk], capture_output=True).returncode:
    os.rmdir(disk)
    skip("it can't mount a small disk here, which takes root")
atexit.register(lambda: (subprocess.run(["umount", "-l", disk]), os.rmdir(disk)))


def whole(s, files):
    for k, h in files.items():
        assert sha(s.s3.get_object(Bucket="box", Key=k)["Body"].read()) == h, k


def fill(s, name):
    """Stores files of 4 MB until the disk is full, and gives those that are confirmed."""
    files = {}
    for i in range(MB):
        b = os.urandom(4 << 20)
        no = code_of(lambda: s.s3.put_object(Bucket="box", Key=f"{name}{i}", Body=b))
        if no:
            assert no == "InsufficientStorage", f"refused as {no}"
            refused(lambda: s.s3.head_object(Bucket="box", Key=f"{name}{i}"), "404")
            return files
        files[f"{name}{i}"] = sha(b)
    raise AssertionError("the disk never filled")


with Server("--oplogSize", "990", dir=disk) as s:
    s.s3.create_bucket(Bucket="box")
    orders = s.db.shop.orders
    orders.insert_many([{"_id": i, "t": "x" * 200} for i in range(1000)])
    s.s3.put_object(Bucket="box", Key="first", Body=os.urandom(8 << 20))
    if len(os.listdir(f"{disk}/files")) == 1 and MB < 3000:
        MB = 3000   # volumes of the usual 256 MB need a larger disk to be moved about
        subprocess.run(["mount", "-o", f"remount,size={MB}m", disk], check=True)
    files = fill(s, "a")
    TWICE = 2 if DRIVES else 1   # (with four drives, half of it is there to spare)
    held = len(files) * 4 * TWICE
    print(f"full after {held} MB of files on a disk of {MB} MB", flush=True)
    assert held > MB - 450, "refused much too early"   # the server keeps some for the database, and for moving files
    whole(s, files)
    # small changes of the database need little: files must leave it that much
    try:
        for i in range(1000, 1500):
            orders.insert_one({"_id": i, "t": "x" * 200})
        orders.update_many({}, {"$inc": {"n": 1}})
    except pymongo.errors.PyMongoError as e:
        raise AssertionError(f"files have taken the database's room: {e}")
    s.stop(kill=True)
    s.start()
    whole(s, files)
    assert s.db.shop.orders.count_documents({"n": 1}) == 1500, "documents are missing"

    # every second file goes, so that no volume is empty by itself
    for k in list(files)[::2]:
        s.s3.delete_object(Bucket="box", Key=k)
        del files[k]
    since, new = time.monotonic(), os.urandom(4 << 20)
    while code_of(lambda: s.s3.put_object(Bucket="box", Key="new", Body=new)):
        assert time.monotonic() - since < 60, "uploads don't work again within a minute after half of the files went"
        time.sleep(.2)
    files["new"], took = sha(new), time.monotonic() - since
    # room comes bit by bit, as living files are moved together, so whoever is refused tries again
    since, back = time.monotonic(), 4
    while back < held * .25:
        some = fill(s, f"c{back}-")
        files.update(some)
        back += len(some) * 4 * TWICE
        assert time.monotonic() - since < 60, f"only {back} MB fit a minute after {held // 2} MB were deleted"
        time.sleep(.2)
    all = time.monotonic() - since
    whole(s, files)
    s.stop(kill=True)
    s.start()
    whole(s, files)
    for k in files:
        s.s3.delete_object(Bucket="box", Key=k)
print(f"ok: full after {held} MB, uploads worked again {took:.1f} s after half were deleted, and {back} MB fit after {all:.0f} s")
