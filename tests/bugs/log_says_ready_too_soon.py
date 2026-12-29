"""The log says "ready" only when the server is, not when its port is taken. It names the address once, and says when it stopped."""
from lab import *

a = Server()
b = Server(port=a.port, dir=a.dir + "-b", start=False)
if b.start():
    verdict(True, "a second server starts on the same port")
said = b.log()   # (both write to the same one, as it is named after the port)
if said.count(", ready in ") != 1 or said.count(f"127.0.0.1:{a.port}: ") != 1 or "in use" not in said:
    verdict(True, said[-600:])
if a.c.admin.command("ping")["ok"] != 1:
    setup("the first server is gone")
if "stopped" in a.log():
    setup("the log speaks of a stop too soon")
a.stop()
said = a.log()
verdict(said.count(", ready in ") != 1 or "stopped cleanly" not in said, said[-600:], dead_ok=True)
