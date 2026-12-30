"""The clock of the server jumps, forwards and back, by seconds to years, while files are stored in one go and in parts, replaced and deleted, and
while it is down. What was confirmed stays whole, and what nobody needs goes once the clock is right again. Linux, and a debug build, which
looks for leftovers within seconds. Run: python3 tests/files/clocks.py [seconds]"""
import datetime, os, random, re, sys, threading, time
from lab import LONG, keys_of, secret, sha, sign, skip, until
from server import Server
import http.client

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
from common.shims import shim

if not sys.platform.startswith("linux"):
    skip("it puts a library between the server and the system, which works on Linux alone")
SECONDS, SEED = float(sys.argv[1]) if len(sys.argv) > 1 else 600 if LONG else 35, random.randrange(10**6)
print("seed", SEED, flush=True)
R, MB = random.Random(SEED), 1 << 20
HOUR, DAY = 3600, 86400


class Clock:
    def __init__(self, path):
        self.path, self.ahead = path, 0

    def set(self, ahead):
        with open(self.path + ".new", "w") as f:
            f.write(str(ahead))
        os.replace(self.path + ".new", self.path)
        self.ahead = ahead


class Client:
    """Signs by the server's clock."""

    def __init__(self, s, who, clock):
        self.s, self.who, self.clock, self.c = s, who, clock, None

    def ask(self, method, path, body=b"", query=None):
        for _ in range(200):
            at = datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(seconds=self.clock.ahead)
            c = http.client.HTTPConnection("127.0.0.1", self.s.s3_port, timeout=60)
            h, address = sign(self.who, method, f"127.0.0.1:{self.s.s3_port}", path, query, at=at)
            c.request(method, address, body, h)
            r = c.getresponse()
            said = r.read()
            c.close()
            if b"RequestTimeTooSkewed" not in said:   # else the clock has just jumped
                return r.status, r.headers, said
        raise AssertionError("it never agrees on the time")

    def put(self, k, b):
        status, _, said = self.ask("PUT", f"/box/{k}", b)
        assert status == 200, (k, status, said)

    def parts(self, k, parts, r, stop):
        said = self.ask("POST", f"/box/{k}", query={"uploads": ""})[2].decode()
        u = re.search("<UploadId>(.*?)<", said)[1]
        tags = []
        for i, p in enumerate(parts, 1):
            status, h, said = self.ask("PUT", f"/box/{k}", p, {"partNumber": str(i), "uploadId": u})
            if status == 404:
                return False   # an upload that seems to be older than a week was given up
            assert status == 200, (status, said)
            tags.append(h["ETag"])
            stop.wait(r.random() * 3)
        body = "".join(f"<Part><PartNumber>{i}</PartNumber><ETag>{e}</ETag></Part>" for i, e in enumerate(tags, 1))
        status, _, said = self.ask("POST", f"/box/{k}", f"<CompleteMultipartUpload>{body}</CompleteMultipartUpload>".encode(), {"uploadId": u})
        if status == 404:
            return False
        assert status == 200 and b"<Error>" not in said, (status, said)
        return True


def leftovers(s):
    named = {p["i"]: p["n"] for c in ("objects", "parts") for d in s.db.kalkidb_files[c].find({}, {"c": 1}) for p in d["c"]}
    return s.db.admin.command("serverStatus")["files"]["bytes"] - sum(named.values())


with Server(env={"KALKIDB_FILES_HURRY": "1", "LD_PRELOAD": shim("clock")}) as s:
    if not s.db.admin.command("buildInfo")["debug"]:
        skip("it needs a debug build")
    clock = Clock(s.dir + "/ahead")
    clock.set(0)
    s.env["CLOCK"] = clock.path
    s.stop()
    s.start()
    s.s3.create_bucket(Bucket="box")
    who, sure, given_up, stored, wrong = secret(s), {}, [0], [0], []

    def load(n, stop):
        r, c = random.Random(SEED + n + int(time.time())), Client(s, who, clock)
        try:
            while not stop.is_set():
                k = f"{n}/{r.randrange(15)}"
                x = r.random()
                if x < .7:
                    b = r.randbytes(r.choice([0, 5000, 300_000, 3 * MB]))
                    c.put(k, b)
                    sure[k] = sha(b)
                elif x < .85:
                    assert c.ask("DELETE", f"/box/{k}")[0] == 204
                    sure[k] = None
                else:
                    all = [r.randbytes(5 * MB), r.randbytes(100_000)]
                    if c.parts(k, all, r, stop):
                        sure[k] = sha(b"".join(all))
                    else:
                        given_up[0] += 1
                stored[0] += 1
        except Exception as e:
            wrong.append(e)

    def check():
        c = Client(s, who, clock)
        for k, h in sure.items():
            status, _, b = c.ask("GET", f"/box/{k}")
            assert (status, sha(b)) == (200, h) if h else status == 404, f"{k}: {status}, clock {clock.ahead} s ahead"
    end, jumps = time.monotonic() + SECONDS, 0
    while time.monotonic() < end:
        stop = threading.Event()
        threads = [threading.Thread(target=load, args=(n, stop)) for n in range(4)]
        [t.start() for t in threads]
        for _ in range(R.randrange(1, 4)):
            time.sleep(R.uniform(.3, 4))
            clock.set(R.choice([0, 1, -1]) * R.choice([3, 20, 90, HOUR, 5 * HOUR, 3 * DAY, 30 * DAY, 900 * DAY]))
            jumps += 1
        time.sleep(R.uniform(0, 3))
        stop.set()
        [t.join() for t in threads]
        assert not wrong, repr(wrong[0])
        check()
        s.stop(kill=R.random() < .5)
        if R.random() < .7:   # a machine whose battery is dead wakes up in another year
            clock.set(R.choice([-5000 * DAY, -HOUR, 0, HOUR, 400 * DAY]))
            jumps += 1
        s.start()
        check()
    clock.set(0)
    for u in s.s3.list_multipart_uploads(Bucket="box").get("Uploads", []):
        s.s3.abort_multipart_upload(Bucket="box", Key=u["Key"], UploadId=u["UploadId"])
    time.sleep(1)
    check()
    assert set(keys_of(s.s3, "box")) == {k for k, h in sure.items() if h}
    left = leftovers(s)
    print(f"ok: {jumps} jumps, {stored[0]} changes, {given_up[0]} uploads in parts given up as too old, all of {sum(h is not None for h in sure.values())} files whole, {left} bytes left over")
