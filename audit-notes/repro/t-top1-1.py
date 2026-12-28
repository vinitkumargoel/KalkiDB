"""fuzz.py must not exit 0 when the server's log tells of a panic. A wrapper writes such a line. usage: t-top1-1.py <server program> [port]"""
import os, subprocess, sys, tempfile
HERE = os.path.dirname(os.path.abspath(__file__)); port = sys.argv[2] if len(sys.argv) > 2 else "31810"
d = tempfile.mkdtemp(prefix="c9-"); w = d + "/server"
open(w, "w").write(f'#!/bin/sh\necho "thread x panicked at src/made_up.rs:1:1:"\necho "made up"\nexec {os.path.abspath(sys.argv[1])} "$@"\n'); os.chmod(w, 0o755)
r = subprocess.run([sys.executable, f"{HERE}/../../tests/fuzz.py", w, port, "2", "1"], capture_output=True, text=True, timeout=50)
print(r.returncode, r.stdout[-300:], r.stderr[-300:]); sys.exit(1 if r.returncode == 0 else 0)
