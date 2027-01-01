"""Options that can't mean what they say end the start with a word about them, and a router asks for --auth as any server does."""
import subprocess
from lab import *

def says(*options, env={}):
    """What a start with these options ends with. None: it runs."""
    d = servers.folder()
    at = [] if "--configdb" in options else ["--dbpath", d + "/d"]
    p = subprocess.Popen([PROGRAM, *at, "--dashboard", "off", *(["--port", str(port())] if "--port" not in options else []), *options], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, env={**os.environ, **env})
    try:
        return p.communicate(timeout=4)[0].decode(errors="replace")
    except subprocess.TimeoutExpired:
        p.kill()
        p.communicate()

bad = []
empty = servers.folder() + "/empty"
open(empty, "w").close()
full = servers.folder() + "/full"
open(full, "w").write("pw")
for options, env in [(("--configdb", "c/127.0.0.1:1", "--bind_ip", "0.0.0.0"), {}), (("--oplogSize", "99999999999999", "--replSet", "r"), {}), (("--filesOn", ","), {}),
                     (("--auth",), {"KALKIDB_ROOT_USERNAME": "root", "KALKIDB_ROOT_PASSWORD_FILE": empty}), (("--auth",), {"KALKIDB_ROOT_USERNAME": "root", "KALKIDB_ROOT_PASSWORD_FILE": full, "KALKIDB_ROOT_PASSWORD": "x"})]:
    said = says(*options, env=env)
    print(options, *env, "->", said and said.strip().split("\n")[-1][:200])
    if said is None or "panicked" in said:
        bad.append(options)
verdict(bool(bad), f"taken as they are: {bad}" if bad else "each is refused")
