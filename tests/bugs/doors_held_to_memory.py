"""What somebody sends to SFTP or the dashboard and what they don't take is counted: one key or user makes the server hold only so much, and others get in all the while."""
from lab import *
try:
    import boto3, paramiko
    from botocore.config import Config
except ImportError:
    skip("needs: pip install boto3 paramiko")
if not os.path.exists("/proc/self/status"):
    skip("memory is read from /proc")
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(servers.__file__))), "security"))
import dashboard

s3, sftp, dash, bad = port(), port(), port(), []
s = Server("--auth", "--s3", f"127.0.0.1:{s3}", "--sftp", f"127.0.0.1:{sftp}", "--dashboard", f"127.0.0.1:{dash}")
s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
a = pymongo.MongoClient("127.0.0.1", s.port, username="boss", password="pw", directConnection=True).admin
key = lambda **x: a.command({"manageS3Keys": "create", "label": "k", "access": [{"bucket": "drop", **x}]})
held = lambda: next(int(l.split()[1]) >> 10 for l in open(f"/proc/{s.p.pid}/status") if l.startswith("RssAnon"))
machine = os.sysconf("SC_PAGE_SIZE") * os.sysconf("SC_PHYS_PAGES") >> 20
MOST = max(min(machine // 16, 1024) // 4, 16) + 130   # what one may have at the doors, and some for the rest
k = key(level="manage")
b = boto3.client("s3", endpoint_url=f"http://127.0.0.1:{s3}", aws_access_key_id=k["id"], aws_secret_access_key=k["secret"], region_name="us-east-1", config=Config(retries={"total_max_attempts": 1}))
b.create_bucket(Bucket="drop")
b.put_object(Bucket="drop", Key="f", Body=b"q" * (1 << 20))


def enter(k):
    t = paramiko.Transport(("127.0.0.1", sftp))
    t.connect(username=k["id"], password=k["secret"])
    return t


def judge(what, n, before):
    now = held()
    print(f"{what}: {now} MB after {n}, {before} before", flush=True)
    if now - before > MOST:
        bad.append(f"{what} make the server hold {now - before} MB")


before = held()
# pieces that come before their place
t = enter(key(folder="in/", can=["upload"]))
f = paramiko.SFTPClient.from_transport(t)
f.get_channel().settimeout(20)
n, files = 0, []
try:
    for n in range(64):
        h = f.open(f"/drop/in/{n}", "w")
        h.set_pipelined(True)
        files.append(h)
        for i in range(250):
            h.seek(1 + i * 32768)
            h.write(b"z" * 32768)
        if held() - before > MOST + 60:
            break
except Exception as e:
    print("refused:", type(e).__name__, str(e)[:100])
judge("pieces of uploads that wait for the first one", f"{n + 1} files", before)
t.close()
until(lambda: held() < before + 40, 10)


def packet(kind, body):
    return struct.pack(">IB", len(body) + 1, kind) + body


# answers that nobody takes
before, r, lines = held(), key(level="read"), []
text = lambda x: struct.pack(">I", len(x)) + x


def greedy(t):
    c = t.open_session(window_size=32768)
    c.invoke_subsystem("sftp")
    lines.append(c)
    c.settimeout(5)
    c.sendall(packet(1, struct.pack(">I", 3)))
    c.recv(1024)
    c.sendall(packet(3, struct.pack(">I", 1) + text(b"/drop/f") + struct.pack(">II", 1, 0)))
    h = c.recv(1024)[9:]
    h = h[4:4 + struct.unpack(">I", h[:4])[0]]
    read = packet(5, struct.pack(">I", 2) + text(h) + struct.pack(">QI", 0, 200000))
    try:
        c.sendall(read * ((5 << 20) // len(read)))
    except (OSError, EOFError):
        pass


def enough(t):
    try:
        greedy(t)
    except Exception as e:   # refused, which is right
        print("refused:", type(e).__name__, str(e)[:100])


lines = [enter(r) for _ in range(6)]
all_ = [threading.Thread(target=enough, args=(t,), daemon=True) for t in lines[:] for _ in range(10)]
[t.start() for t in all_]
[t.join(20) for t in all_]
n = 59
judge("answers over SFTP that nobody takes", f"{n + 1} sessions", before)
[x.close() for x in lines]
until(lambda: held() < before + 40, 10)

# requests to the dashboard that don't end
a.command("createUser", "nobody", pwd="pw", roles=[])
w, boss = dashboard.Web(dash), dashboard.Web(dash)
if w.sign_in("nobody", "pw") != "ok" or boss.sign_in("boss", "pw") != "ok":
    setup("no sign-in")
before, size, open_ = held(), 47_999_000, []
for n in range(16):
    c = socket.create_connection(("127.0.0.1", dash), 10)
    open_.append(c)
    try:
        c.sendall(f"POST /api/command HTTP/1.1\r\nHost: {w.host}\r\nOrigin: http://{w.host}\r\nSec-Fetch-Site: same-origin\r\nContent-Type: application/bson\r\nCookie: {w.cookie}\r\nContent-Length: {size}\r\n\r\n".encode())
        for _ in range(size // (1 << 20)):
            c.sendall(b"x" * (1 << 20))
    except OSError:
        pass
judge("requests to the dashboard that don't end", "16", before)
if (r := attempt(lambda: boss.ask("command", {"ping": 1, "$db": "admin"}))) != r or isinstance(r, int):
    bad.append(f"the administrator doesn't get in at the dashboard: {r}")
if s.p.poll() is not None:
    bad.append("the server has ended")
verdict(bool(bad), "; ".join(bad) or "all held to a limit")
