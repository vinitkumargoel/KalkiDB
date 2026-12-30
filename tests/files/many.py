"""Very many small files: how fast they come in, what memory they take, and how long opening, listing and a start take then.
Run: python3 tests/files/many.py [how many]     20,000 unless told, a million with run.py --long. A release build tells real numbers."""
import multiprocessing, os, random, sys, time
from lab import LONG, Line, keys_of, memory, secret
from server import Server

N = int(sys.argv[1]) if len(sys.argv) > 1 else 1_000_000 if LONG else 20_000
SIZE, FOLDERS, SENDERS = 4000, 1000 if N >= 100_000 else 20, 8
name = lambda i: f"photos/{i % FOLDERS:03}/{i:07}.jpg"
BIG = random.Random(1).randbytes(1 << 20)
content = lambda i: BIG[i * 37 % 1_000_000:][:SIZE]


def send(port, who, first):
    c = Line(port, who)
    for i in range(first, N, SENDERS):
        status, _, said = c.ask("PUT", "/box/" + name(i), content(i), headers={"content-type": "image/jpeg"})
        assert status == 200, said


def typical(times, f):
    """ms that the middle one of so many calls took."""
    all = []
    for _ in range(times):
        t = time.perf_counter()
        f()
        all.append((time.perf_counter() - t) * 1000)
    return sorted(all)[times // 2]


if __name__ == "__main__":
    with Server() as s:
        s.s3.create_bucket(Bucket="box")
        who, before = secret(s), memory(s.process.pid)
        t = time.monotonic()
        with multiprocessing.Pool(SENDERS) as p:
            p.starmap(send, [(s.s3_port, who, i) for i in range(SENDERS)])
        rate, full = N / (time.monotonic() - t), memory(s.process.pid)
        line = Line(s.s3_port, who)

        def one():
            i = random.randrange(N)
            status, _, b = line.ask("GET", "/box/" + name(i))
            assert status == 200 and b == content(i), (status, i)

        def page():
            status, _, b = line.ask("GET", "/box", query={"list-type": "2", "prefix": "photos/007/"})
            assert status == 200 and b.count(b"<Key>") == min(1000, len(range(7, N, FOLDERS)))

        def folders():
            status, _, b = line.ask("GET", "/box", query={"list-type": "2", "prefix": "photos/", "delimiter": "/"})
            assert status == 200 and b.count(b"<CommonPrefixes>") == FOLDERS

        get, lists, groups = typical(500, one), typical(9, page), typical(3, folders)
        t = time.monotonic()
        assert len(keys_of(s.s3, "box")) == N
        walk = time.monotonic() - t
        starts = {}
        for how, kill in ("stop", False), ("kill", True):
            s.stop(kill)
            t = time.monotonic()
            s.start()
            starts[how] = time.monotonic() - t
            line = Line(s.s3_port, who)
            [one() for _ in range(50)]
        again = memory(s.process.pid)
        assert (full - before) * (1 << 20) / N < 1500 or N < 100_000, f"{full - before:.0f} MB for {N} files"
        print(f"ok: {N} files of 4 KB at {rate:.0f}/s; memory {before:.0f} -> {full:.0f} MB, {again:.0f} after a crash; get {get:.2f} ms, list a folder {lists:.1f} ms, list {FOLDERS} folders {groups:.1f} ms, "
              f"list all {walk:.1f} s; start after a stop {starts['stop']:.2f} s, after a kill {starts['kill']:.2f} s")
