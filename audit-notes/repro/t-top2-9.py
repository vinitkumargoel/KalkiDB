"""limits.py must refuse the name of a section that it does not have. usage: t-top2-9.py <server program>"""
import os, subprocess, sys
HERE = os.path.dirname(os.path.abspath(__file__))
r = subprocess.run([sys.executable, f"{HERE}/../../tests/limits.py", sys.argv[1], "31814", "nosuchsection"], capture_output=True, text=True, timeout=50)
print(r.returncode, r.stdout[-300:], r.stderr[-300:]); sys.exit(1 if r.returncode == 0 else 0)
