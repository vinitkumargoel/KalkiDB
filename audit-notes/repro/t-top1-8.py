"""dropped.py must fail when there is no server at all. usage: t-top1-8.py <server program: not used>"""
import os, socket, subprocess, sys
HERE = os.path.dirname(os.path.abspath(__file__)); s = socket.socket(); s.bind(("127.0.0.1", 0)); port = s.getsockname()[1]; s.close()
r = subprocess.run([sys.executable, f"{HERE}/../../tests/dropped.py", str(port)], capture_output=True, text=True, timeout=60 * 3)
print(r.returncode, r.stdout[-300:]); sys.exit(1 if r.returncode == 0 else 0)
