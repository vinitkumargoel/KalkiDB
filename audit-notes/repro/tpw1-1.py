"""build.rs: a change to a data file that decides index keys has to change the hash that saved indexes are marked with.
The argument (the server program) is not used. Compiles build.rs alone with rustc."""
import os, shutil, subprocess, sys, tempfile
repo = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../..")
with tempfile.TemporaryDirectory() as t:
    subprocess.run(["rustc", "--edition", "2024", "-o", f"{t}/build", f"{repo}/build.rs"], check=True)
    shutil.copytree(f"{repo}/src", f"{t}/src")
    def hash_():
        out = subprocess.run([f"{t}/build"], env={**os.environ, "CARGO_MANIFEST_DIR": t, "TARGET": "x"}, capture_output=True, text=True, check=True).stdout
        return next(l for l in out.splitlines() if "KALKIDB_SOURCE" in l)
    before, bad = hash_(), []
    for f in ("collation.bin", "stem/rules.bin", "text/stop.txt", "text/bases.txt", "unicode.bin"):
        b = open(f"{t}/src/{f}", "rb").read()
        open(f"{t}/src/{f}", "wb").write(b[:-1] + bytes([b[-1] ^ 1]))
        if hash_() == before: bad.append(f)
        open(f"{t}/src/{f}", "wb").write(b)
print("the hash does not see a change of", bad)
sys.exit(bool(bad))
