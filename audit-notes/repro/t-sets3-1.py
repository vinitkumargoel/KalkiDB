"""churn.py must notice a server that died by itself in a round that it ends with a kill. The server is made to crash right after the test has
decided how the round ends. usage: t-sets3-1.py <server program>"""
import os, re, subprocess, sys, tempfile
HERE = os.path.dirname(os.path.abspath(__file__)); d = tempfile.mkdtemp(prefix="c9-")
s = open(f"{HERE}/../../tests/indexes/churn.py").read()
s, n = re.subn(r"(?m)^    kill = .*$", lambda m: m[0] + "\n    if kill: os.kill(server.p.pid, signal.SIGSEGV); time.sleep(.5); print('CRASHED', file=sys.stderr)", s, count=1); assert n == 1
# closed after the kill, the client looks for the server for two minutes before it gives up
s = s.replace("self.p.send_signal(how); self.p.wait(); self.c.close()", "self.c.close(); self.p.send_signal(how); self.p.wait()")
open(d + "/churn.py", "w").write(s)
r = subprocess.run([sys.executable, d + "/churn.py", sys.argv[1], "--seconds", "3", "--docs", "400", "--writers", "2", "--seed", "1"], capture_output=True, text=True, timeout=58, env={**os.environ, "PYTHONPATH": f"{HERE}/../../tests/harness"})
print(r.returncode, r.stdout[:300], r.stderr[-400:]); assert "CRASHED" in r.stderr, "no round ended with a kill"
sys.exit(1 if r.returncode == 0 else 0)
