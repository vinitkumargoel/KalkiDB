"""In the dashboard an ISODate with a time and no zone is UTC, as in the shell, and new Date() of one is local as in JavaScript.

Runs src/doors/web/bson.js with node. The argument (the server program) is not used."""
import json, os, shutil, subprocess, sys
if not shutil.which("node"):
    sys.exit(3)
f = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../src/doors/web/bson.js")
js = 'const M = { exports: {} }; new Function("module", require("fs").readFileSync(process.argv[1], "utf8"))(M); for (const t of JSON.parse(process.argv[2])) console.log(M.exports.show(M.exports.parse(t)))'
NOON = 'ISODate("2024-01-01T12:00:00.000Z")'
CASES = [('ISODate("2024-01-01T12:00:00")', NOON), ('ISODate("2024-01-01 12:00")', NOON), ('ISODate("2024-01-01T17:30:00+05:30")', NOON), ('ISODate("2024-01-01T12:00:00.000Z")', NOON),
         ('ISODate("2024-01-01")', 'ISODate("2024-01-01T00:00:00.000Z")'), ('new Date("2024-01-01T17:30:00")', NOON), ('Date("2024-01-01T17:30:00")', NOON)]
out = subprocess.run(["node", "-e", js, f, json.dumps([c for c, _ in CASES])], capture_output=True, text=True, check=True, env={**os.environ, "TZ": "Asia/Kolkata"}).stdout.split("\n")
bad = [(case, got) for (case, want), got in zip(CASES, out) if got != want]
print("wrong:", bad)
sys.exit(1 if bad else 0)
