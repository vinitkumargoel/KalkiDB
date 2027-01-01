"""Backups of a cluster say what is wrong with them: a stored file that was damaged is sent again, a shard that was left out or lost its newest changes is told of, a name in --hosts that no shard has is an error, and a list that the store cut off is not taken for all there is."""
import datetime, glob, re
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from lab import *

bad = []


def check(good, what):
    print("ok  " if good else "BUG ", what)
    if not good:
        bad.append(what)


def run(*a, **env):
    r = subprocess.run([PROGRAM, *a], capture_output=True, text=True, timeout=90, env={**os.environ, **env})
    return r.returncode, r.stdout + r.stderr


place = servers.folder()


class Saved(Cluster):
    """Each set saves its changes each second, and makes a full backup when it is asked to."""

    def _set(self, name, role):
        os.mkdir(f"{place}/{name}")
        s = self.servers[name] = Server(role, "--replSet", name, "--backupTo", f"{place}/{name}", "--backupEvery", "1", "--backupFull", "100")
        s.name = name
        initiate([s], name, **({"configsvr": True} if role == "--configsvr" else {}))
        return s


def saved(c):
    """Waits until the sets have saved what was written up to now."""
    now = time.time() + 1
    for n in ("config", "s0", "s1"):
        up = lambda: (c.servers[n].run({"serverStatus": 1})["kalkidb"]["backup"].get("savedUpTo") or 0)
        until(lambda: up() and up().replace(tzinfo=datetime.timezone.utc).timestamp() >= now, 40) or setup(f"{n} saves nothing: {c.servers[n].run({'serverStatus': 1})['kalkidb']['backup']}, now {now}")


files = lambda n, what: [f for f in glob.glob(f"{place}/{n}/{what}/**/*", recursive=True) if os.path.isfile(f)]
at = lambda *names: [x for n in names for x in ("--from", f"{place}/{n}")]

with Saved() as c:
    c.r.admin.command("enableSharding", "app", primaryShard="s0")
    c.r.app.c.insert_many([{"_id": i, "p": os.urandom(400_000)} for i in range(200)])
    saved(c)

    # a file in the archive that went bad
    def full():
        n = len(files("s0", "lines/*/full"))
        c.servers["s0"].ok({"createBackup": 1})
        until(lambda: len(files("s0", "lines/*/full")) > n, 60) or setup("no full backup")
    full()
    big = max(files("s0", "files"), key=os.path.getsize)
    good = open(big, "rb").read()
    with open(big, "r+b") as f:
        f.seek(len(good) // 2)
        f.write(bytes([good[len(good) // 2] ^ 1]))
    c.r.app.c.insert_one({"_id": "later"})
    full()
    code, said = run("restore", *at("s0"), "--dbpath", servers.folder() + "/r")
    check(code == 0, f"a full backup that is asked for sends a damaged file again, so that it can be restored: {said[-200:].strip()}")
    saved(c)

    # which moment they have in common
    code, said = run("backup", "common", *at("config", "s0", "s1"))
    moment = re.search(r"--before (\d+:\d+)", said)
    if code or not moment:
        setup(f"backup common: {said}")
    check("WARNING" not in said, "nothing is wrong with all of them")
    code, said = run("backup", "common", *at("config", "s0"))
    check("WARNING" in said and "s1" in said, f"a shard that is left out is told of: {said[-250:].strip()}")

    # the name of a set that there is not
    hosts = [x for h in ("config/127.0.0.1:1", "s0/127.0.0.1:2", "sl/127.0.0.1:3") for x in ("--hosts", h)]
    code, said = run("restore", *at("config"), "--before", moment[1], "--dbpath", servers.folder() + "/r", *hosts)
    check(code != 0 and "sl" in said, f"--hosts with a wrong name ends with {code}: {said[-250:].strip()}")
    hosts[-1] = "s1/127.0.0.1:3"
    code, said = run("restore", *at("config"), "--before", moment[1], "--dbpath", servers.folder() + "/r", *hosts)
    check(code == 0, f"and with the right one it goes: {said[-200:].strip()}")

    # the newest changes of one set are gone
    before = set(files("s1", "lines/*/changes"))
    for i in range(3):
        c.shards[1].app.x.insert_one({"_id": i})
        time.sleep(1.5)
    saved(c)
    c.servers["s1"].stop()   # (then it says up to when it has saved everything)
for f in set(files("s1", "lines/*/changes")) - before:
    os.remove(f)
code, said = run("backup", "common", *at("config", "s0", "s1"))
check("WARNING" in said and "lost" in said, f"changes that are gone are told of: {said[-300:].strip()}")


# a store that has one of these backups, and whose lists end early
class Store(BaseHTTPRequestHandler):
    def do_GET(self):
        f = f"{place}/s0/" + self.path.split("?")[0].removeprefix("/store/x/")
        self.send_response(200 if "list-type" in self.path or os.path.isfile(f) else 404)
        self.send_header("Connection", "close")
        self.end_headers()
        if "list-type" not in self.path:
            return self.wfile.write(open(f, "rb").read() if os.path.isfile(f) else b"<Error><Code>NoSuchKey</Code></Error>")
        self.wfile.write(b'<?xml version="1.0" encoding="UTF-8"?>\n<ListBucketResult><Name>store</Name><IsTruncated>false</IsTruncated><Contents><Key>x/li')
        self.close_connection = True

    def log_message(self, *_):
        pass


store = ThreadingHTTPServer(("127.0.0.1", 0), Store)
threading.Thread(target=store.serve_forever, daemon=True).start()
code, said = run("backup", "list", "--from", "s3://store/x", AWS_ENDPOINT_URL_S3=f"http://127.0.0.1:{store.server_port}", AWS_ACCESS_KEY_ID="a", AWS_SECRET_ACCESS_KEY="b", AWS_REGION="us-east-1", NO_PROXY="*", no_proxy="*")
check(code != 0 and "whole list" in said, f"a list that was cut off ends with {code}: {said[-250:].strip()}")
verdict(bool(bad), f"{len(bad)} things are not told" if bad else "what is wrong with a backup is told")
