"""Runs the tests of this folder against a server program: python3 tests/files/run.py <program> [-j N] [--long] [name ...]

Any build will do, and one with --features tiny-segments finds more. Each test is a program that ends with 0 if all is well, and with 3 if it
can't run here. Its last line says what it found. Exit 0 only when every test is ok or skipped and one is ok."""
import argparse, concurrent.futures, os, shutil, signal, subprocess, sys, tempfile, time

FOLDER = os.path.dirname(os.path.abspath(__file__))
HELP = {"run", "server", "lab", "clouds"}      # not tests
ALONE = ["many", "mix", "slowdisk", "tunnels"]   # they measure, so nothing else runs beside them, or keep other servers from a first user
RESULTS = {0: "ok", 3: "skipped"}
RUNNING = set()


def end(p):
    """Kills the program and all it has started."""
    try:
        os.killpg(p.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass


def one(name, env, seconds):
    start = time.monotonic()
    tmp = tempfile.mkdtemp(prefix="files-")   # for what a program that was killed leaves behind
    result = "FAILED"
    try:
        with tempfile.TemporaryFile() as out:
            p = subprocess.Popen([sys.executable, os.path.join(FOLDER, name + ".py")], stdin=subprocess.DEVNULL, stdout=out, stderr=out, env={**env, "TMPDIR": tmp}, start_new_session=True)
            RUNNING.add(p)
            try:
                result = RESULTS.get(p.wait(seconds), "FAILED")
            except subprocess.TimeoutExpired:
                result = "too slow"
            finally:
                end(p)
                p.wait()
                RUNNING.discard(p)
            out.seek(0)
            said = out.read().decode(errors="replace")
    finally:
        # (what a failed one leaves is worth a look)
        if result in ("ok", "skipped"):
            shutil.rmtree(tmp, ignore_errors=True)
        else:
            print(f"the files of {name} are in {tmp}", flush=True)
    return name, result, time.monotonic() - start, said


def tell(done):
    name, result, seconds, said = done
    lines = [x for x in said.splitlines() if x.strip()]
    print(f"{name}: {result} ({seconds:.0f} s) {lines[-1][:300] if lines else ''}", flush=True)
    if result not in ("ok", "skipped"):
        print("".join(f"    {x}\n" for x in lines[-40:]), end="", flush=True)
    return result


def main():
    a = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    a.add_argument("program")
    a.add_argument("-j", type=int, default=max(2, (os.cpu_count() or 2) // 2), help="tests at a time")
    a.add_argument("--long", action="store_true", help="more of everything: takes an hour, not minutes")
    a.add_argument("name", nargs="*")
    args = a.parse_intermixed_args()
    program = os.path.abspath(args.program)
    if not os.access(program, os.X_OK):
        a.error(f"no program at {args.program}")
    try:
        import boto3, pymongo, zstandard  # noqa: F401
    except ImportError:
        sys.exit("These tests need three packages: pip install boto3 pymongo zstandard")
    there = sorted(f[:-3] for f in os.listdir(FOLDER) if f.endswith(".py") and f[:-3] not in HELP)
    names = [n.removesuffix(".py") for n in args.name] or there
    if unknown := [n for n in names if n not in there]:
        a.error(f"no such test: {', '.join(unknown)}. There are {', '.join(there)}")
    from lab import kit
    if {"tools", "signatures", "forms"} & set(names):
        kit()   # here, as two at a time would get in each other's way
    env = {**os.environ, "KALKIDB": program, **({"LONG": "1"} if args.long else {})}
    seconds = 7200 if args.long else 600
    results = []
    with concurrent.futures.ThreadPoolExecutor(max(args.j, 1)) as pool:
        try:
            all = [pool.submit(one, n, env, seconds) for n in names if n not in ALONE]
            results += [tell(f.result()) for f in concurrent.futures.as_completed(all)]
            results += [tell(one(n, env, seconds)) for n in names if n in ALONE]
        except BaseException:
            pool.shutdown(wait=False, cancel_futures=True)
            for p in list(RUNNING):
                end(p)
            raise
    print(", ".join(f"{results.count(r)} {r}" for r in dict.fromkeys(results)))
    return 0 if set(results) <= {"ok", "skipped"} and "ok" in results else 1


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))
    sys.exit(main())
