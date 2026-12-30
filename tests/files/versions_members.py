"""Versions of files where servers fail and data comes back: on three members, whose primary dies again and again, and after a restore to an
earlier moment. Run: python3 tests/files/versions_members.py [how often to kill the primary] [seed]"""
import os, random, shutil, sys, tempfile, threading, time
from concurrent.futures import ThreadPoolExecutor
import pymongo
from botocore.exceptions import BotoCoreError, ClientError
from pymongo.errors import PyMongoError

KILLS = int(sys.argv[1]) if len(sys.argv) > 1 else 60 if os.environ.get("LONG") else 6
SEED = int(sys.argv[2]) if len(sys.argv) > 2 else random.randrange(10**6)
sys.argv = sys.argv[:1]   # (the tests that parts are taken from have arguments of their own)
import restore, space, versions
from lab import sha, until



class Member(space.Member):
    def __init__(self, *options, **more):
        super().__init__(*options, **more)
        self.pool = {}

    def state(self):
        try:
            return self.root().admin.command("hello")
        except PyMongoError:
            return {}


def members(R):
    d = tempfile.mkdtemp(prefix="kalkidb-key-")
    key = space.key_file(d)
    all = [Member("--replSet", "rs", "--keyFile", key, env=versions.HURRY) for _ in range(3)]
    ok = False
    try:
        first = all[0].root(user=False)
        hosts = [{"_id": i, "host": f"127.0.0.1:{s.port}"} for i, s in enumerate(all)]
        first.admin.command("replSetInitiate", {"_id": "rs", "members": hosts, "settings": {"electionTimeoutMillis": 1500, "heartbeatIntervalMillis": 200}})

        def bare():
            for s in all:
                c = s.root(user=False)
                try:
                    if c.admin.command("hello")["isWritablePrimary"]:
                        c.admin.command("createUser", "root", pwd="root", roles=["root"])
                        return True
                except PyMongoError:
                    pass
        until(bare, 60, "there is a primary")

        def primary():
            found = []
            until(lambda: found.extend(s for s in all if s.process.poll() is None and s.state().get("isWritablePrimary")) or found, 60, "there is a primary")
            return found[0]

        def usable(f):
            try:
                return f() is not None
            except (BotoCoreError, ClientError, PyMongoError):
                return False
        keys = []
        until(lambda: usable(lambda: keys.append(primary().new_key()) or 1), 60, "a key")
        client = lambda s: s.client(*keys[0], connect_timeout=2, read_timeout=60)
        until(lambda: usable(lambda: client(primary()).create_bucket(Bucket="fence")), 60, "a bucket")
        now = [client(primary())]
        workers = [versions.Worker(n, SEED, lambda: now[0]) for n in range(4)]

        def settled():
            """A primary that a majority has confirmed a write to. What came before that write is as it stays."""
            c = client(primary())
            return usable(lambda: c.put_object(Bucket="fence", Key="x", Body=b"")) and now.__setitem__(0, c) is None

        cutting = []
        for i in range(KILLS):
            stop = threading.Event()
            old = primary()
            if i % 2:
                # it dies by itself, between any two writes
                old.env["KALKIDB_FILES_CUT"] = "60"
                old.stop()
                old.start()
                old.env.pop("KALKIDB_FILES_CUT")
                cutting.append(old.process)
            until(settled, 60, "the primary takes files")
            threads = [threading.Thread(target=w.work, args=(stop,)) for w in workers]
            [t.start() for t in threads]
            time.sleep(R.uniform(.5, 2.5))
            old = primary()
            old.stop(kill=True)
            stop.set()
            [t.join() for t in threads]
            assert not (wrong := [x for w in workers for x in w.wrong]), wrong
            for s in all:
                if s.process.poll() is not None and s is not old:
                    s.start()
            until(settled, 60, "another one takes files")
            clients = [client(primary()) for _ in workers]
            with ThreadPoolExecutor(4) as pool:
                list(pool.map(lambda x: (x[0].check(x[1]), x[0].finish(x[1])), zip(workers, clients)))
            old.start()
        # (one that was to die by itself may have lost its place as primary before that, and would do it now)
        for s in all:
            if s.process in cutting and s.process.poll() is None:
                s.stop()
                s.start()
        until(settled, 60, "the primary takes files")
        # all is on every member, and nothing else
        def whole(s):
            st = s.root().admin.command("replSetGetStatus")
            last = primary().root().admin.command("replSetGetStatus")["optimes"]["appliedOpTime"]["ts"]
            return st["myState"] in (1, 2) and "files" not in st and st["optimes"]["appliedOpTime"]["ts"] >= last
        for s in all:
            until(lambda: usable(lambda: whole(s) or None), 60, "it has all content")
            c = client(s)
            [w.check(c) for w in workers]
        c = client(primary())
        for w in workers:
            for u in c.list_multipart_uploads(Bucket=w.bucket).get("Uploads", []):
                c.abort_multipart_upload(Bucket=w.bucket, Key=u["Key"], UploadId=u["UploadId"])
        for s in all:
            s.db = s.root()
            until(lambda: versions.left_over(s) == 0, 90, "nothing is left over")
        for s in all:
            c = client(s)
            [w.check(c) for w in workers]
        ok = True
        print(f"three members: {KILLS} kills, {sum(w.done for w in workers)} changes: ok", flush=True)
    finally:
        for s in all:
            s.process.kill()
            shutil.rmtree(s.dir) if ok else print("files in", s.dir)
        shutil.rmtree(d)


def moments():
    """A restore to any moment gives the versions of that moment, and it goes on from there."""
    place, kept = tempfile.mkdtemp(), []
    with restore.Member("--backupTo", place, "--backupEvery", 1, env=versions.HURRY) as s:
        client = s.client()
        w = versions.Worker(0, SEED, lambda: client)
        until(lambda: s.backup()["fullBackups"] > 0, 60, "a full backup")
        for i in range(4):
            for _ in range(60):
                w.step(client)
            kept.append((s.newest(), w.on, {k: [*map(list, v)] for k, v in w.know.items()}))
            if i % 2:
                s.full()
            time.sleep(4)   # (the sweep comes by)
        s.saved()

    def back(x):
        moment, on, know = x
        to = tempfile.mkdtemp()
        code, said = restore.restore(to, "--from", place, "--before", moment)
        assert code == 0 and "WARNING" not in said, said
        with restore.Member(dir=to, env=versions.HURRY) as s:
            v = versions.Worker.__new__(versions.Worker)
            v.__dict__.update({**w.__dict__, "know": know, "may": {}, "on": on, "r": random.Random(1)})
            c = s.client()
            v.check(c)
            v.client = lambda: c
            for _ in range(30):
                v.step(c)
            time.sleep(16)
            v.check(c)
            until(lambda: versions.left_over(s) == 0, 60, "nothing is left over")
        shutil.rmtree(to)

    with ThreadPoolExecutor(4) as pool:
        list(pool.map(back, kept))
    shutil.rmtree(place)
    print("restored to 4 moments: ok", flush=True)


if __name__ == "__main__":
    print("seed", SEED, flush=True)
    with ThreadPoolExecutor(2) as pool:
        other = pool.submit(moments)
        members(random.Random(SEED))
        other.result()
    print("ok")
