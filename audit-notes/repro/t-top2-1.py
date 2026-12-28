"""sameindex.py must fail when every read is answered with an error that has nothing to do with the index. The reads of its Wire are answered
with one here. usage: t-top2-1.py <server program> [port]"""
import os, subprocess, sys, tempfile, pymongo
HERE = os.path.dirname(os.path.abspath(__file__)); port = int(sys.argv[2]) if len(sys.argv) > 2 else 31813
d = tempfile.mkdtemp(prefix="c9-"); p = subprocess.Popen([sys.argv[1], "--port", str(port), "--dbpath", d + "/d", "--dashboard", "off"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
code = f'''import runpy, sys
sys.path.insert(0, {HERE + "/../../tests/harness"!r}); import wire
real = wire.Wire.run
wire.Wire.run = lambda self, cmd=None, flags=0: {{"ok": 0.0, "code": 8, "errmsg": "made up"}} if next(iter(cmd)) in ("count", "aggregate", "find", "distinct") else real(self, cmd, flags)
sys.argv = ["sameindex.py", "{port}", "2"]; runpy.run_path({HERE + "/../../tests/sameindex.py"!r}, run_name="__main__")'''
try:
    pymongo.MongoClient(port=port, directConnection=True, serverSelectionTimeoutMS=15000).admin.command("ping")
    r = subprocess.run([sys.executable, "-c", code], capture_output=True, text=True, timeout=50)
finally: p.kill(); p.wait()
print(r.returncode, r.stdout[-300:], r.stderr[-300:]); assert "made up" in r.stderr + r.stdout; sys.exit(1 if r.returncode == 0 else 0)
