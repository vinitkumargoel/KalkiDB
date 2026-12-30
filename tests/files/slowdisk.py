"""A disk that takes 8 ms for each flush, as a hard disk does (only the flush is slow, not reading or writing): how fast files are stored then, one
after the other and by many at once, whose files go to the disk together. Linux only. Run: python3 tests/files/slowdisk.py"""
import multiprocessing, os, sys, time
from lab import Line, secret, skip
from server import Server

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
from common.shims import shim

if not sys.platform.startswith("linux"):
    skip("it puts a library between the server and the system, which works on Linux alone")
SECONDS, BODY = 4, os.urandom(10_000)


def send(port, who, n, gate):
    c, took = Line(port, who), []
    c.ask("GET", "/box/none")
    gate.wait()
    end = time.monotonic() + SECONDS
    while time.monotonic() < end:
        t = time.monotonic()
        status, _, said = c.ask("PUT", f"/box/{n}/{len(took)}", BODY)
        assert status == 200, said
        took.append(time.monotonic() - t)
    return took


if __name__ == "__main__":
    with Server(env={"LD_PRELOAD": shim("powercut"), "SLOWFLUSH": "8000"}) as s, multiprocessing.Manager() as m:
        s.s3.create_bucket(Bucket="box")
        rates, said = {}, []
        for clients in (1, 8, 64):
            gate = m.Barrier(clients)
            with multiprocessing.Pool(clients) as p:
                all = sorted(t for one in p.starmap(send, [(s.s3_port, secret(s), n, gate) for n in range(clients)]) for t in one)
            rates[clients] = len(all) / SECONDS
            said.append(f"{clients} at a time {rates[clients]:.0f}/s, typically {all[len(all) // 2] * 1000:.0f} ms, the slowest 1% {all[len(all) * 99 // 100] * 1000:.0f} ms")
        big = os.urandom(1 << 20) * 200
        t = time.monotonic()
        s.s3.put_object(Bucket="box", Key="big", Body=big)
        said.append(f"200 MB in one file at {200 / (time.monotonic() - t):.0f} MB/s")
    assert rates[1] > 10 and rates[64] > 6 * rates[1], rates
    print("ok: files of 10 KB, " + "; ".join(said))
