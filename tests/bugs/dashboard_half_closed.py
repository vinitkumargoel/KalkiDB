"""An answer of the dashboard arrives whole also when the client has closed its own side, or sent more, and reads slowly. The server looks
for more input without waiting before it answers, and left the connection so: an answer that didn't fit into the system's buffers was cut off."""
from lab import *

web = port()
s = Server("--dashboard", f"127.0.0.1:{web}")
s.c.t.c.insert_one({"_id": 0, "x": "x" * 250_000})
body = bson.encode({"find": "c", "$db": "t"})
head = f"POST /api/command HTTP/1.1\r\nHost: localhost:{web}\r\nContent-Type: application/bson\r\nContent-Length: {len(body)}\r\n\r\n".encode()
bad = []
for how in ("open", "closed", "more"):
    c = socket.socket()
    c.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4096)
    c.setsockopt(socket.IPPROTO_TCP, socket.TCP_MAXSEG, 536)   # as over a network: the server gets small buffers
    c.settimeout(10)
    c.connect(("127.0.0.1", web))
    c.sendall(head + body + (b"GET" if how == "more" else b""))
    if how == "closed":
        c.shutdown(socket.SHUT_WR)
    time.sleep(.5)
    got, want = b"", None
    try:
        while want is None or len(got) < want:
            x = c.recv(65536)
            if not x:
                break
            got += x
            if want is None and b"\r\n\r\n" in got:
                h, _, got = got.partition(b"\r\n\r\n")
                want = int(h.split(b"Content-Length: ")[1].split(b"\r\n")[0])
    except OSError:
        pass
    if want is None or len(got) != want:
        bad.append(f"{how}: {len(got)} bytes of {want}")
    c.close()
verdict(bool(bad), "; ".join(bad) or "every answer was whole")
