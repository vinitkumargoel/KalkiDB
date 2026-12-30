"""A router must not take over a folder in /tmp that another user made there, nor the users in it. Needs root and setpriv."""
from tls_kit import *
if os.geteuid() or not shutil.which("setpriv"):
    skip("needs root and setpriv")
seed = starts("--auth", env={"KALKIDB_ROOT_USERNAME": "planted", "KALKIDB_ROOT_PASSWORD": "pw"})
seed.stop()
key = servers.folder() + "/key"
open(key, "w").write("abcdefabcdef")
os.chown(key, 65534, 65534)
os.chmod(key, 0o600)
d = os.path.dirname(key)
while d not in ("/tmp", "/"):   # up to where everybody may look anyway
    os.chmod(d, 0o755)
    d = os.path.dirname(d)
at = port()
shutil.rmtree(seed.dir + "/logs", ignore_errors=True)
for f in os.listdir(seed.dir):
    os.chmod(f"{seed.dir}/{f}", 0o666)
# the shell's process number becomes the router's; the folder belongs to root, the router does not run as root
make = f'D=/tmp/kalkidb-router-$$-{at}; echo $D >{HOME}/made; mkdir -m 755 $D && cp -p {seed.dir}/* $D/; exec env TMPDIR=/tmp setpriv --reuid 65534 --regid 65534 --clear-groups "$@"'
s = Server("--configdb", f"cfg/127.0.0.1:{port()}", "--keyFile", key, port=at, start=False)
s.wrap = ["sh", "-c", make, "sh"]
up = s.start(20)
r = attempt(s.client(username="planted", password="pw", serverSelectionTimeoutMS=8000).admin.command, "getCmdLineOpts") if up else "refused to start"
s.kill()
shutil.rmtree(open(HOME + "/made").read().strip(), ignore_errors=True)
print(str(r)[:200])
verdict(not isinstance(r, str), "a planted user has every right at the router", dead_ok=True)
