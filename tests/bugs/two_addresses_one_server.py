"""What a server has, and its vote, count once and for the address where it can be found: not for a member whose address leads to it for a while, and not when it was the member
until the address was given to a new server. And a member with a delay gets its vote while writes go on, which it doesn't hold up."""
import select
from lab import *
from door_lab import check, done

MAJORITY = pymongo.WriteConcern("majority", wtimeout=2500)


class Way:
    """An address that leads to a server, until it leads to another."""

    def __init__(self, to):
        self.l = socket.create_server(("127.0.0.1", 0))
        self.port, self.to, self.open = self.l.getsockname()[1], to, []
        threading.Thread(target=self.take, daemon=True).start()

    def take(self):
        while True:
            a = self.l.accept()[0]
            try:
                b = socket.create_connection(("127.0.0.1", self.to), 5)
            except OSError:
                a.close()
                continue
            b.settimeout(None)
            self.open.append((a, b))
            for pair in ((a, b), (b, a)):
                threading.Thread(target=self.pump, args=pair, daemon=True).start()

    def pump(self, a, b):
        try:
            while d := a.recv(1 << 16):
                b.sendall(d)
        except OSError:
            pass
        self.cut([(a, b)])

    def cut(self, pairs):
        for s in (s for p in pairs for s in p):
            try:
                s.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass

    def lead(self, to):
        self.to, pairs, self.open = to, self.open, []
        self.cut(pairs)


def begin(n):
    """A set whose members know each other by such addresses."""
    servers = [Server("--replSet", "rs0") for _ in range(n)]
    ways = [Way(s.port) for s in servers]
    servers[0].ok({"replSetInitiate": {"_id": "rs0", "members": [{"_id": i, "host": f"127.0.0.1:{w.port}", "priority": 5 if i == 0 else 1} for i, w in enumerate(ways)],
                                       "settings": {"electionTimeoutMillis": 3000, "heartbeatIntervalMillis": 300}}})
    until(lambda: primary(servers[0]) and all(s.run({"hello": 1}).get("secondary") for s in servers[1:]), 40) or setup("no set")
    servers[0].c.t.get_collection("c", write_concern=pymongo.WriteConcern(n, wtimeout=20000)).insert_one({"_id": "first"})
    return servers, ways


def confirmed(s):
    """Is a write there on a majority?"""
    r = attempt(s.c.t.get_collection("c", write_concern=MAJORITY).insert_one, {"at": time.time()})
    return not isinstance(r, str)


def halt(*servers):
    for s in servers:
        s.c.admin.command("fsync", lock=True)


def end(servers):
    [s.kill() for s in servers]


# five members, and the address of the second leads to the third
s, w = begin(5)
w[1].lead(s[2].port)
name = lambda i: f"127.0.0.1:{w[i].port}"
seen = lambda: {m["name"]: m for m in s[0].ok({"replSetGetStatus": 1})["members"]}
until(lambda: seen()[name(1)]["health"] == 0, 15)
m = seen()[name(1)]
check(m["health"] == 0 and name(2) in m.get("lastHeartbeatMessage", ""), f"the address of a member that leads to another one is nobody's: {m['stateStr']}, {m.get('lastHeartbeatMessage')}")
check(confirmed(s[0]), "three of five that can be found are a majority")
halt(s[1], s[3], s[4])
check(not confirmed(s[0]), "one that two addresses lead to has a write once: with two of five that have it, it is not confirmed")
[x.c.admin.command("fsyncUnlock") for x in (s[1], s[3], s[4])]
w[1].lead(s[1].port)
check(until(lambda: seen()[name(1)]["stateStr"] == "SECONDARY", 20), "once the address is right again, the member is back")
end(s)

# a member's address is given to a new server, which has its folder; the old one runs on
s, w = begin(3)
s[1].stop()
new = Server("--replSet", "rs0", start=False)
shutil.rmtree(new.dir)
shutil.copytree(s[1].dir, new.dir)
s[1].start()
until(lambda: s[1].run({"hello": 1}).get("secondary"), 20) or setup("the member is not back")
new.start()
w[1].lead(new.port)
until(lambda: new.run({"hello": 1}).get("secondary"), 20) or setup("the new member is not there")
check(until(lambda: confirmed(s[0]), 10), "the new server takes part")
time.sleep(1)
halt(new, s[2])
check(not confirmed(s[0]), "what only the old server at an address has is not confirmed by it")
# nor does the old one get votes for the member that it was
[x.c.admin.command("fsyncUnlock") for x in (new, s[2])]
s[2].c.admin.command({"replSetFreeze": 60})
term = s[2].ok({"replSetGetStatus": 1})["term"]
s[0].kill()
check(until(lambda: new.run({"hello": 1}).get("isWritablePrimary"), 30) and not s[1].run({"hello": 1}).get("isWritablePrimary"), "the one at the address is chosen, not the one that was there")
end([*s, new])

# a member with a delay that gets a vote while writes go on
s = replset(2)
late = Server("--replSet", "rs0")
slowest, n, going = [0], [0], [True]


def write():
    c = s[0].c.t.get_collection("d", write_concern=pymongo.WriteConcern("majority"))
    while going[0]:
        t = time.time()
        c.insert_one({"x": 1})
        slowest[0], n[0] = max(slowest[0], time.time() - t), n[0] + 1


t = threading.Thread(target=write)
t.start()
time.sleep(1)
c = s[0].ok({"replSetGetConfig": 1})["config"]
c["version"] += 1
c["members"].append({"_id": 7, "host": f"127.0.0.1:{late.port}", "priority": 0, "votes": 1, "secondaryDelaySecs": 4})
s[0].ok({"replSetReconfig": c})
slowest[0] = 0
counts = lambda: s[0].ok({"replSetGetStatus": 1})["votingMembersCount"] == 3
check(until(counts, 40), f"its vote counts though it never has the newest writes ({n[0]} since)")
check(slowest[0] < .8, f"and no write waits for it: the slowest took {slowest[0]:.2f} s")
going[0] = False
t.join()
done()
