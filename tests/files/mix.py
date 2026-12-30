"""How much uploads and downloads slow the database beside them. Run: python3 tests/files/mix.py [seconds for each part]
Fails only if the database nearly stands still. For numbers take a release build, and a machine that does nothing else."""
import multiprocessing, os, random, sys, time
import pymongo
from lab import LONG, Line, secret
from server import Server

SECONDS = float(sys.argv[1]) if len(sys.argv) > 1 else 60 if LONG else 8
DOCS, FILE = 200_000, 3 << 20


def files(port, who, n, way, until):
    """Sends or reads files of 3 MB, one after the other. Gives how many."""
    c, b, i = Line(port, who), os.urandom(FILE), 0
    while time.time() < until:
        status, _, got = c.ask("PUT", f"/box/{n}-{i % 20}", b) if way == "up" else c.ask("GET", f"/box/{n}-{i % 20}")
        assert status == 200 and (way == "up" or len(got) == FILE), (status, got[:300])
        i += 1
    return i


def database(port, seconds):
    """Reads and updates one after the other: the times of each in ms."""
    c = pymongo.MongoClient("127.0.0.1", port, username="root", password="root", directConnection=True).shop.orders
    times, until = {"read": [], "update": []}, time.time() + seconds
    while time.time() < until:
        for what, f in ("read", lambda: c.find_one({"_id": random.randrange(DOCS)})), ("update", lambda: c.update_one({"_id": random.randrange(DOCS)}, {"$inc": {"n": 1}})):
            t = time.perf_counter()
            f()
            times[what].append((time.perf_counter() - t) * 1000)
    return times


if __name__ == "__main__":
    with Server() as s, multiprocessing.Pool(4) as pool:
        s.s3.create_bucket(Bucket="box")
        s.db.shop.orders.insert_many([{"_id": i, "t": "x" * 200} for i in range(DOCS)])
        said, slow = [], {}
        for way in "alone", "up", "down":
            work = pool.starmap_async(files, [(s.s3_port, secret(s), n, way, time.time() + SECONDS + 1) for n in range(4 if way != "alone" else 0)])
            time.sleep(.5)
            times = database(s.port, SECONDS)
            moved = sum(work.get()) * FILE / 1e6 / (SECONDS + 1)
            for what, x in times.items():
                x.sort()
                slow[way, what] = x[len(x) * 99 // 100]
            said.append(f"{ {'alone': 'alone', 'up': f'beside uploads of {moved:.0f} MB/s', 'down': f'beside downloads of {moved:.0f} MB/s'}[way]}: " + ", ".join(f"{what} {x[len(x) // 2]:.2f} ms (slowest 1% {x[len(x) * 99 // 100]:.1f})" for what, x in times.items()))
        for (way, what), ms in slow.items():
            assert ms < 500, f"{what} takes {ms:.0f} ms, {way}: {said}"
        print("ok: " + "; ".join(said))
