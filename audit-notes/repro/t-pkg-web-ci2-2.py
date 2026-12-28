"""src/web/bson.js: ISODate without a zone is UTC, as in mongosh. The argument is not used."""
import os, subprocess, sys
f = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../src/web/bson.js")
js = 'const M = { exports: {} }; new Function("module", require("fs").readFileSync(process.argv[1], "utf8"))(M); console.log(M.exports.show(M.exports.parse(\'ISODate("2024-01-01T00:00:00")\')))'
out = subprocess.run(["node", "-e", js, f], capture_output=True, text=True, check=True, env={**os.environ, "TZ": "Asia/Kolkata"}).stdout.strip()
print(out); sys.exit(out != 'ISODate("2024-01-01T00:00:00.000Z")')
