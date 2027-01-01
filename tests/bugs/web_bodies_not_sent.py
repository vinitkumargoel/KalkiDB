"""Requests that announce a body and don't send it take no places from others on the dashboard and the agents' door. One that waits for a word before it
sends the body gets that, and is answered."""
import http.client
from lab import *

at = {n: port() for n in ("dashboard", "mcp")}
s = Server("--auth", *[x for n, p in at.items() for x in ("--" + n, f"127.0.0.1:{p}")])
s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
bad = []
for name, path, ask in (("dashboard", "/api/signin", "/"), ("mcp", "/mcp", "/mcp")):
    p, held, got = at[name], [], []
    for more in ("", "Expect: 100-continue\r\n"):
        for _ in range(40):
            x = socket.create_connection(("127.0.0.1", p), 5)
            x.sendall(f"POST {path} HTTP/1.1\r\nHost: localhost:{p}\r\nOrigin: http://localhost:{p}\r\nContent-Type: application/bson\r\n{more}Content-Length: 100\r\n\r\n".encode())
            held.append(x)
        time.sleep(1.5)   # (who says nothing for a second makes room)
        for _ in range(10):
            h = http.client.HTTPConnection("127.0.0.1", p, timeout=5)
            try:
                h.request("GET", ask, headers={"Host": f"localhost:{p}"})
                got.append(h.getresponse().status)
            except (OSError, http.client.HTTPException) as e:
                got.append(repr(e))
            h.close()
    print(name, got)
    if any(not isinstance(g, int) or g == 503 for g in got):
        bad.append(f"others were kept from {name}")
    [x.close() for x in held]
p = at["dashboard"]
d = bson.encode({"user": "boss", "pwd": "pw"})
x = socket.create_connection(("127.0.0.1", p), 5)
x.sendall(f"POST /api/signin HTTP/1.1\r\nHost: localhost:{p}\r\nOrigin: http://localhost:{p}\r\nContent-Type: application/bson\r\nExpect: 100-continue\r\nContent-Length: {len(d)}\r\n\r\n".encode())
try:
    first = x.recv(100)
    x.sendall(d)
    then = x.recv(100)
except OSError as e:
    first, then = repr(e).encode(), b""
print(first, then[:30])
if b" 100 " not in first or b" 200 " not in then:
    bad.append("a request that waits for a word")
verdict(bool(bad), "; ".join(bad) if bad else "others are served")
