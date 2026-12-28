"""chaos/run.py must refuse --only with a text that no test has, not report that all of nothing passed."""
import os, subprocess, sys
if len(sys.argv) < 2: sys.exit(2)
HERE = os.path.dirname(os.path.abspath(__file__))
r = subprocess.run([sys.executable, f"{HERE}/../chaos/run.py", "--server", os.path.abspath(sys.argv[1]), "--only", "nosuchtest"], capture_output=True, text=True, timeout=100)
print(r.returncode, r.stdout[-300:], r.stderr[-300:])
sys.exit(1 if r.returncode == 0 else 0 if "nosuchtest" in r.stderr else 2)
