"""Starts a server with an S3 door for the tests of files, and stops it. Needs pymongo and boto3."""
import os, shutil, socket, subprocess, sys, tempfile, time
import boto3, pymongo
from botocore.config import Config

EXE = os.environ.get("KALKIDB", "target/debug/kalkidb")
MORE = os.environ.get("KALKIDB_OPTIONS", "").split()   # for all servers, such as --compress
DRIVES = int(os.environ.get("KALKIDB_DRIVES", 0))      # so many directories take the files of each server (--filesOn)
LOST = bool(os.environ.get("KALKIDB_LOST"))            # and one of them goes as soon as the server runs, for good
MEMBERS = "onlyForTheseTests" * 3   # what a key file holds


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Server:
    """`with Server() as s:` gives one with the user root/root. s.s3 is a client of its S3 door, s.db one of the database.
    s.key and s.secret are those of a key that may do everything, made when they are first needed. With inside=True, s.inside is a client
    signed in as a member of a replica set is: only members may change kalkidb_files."""

    def __init__(self, *options, dir=None, env=None, inside=False):
        self.dir, self.keep = dir or tempfile.mkdtemp(prefix="kalkidb-files-"), dir is not None
        self.port, self.s3_port = free_port(), free_port()
        self.options, self.env = options, {**os.environ, **(env or {})}
        if inside:
            name = os.path.join(self.dir, "member.key")
            with open(os.open(name, os.O_WRONLY | os.O_CREAT, 0o600), "w") as f:
                f.write(MEMBERS)
            self.options = (*options, "--keyFile", name)
        self.made, self.own = None, None
        self.start()

    def start(self):
        more = [m for m in MORE if m not in self.options]
        if DRIVES and "--filesOn" not in self.options:
            drives = [os.path.join(self.dir, f"drive{i}") for i in range(DRIVES)]
            [os.makedirs(d, exist_ok=True) for d in drives]
            more += ["--filesOn", ",".join(drives)]
        args = [EXE, "--dbpath", self.dir, "--port", self.port, "--auth", *([] if "--dashboard" in self.options else ["--dashboard", "off"]), "--s3", self.s3_port, *self.options, *more]
        self.log = open(os.path.join(self.dir, "out.log"), "ab")
        self.process = subprocess.Popen([str(a) for a in args], env=self.env, stdout=self.log, stderr=self.log)
        for _ in range(200):
            if self.process.poll() is not None:
                sys.exit("the server ended: " + open(self.log.name).read()[-2000:])
            try:
                socket.create_connection(("127.0.0.1", self.s3_port), 1).close()
                break
            except OSError:
                time.sleep(0.05)
        try:
            pymongo.MongoClient("127.0.0.1", self.port, directConnection=True).admin.command("createUser", "root", pwd="root", roles=["root"])
        except (pymongo.errors.OperationFailure, pymongo.errors.NotPrimaryError):
            pass  # there is one already, or it is a member of a set that has yet to be made
        self.db = pymongo.MongoClient("127.0.0.1", self.port, username="root", password="root", directConnection=True)
        self.own = None
        if LOST and DRIVES and os.path.exists(os.path.join(self.dir, "drive1", "kalkidb.drive")):
            shutil.rmtree(os.path.join(self.dir, "drive1"), ignore_errors=True)

    @property
    def inside(self):
        return pymongo.MongoClient("127.0.0.1", self.port, username="__system", password=MEMBERS, authSource="local", authMechanism="SCRAM-SHA-256", directConnection=True)

    def new_key(self, access=None, **more):
        """Makes a key, and gives its id and its secret."""
        r = self.db.admin.command("manageS3Keys", "create", label="test", access=access or [{"bucket": None, "level": "manage"}], **more)
        return r["id"], r["secret"]

    @property
    def key(self):
        self.made = self.made or self.new_key()
        return self.made[0]

    @property
    def secret(self):
        return self.key and self.made[1]

    @property
    def s3(self):
        self.own = self.own or self.client()
        return self.own

    def client(self, key=None, secret=None, **more):
        key, secret = key or self.key, secret or self.secret
        more = {"signature_version": "s3v4", "s3": {"addressing_style": "path"}, "retries": {"total_max_attempts": 1}, **more}
        return boto3.client("s3", endpoint_url=f"http://127.0.0.1:{self.s3_port}", aws_access_key_id=key, aws_secret_access_key=secret, region_name="us-east-1", config=Config(**more))

    def stop(self, kill=False):
        self.process.kill() if kill else self.process.terminate()
        self.process.wait(30)

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.stop()
        if not self.keep:
            shutil.rmtree(self.dir)
