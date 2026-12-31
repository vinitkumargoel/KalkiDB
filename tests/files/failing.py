"""Makes every system call on the volumes of files fail in turn: while they are opened, filled, ended, flushed, moved together and deleted.
Each failure is tried twice: once with that call alone, and once with all later ones of its kind. Whatever fails, a file that was confirmed is
there and whole, also after a kill or a power cut, and what was refused has changed nothing. After a single failure uploads work again.
tests/disk/sweep.py does the same for the database. Linux, and a debug build with tiny-segments, so that volumes fill up and are cleaned.
Run: python3 tests/files/failing.py       (env ONLY: one failure as it is printed, such as "fdatasync volume:3:5:1")"""
import collections, concurrent.futures as cf, errno, glob, os, random, shutil, sys, tempfile, threading, time
from botocore.exceptions import BotoCoreError, ClientError
from lab import LONG, code_of, keys_of, sha, skip
from server import DRIVES, Server

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
from common.power import cut, shadowed
from common.shims import shim

if not sys.platform.startswith("linux"):
    skip("it puts a library between the server and the system, which works on Linux alone")
HOME = tempfile.mkdtemp(prefix="kalkidb-failing-", dir="/dev/shm" if shutil.disk_usage("/dev/shm").free > 4 << 30 else None)
JOBS, FOREVER, KB = 3 * (os.cpu_count() or 1), 10**9, 1 << 10
ONLY = os.environ.get("ONLY")
ENV = {"KALKIDB_FILES_HURRY": "1"}
R = random.Random(5)
SMALL, MIDDLE, LARGE, PART = R.randbytes(10), R.randbytes(70 * KB), R.randbytes(1500 * KB), R.randbytes(5 << 20)


class Wrong(Exception):
    """The server broke a promise."""


class Run:
    """One server on a copy of the base. `state`: key -> the sums of what it may hold, None for nothing."""

    def __init__(self, home, state, env):
        self.state = {k: set(v) for k, v in state.items()}
        self.said = home + "/data/out.log"
        self.s = Server(dir=home + "/data", env={**ENV, **env})
        self.s.made = who
        self.s3 = self.s.client(connect_timeout=40, read_timeout=40)

    def change(self, new, f):
        """Does something, and notes what that leaves. Was it refused?"""
        before = {k: self.state.get(k, {None}) for k in new}
        try:
            f()
        except ClientError as e:
            code = e.response["Error"]["Code"]
            if code not in ("InternalError", "InsufficientStorage", "OperationAborted"):   # (the last: a copy whose source can't be read)
                raise Wrong(f"refused as {code}") from None
            for k in new:
                if len(before[k]) == 1 and self.now(k) not in before[k]:
                    raise Wrong(f"{k} was refused, but has changed") from None
            return code
        except BotoCoreError as e:
            if self.s.process.poll() is None:
                raise Wrong(f"no answer from a server that lives: {e!r}") from None
            self.state.update({k: before[k] | {h} for k, h in new.items()})
            raise
        self.state.update({k: {h} for k, h in new.items()})
        return None

    def now(self, k):
        try:
            return sha(self.s3.get_object(Bucket="box", Key=k)["Body"].read())
        except ClientError as e:
            if e.response["Error"]["Code"] == "NoSuchKey":
                return None
            return e.response["Error"]["Code"]
        except BotoCoreError:
            return "a body that ends too early"

    def put(self, k, b):
        return self.change({k: sha(b)}, lambda: self.s3.put_object(Bucket="box", Key=k, Body=b))

    def parts(self, k):
        at = {"Bucket": "box", "Key": k}
        def f():
            u = self.s3.create_multipart_upload(**at)["UploadId"]
            tags = [{"PartNumber": i, "ETag": self.s3.upload_part(**at, UploadId=u, PartNumber=i, Body=p)["ETag"]} for i, p in ((1, PART), (2, SMALL))]
            self.s3.complete_multipart_upload(**at, UploadId=u, MultipartUpload={"Parts": tags})
        return self.change({k: sha(PART + SMALL)}, f)

    def work(self):
        self.put("new", SMALL)
        self.put("old1", MIDDLE)          # in the place of another
        for i in range(3):
            self.put(f"large{i}", LARGE)  # fills a volume, which ends
        self.parts("parts")
        if len(have := self.state["old2"]) == 1:
            self.change({"copy": next(iter(have))}, lambda: self.s3.copy_object(Bucket="box", Key="copy", CopySource={"Bucket": "box", "Key": "old2"}))
        gone = [k for k in self.state if k.startswith(("large", "oldlarge"))]
        for k in gone:   # most of two volumes: what is left there is moved
            self.change({k: None}, lambda: self.s3.delete_object(Bucket="box", Key=k))
        time.sleep(2.5)
        return self.put("last", MIDDLE) and self.put("last", MIDDLE) or self.put("last2", LARGE) and self.put("last2", LARGE)

    def check(self, how, sure=True):
        for k, may in self.state.items():
            now = self.now(k)
            if now not in may and (sure or now in (None, *(h for h in may if h))):
                raise Wrong(f"{how}: {k} is {'gone' if now is None else 'there again' if may == {None} else now if len(now) < 40 else 'another'}")
        listed = set(keys_of(self.s3, "box"))
        if any((k in listed) != (None not in may) for k, may in self.state.items() if len(may) == 1):
            raise Wrong(f"{how}: the list says something else")


def attempt(fail=None, seen=None, power=False):
    """Gives (did the call fail?, what is wrong or None, what the server did, what it said)."""
    home = tempfile.mkdtemp(dir=HOME)
    shutil.copytree(base, home + "/data")
    env = {"LD_PRELOAD": shim("sweep") + " " + shim("powercut"), "SWEEP_DIR": home + "/data", **shadowed(home + "/data", home + "/shadow")}
    env.update({"SWEEP": fail} if fail else {}, **({"SWEEP_SEEN": seen} if seen else {}))
    said, did, run, refused = lambda: open(home + "/data/out.log", errors="replace").read(), "went on", None, None
    state = first
    try:
        try:
            run = Run(home, state, env)
            refused = run.work()
            run.check("before the kill", sure=not fail or fail.split()[0] not in ("pread", "open"))   # (what can't be read is lost for now)
        except SystemExit:
            did = "did not start"
        except (BotoCoreError, OSError):
            did = "ended"
        if run:
            state = run.state
            run.s.stop(kill=True)
        hit, log = "sweep.so:" in said(), said()
        if refused and hit and fail.endswith(":1"):
            raise Wrong("uploads are still refused after one failed call")
        if refused and not hit:
            raise Wrong(f"refused before anything failed: {refused}")
        if "panicked" in log:
            raise Wrong("a thread panicked")
        if did != "went on" and not any(w in log for w in ("rror", "ailed", "cannot", "fatal")):
            raise Wrong(f"the server {did} and gave no reason")
        if power:
            cut(home + "/data", home + "/shadow", random.Random(fail))
        run = Run(home, state, {})
        run.check("after a power cut" if power else "after a kill")
        run.put("again", SMALL)
        if run.now("again") != sha(SMALL):
            raise Wrong("after a restart it takes no files")
        return hit, None, did, log
    except (Wrong, ClientError, BotoCoreError, SystemExit) as e:
        return True, str(e) if isinstance(e, Wrong) else repr(e)[:600], did, said() if os.path.exists(home + "/data/out.log") else ""
    finally:
        if run:
            run.s.stop(kill=True)
        shutil.rmtree(home, ignore_errors=True)


def errors(call):
    if call in ("open", "opendir"):
        return errno.EMFILE, errno.EIO
    return errno.EIO, errno.ENOSPC if call in ("pwrite", "create", "mkdir") else errno.EIO


# what all begin with: a volume that is full, and one that a kill has left with half a record
with Server(env=ENV) as s:
    if not s.db.admin.command("buildInfo")["debug"]:
        skip("it needs a debug build")
    who = s.key, s.secret
    s.s3.create_bucket(Bucket="box")
    first = {}
    for k, b in ("old1", LARGE), ("oldlarge1", LARGE), ("old2", MIDDLE), ("oldlarge2", LARGE), ("old3", SMALL), ("old4", LARGE):
        s.s3.put_object(Bucket="box", Key=k, Body=b)
        first[k] = {sha(b)}
    s.stop(kill=True)
    if len(all := sorted(glob.glob(s.dir + ("/drive0/*.part" if DRIVES else "/files/*")))) < 2:
        s.start()
        skip("it needs a build with tiny-segments")
    with open(all[-1], "ab") as f:
        f.write(b"\x99" * 1000)
    base = HOME + "/base"
    shutil.copytree(s.dir, base)
    os.unlink(base + "/out.log")
    s.start()

bad, begin = collections.Counter(), time.time()
try:
    if ONLY:
        for power in (False, True):
            hit, wrong, did, log = attempt(ONLY, power=power)
            bad[wrong] += bool(wrong)
            print(f"{'power cut' if power else 'kill'}: {wrong or ('all is well, the server ' + did if hit else 'that call was never made')}\n{log}")
        sys.exit(bool(+bad))
    seen = HOME + "/seen"
    _, wrong, _, log = attempt(seen=seen)
    assert not wrong, f"wrong before anything failed: {wrong}\n{log}"
    with open(seen) as f:
        calls = collections.Counter(x for x in f.read().splitlines() if x.split(" ", 1)[1] in ("volume", "files"))
    # of the many reads and writes that are all alike, some will do
    few = 1000 if LONG else 12
    chosen = [(c, i) for c, n in calls.items() for i in (range(n) if n <= few else sorted({*range(4), *(n * i // (few - 4) for i in range(few - 4))}))]
    jobs, done, results = [], collections.Counter(), collections.Counter()
    with cf.ThreadPoolExecutor(JOBS) as pool:
        for n, (c, i) in enumerate(chosen):
            for m, (many, e) in enumerate(zip((1, FOREVER), errors(c.split()[0]))):
                fail = f"{c}:{i}:{e}:{many}"
                jobs.append((c, fail, pool.submit(attempt, fail, None, "sync" in c or (n + m) % 2 == 0)))
        for c, fail, f in jobs:
            hit, wrong, did, log = f.result()
            if wrong:
                bad[wrong] += 1
                print(f'WRONG with ONLY="{fail}": {wrong}' + ("" if bad[wrong] > 1 else "\n    " + "\n    ".join(log.splitlines()[-8:])), flush=True)
            if hit:
                done[c] += 1
                results[did] += 1
    if missed := [c for c in calls if not done[c]]:
        bad["never failed: " + ", ".join(missed)] += 1
    print(", ".join(f"{c} {done[c]} of {2 * n}" for c, n in sorted(calls.items())))
    assert not bad, dict(bad)
    print(f"ok: {sum(done.values())} failures of {len(done)} kinds of calls; the server {', '.join(f'{k} {n} times' for k, n in sorted(results.items()))}; {time.time() - begin:.0f} s")
finally:
    shutil.rmtree(HOME, ignore_errors=True)
