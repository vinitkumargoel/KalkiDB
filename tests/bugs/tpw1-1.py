"""The hash that saved indexes are marked with changes when a data file that decides index keys changes, and not for the dashboard.

Compiles build.rs alone with rustc. The argument (the server program) is not used."""
import os, shutil, subprocess, sys, tempfile

repo = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../..")
DATA = ("types/collation.bin", "language/stem/rules.bin", "language/text/stop.txt", "language/text/bases.txt", "types/unicode.bin")
PAGES = ("doors/web/app.js", "doors/web/packed/app.js.z")
with tempfile.TemporaryDirectory() as t:
    built = subprocess.run(["rustc", "--edition", "2024", "-o", f"{t}/build", f"{repo}/build.rs"])
    if built.returncode:
        sys.exit(2)
    shutil.copytree(f"{repo}/src", f"{t}/src")

    def mark():
        out = subprocess.run([f"{t}/build"], env={**os.environ, "CARGO_MANIFEST_DIR": t, "TARGET": "x"}, capture_output=True, text=True, check=True).stdout
        return next(line for line in out.splitlines() if "KALKIDB_SOURCE" in line)

    def seen(name):
        b = open(f"{t}/src/{name}", "rb").read()
        open(f"{t}/src/{name}", "wb").write(b[:-1] + bytes([b[-1] ^ 1]))
        changed = mark() != before
        open(f"{t}/src/{name}", "wb").write(b)
        return changed

    before = mark()
    missed = [f for f in DATA if not seen(f)]
    taken = [f for f in PAGES if seen(f)]
print("the hash does not see a change of", missed, "and rebuilds indexes for", taken)
sys.exit(1 if missed or taken else 0)
