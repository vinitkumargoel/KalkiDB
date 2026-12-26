"""Runs the same checks through MongoDB's own drivers on MongoDB 9.0.9 and on our server and compares what they print.
usage: run.py [--server <binary>] [--only go,node,...] [--show]. Prints a JSON object per check; exit code 1 if any differs. Needs root, like tests/chaos."""
import argparse, functools, json, os, platform, shutil, subprocess, sys
from concurrent.futures import ThreadPoolExecutor

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path[:0] = [f"{HERE}/../chaos", f"{HERE}/../harness"]
import cluster, mongodb  # noqa: E402

HOME = f"{mongodb.HOME}/drivers"
# where PHP's extension is, unless php.ini names it
PHP = ["-d", f"extension={os.environ['PHP_MONGODB']}"] if "PHP_MONGODB" in os.environ else []
AREA = "Large features and tools"


def build(dir_, *cmds):
    """Copies the sources to the cache and builds them there."""
    shutil.copytree(f"{HERE}/{dir_}", f"{HOME}/{dir_}", dirs_exist_ok=True)
    for c in cmds:
        subprocess.run(c, cwd=f"{HOME}/{dir_}", check=True, capture_output=True, text=True)


def node(dir_="node", *packages):
    """Node finds libraries by where the program is, so each set of versions has a directory with a copy of it."""
    os.makedirs(f"{HOME}/{dir_}", exist_ok=True)
    for f in ("node.mjs", "mongoose.mjs"):
        shutil.copy(f"{HERE}/{f}", f"{HOME}/{dir_}/{f}")
    if not os.path.isdir(f"{HOME}/{dir_}/node_modules/mongodb"):
        subprocess.run(["npm", "install", "--no-audit", "--no-fund", "--prefix", ".", *(packages or ["mongodb@7", "mongoose@9"])], cwd=f"{HOME}/{dir_}", check=True, capture_output=True, text=True)


def old_pymongo(version, python):
    """The files for the Python it was made for: without its C code it runs in later ones too."""
    if not os.path.isdir(f"{HOME}/pymongo{version}"):
        subprocess.run([sys.executable, "-m", "pip", "install", "-q", "-t", f"{HOME}/pymongo{version}", "--only-binary", ":all:", "--no-deps", "--python-version", python, "--platform", f"manylinux2014_{platform.machine()}", f"pymongo=={version}"], check=True, capture_output=True, text=True)


def gems():
    if not os.path.isdir(f"{HOME}/ruby"):
        subprocess.run(["gem", "install", "--no-document", "-i", f"{HOME}/ruby", "mongo:2.26.2"], check=True, capture_output=True, text=True)


# name: (how it is built, how it is run, extra environment)
DRIVERS = {
    "Node.js": (node, ["node", f"{HOME}/node/node.mjs"], {}),
    "mongoose": (node, ["node", f"{HOME}/node/mongoose.mjs"], {}),
    "Python asyncio": (lambda: None, [sys.executable, f"{HERE}/python_async.py"], {}),
    "Go": (lambda: build("go", ["go", "mod", "tidy"], ["go", "build", "-o", "drivers", "."]), [f"{HOME}/go/drivers"], {}),
    "Java": (lambda: build("java", ["mvn", "-q", "-B", "package"]), ["java", "-cp", f"{HOME}/java/target/classes:{HOME}/java/target/dependency/*", "Drivers"], {}),
    "Ruby": (gems, ["ruby", f"{HERE}/ruby.rb"], {"GEM_PATH": f"{HOME}/ruby"}),
    "Rust": (lambda: build("rust", ["cargo", "build", "--release"]), [f"{HOME}/rust/target/release/drivers"], {}),
    "C#": (lambda: build("csharp", ["dotnet", "build", "-c", "Release", "-o", "out"]), ["dotnet", f"{HOME}/csharp/out/drivers.dll"], {}),
    "PHP": (lambda: subprocess.run(["php", *PHP, "-r", "new MongoDB\\Driver\\Manager;"], check=True, capture_output=True, text=True), ["php", *PHP, f"{HERE}/php.php"], {}),
    "Python": (lambda: None, [sys.executable, f"{HERE}/python.py"], {}),
    # versions that applications in use still pin
    **{f"mongoose {m}": (functools.partial(node, f"node{n}", f"mongoose@{m}"), ["node", f"{HOME}/node{n}/mongoose.mjs"], {"VERSION": str(m)}) for m, n in ((5, 3), (6, 4), (7, 5), (8, 6))},
    **{f"Node.js {n}": (functools.partial(node, f"nodejs{n}", f"mongodb@{n}"), ["node", f"{HOME}/nodejs{n}/node.mjs"], {"VERSION": str(n)}) for n in (3, 4, 5, 6)},
    **{f"Python {v}": (functools.partial(old_pymongo, v, p), [sys.executable, f"{HERE}/python.py"], {"PYTHONPATH": f"{HOME}/pymongo{v}"}) for v, p in (("3.13.0", "3.11"), ("4.0.2", "3.10"), ("4.6.3", "3.12"))},
}


def answers(server, cmd, env):
    try:
        r = subprocess.run([*cmd, server.uri], capture_output=True, text=True, timeout=150, env={**os.environ, **env})
        out, err = r.stdout, r.stderr if r.returncode else ""
    except subprocess.TimeoutExpired as e:
        out, err = (e.stdout or b"").decode(), "it did not finish within 150 s"
    lines = dict(line.split(": ", 1) for line in out.splitlines() if ": " in line)
    if err:
        lines["runs to its end"] = err[-600:]
    return lines


def main():
    a = argparse.ArgumentParser(usage=__doc__)
    a.add_argument("--server", default=f"{HERE}/../../target/release/sandpiperdb")
    a.add_argument("--only", default="")
    a.add_argument("--show", action="store_true", help="also print MongoDB's answers")
    o = a.parse_args()
    mongodb.program("mongod")
    picked = {k: v for k, v in DRIVERS.items() if any(x in k.lower() for x in o.only.lower().split(","))}
    real = cluster.ReplicaSet(mongodb.ROOT, 1, net=False, name="drivers")
    try:
        ours = cluster.ReplicaSet(os.path.abspath(o.server), 1, net=False, name="drivers")
    except RuntimeError:
        ours = cluster.Alone(os.path.abspath(o.server))  # as long as it can't be a replica set

    def one(item):
        name, (make, cmd, env) = item
        try:
            make()
        except (OSError, subprocess.CalledProcessError) as e:
            return name, None, f"can't be built here: {(getattr(e, 'stderr', '') or str(e))[-500:]}"
        return name, answers(real, cmd, env), answers(ours, cmd, env)
    failed = False
    with ThreadPoolExecutor(3) as pool:
        for name, want, got in pool.map(one, picked.items()):
            say = lambda id_, status, detail="": print(json.dumps({"id": id_, "area": AREA, "feature": f"Driver: {name}", "status": status, "detail": detail}), flush=True)
            if want is None:
                say("build", "skipped", got)
                continue
            if o.show:
                print(*(f"  {name} {k}: {v[:300]}" for k, v in want.items()), sep="\n", file=sys.stderr)
            for k in {**want, **got}:
                same = want.get(k) == got.get(k) and k != "runs to its end"
                failed |= not same
                say(k, "pass" if same else "fail", "" if same else f"ours: {got.get(k, 'nothing')[:600]} | MongoDB: {want.get(k, 'nothing')[:600]}")
    sys.exit(failed)


if __name__ == "__main__":
    main()
