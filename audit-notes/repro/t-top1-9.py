"""crash.py must notice a server that dies by itself. A wrapper lets each one die of SIGSEGV soon after its start, whether or not the test was
about to kill it. usage: t-top1-9.py <server program> [port]; POWERSO: powercut.so, see tests/powercut.c"""
import os, subprocess, sys, tempfile
HERE = os.path.dirname(os.path.abspath(__file__)); port = sys.argv[2] if len(sys.argv) > 2 else "31812"
d = tempfile.mkdtemp(prefix="c9-"); w = d + "/server"; so = os.environ.get("POWERSO", d + "/powercut.so")
if not os.path.exists(so): subprocess.run(["cc", "-shared", "-fPIC", "-O2", "-w", "-o", so, f"{HERE}/../../tests/powercut.c", "-ldl"], check=True)
open(w, "w").write(f'#!/bin/sh\necho start >> {d}/n\n(sleep 1; kill -SEGV $$ 2>/dev/null && echo died >> {d}/n) >/dev/null 2>&1 &\nexec {os.path.abspath(sys.argv[1])} "$@"\n'); os.chmod(w, 0o755)
r = subprocess.run([sys.executable, f"{HERE}/../../tests/crash.py", w, so, port, "12", "1"], capture_output=True, text=True, timeout=58)
n = open(d + "/n").read(); print(r.returncode, r.stdout[-400:], r.stderr[-400:], f"{n.count('died')} of {n.count('start')} servers died by themselves")
sys.exit(1 if r.returncode == 0 and "died" in n else 0)
