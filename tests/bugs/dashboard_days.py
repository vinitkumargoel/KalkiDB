"""The dashboard calls two days "2 days".

Runs the lines of the scripts in src/doors/web with node. The argument (the server program) is not used."""
import glob, os, shutil, subprocess, sys
if not shutil.which("node"):
    sys.exit(3)
scripts = sorted(glob.glob(os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../src/doors/web/*.js")))
js = "\n".join(l for f in scripts for l in open(f, encoding="utf8") if l.startswith(("const num ", "const many ", "const span ")))
out = subprocess.run(["node", "-e", js + ';console.log(span(200000) + ", " + many(2, "slow query"))'], capture_output=True, text=True, check=True).stdout.strip()
print(out); sys.exit(out != "2 days, 2 slow queries")
