"""A server with its doors for files (S3, SFTP and the dashboard) and keys for it, for the tests of this folder. No test by itself."""
from lab import *
from door_lab import bad, check, done
try:
    import boto3
    from botocore.config import Config
except ImportError:
    skip("needs: pip install boto3")


class Files:
    def __init__(self, *more, env=None, limits=None):
        self.at, self.sftp_at, self.dash = port(), port(), port()
        self.s = Server("--s3", f"127.0.0.1:{self.at}", "--sftp", f"127.0.0.1:{self.sftp_at}", "--dashboard", f"127.0.0.1:{self.dash}", "--auth", *more, start=False)
        self.s.env, self.s.limits = env or {}, limits or {}
        if not self.s.start():
            setup(f"the server did not start:\n{self.s.log()[-2000:]}")
        self.s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
        self.admin()
        self.all = self.key()
        self.s3 = self.client(self.all)

    def admin(self):
        self.a = pymongo.MongoClient("127.0.0.1", self.s.port, username="boss", password="pw", directConnection=True, serverSelectionTimeoutMS=15000).admin

    def key(self, *access):
        r = self.a.command({"manageS3Keys": "create", "label": "x", "access": list(access) or [{"bucket": None, "level": "manage"}]})
        return r["id"], r["secret"]

    def client(self, k, what="s3", token=None):
        return boto3.client(what, endpoint_url=f"http://127.0.0.1:{self.at}", aws_access_key_id=k[0], aws_secret_access_key=k[1], aws_session_token=token, region_name="us-east-1", config=Config(retries={"total_max_attempts": 1}, **({} if what == "sts" else {"s3": {"addressing_style": "path"}})))

    def sftp(self, k=None, one=None):
        """A session. `one`: the connection that it is to share."""
        import logging, paramiko
        logging.getLogger("paramiko").setLevel(logging.CRITICAL)
        if one is None:
            one = paramiko.Transport(("127.0.0.1", self.sftp_at))
            k = k or self.all
            one.connect(username=k[0], password=k[1])
        c = paramiko.SFTPClient.from_transport(one)
        c.one = one
        return c

    def memory(self):
        """What it has for itself now, in MB, without files that are in the system's cache."""
        return next(int(l.split()[1]) >> 10 for l in open(f"/proc/{self.s.p.pid}/status") if l.startswith("RssAnon"))


def code_of(f, *a, **k):
    """None, or the code of the error that S3 answers with."""
    from botocore.exceptions import BotoCoreError, ClientError
    try:
        f(*a, **k)
    except ClientError as e:
        return e.response["Error"]["Code"]
    except BotoCoreError as e:
        return type(e).__name__


def why(f, *a, **k):
    """None, or the error as text."""
    try:
        f(*a, **k)
    except Exception as e:
        return f"{type(e).__name__}: {str(e)[:200]}"
