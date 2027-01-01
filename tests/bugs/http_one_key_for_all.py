"""One key of the HTTP API can't take what the others need: sessions and places. A key that is stopped does nothing more, whatever it has begun."""
import http.client
from door_lab import *

d = Doors("--setParameter", "maxSessions=60")
d.set_of_one()
db = d.c.shop
WRITE = {"db": "shop", "level": "write"}
a, b = d.program(WRITE, limits={"once": 64, "minute": 100000, "seconds": 60}), d.program(WRITE, limits={"once": 64, "minute": 100000, "seconds": 60})
db.orders.insert_one({"_id": "first"})

def begun(p, body, n):
    """A request of which only the first n bytes have been sent."""
    s = socket.create_connection(("127.0.0.1", d.http), 30)
    s.settimeout(30)
    s.sendall(f"POST /v1/command HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {p.key}\r\nContent-Type: application/json\r\nContent-Length: {len(body)}\r\nConnection: close\r\n\r\n".encode() + body[:n])
    return s

# transactions, one after the other
codes = {}
for _ in range(130):
    status, _, said = a.send(json.dumps({"$db": "shop", "transaction": True, "commands": [{"insert": "orders", "documents": [{}]}]}).encode(), path="/v1/batch")
    codes[status] = codes.get(status, 0) + 1
if 200 not in codes:
    setup(f"{codes} {said}")
check(list(codes) == [200], f"many transactions one after the other need no more sessions: {codes}")
# and ending transactions that nobody has begun needs none at all
codes = {}
for _ in range(70):
    said = a.send(json.dumps({"$db": "admin", "abortTransaction": 1, "lsid": {"id": {"$uuid": str(uuid.uuid4())}}, "txnNumber": {"$numberLong": "1"}, "autocommit": False}).encode())
    codes[said[0]] = codes.get(said[0], 0) + 1
print("  ", codes)
fresh = pymongo.MongoClient("127.0.0.1", d.s.port, username="boss", password="pw", directConnection=True)   # (it has no session from before)
said = attempt(lambda: fresh.shop.orders.insert_one({"_id": "other"}).inserted_id)
check(said == "other", f"others still get a session: {said[:120]}")
if bad:
    done()

# a key that is stopped while its request is on its way
body = json.dumps({"$db": "shop", "insert": "orders", "documents": [{"_id": "late"}]}).encode()
s = begun(a, body, 10)
time.sleep(0.5)
d.manage("keys", "stop", id=a.id, stopped=True)
s.sendall(body[10:])
print("  ", attempt(lambda: s.recv(300)))
check(not db.orders.find_one({"_id": "late"}), "a request of a key that was stopped is not run")
d.manage("keys", "stop", id=a.id, stopped=False)

# and in the middle of several commands
slow = {"aggregate": "orders", "pipeline": [{"$limit": 1}, {"$project": {"x": {"$reduce": {"input": {"$range": [0, 900000]}, "initialValue": 0, "in": {"$add": ["$$value", {"$mod": ["$$this", 7]}]}}}}}], "cursor": {}}
t = time.time()
if a.json(slow)[0] != 200:
    setup(f"slow: {a.json(slow)}")
print("   one takes", round(time.time() - t, 2))
many = []
for i in range(1, 50):
    many += [slow, {"insert": "orders", "documents": [{"_id": f"b{i}"}]}]
t = threading.Thread(target=lambda: a.send(json.dumps({"$db": "shop", "commands": many}).encode(), path="/v1/batch"))
t.start()
if not until(lambda: db.orders.find_one({"_id": "b1"}), 30):
    setup("the batch does not run")
d.manage("keys", "stop", id=a.id, stopped=True)
n = db.orders.count_documents({"_id": {"$regex": "^b"}})
t.join()
after = db.orders.count_documents({"_id": {"$regex": "^b"}})
if n > 45:
    setup("it was too fast")
check(after <= n + 1, f"nothing more is run after the stop: {n}, then {after}")
d.manage("keys", "stop", id=a.id, stopped=False)

# its transaction lets go of what it holds
lsid = {"id": {"$uuid": str(uuid.uuid4())}}
said = a.json({"insert": "orders", "documents": [{"_id": "held"}], "lsid": lsid, "txnNumber": {"$numberLong": "1"}, "startTransaction": True, "autocommit": False})
if said[0] != 200:
    setup(f"transaction: {said}")
d.manage("keys", "stop", id=a.id, stopped=True)
t = time.time()
db.orders.update_one({"_id": "held"}, {"$set": {"x": 1}}, upsert=True)
check(time.time() - t < 10, f"a transaction ends with its key: others waited {time.time() - t:.1f} s")
d.manage("keys", "stop", id=a.id, stopped=False)

# places: requests that never end
held = []
for i in range(220):
    s = attempt(lambda: begun(a, b"x" * (1000 if i % 2 else 60000), 1))
    if isinstance(s, str):
        break
    held.append(s)
time.sleep(0.5)
said = attempt(lambda: b.json({"find": "orders", "limit": 1})[0])
check(said == 200, f"another key is served while one holds {len(held)} requests: {said}")
for s in held:
    s.close()
done()
