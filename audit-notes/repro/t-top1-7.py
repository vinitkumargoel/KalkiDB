"""distinct.py must not exit 0 on a wrong answer. A stand-in for the driver loses one value of each distinct. usage: t-top1-7.py <server program> [port]"""
import os, subprocess, sys, tempfile, time, pymongo
HERE = os.path.dirname(os.path.abspath(__file__)); port = int(sys.argv[2]) if len(sys.argv) > 2 else 31811
d = tempfile.mkdtemp(prefix="c9-"); p = subprocess.Popen([sys.argv[1], "--port", str(port), "--dbpath", d + "/d", "--dashboard", "off"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
code = f'''import pymongo, runpy, sys
real = pymongo.database.Database.command
def command(self, cmd, *a, **k):
    r = real(self, cmd, *a, **k)
    if isinstance(cmd, dict) and "distinct" in cmd: r["values"] = r["values"][1:]
    return r
pymongo.database.Database.command = command
sys.argv = ["distinct.py", "{port}", "1"]; runpy.run_path({HERE + "/../../tests/distinct.py"!r}, run_name="__main__")'''
try:
    pymongo.MongoClient(port=port, directConnection=True, serverSelectionTimeoutMS=15000).admin.command("ping")
    r = subprocess.run([sys.executable, "-c", code], capture_output=True, text=True, timeout=50)
finally: p.kill(); p.wait()
print(r.returncode, r.stdout[-300:], r.stderr[-300:]); assert "ok" not in r.stdout, "the stand-in was not used"; sys.exit(1 if r.returncode == 0 else 0)
