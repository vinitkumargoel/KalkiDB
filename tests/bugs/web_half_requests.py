"""Two addresses that send the beginnings of requests without an end, many a second, keep nobody else from the dashboard and the numbers."""
from lab import *

at = {n: port() for n in ("dashboard", "metrics")}
s = Server("--auth", *[x for n, p in at.items() for x in ("--" + n, f"127.0.0.1:{p}")])
s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
bad = []

def conn(p, by):
    x = socket.socket()
    x.settimeout(3)
    x.bind((by, 0))
    x.connect(("127.0.0.1", p))
    return x

def get(p, path):
    try:
        x = conn(p, "127.0.0.1")
        x.sendall(f"GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nConnection: close\r\n\r\n".encode())
        r = x.recv(100)
        x.close()
        return r.split(b" ")[1].decode() if r else "closed"
    except OSError as e:
        return type(e).__name__

for name, path in (("dashboard", "/"), ("metrics", "/health")):
    p, over, sent = at[name], threading.Event(), [0]
    def half(by):
        held = []
        while not over.is_set():
            try:
                x = conn(p, by)
                x.sendall(f"POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nContent-Length: 100\r\n".encode())
                held.append(x)
                sent[0] += 1
            except OSError:
                pass
            while len(held) > 300:
                held.pop(0).close()
            time.sleep(1 / 100)
        [x.close() for x in held]
    all_ = [threading.Thread(target=half, args=(a,)) for a in ("127.0.0.2", "127.0.0.3")]
    [t.start() for t in all_]
    time.sleep(3)
    got = []
    for _ in range(30):
        got.append(get(p, path))
        time.sleep(.1)
    over.set()
    [t.join() for t in all_]
    print(name, sent[0], "halves;", {g: got.count(g) for g in got})
    if got.count("200") < 29:
        bad.append(f"{name}: {30 - got.count('200')} of 30 were kept out")
verdict(bool(bad), "; ".join(bad) if bad else "all are served")
