"""One address that holds connections open without asking anything keeps nobody else from the dashboard, the numbers and the agents' door.
HEAD is answered as GET is, and a broken request gets an answer."""
import http.client
from lab import *

at = {n: port() for n in ("dashboard", "metrics", "mcp")}
s = Server("--auth", *[x for n, p in at.items() for x in ("--" + n, f"127.0.0.1:{p}")])
s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
bad = []

def get(p, path, source="127.0.0.1", method="GET", headers={}):
    h = http.client.HTTPConnection("127.0.0.1", p, timeout=5, source_address=(source, 0))
    try:
        h.request(method, path, headers={"Host": f"localhost:{p}", **headers})
        r = h.getresponse()
        return r.status, r.read()
    except (OSError, http.client.HTTPException) as e:
        return repr(e), b""
    finally:
        h.close()

if get(at["metrics"], "/health", "127.0.0.2")[0] != 200:
    skip("this machine has no second address")
for name, path in (("dashboard", "/"), ("metrics", "/health"), ("mcp", "/mcp")):
    p, held = at[name], []
    for _ in range(160):
        x = socket.socket()
        x.settimeout(5)
        x.bind(("127.0.0.2", 0))
        try:
            x.connect(("127.0.0.1", p))
            x.sendall(b"G")
            held.append(x)
        except OSError:
            pass
    got = [get(p, path)[0] for _ in range(20)]
    print(name, got)
    if any(not isinstance(g, int) or g == 503 for g in got):
        bad.append(f"others were kept from {name}")
    [x.close() for x in held]
status, body = get(at["metrics"], "/health", method="HEAD")
if status != 200 or body:
    bad.append(f"HEAD: {status}")

def raw(p, b):
    x = socket.create_connection(("127.0.0.1", p), 5)
    try:
        x.sendall(b)
        return x.recv(200).split(b"\r\n")[0]
    except OSError as e:
        return repr(e).encode()
    finally:
        x.close()

p = at["dashboard"]
for what, b, want in [("a head of 20 KB", b"GET / HTTP/1.1\r\nHost: localhost\r\nX: " + b"a" * 20000 + b"\r\n\r\n", b" 431 "),
                      ("a chunk of -1 bytes", b"POST /api/state HTTP/1.1\r\nHost: localhost:%d\r\nContent-Type: application/bson\r\nTransfer-Encoding: chunked\r\n\r\n-1\r\n" % p, b" 400 ")]:
    got = raw(p, b)
    print(what, got)
    if want not in got:
        bad.append(what)
verdict(bool(bad), f"{bad}" if bad else "all are served")
