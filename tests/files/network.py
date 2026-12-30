"""Files on members of a replica set whose network is slow, loses packets, or is cut in the middle: what was confirmed is whole on every member
afterwards, whoever was the primary, and a member that is cut off confirms nothing. Needs root on Linux with iptables, for the cuts.
Run: python3 tests/files/network.py [cut|slow] [seconds]"""
import asyncio, os, random, sys, threading, time
from botocore.exceptions import BotoCoreError, ClientError
from lab import LONG, code_of, sha, skip, until
from server import EXE, free_port
import server

if not sys.platform.startswith("linux") or os.geteuid():
    skip("it needs root on Linux")
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "../chaos"))
import cluster  # noqa: E402

PART = next((a for a in sys.argv[1:] if not a.isdigit()), "")
SECONDS = next((int(a) for a in sys.argv[1:] if a.isdigit()), 900 if LONG else 30)
TROUBLE = (BotoCoreError, ClientError)
SEED = random.randrange(10**6)
print("seed", SEED, flush=True)
R = random.Random(SEED)
who = []


class Slow:
    """The way to a member: `trip` seconds there and back, and so many bytes a second in each direction, for all connections together."""

    def __init__(self, port, trip, rate):
        self.to, self.port, self.trip, self.rate, self.free = port, free_port(), trip, rate, [0, 0]
        self.loop = asyncio.new_event_loop()
        self.loop.run_until_complete(asyncio.start_server(self.come, "127.0.0.1", self.port))
        threading.Thread(target=self.loop.run_forever, daemon=True).start()

    async def come(self, r, w):
        try:
            there, back = await asyncio.open_connection("127.0.0.1", self.to)
        except OSError:
            return w.close()
        await asyncio.gather(self.carry(r, back, 0), self.carry(there, w, 1))

    async def carry(self, r, w, way):
        q = asyncio.Queue(16)

        async def read():
            b = b"-"
            while b:
                try:
                    b = await r.read(16 << 10)
                except OSError:
                    b = b""
                now = self.loop.time()
                self.free[way] = max(self.free[way], now) + len(b) / self.rate
                await q.put((self.free[way] + self.trip / 2, b))
                await asyncio.sleep(self.free[way] - now)
        reader = asyncio.ensure_future(read())
        try:
            while True:
                at, b = await q.get()
                await asyncio.sleep(at - self.loop.time())
                if not b:
                    break
                w.write(b)
                await w.drain()
        except OSError:
            pass
        reader.cancel()
        w.close()


def members(line=None, **more):
    """A set with the door of each member at m.s3_port. `line`: makes the way to each of them slow."""
    make = cluster.Server.__init__

    def init(self, *a, **k):
        make(self, *a, **k)
        self.s3_port = free_port()
        self.args = [*self.args, "--s3", str(self.s3_port), "--dashboard", "off"]
        if line:
            self.address = f"127.0.0.1:{Slow(self.port, *line).port}"
    cluster.Server.__init__ = init
    try:
        rs = cluster.ReplicaSet(EXE, 3, args=["--keyFile", cluster.key_file()], name=f"files{len(who)}", **more)
    finally:
        cluster.Server.__init__ = make
    r = rs.primary().client().admin.command("manageS3Keys", "create", label="test", access=[{"bucket": None, "level": "manage"}])
    who[:] = r["id"], r["secret"]
    until(lambda: not code_of(lambda: door(rs.primary()).create_bucket(Bucket="box")), 20, "a bucket")
    return rs


def door(m, **more):
    return server.Server.client(m, *who, **{"connect_timeout": 3, "read_timeout": 60, **more})


def whole(rs, seconds):
    """Waits until each member has all content."""
    rs.wait_healthy(seconds)
    return until(lambda: all("files" not in m.client().admin.command("replSetGetStatus") for m in rs.servers), seconds, "all content on all members")


def judge(rs, may):
    bad = []
    for m in rs.servers:
        s3 = door(m)
        for k, sums in may.items():
            try:
                got = sha(s3.get_object(Bucket="box", Key=k)["Body"].read())
            except ClientError as e:
                got = None if e.response["Error"]["Code"] == "NoSuchKey" else str(e)
            if got not in sums:
                bad.append(f"{k} on member {rs.servers.index(m)}: {got}, not one of {len(sums)}")
    assert not bad, bad[:5]


def cut():
    rs = members()
    may, count, stop, lock = {}, {"confirmed": 0, "refused": 0}, threading.Event(), threading.Lock()
    target = [rs.primary()]

    def load(n):
        r, i = random.Random(SEED + n), 0
        while not stop.is_set():
            i += 1
            m = target[0] if n % 2 else r.choice(rs.servers)   # some know the primary, others try anyone
            k = f"{n}/{i}" if r.random() < .5 else f"{n}/again{r.randrange(4)}"
            b = r.randbytes(r.choice([10, 5000, 70_000, 300_000, 3_000_000]))
            with lock:
                may.setdefault(k, {None}).add(sha(b))
            try:
                door(m, read_timeout=20).put_object(Bucket="box", Key=k, Body=b)
                with lock:
                    may[k] = {sha(b)}
                    count["confirmed"] += 1
            except TROUBLE as e:
                count["refused"] += 1
                if isinstance(e, ClientError):   # (it says that it has not done it, or that nobody knows)
                    assert e.response["Error"]["Code"] in ("ServiceUnavailable", "InternalError"), e
                time.sleep(.05)
    threads = [threading.Thread(target=load, args=(n,), daemon=True) for n in range(6)]
    [t.start() for t in threads]
    end, n = time.monotonic() + SECONDS, 0
    while time.monotonic() < end or n < 4:
        time.sleep(R.uniform(.5, 1.5))
        p = rs.primary()
        a, b = R.sample([s for s in rs.servers if s is not p], 2)
        kind = n % 5
        if kind == 0:     # the primary alone on one side: the others elect another
            rs.net.split([p], [a, b])
        elif kind == 1:   # it doesn't hear one, who hears it
            rs.net.drop(a, p)
        elif kind == 2:   # one is alone
            rs.net.split([a], [p, b])
        elif kind == 3:   # the others don't see each other, and one of them only half of what the primary sends
            rs.net.split([a], [b])
            rs.net.drop(p, a, .5)
        else:
            for x in rs.servers:
                for y in rs.servers:
                    if x is not y:
                        rs.net.drop(x, y, .05)
        time.sleep(R.uniform(1, 4))
        if kind == 0:
            target[0] = rs.primary(among=[a, b])
            time.sleep(R.uniform(0, 2))
        rs.heal()
        target[0] = rs.primary()
        n += 1
    stop.set()
    [t.join(60) for t in threads]
    whole(rs, 60)
    judge(rs, may)
    rs.close()
    assert count["confirmed"] > 5 * n, count
    return f"{n} cuts, {count['confirmed']} files confirmed, {count['refused']} refused, all whole on 3 members"


def slow(name, trip, rate):
    rs = members((trip, rate), settings={"electionTimeoutMillis": 10000, "heartbeatIntervalMillis": 2000, "catchUpTimeoutMillis": 5000}, net=False)
    s3, may, took = door(rs.primary()), {}, {}

    def put(k, b, n=1):
        times = []
        for i in range(n):
            t = time.monotonic()
            s3.put_object(Bucket="box", Key=f"{k}{i}", Body=b)
            times.append(time.monotonic() - t)
            may[f"{k}{i}"] = {sha(b)}
        took[k] = sorted(times)[n // 2]
    put("small", b"x" * 1000, 11)
    put("large", R.randbytes(int(rate * 8)))   # what the line carries in 8 s, for each of two members
    # what programs do with a large file: parts of 8 MB, 10 at a time
    b = R.randbytes(1 << 20) * max(int(rate * 10) >> 20, 9)
    with open(f"{cluster.ROOT}/up", "wb") as f:
        f.write(b)
    t = time.monotonic()
    s3.upload_file(f.name, "box", "parts")
    took["parts"], may["parts"] = time.monotonic() - t, {sha(b)}
    whole(rs, 120)
    judge(rs, may)
    rs.close()
    return f"{name}: small {took['small'] * 1000:.0f} ms, {rate * 8 / 1e6:.0f} MB {took['large']:.1f} s, {len(b) / 1e6:.0f} MB in parts {took['parts']:.1f} s"


said = []
if PART in ("", "cut"):
    said.append(cut())
    print("ok ", said[-1], flush=True)
if PART in ("", "slow"):
    for line in ("100 Mbit/s and 20 ms", .02, 12.5e6), ("10 Mbit/s and 80 ms", .08, 1.25e6):
        said.append(slow(*line))
        print("ok ", said[-1], flush=True)
print("ok:", "; ".join(said))
