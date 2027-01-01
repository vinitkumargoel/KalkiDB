"""A name with line ends or codes for the terminal stays on its line in the log on standard error, and in the shell's errors and lists."""
import pty, select
from lab import *

s = Server("--auth", "--http", f"127.0.0.1:{port()}")
s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
odd = "x\nWARNING: MADE-UP\x1b[2Jy"
boss = pymongo.MongoClient("127.0.0.1", s.port, username="boss", password="pw", directConnection=True)
boss.admin.command("createUser", odd, pwd="pw", roles=["root"])
me = pymongo.MongoClient("127.0.0.1", s.port, username=odd, password="pw", directConnection=True)
me.admin.command({"manageApiKeys": "create", "label": "k", "access": [{"db": "t", "level": "read"}]})
time.sleep(.3)
log = s.log()
bad = []
if any(l.startswith("WARNING: MADE-UP") for l in log.split("\n")) or "\x1b[2J" in log:
    bad.append("the log")
boss.t.create_collection("a\x1b[2Jb")
env = {**os.environ, "KALKIDB_URI": f"mongodb://boss:pw@127.0.0.1:{s.port}/t?authSource=admin", "TERM": "xterm"}
env.pop("KALKIDB_BINARY", None)

def on_a_terminal(code):
    pid, fd = pty.fork()
    if not pid:
        os.execve(PROGRAM, [PROGRAM, "shell", "--norc", "--eval", code], env)
    said = b""
    while select.select([fd], [], [], 20)[0]:
        try:
            b = os.read(fd, 65536)
        except OSError:
            break
        if not b:
            break
        said += b
    os.waitpid(pid, 0)
    return said.decode(errors="replace")

for what, code in [("a list of names", "show collections"), ("an error", "throw Error('q\\x1b[2Jz')"), ("a text", "'q\\x1b]0;title\\x07\\x1b[2Jz'")]:
    said = on_a_terminal(code)
    print(what, repr(said[-200:]))
    if "\x1b[2J" in said or "\x1b]0" in said or not ("b" in said or "z" in said):
        bad.append(what)
verdict(bool(bad), f"control characters came through in {bad}" if bad else "they are escaped")
