"""Runs the programs of this folder against a server program: python3 tests/bugs/run.py <program> [-j N] [name ...]

Meant for the debug build with --features tiny-segments. Exit 0 only when every program is ok or skipped and one is ok."""
import argparse, concurrent.futures, os, shutil, signal, subprocess, sys, tempfile, time

FOLDER = os.path.dirname(os.path.abspath(__file__))
SECONDS = 300
RESULTS = {0: "ok", 1: "BUG", 2: "could not test", 3: "skipped"}
RUNNING = set()


def end(p):
    """Kills the program and all it has started."""
    try:
        os.killpg(p.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass


def one(program, name):
    start = time.time()
    tmp = tempfile.mkdtemp(prefix="bug-")   # for what a program that was killed leaves behind
    try:
        with tempfile.TemporaryFile() as out:
            p = subprocess.Popen([sys.executable, os.path.join(FOLDER, name + ".py"), program], stdin=subprocess.DEVNULL, stdout=out, stderr=out, env={**os.environ, "TMPDIR": tmp}, start_new_session=True)
            RUNNING.add(p)
            try:
                result = RESULTS.get(p.wait(SECONDS), "could not test")
            except subprocess.TimeoutExpired:
                result = "too slow"
            finally:
                end(p)
                p.wait()
                RUNNING.discard(p)
            out.seek(0)
            said = out.read().decode(errors="replace")
    finally:
        shutil.rmtree(tmp, ignore_errors=True)
    return name, result, time.time() - start, said


def main():
    args = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    args.add_argument("program")
    args.add_argument("-j", type=int, default=2, help="programs at a time")
    args.add_argument("name", nargs="*")
    a = args.parse_intermixed_args()
    program = os.path.abspath(a.program)
    if not os.access(program, os.X_OK):
        args.error(f"no program at {a.program}")
    there = sorted(f[:-3] for f in os.listdir(FOLDER) if f.endswith(".py") and f not in ("lab.py", "guarded.py", "bucket_lab.py", "door_lab.py", "tls_kit.py", "s3_lab.py", "set_lab.py", "relay_lab.py", "run.py"))
    names = [n.removesuffix(".py") for n in a.name]
    if unknown := [n for n in names if n not in there]:
        args.error(f"no such program: {', '.join(unknown)}")
    names = names or there
    if not names:
        print(f"no programs in {FOLDER}")
        sys.exit(1)
    counts = {}
    with concurrent.futures.ThreadPoolExecutor(max(a.j, 1)) as pool:
        all = [pool.submit(one, program, n) for n in names]
        try:
            for f in concurrent.futures.as_completed(all):
                name, result, secs, said = f.result()
                counts[result] = counts.get(result, 0) + 1
                print(f"{name}: {result} ({secs:.1f} s)", flush=True)
                if result not in ("ok", "skipped"):
                    print("".join(f"    {line}\n" for line in said.splitlines()[-30:]), end="", flush=True)
        except KeyboardInterrupt:
            for f in all:
                f.cancel()
            for p in list(RUNNING):
                end(p)
            raise
    print(", ".join(f"{n} {result}" for result, n in counts.items()))
    sys.exit(0 if set(counts) <= {"ok", "skipped"} and counts.get("ok") else 1)


if __name__ == "__main__":
    main()
