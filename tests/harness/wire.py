"""A connection that sends commands exactly as given. A driver would add sessions and retries, and hide field order."""
import base64, hashlib, hmac, os, socket, struct, time
import bson
from bson.binary import UuidRepresentation
from bson.codec_options import CodecOptions, DatetimeConversion

CODEC = CodecOptions(datetime_conversion=DatetimeConversion.DATETIME_AUTO, uuid_representation=UuidRepresentation.UNSPECIFIED, unicode_decode_error_handler="replace")

class Lost(Exception):
    """The server closed the connection, or gave no answer in time."""

class Wire:
    def __init__(self, port, user=None, timeout=60):
        for wait in range(100):   # a server that was just restarted may not listen yet
            try: self.sock = socket.create_connection(("127.0.0.1", port), timeout); break
            except ConnectionRefusedError:
                if wait == 99: raise Lost("the server doesn't accept connections") from None
                time.sleep(.1)
        self.sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        self.id = 0
        if user: self.sign_in(*user)
    def close(self): self.sock.close()
    def read(self, n):
        b = bytearray()
        while len(b) < n:
            d = self.sock.recv(n - len(b))
            if not d: raise Lost("the server closed the connection")
            b += d
        return bytes(b)
    def raw(self, cmd=None, flags=0):
        """Sends a command and gives the reply's bytes. Without a command: the next reply, after one that said that more come (`more`)."""
        self.id += 1
        body = cmd and struct.pack("<Ix", flags) + bson.encode(cmd, codec_options=CODEC)
        try:
            if cmd: self.sock.sendall(struct.pack("<iiii", 16 + len(body), self.id, 0, 2013) + body)
            size, _, _, op = struct.unpack("<iiii", self.read(16))
            reply = self.read(size - 16)
        except TimeoutError: raise Lost(f"no answer in {self.sock.gettimeout():g} seconds") from None
        except OSError as e: raise Lost(f"connection lost: {e.strerror or e}") from None
        if op != 2013 or reply[4] != 0: raise Lost(f"an answer in another format: opcode {op}")
        self.more = reply[0] & 2 != 0
        return reply[5:]
    def run(self, cmd=None, flags=0): return bson.decode(self.raw(cmd, flags), codec_options=CODEC)
    def sign_in(self, user, password, db="admin"):
        """Signs this connection in, and closes it when the server refuses."""
        try: sign_in(self.run, user, password, db)
        except Refused: self.close(); raise

class Refused(Exception):
    """A sign-in that the server refused."""
    def __init__(self, reply): super().__init__(reply.get("errmsg")); self.reply = reply

def sign_in(run, user, password, db="admin"):
    """Signs in with SCRAM-SHA-256 through `run`, which sends a command and gives the reply. Raises Refused."""
    def ask(cmd):
        r = run(cmd)
        if r.get("ok") != 1: raise Refused(r)
        return r
    nonce = base64.b64encode(os.urandom(18)).decode(); first = f"n={user.replace('=', '=3D').replace(',', '=2C')},r={nonce}"
    r = ask({"saslStart": 1, "mechanism": "SCRAM-SHA-256", "payload": ("n,," + first).encode(), "options": {"skipEmptyExchange": True}, "$db": db})
    server = r["payload"].decode(); f = dict(x.split("=", 1) for x in server.split(","))
    salted = hashlib.pbkdf2_hmac("sha256", password.encode(), base64.b64decode(f["s"]), int(f["i"]))
    mac = lambda k, m: hmac.digest(k, m, "sha256")
    key = mac(salted, b"Client Key"); last = f"c=biws,r={f['r']}"
    proof = bytes(a ^ b for a, b in zip(key, mac(hashlib.sha256(key).digest(), f"{first},{server},{last}".encode())))
    ask({"saslContinue": 1, "conversationId": r["conversationId"], "payload": f"{last},p={base64.b64encode(proof).decode()}".encode(), "$db": db})
