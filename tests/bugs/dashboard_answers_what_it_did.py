"""A change that the dashboard refuses for want of memory isn't made: whoever reads "try again" can do so."""
import resource
from guarded import *
from door_lab import bad, check, done
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(servers.__file__))), "security"))
import dashboard

at = port()
s = Server("--auth", "--dashboard", f"127.0.0.1:{at}", start=False)
s.limits = {resource.RLIMIT_DATA: 512 << 20}   # a small machine
s.start() or setup(f"no start: {s.log()[-500:]}")
s.c.admin.command("createUser", "root", pwd="pw", roles=["root"])
root = sign(s)
for user, roles in (("one", []), ("two", []), ("three", []), ("writer", [{"role": "readWrite", "db": "t"}])):
    root.admin.command("createUser", user, pwd="pw", roles=roles)


def web(user):
    w = dashboard.Web(at)
    until(lambda: w.sign_in(user, "pw") == "ok", 10) or setup("no dashboard")
    return w


def hold(user, n):
    """Most of a request that never ends."""
    w, k = web(user), socket.create_connection(("127.0.0.1", at), 10)
    k.sendall(f"POST /api/command HTTP/1.1\r\nHost: {w.host}\r\nOrigin: http://{w.host}\r\nSec-Fetch-Site: same-origin\r\nContent-Type: application/bson\r\nCookie: {w.cookie}\r\nContent-Length: 47999000\r\n\r\n".encode())
    attempt_send(k, b"x" * n)
    return k


def attempt_send(k, b):
    k.settimeout(5)
    try:
        k.sendall(b)
    except OSError:
        pass


try:
    root.t.c.insert_one({"_id": 1, "big": "x" * (6 << 20)})
except pymongo.errors.WriteError as e:
    if "File too large" not in str(e):
        raise
    s.kill()
    skip("this build has no room for a large document")
w, refused, given, lost = web("writer"), 0, 0, 0
# how much is taken decides whether there is room for the request and not for the answer
for third in (0, 5, 10, 15, 20, 25, 30, 35, 40):
    root.t.c.replace_one({"_id": 1}, {"big": "x" * (6 << 20)}, upsert=True)
    held = [hold("one", 47 * 10**6), hold("two", 47 * 10**6), hold("three", third * 10**6)]
    time.sleep(.5)
    status, _, body = w.send("/api/command", bson.encode({"findAndModify": "c", "query": {"_id": 1}, "remove": True, "$db": "t"}), {"Content-Type": "application/bson"})
    there = root.t.c.count_documents({"_id": 1})
    print(f"    {94 + third} MB are on their way: {status}, {len(body)} bytes, documents left: {there}")
    refused, given = refused + (status == 503), given + (status == 200 and len(body) > 6 << 20)
    lost += status == 503 and not there
    [k.close() for k in held]
    time.sleep(.3)
check(not lost, f"{lost} of {refused} changes that were refused had been made all the same")
check(given, "with room enough it is made, and its answer comes")
done()
