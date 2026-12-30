"""Kills the server again and again while files are stored, replaced, copied, put together from parts and deleted. After each start every file
that was confirmed has to be there and whole, every deleted one gone, and the list has to say the same. Run: python3 tests/files/crash.py [seconds] [seed]
powercut.py runs this with POWER=1: then most of the kills take the power away too, and only what was flushed is left."""
import os, random, shutil, sys, tempfile, threading, time
from botocore.exceptions import BotoCoreError, ClientError
from lab import LONG, code_of, keys_of, sha, until
from server import Server

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
from common.power import cut, shadowed
from common.shims import shim

SECONDS = float(sys.argv[1]) if len(sys.argv) > 1 else 1800 if LONG else 45
SEED = int(sys.argv[2]) if len(sys.argv) > 2 else random.randrange(10**6)
MB = 1 << 20
WRITERS, KEYS = 6, 12
POWER = bool(os.environ.get("POWER"))
print("seed", SEED, flush=True)


class Writer:
    """Has keys of its own, so it knows what has to be there. `sure`: key -> sum of the content, None for a deleted one. `maybe`: what else
    a key may hold, because the server died before it answered."""

    def __init__(self, n):
        self.n, self.r, self.sure, self.maybe, self.wrong, self.done = n, random.Random(SEED * 100 + n), {}, {}, [], 0

    def work(self, s, stop):
        s3 = s.client()
        while not stop.is_set():
            k = f"w{self.n}/{self.r.randrange(KEYS)}"
            try:
                self.step(s3, k)
                self.done += 1
            except ClientError as e:
                self.wrong.append(f"{k}: {e}")
                return
            except (BotoCoreError, OSError) as e:
                if not stop.is_set():
                    self.wrong.append(f"{k}: no answer from a server that lives: {e!r}")
                return

    def change(self, new, f):
        """`new`: key -> sum of what f, which changes them, puts there."""
        for k, h in new.items():
            self.maybe.setdefault(k, set()).add(h)
        f()
        for k, h in new.items():
            self.sure[k] = h
            self.maybe.pop(k)

    def step(self, s3, k):
        r, at = self.r, {"Bucket": "box", "Key": k}
        x = r.random()
        if x < .6:
            b = r.randbytes(r.choice([0, 1, 5_000, 70_000, 300_000, MB, MB + 1, 3 * MB]))
            self.change({k: sha(b)}, lambda: s3.put_object(**at, Body=b))
        elif x < .7:
            self.change({k: None}, lambda: s3.delete_object(**at))
        elif x < .75:
            gone = [f"w{self.n}/{i}" for i in r.sample(range(KEYS), 3)]
            def remove():
                bad = s3.delete_objects(Bucket="box", Delete={"Objects": [{"Key": g} for g in gone]}).get("Errors")
                assert not bad, bad
            self.change(dict.fromkeys(gone), remove)
        elif x < .85:
            there = [g for g, h in self.sure.items() if h and g not in self.maybe and g != k]
            if there:
                g = r.choice(there)
                self.change({k: self.sure[g]}, lambda: s3.copy_object(**at, CopySource={"Bucket": "box", "Key": g}))
        else:
            parts = [r.randbytes(5 * MB), r.randbytes(r.choice([1, 400_000, 2 * MB]))]
            u = s3.create_multipart_upload(**at)["UploadId"]
            tags = [{"PartNumber": i, "ETag": s3.upload_part(**at, UploadId=u, PartNumber=i, Body=p)["ETag"]} for i, p in enumerate(parts, 1)]
            if r.random() < .2:
                s3.abort_multipart_upload(**at, UploadId=u)
            else:
                self.change({k: sha(b"".join(parts))}, lambda: s3.complete_multipart_upload(**at, UploadId=u, MultipartUpload={"Parts": tags}))

    def check(self, s3, listed):
        """What each key holds now has to be one of what it may, and is sure from now on."""
        for k in {*self.sure, *self.maybe}:
            now = [None]
            def read():
                now[0] = sha(s3.get_object(Bucket="box", Key=k)["Body"].read())
            no = code_of(read)
            assert no in (None, "NoSuchKey"), f"{k}: {no}"
            may = {self.sure.get(k), *self.maybe.get(k, ())}
            assert now[0] in may, f"{k}: {'lost' if now[0] is None else 'came back' if may == {None} else 'damaged or old'}"
            assert (k in listed) == (now[0] is not None), f"{k}: the list says something else"
            self.sure[k] = now[0]
        self.maybe.clear()


def leftovers(s):
    """Bytes in the store that no card names."""
    st = s.db.admin.command("serverStatus")["files"]
    db = s.db.kalkidb_files
    named = {p["i"]: p["n"] for c in ("objects", "parts") for d in db[c].find({}, {"c": 1}) for p in d["c"]}
    return st["bytes"] - sum(named.values())


def ready(s, home):
    """Before a start: what a power cut would leave is kept beside the data. Every third time the disk is as slow to flush as a hard disk."""
    if POWER:
        s.env.update(shadowed(s.dir, home + "/shadow"), LD_PRELOAD=shim("powercut"))
        s.env.pop("SLOWFLUSH", None)
        s.env.update({"SLOWFLUSH": "8000"} if kills % 3 == 2 else {})


# the sweep usually leaves alone what is younger than an hour. Debug builds do all of it within seconds if they are told to
home, kills, cuts = tempfile.mkdtemp(prefix="kalkidb-files-"), 0, 0
os.mkdir(home + "/data")
with Server(dir=home + "/data", env={"KALKIDB_FILES_HURRY": "1"}) as s:
    s.s3.create_bucket(Bucket="box")
    writers, R = [Writer(i) for i in range(WRITERS)], random.Random(SEED)
    s.stop()
    ready(s, home)
    s.start()
    end = time.monotonic() + SECONDS
    while time.monotonic() < end or not kills:
        stop = threading.Event()
        all = [threading.Thread(target=w.work, args=(s, stop)) for w in writers]
        [t.start() for t in all]
        time.sleep(R.uniform(.2, 4))
        stop.set() if R.random() < .1 else None   # now and then nothing is on its way
        stop.set()
        s.stop(kill=True)
        [t.join() for t in all]
        kills += 1
        assert not (wrong := [x for w in writers for x in w.wrong]), wrong
        if POWER and R.random() < .8:
            cuts += 1
            shutil.copy(s.dir + "/out.log", home + "/shadow")   # (the test's own)
            cut(s.dir, home + "/shadow", R)
        ready(s, home)
        s.start()
        listed = set(keys_of(s.s3, "box"))
        for w in writers:
            w.check(s.s3, listed)
        assert listed <= {k for w in writers for k, h in w.sure.items() if h}, "the list has files that nobody stored"
    files, changes = sum(h is not None for w in writers for h in w.sure.values()), sum(w.done for w in writers)
    for u in s.s3.list_multipart_uploads(Bucket="box").get("Uploads", []):
        s.s3.abort_multipart_upload(Bucket="box", Key=u["Key"], UploadId=u["UploadId"])
    print("leftovers before the sweep:", leftovers(s), "bytes", flush=True)
    swept = s.db.admin.command("buildInfo")["debug"]
    if swept:
        until(lambda: leftovers(s) == 0, 90, "the leftovers of cut uploads are gone")
    for w in writers:
        w.check(s.s3, set(keys_of(s.s3, "box")))
    with open(s.dir + "/out.log", errors="replace") as f:
        assert "panicked" not in f.read(), f"a panic, see {home}"
    print(f"ok: {kills} kills, {cuts} of them power cuts, {changes} changes, all of {files} files whole" + (", nothing left over" if swept else "; leftovers were not looked at, which takes a debug build"))
shutil.rmtree(home)
