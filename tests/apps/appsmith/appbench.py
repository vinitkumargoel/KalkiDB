"""usage: appbench.py <file for the results> <rounds> [<people>]   The same operations through Appsmith's web API, with the servers and limits of bench.sh. Appsmith and the clients share cores 2 and 3."""
import json, multiprocessing, os, subprocess, sys, time
HERE = os.path.dirname(os.path.abspath(__file__))
OPS = ["home", "edit", "view", "save_layout", "save_query", "publish", "export", "import_delete", "clone_delete", "members", "search", "ask_mongo", "sign_in"]


def work(port, ops, gate, out):
    from ops import Person
    p = Person(port)
    out.put("ready")
    for o, warm, secs in ops:
        gate.wait()
        a = time.time()
        times, bad = [], ""
        while time.time() < a + warm + secs:
            b = time.time()
            try:
                getattr(p, o)()
            except Exception as e:  # noqa: BLE001
                bad = str(e)[:200]
            if b > a + warm and time.time() < a + warm + secs:
                times.append(1000 * (time.time() - b))
        out.put((times, bad))


if __name__ == "__main__":
    file, rounds, people = sys.argv[1], int(sys.argv[2]), int((sys.argv + ["8"])[3])
    os.sched_setaffinity(0, {2, 3})
    sh = lambda *a: subprocess.run(a, check=True, cwd=HERE)  # noqa: E731
    for r in range(1, rounds + 1):
        for db, port in [("b-mongo", "27128"), ("b-kalki", "27129")][:: 1 if r % 2 else -1]:
            os.environ["MONGO"] = port
            sh("docker", "start", db)
            sh("./app.sh", "up", "bench-app", port, "8600", "--cpuset-cpus", "2,3")
            from api import Api
            Api(8600).first()
            plan = [(o, 0, 3) for o in OPS] + [(o, 1, 5) for o in OPS]  # Java gets faster with use: once through first
            gate, out = multiprocessing.Barrier(people), multiprocessing.Queue()
            ps = [multiprocessing.Process(target=work, args=(8600, plan, gate, out)) for _ in range(people)]
            for p in ps:
                p.start()
                out.get()
            for o, warm, secs in plan:
                got = [out.get() for _ in ps]
                t = sorted(x for g in got for x in g[0])
                if warm:
                    with open(file, "a") as f:
                        f.write(json.dumps({"db": db, "round": r, "op": o, "people": people, "per_second": len(t) / secs, "p50": t[len(t) // 2], "p99": t[int(len(t) * 0.99)], "error": next((g[1] for g in got if g[1]), "")}) + "\n")
            [p.join() for p in ps]
            sh("./app.sh", "down", "bench-app")
            sh("docker", "stop", "-t", "60", db)
