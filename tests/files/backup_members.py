"""Three members that all have --backupTo: whichever saves is killed, another one goes on, and all files come back. Build with
--features tiny-segments: another member then takes over after seconds. Run: python3 tests/files/backup_members.py [seconds]"""
import os, random, shutil, sys, tempfile, time
import pymongo
import backup
from backup import status, tool, until
from botocore.exceptions import BotoCoreError, ClientError
from server import Server

HOME, R = tempfile.mkdtemp(prefix="kalkidb-members-"), random.Random(3)
KEY = f"{HOME}/key"


class Member(Server):
    shared = None

    def __init__(self, at):
        self.host = None
        super().__init__("--replSet", "rs0", "--keyFile", KEY, "--backupTo", at, "--backupEvery", "1", dir=tempfile.mkdtemp(dir=HOME))

    def start(self):
        try:
            super().start()
        except pymongo.errors.PyMongoError:
            pass
        self.host = f"127.0.0.1:{self.port}"
        self.db = pymongo.MongoClient(self.host, username="root", password="root", directConnection=True, serverSelectionTimeoutMS=2000, socketTimeoutMS=20000)
        self.own = None

    @property
    def key(self):
        """All members have the same keys, made on the primary."""
        Member.shared = Member.shared or primary().new_key()
        self.made = Member.shared
        return self.made[0]

    def tells(self, f):
        try:
            return self.process.poll() is None and f()
        except pymongo.errors.PyMongoError:
            return False


def find(f):
    found = []
    until(lambda: found.extend(m for m in members if m.tells(lambda: f(m))) or found)
    return found[0]


def primary():
    return find(lambda m: m.db.admin.command("hello")["isWritablePrimary"])


def saves(m):
    b = status(m)
    return b["state"] == "ok"


with open(KEY, "w", opener=lambda p, f: os.open(p, f, 0o600)) as f:
    f.write("onlyForThisTest")
with backup.places() as at:
    members = [Member(at) for _ in range(3)]
    try:
        bare = pymongo.MongoClient(members[0].host, directConnection=True)
        config = {"_id": "rs0", "members": [{"_id": i, "host": m.host} for i, m in enumerate(members)], "settings": {"electionTimeoutMillis": 2000, "heartbeatIntervalMillis": 200}}
        bare.admin.command("replSetInitiate", config)
        until(lambda: bare.admin.command("hello")["isWritablePrimary"])
        bare.admin.command("createUser", "root", pwd="root", roles=["root"])
        until(lambda: all(m.tells(lambda: m.db.admin.command("replSetGetStatus")["myState"] in (1, 2)) for m in members))
        primary().s3.create_bucket(Bucket="bucket")
        files, writers, end = {}, [], time.time() + float(sys.argv[1] if len(sys.argv) > 1 else 45)
        while time.time() < end:
            p = primary()
            for _ in range(15):
                k, b = f"f{R.randrange(60)}", os.urandom(R.randrange(600_000))
                for _ in range(100):  # until it is confirmed: then this is what the file holds
                    try:
                        p.s3.put_object(Bucket="bucket", Key=k, Body=b)
                        files[k] = b
                        break
                    except (ClientError, BotoCoreError):
                        time.sleep(0.2)
                        p = primary()
                else:
                    raise AssertionError("no upload is taken")
            w = find(saves)
            writers.append(members.index(w))
            time.sleep(R.random())
            w.stop(kill=True)
            if len(set(writers)) < 2 or R.random() < 0.5:
                find(saves)  # another one takes over
            w.start()
        t = primary().db.admin.command("serverStatus")["localTime"]
        until(lambda: all(m.tells(lambda: "files" not in m.db.admin.command("replSetGetStatus")) for m in members))
        find(lambda m: saves(m) and status(m)["savedUpTo"] > t)
        time.sleep(3)
        said = tool("backup", "verify", "--from", at)
        assert "DAMAGED" not in said, said
        [m.stop() for m in members]
        backup.back(at, files)
        print(f"{len(files)} files, members that saved, in turn: {writers}")
        print("ok")
    finally:
        [m.stop(kill=True) for m in members]
shutil.rmtree(HOME)
