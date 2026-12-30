"""Files as large as they may be: 5 GB in one request, more than that in parts, read from any place, copied, and still whole after a kill.
Without --long they are a hundredth of that. Needs 20 GB of disk with it. Run: LONG=1 python3 tests/files/large.py"""
import hashlib, os, random, socket, time
import boto3.s3.transfer
from lab import LONG, code_of, memory, refused
from server import Server

MOST = 5 << 30
SIZE = MOST if LONG else 50 << 20
MB = 1 << 20
WORDS = os.urandom(MB)
said = []


class Made:
    """A file of `size` bytes that is on no disk: each MB of it is another one. Reads like a file, and gives any piece."""

    def __init__(self, size, seed):
        self.size, self.seed, self.at = size, seed, 0

    def piece(self, a, b):
        out = []
        while a < min(b, self.size):
            n, off = divmod(a, MB)
            whole = b"%016d%016d" % (self.seed, n) + WORDS[32:]
            out.append(whole[off:off + min(b, self.size) - a])
            a += len(out[-1])
        return b"".join(out)

    def read(self, n=-1):
        b = self.piece(self.at, self.size if n is None or n < 0 else self.at + n)
        self.at += len(b)
        return b

    def seek(self, to, whence=0):
        self.at = to + (0, self.at, self.size)[whence]
        return self.at

    def tell(self):
        return self.at


def same(s, key, made):
    """The whole file, and pieces around the places where numbers of 32 bits end and where a volume may."""
    h, g = hashlib.sha256(), hashlib.sha256()
    body = s.s3.get_object(Bucket="large", Key=key)["Body"]
    for i in range(0, made.size, 8 * MB):
        h.update(body.read(8 * MB))
        g.update(made.piece(i, i + 8 * MB))
    assert h.digest() == g.digest() and not body.read(1), key
    places = [0, 1 << 31, 1 << 32, 256 * MB, made.size, *(random.randrange(made.size) for _ in range(20))]
    for p in places:
        a = max(0, p - random.randrange(3 * MB))
        b = min(made.size, p + random.randrange(1, 3 * MB))
        if a < b:
            r = s.s3.get_object(Bucket="large", Key=key, Range=f"bytes={a}-{b - 1}")
            assert r["ContentRange"] == f"bytes {a}-{b - 1}/{made.size}" and r["Body"].read() == made.piece(a, b), (key, a, b)


def timed(what, size, f):
    t = time.monotonic()
    r = f()
    said.append(f"{what} at {size / (time.monotonic() - t) / 1e6:.0f} MB/s")
    print("ok ", said[-1], flush=True)
    return r


with Server() as s:
    s.s3.create_bucket(Bucket="large")
    slow = s.client(read_timeout=600)
    one, more = Made(SIZE, 1), Made(SIZE + SIZE // 5 + 1, 2)
    before = memory(s.process.pid)
    timed(f"{SIZE / 1e9:.2f} GB in one request", SIZE, lambda: slow.put_object(Bucket="large", Key="one", Body=one, ContentLength=SIZE))
    # one byte more than may be is refused before it comes
    path = slow.generate_presigned_url("put_object", Params={"Bucket": "large", "Key": "too large"}).split(str(s.s3_port), 1)[1]
    with socket.create_connection(("127.0.0.1", s.s3_port), 20) as c:
        c.sendall(f"PUT {path} HTTP/1.1\r\nHost: 127.0.0.1:{s.s3_port}\r\nContent-Length: {MOST + 1}\r\n\r\n".encode())
        assert b"EntityTooLarge" in (got := c.recv(9999) + c.recv(9999)), got
    config = boto3.s3.transfer.TransferConfig(multipart_chunksize=64 * MB, max_concurrency=4)
    timed(f"{more.size / 1e9:.2f} GB in parts", more.size, lambda: slow.upload_fileobj(more, "large", "more", Config=config))
    grown = memory(s.process.pid) - before
    assert grown < 200, f"{grown:.0f} MB more memory"
    timed("read whole", SIZE, lambda: same(s, "one", one))
    same(s, "more", more)
    t = time.monotonic()
    slow.copy_object(Bucket="large", Key="copy", CopySource="large/one")
    said.append(f"copied in {time.monotonic() - t:.1f} s")
    if LONG:
        refused(lambda: slow.copy_object(Bucket="large", Key="no", CopySource="large/more"), "InvalidRequest", "EntityTooLarge")
    s.stop(kill=True)
    s.start()
    same(s, "copy", one)
    same(s, "more", more)
    assert s.s3.head_object(Bucket="large", Key="more")["ContentLength"] == more.size
    assert code_of(lambda: s.s3.head_object(Bucket="large", Key="too large")) == "404"
    print(f"ok: {'; '.join(said)}; {max(grown, 0):.0f} MB more memory; all whole after a kill")
