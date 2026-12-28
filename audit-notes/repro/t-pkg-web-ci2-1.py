"""src/web/app.js: two days are "2 days". The argument is not used."""
import os, subprocess, sys
app = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../src/web/app.js")
js = "\n".join(l for l in open(app, encoding="utf8") if l.startswith(("const num ", "const many ", "const span ")))
out = subprocess.run(["node", "-e", js + ';console.log(span(200000) + ", " + many(2, "slow query"))'], capture_output=True, text=True, check=True).stdout.strip()
print(out); sys.exit(out != "2 days, 2 slow queries")
