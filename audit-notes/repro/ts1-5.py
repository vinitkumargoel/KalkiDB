"""chaos/run.py must refuse --only with a text that no test has. usage: ts1-5.py <server program>"""
import os, subprocess, sys
HERE = os.path.dirname(os.path.abspath(__file__))
r = subprocess.run([sys.executable, f"{HERE}/../../tests/chaos/run.py", "--server", sys.argv[1], "--only", "nosuchtest"], capture_output=True, text=True, timeout=50)
print(r.returncode, r.stdout[-300:], r.stderr[-300:]); sys.exit(1 if r.returncode == 0 else 0)
