#!/usr/bin/env python3
"""Runs the checks that every change has to pass, several at a time, and prints a table for the pull request.

    python3 tests/run.py                       all of them
    python3 tests/run.py --only bugs,sweep     some of them; --skip leaves some out, --list shows what there is
    python3 tests/run.py --base origin/main    also builds that version, and compares answers and speed with it (Linux on x86-64)

Builds what they need itself. Needs cargo, cc, node and `pip install pymongo boto3 zstandard`; what this system can't run is skipped and said so.
What each check printed is in target/checks/logs. Exits with 0 only if nothing failed."""
import argparse, concurrent.futures, dataclasses, os, platform, random, re, shutil, signal, socket, subprocess, sys, threading, time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
WORK = f"{ROOT}/target/checks"   # programs under test are copied to here, because the next build replaces them in target/debug
LOGS, FILES = f"{WORK}/logs", f"{WORK}/files"
LINUX = sys.platform == "linux"
CORES = os.cpu_count() or 1
RUNNING = set()


@dataclasses.dataclass
class Build:
    """Programs that checks need. `makes`: file in target/ -> its name in target/checks."""
    commands: list
    makes: dict = dataclasses.field(default_factory=dict)
    env: dict = dataclasses.field(default_factory=dict)
    folder: str = ROOT


@dataclasses.dataclass
class Check:
    what: str
    commands: list                    # one after the other, until one fails; {port} is the first of 100 free ones
    builds: list = dataclasses.field(default_factory=list)
    said: str = ""                    # what to show in the table: all matches of this, or the last line
    share: float = 1                  # of all cores that it keeps busy; the checks that run together never add up to more than 1
    env: dict = dataclasses.field(default_factory=dict)
    folder: str = ROOT
    linux: bool = False               # needs LD_PRELOAD or a library that is only made for Linux
    minutes: int = 30


PYTHON = sys.executable
CARGO_TEST = ["cargo", "test", "--locked", "--workspace"]
LIBRARY_TEST = ["cargo", "test", "--locked", "-p", "kalkidb-library", "--lib"]   # what only the library has; its other tests are the server's

BUILDS = {
    "tiny": Build([["cargo", "build", "--locked", "--features", "tiny-segments"]], {"debug/kalkidb": "tiny"}),
    "plain": Build([["cargo", "build", "--locked"]], {"debug/kalkidb": "plain"}),
    "library": Build([["cargo", "build", "--locked", "-p", "kalkidb-library"]], {"debug/libkalkidb.so": "libkalkidb.so", "debug/libkalkidb.a": "libkalkidb.a"}),
    "tests": Build([[*CARGO_TEST, "--no-run"], [*LIBRARY_TEST, "--no-run"]]),
    "release": Build([["cargo", "build", "--locked", "--release"]], {"release/kalkidb": "release"}),
    # the version to compare with, in a checkout of its own whose target folder stays for the next time
    "base": Build([["cargo", "build", "--locked", "--release"]], {"base-target/release/kalkidb": "base"}, {"CARGO_TARGET_DIR": f"{ROOT}/target/base-target"}, f"{WORK}/base-source"),
}

CHECKS = {
    "sweep": Check("every system call fails in turn", [[PYTHON, "tests/disk/sweep.py", f"{WORK}/tiny", "{port}"]],
                   ["tiny"], r"^\w+: (?:OK|\d+ WRONG), \d+ failures", share=.25, linux=True),
    "unit": Check("unit tests and the Rust package", [CARGO_TEST, [*LIBRARY_TEST, "parameters_can"]],
                  ["tests"], r"(\d+) passed", share=.5),
    "embed": Check("the library and the Rust engine compile", [["cargo", "check", "--locked", "-p", "kalkidb-library", "-p", "kalkidb-engine"]], ["tests"], share=.5),
    "bugs": Check("bugs that were fixed", [[PYTHON, "tests/bugs/run.py", f"{WORK}/tiny", "-j", str(max(2, CORES * 3 // 4))]], ["tiny"], share=.5),
    "disk": Check("random failing calls and damaged files", [[PYTHON, "tests/disk/disk.py", f"{WORK}/tiny", "{port}", "fail", "damage"]],
                  ["tiny"], r"^(?:fail|damage): .*", share=.25, linux=True),
    "crash": Check("a minute of kills and power cuts", [[PYTHON, "tests/disk/crash.py", f"{WORK}/tiny", "{port}", "60"]],
                   ["tiny"], share=.5, linux=True),
    "files": Check("files through S3's protocol", [[PYTHON, "tests/files/run.py", f"{WORK}/tiny", "-j", str(max(2, CORES // 2))]], ["tiny"], r"^\d+ (?:ok|skipped|FAILED|too slow)\b.*", share=.5, minutes=60),
    "kept": Check("data of older versions", [[PYTHON, "tests/disk/upgrade.py", "--kept", f"{WORK}/plain", "{port}"]], ["plain"], share=.25),
    "node": Check("the Node.js package", [["npm", "install", "--no-audit", "--no-fund", "--no-package-lock"], ["npm", "run", "build"], ["npm", "test"]],
                  ["library"], r"^\S* ?((?:pass|fail) \d+)$", share=.5, env={"KALKIDB_LIBRARY": f"{WORK}/libkalkidb.a"}, folder=f"{ROOT}/packages/node", linux=True),
    # (one after the other: the second uses the first where it is)
    "client": Check("the Node.js client, and Mongoose with it", [["npm", "install", "--no-audit", "--no-fund", "--no-package-lock"], ["npm", "test"],
                    ["npm", "install", "--prefix", "../mongoose", "--no-audit", "--no-fund", "--no-package-lock", "--no-save", f"{ROOT}/packages/client"], ["npm", "test", "--prefix", "../mongoose"]],
                    ["plain"], r"^\S* ?((?:pass|fail) \d+)$", share=.5, env={"KALKIDB_BINARY": f"{WORK}/plain"}, folder=f"{ROOT}/packages/client"),
    "http": Check("the Node.js client for HTTP", [["npm", "install", "--no-audit", "--no-fund", "--no-package-lock"], ["npm", "test"]],
                  ["plain"], r"^\S* ?((?:pass|fail) \d+)$", share=.5, env={"KALKIDB_BINARY": f"{WORK}/plain"}, folder=f"{ROOT}/packages/http"),
    "python": Check("the Python package", [[PYTHON, "-m", "unittest", "discover", "packages/python/tests"]],
                    ["library"], r"^(?:Ran \d+ tests|FAILED.*)", share=.5, env={"KALKIDB_LIBRARY": f"{WORK}/libkalkidb.so"}, linux=True),
}
# only with --base: they take longer, and need MongoDB, which the harness downloads
COMPARED = {
    "harness": Check("answers compared with MongoDB's, and with the base", [
        [PYTHON, "tests/harness/run.py", "--binary", f"{WORK}/base", "--json", f"{WORK}/base.json"],
        [PYTHON, "tests/harness/run.py", "--binary", f"{WORK}/release", "--against", f"{WORK}/base.json"]],
        ["release", "base"], r"^(?:Against the earlier run: .*|OUR SERVER CRASHED.*)", linux=True, minutes=60),
    "cases": Check("211,000 more answers", [
        [PYTHON, "tests/answers/run_cases.py", "--binary", f"{WORK}/base", "--json", f"{WORK}/base-cases.json"],
        [PYTHON, "tests/answers/run_cases.py", "--binary", f"{WORK}/release", "--against", f"{WORK}/base-cases.json"]],
        ["release", "base"], r"^\d+ cases, .*", linux=True),
    "speed": Check("speed and memory against the base", [[PYTHON, "tests/harness/speed.py", f"{WORK}/base", f"{WORK}/release"]],
                   ["release", "base"], r"^\d+ worse.*", linux=True),
}


def kill(p):
    """The program and all it has started."""
    try:
        os.killpg(p.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass


def interrupt(programs):
    """Ctrl-C for all of them, so that they can remove their files, some of which are in memory (/dev/shm)."""
    for p in programs:
        try:
            os.killpg(p.pid, signal.SIGINT)
        except ProcessLookupError:
            pass
    end = time.monotonic() + 15
    for p in programs:
        try:
            p.wait(max(.1, end - time.monotonic()))
        except subprocess.TimeoutExpired:
            pass
        kill(p)


def free_ports(n=100):
    """The first of n ports in a row that nobody uses. Below those that systems give to clients."""
    while True:
        first = random.randrange(10000, 32000 - n)
        try:
            for p in range(first, first + n):
                with socket.socket() as s:
                    s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
                    s.bind(("127.0.0.1", p))
            return first
        except OSError:
            pass


def execute(commands, log, folder, env, seconds):
    """Runs them until one fails. Gives None, or what went wrong."""
    end = time.monotonic() + seconds
    with open(log, "w") as out:
        for c in commands:
            print("$", *c, file=out, flush=True)
            try:
                p = subprocess.Popen(c, cwd=folder, env={**os.environ, **env}, stdin=subprocess.DEVNULL, stdout=out, stderr=out, start_new_session=True)
            except OSError as e:
                return f"{c[0]}: {e.strerror}"
            RUNNING.add(p)
            try:
                code = p.wait(max(1, end - time.monotonic()))
            except subprocess.TimeoutExpired:
                interrupt([p])
                return f"did not end within {seconds // 60} minutes"
            finally:
                kill(p)
                p.wait()
                RUNNING.discard(p)
            if code:
                return f"exit code {code}"
    return None


def read(log):
    with open(log, errors="replace") as f:
        return f.read()


def build(name):
    """Gives None, or what went wrong."""
    b = BUILDS[name]
    wrong = execute(b.commands, f"{LOGS}/build-{name}.log", b.folder, b.env, 3600)
    if wrong:
        return wrong
    for made, to in b.makes.items():
        shutil.copy2(f"{ROOT}/target/{made}", f"{WORK}/{to}.new")
        os.replace(f"{WORK}/{to}.new", f"{WORK}/{to}")   # one that still runs can't be written to
    return None


def summary(check, text):
    """The part of its output that belongs into the table."""
    if check.said:
        found = re.findall(check.said, text, re.M)
        if all(x.isdigit() for x in found):   # counts of several programs
            return f"{sum(map(int, found))} passed"
        return "; ".join(found)
    lines = [x for x in text.splitlines() if x.strip()]
    return lines[-1].strip() if lines else ""


class Shares:
    """Who may use the cores. A check waits until its share is free, so that none is slowed down so much that it fails."""

    def __init__(self):
        self.used, self.over, self.changed = 0, False, threading.Condition()

    def take(self, share):
        with self.changed:
            self.changed.wait_for(lambda: self.over or self.used + share <= 1)
            if self.over:
                raise concurrent.futures.CancelledError()
            self.used += share

    def give(self, share):
        with self.changed:
            self.used -= share
            self.changed.notify_all()

    def end(self):
        """Nobody gets any from now on."""
        with self.changed:
            self.over = True
            self.changed.notify_all()


def run(name, check, shares):
    """Gives (what went wrong or None, seconds, what it said)."""
    shares.take(check.share)
    try:
        files, log, start = f"{FILES}/{name}", f"{LOGS}/{name}.log", time.monotonic()
        os.makedirs(files)
        port = str(free_ports())
        commands = [[a.replace("{port}", port) for a in c] for c in check.commands]
        wrong = execute(commands, log, check.folder, {**check.env, "TMPDIR": files}, check.minutes * 60)
        if not wrong:   # else they stay, to look into
            shutil.rmtree(files, ignore_errors=True)
        return wrong, time.monotonic() - start, summary(check, read(log))
    finally:
        shares.give(check.share)


def git(*a):
    return subprocess.run(["git", *a], cwd=ROOT, capture_output=True, text=True, check=True).stdout.strip()


def checkout(version):
    """The source of the version to compare with, in a worktree."""
    commit = git("rev-parse", "--verify", version + "^{commit}")
    folder = BUILDS["base"].folder
    if os.path.exists(folder):
        subprocess.run(["git", "checkout", "-q", "--detach", commit], cwd=folder, check=True)
    else:
        git("worktree", "prune")
        git("worktree", "add", "--detach", folder, commit)


def arguments():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--only", metavar="NAMES", help="only these checks, with commas between them")
    p.add_argument("--skip", metavar="NAMES", default="", help="all but these")
    p.add_argument("--base", metavar="VERSION", help="also compare with this version, a branch or commit")
    p.add_argument("--list", action="store_true", help="show the checks and end")
    a = p.parse_args()
    there = {**CHECKS, **COMPARED}
    if a.list:
        for name, c in there.items():
            print(f"{name:8} {c.what}" + (" (with --base)" if name in COMPARED else ""))
        sys.exit()
    only, skip = ([x for x in (names or "").split(",") if x] for names in (a.only, a.skip))
    if unknown := [x for x in only + skip if x not in there]:
        p.error(f"no such check: {', '.join(unknown)}. There are {', '.join(there)}")
    if not a.base and (needs := [x for x in only if x in COMPARED]):
        p.error(f"{', '.join(needs)}: give the version to compare with, such as --base origin/main")
    chosen = only or [*CHECKS, *(COMPARED if a.base else [])]
    return a, {n: there[n] for n in chosen if n not in skip}


def table(chosen, results):
    changed = " with changes that are not committed" if git("status", "--porcelain", "--untracked-files=no") else ""
    print(f"\nChecks of `{git('rev-parse', '--short', 'HEAD')}`{changed}, {platform.system()} {platform.machine()}, {CORES} cores:\n")
    print("| Check | Result | Seconds | It said |\n| --- | --- | ---: | --- |")
    for name, c in chosen.items():
        result, secs, said = results[name]
        print(f"| `{name}`: {c.what} | {result} | {secs:.0f} | {said[:300].replace('|', '/')} |")


def main():
    args, chosen = arguments()
    if any(PYTHON in c for check in chosen.values() for c in check.commands):
        try:
            import pymongo  # noqa: F401
        except ImportError:
            sys.exit("The tests need pymongo: pip install pymongo")
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))
    signal.signal(signal.SIGINT, signal.default_int_handler)   # a shell's background jobs ignore it, and so would all that they start
    for d in (LOGS, FILES):
        shutil.rmtree(d, ignore_errors=True)
        os.makedirs(d)
    if args.base:
        checkout(args.base)
    results = {n: ("skipped", 0, "only runs on Linux") for n, c in chosen.items() if c.linux and not LINUX}
    left = {n: c for n, c in chosen.items() if n not in results}
    shares, broken = Shares(), {}
    with concurrent.futures.ThreadPoolExecutor(len(CHECKS) + len(COMPARED)) as pool:
        try:
            # one after the other: cargo uses all cores for each
            for b in [b for b in BUILDS if any(b in c.builds for c in left.values())]:
                start = time.monotonic()
                broken[b] = build(b)
                print(f"build {b}: {broken[b] or 'ok'} ({time.monotonic() - start:.0f} s)", flush=True)
            for n, c in left.items():
                if bad := [b for b in c.builds if broken[b]]:
                    results[n] = "not run", 0, f"see {LOGS}/build-{bad[0]}.log"
            waiting = {pool.submit(run, n, c, shares): n for n, c in left.items() if n not in results}
            for f in concurrent.futures.as_completed(waiting):
                n = waiting[f]
                wrong, secs, said = f.result()
                results[n] = "FAILED" if wrong else "ok", secs, "; ".join(x for x in (wrong, said) if x)
                print(f"{n}: {results[n][0]} ({secs:.0f} s) {results[n][2][:200]}", flush=True)
                if wrong:
                    print("".join(f"    {line}\n" for line in read(f"{LOGS}/{n}.log").splitlines()[-30:]), end="")
                    print(f"  all of it: {LOGS}/{n}.log, its files: {FILES}/{n}\n  again: python3 tests/run.py --only {n}", flush=True)
        except BaseException:
            shares.end()
            interrupt(list(RUNNING))
            raise
    table(chosen, results)
    return int(any(r[0] in ("FAILED", "not run") for r in results.values()))


if __name__ == "__main__":
    sys.exit(main())
