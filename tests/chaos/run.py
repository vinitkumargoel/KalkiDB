"""Kills, cuts, fills and splits, with many clients at work, and then proves that nothing was lost, doubled or half done.
usage: run.py [--server <binary>] [--only <text>] [--seed n] [--seconds n] [--jobs n] [--list]
--server takes our binary (default target/release/kalkidb), or "mongodb": the real one that the comparison harness
downloads must pass every test, which is how the tests themselves are tested. Prints one JSON object per test; exit code 1 if any failed.
Needs root on Linux with iptables, ext4 and loop devices. KEEP=1 keeps the servers' files and logs."""
import argparse, importlib, json, multiprocessing, os, signal, subprocess, sys, time, traceback
from concurrent.futures import ThreadPoolExecutor


# where the tests are, which tests.TESTS gets when they are imported
FILES = ("tests", "catchup", "waiting", "members", "healing", "keyfile", "archive", "backup", "restore", "transactions", "shards", "routers", "shardplans", "shardwrites", "reshard", "together")


class TooSlow(BaseException):
    """Not an Exception, so that no test catches it on the way."""


def too_slow(*_):
    raise TooSlow


def limit(seconds):
    """How long a test may take. The parent kills it later than this, which leaves servers, mounts and iptables chains behind."""
    return seconds * 8 + 240


def main():
    here = os.path.dirname(os.path.abspath(__file__))
    a = argparse.ArgumentParser(usage=__doc__)
    a.add_argument("--server", default=f"{here}/../../target/release/kalkidb")
    a.add_argument("--only", default="")
    a.add_argument("--seed", type=int, default=1)
    a.add_argument("--seconds", type=float, default=15, help="how long the load runs in a test")
    a.add_argument("--jobs", type=int, default=2)
    a.add_argument("--list", action="store_true")
    a.add_argument("--one", help=argparse.SUPPRESS)
    o = a.parse_args()
    if o.server == "mongodb":
        sys.path.append(f"{here}/../harness")
        import mongodb
        mongodb.program("mongod")
        o.server = mongodb.ROOT

    for f in FILES:
        importlib.import_module(f)

    if o.one:  # a process of its own for each test
        import cluster, history, load, tests
        history.self_test()
        name, area, feature, f = next(t for t in tests.TESTS if t[0] == o.one)
        cx, t0 = tests.Cx(o.server, o.seed, o.seconds), time.time()
        try:
            signal.signal(signal.SIGALRM, too_slow)
            signal.alarm(int(limit(o.seconds)))
            bad = f(cx)
            signal.alarm(0)
            broken = [f"{s.name} stopped by itself: {s.tail(500)}" for r in cx.open for s in r.servers if not s.up]
            bad = bad + broken
        except TooSlow:
            bad = [f"the test did not finish in {limit(o.seconds):g} s", traceback.format_exc()[-500:]]
        except Exception as e:
            signal.alarm(0)
            bad = [f"{type(e).__name__}: {str(e)[:1200]}", traceback.format_exc()[-500:]]
        gone, bad = [b for b in bad if b.startswith(load.OLD)], [b for b in bad if not b.startswith(load.OLD)]
        for b in gone:
            print(json.dumps({"id": f"{name}: old snapshots", "area": area, "feature": "Snapshot reads", "status": "fail", "detail": b, "seed": o.seed}), flush=True)
        print(json.dumps({"id": name, "area": area, "feature": feature, "status": "fail" if bad else "pass", "detail": "\n".join(bad) or "; ".join(cx.note), "seed": o.seed, "seconds": round(time.time() - t0, 1)}), flush=True)
        try:
            cx.close()
        finally:
            for p in multiprocessing.active_children():
                p.kill()  # clients of a test that failed halfway: they would keep our output open
            cluster.clean()
            os._exit(bool(bad or gone))

    import tests
    picked = [t for t in tests.TESTS if any(x in t[0] for x in o.only.split(","))]
    if o.list:
        for name, _, feature, f in picked:
            print(f"{name:42} {feature}: {(f.__doc__ or '').split(chr(10))[0]}")
        sys.exit()
    if unknown := [x for x in o.only.split(",") if not any(x in t[0] for t in tests.TESTS)]:
        sys.exit(f"no test has {' or '.join(map(repr, unknown))} in its name; --list shows them")
    if os.geteuid():
        for name, area, feature, _ in picked:
            print(json.dumps({"id": name, "area": area, "feature": feature, "status": "skipped", "detail": "needs root"}))
        sys.exit()


    def one(t):
        try:
            r = subprocess.run([sys.executable, __file__, "--one", t[0], "--server", os.path.abspath(o.server), "--seed", str(o.seed), "--seconds", str(o.seconds)], capture_output=True, text=True, timeout=limit(o.seconds) + 90)   # time to clean up
            line = "\n".join(x for x in r.stdout.strip().split("\n") if x.startswith("{"))
            ok = all(json.loads(x)["status"] == "pass" for x in line.split("\n"))
        except (subprocess.TimeoutExpired, ValueError) as e:
            line = json.dumps({"id": t[0], "area": t[1], "feature": t[2], "status": "fail", "detail": f"the test did not finish: {str(e)[:300]} {'' if isinstance(e, subprocess.TimeoutExpired) else r.stderr[-600:]}", "seed": o.seed})
            ok = False
        print(line, flush=True)
        return ok


    with ThreadPoolExecutor(o.jobs) as pool:
        ok = list(pool.map(one, picked))
    print(f"{sum(ok)} of {len(ok)} passed", file=sys.stderr)
    sys.exit(not all(ok))


if __name__ == "__main__":  # clients are processes that import this file again
    main()
