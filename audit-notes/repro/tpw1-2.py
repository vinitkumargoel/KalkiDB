"""packages/node/index.js. The argument (the server program) is not used. BSON_AT: a directory whose node_modules has bson."""
import os, subprocess, sys
here = os.path.dirname(os.path.abspath(__file__))
sys.exit(subprocess.run(["node", f"{here}/node_package.cjs", "tpw1-2", f"{here}/../.."]).returncode)
