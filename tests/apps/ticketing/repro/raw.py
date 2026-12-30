"""One command as it is, without what a driver adds."""
import socket, struct
import bson
def message(db, cmd): b = b"\0" * 5 + bson.encode({**cmd, "$db": db}); return struct.pack("<iiii", 16 + len(b), 1, 0, 2013) + b
def send(port, db, cmd, timeout=30):
    with socket.create_connection(("127.0.0.1", port)) as s:
        s.settimeout(timeout); s.sendall(message(db, cmd)); b = b""
        while len(b) < 4 or len(b) < struct.unpack("<i", b[:4])[0]:
            d = s.recv(1 << 20)
            if not d: raise ConnectionError("closed")
            b += d
        return bson.decode(b[21:])
