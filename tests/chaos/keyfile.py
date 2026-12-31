"""Sets whose members sign in to each other with a key file."""
import os, shutil, time
from bson import Timestamp
from pymongo.errors import PyMongoError
import cluster
from cluster import Lost, Server, key_file
from members import reconfig
from tests import admin, test

T = Timestamp(1, 1)
ASKS = {  # what a stranger, or a user with rights on another database, might try
    "ping": {"ping": 1}, "hello": {"hello": 1}, "isMaster": {"isMaster": 1}, "buildInfo": {"buildInfo": 1}, "whatsmyuri": {"whatsmyuri": 1}, "connectionStatus": {"connectionStatus": 1}, "getnonce": {"getnonce": 1},
    "find": ("app", {"find": "c"}), "find on the log": ("local", {"find": "oplog.rs"}), "find the users": {"find": "system.users"}, "insert": ("app", {"insert": "c", "documents": [{"_id": "stranger"}]}), "delete": ("app", {"delete": "c", "deletes": [{"q": {}, "limit": 0}]}), "drop": ("app", {"drop": "c"}), "count": ("app", {"count": "c"}),
    "dropDatabase": ("app", {"dropDatabase": 1}), "change stream": {"aggregate": 1, "pipeline": [{"$changeStream": {"allChangesForCluster": True}}], "cursor": {}}, "getMore": ("app", {"getMore": 12345, "collection": "c"}), "listDatabases": {"listDatabases": 1}, "listCollections": ("app", {"listCollections": 1}), "currentOp": {"currentOp": 1}, "killOp": {"killOp": 1, "op": 1},
    "serverStatus": {"serverStatus": 1}, "getLog": {"getLog": "global"}, "getParameter": {"getParameter": "*"}, "setParameter": {"setParameter": 1, "logLevel": 0}, "getCmdLineOpts": {"getCmdLineOpts": 1}, "hostInfo": {"hostInfo": 1}, "fsync": {"fsync": 1}, "shutdown": {"shutdown": 1}, "logRotate": {"logRotate": 1},
    "createRole": {"createRole": "r", "privileges": [], "roles": []}, "updateUser": {"updateUser": "admin", "pwd": "mine now"}, "dropUser": {"dropUser": "admin"}, "usersInfo": {"usersInfo": 1}, "grantRolesToUser": {"grantRolesToUser": "other", "roles": ["root"]}, "applyOps": {"applyOps": [{"op": "i", "ns": "app.c", "o": {"_id": "stranger"}}]},
    "replSetGetStatus": {"replSetGetStatus": 1}, "replSetGetConfig": {"replSetGetConfig": 1}, "replSetReconfig": {"replSetReconfig": {"_id": "set0", "version": 99, "members": []}, "force": True}, "replSetStepDown": {"replSetStepDown": 1, "force": True}, "replSetFreeze": {"replSetFreeze": 100}, "replSetMaintenance": {"replSetMaintenance": True}, "replSetSyncFrom": {"replSetSyncFrom": "127.0.0.1:1"},
    "replSetStepUp": {"replSetStepUp": 1}, "replSetAbortPrimaryCatchUp": {"replSetAbortPrimaryCatchUp": 1}, "replSetResizeOplog": {"replSetResizeOplog": 1, "size": 990.0}, "replSetGetRBID": {"replSetGetRBID": 1},
    # what only members say to each other
    "replSetHeartbeat": {"replSetHeartbeat": "set0", "configVersion": 1, "hbv": 1, "from": "127.0.0.1:1", "fromId": 1, "term": 1}, "replSetRequestVotes": {"replSetRequestVotes": 1, "setName": "set0", "dryRun": False, "term": 99, "candidateIndex": 1, "configVersion": 1, "configTerm": 1, "lastAppliedOpTime": {"ts": T, "t": 1}},
    "replSetUpdatePosition": {"replSetUpdatePosition": 1, "optimes": []}, "a write with a trusted user attached": ("app", {"insert": "c", "documents": [{"_id": "stranger"}], "$audit": {"$impersonatedUser": {"user": "admin", "db": "admin"}, "$impersonatedRoles": []}}),
}


def answers(server, user=None):
    out = {}
    for name, cmd in ASKS.items():
        db, cmd = cmd if isinstance(cmd, tuple) else ("admin", cmd)
        try:
            r = server.stranger({**cmd, "$readPreference": {"mode": "secondaryPreferred"}}, db, user)
            out[name] = 0 if r.get("ok") else r.get("code")
        except Lost:
            out[name] = "lost"
    return out


MAY = {  # MongoDB 9.0.9's answers: 0 is allowed, everything not here is refused with 13, Unauthorized
    "before it is a set": {"ping": 0, "hello": 0, "isMaster": 0, "buildInfo": 0, "whatsmyuri": 0, "connectionStatus": 0, "getnonce": 59, "getMore": 14, "listDatabases": 13436, "grantRolesToUser": 10107, "replSetGetStatus": 94, "replSetReconfig": 94},
    # (MongoDB also allows here what it does on the primary. We don't: a member that has no users yet may belong to a set that has some)
    "secondary, no user yet": {"ping": 0, "hello": 0, "isMaster": 0, "connectionStatus": 0, "getnonce": 59, "replSetGetStatus": 0},
    "primary, no user yet": {"ping": 0, "hello": 0, "isMaster": 0, "buildInfo": 0, "whatsmyuri": 0, "connectionStatus": 0, "getnonce": 59, "getMore": 14, "listDatabases": 0, "grantRolesToUser": 11, "replSetGetStatus": 0, "replSetReconfig": 103},
    "primary": {"ping": 0, "hello": 0, "isMaster": 0, "connectionStatus": 0, "getnonce": 59},
    "secondary": {"ping": 0, "hello": 0, "isMaster": 0, "connectionStatus": 0, "getnonce": 59},
    "secondary, other user": {"ping": 0, "hello": 0, "isMaster": 0, "buildInfo": 0, "whatsmyuri": 0, "connectionStatus": 0, "getnonce": 59, "getMore": 14, "listDatabases": 0},
    "primary, other user": {"ping": 0, "hello": 0, "isMaster": 0, "buildInfo": 0, "whatsmyuri": 0, "connectionStatus": 0, "getnonce": 59, "getMore": 14, "listDatabases": 0},
}


@test("Access control (--auth)", "Users and security")
def strangers_and_a_key_file(cx):
    """Before the first user, somebody on the same machine may do little. After it a stranger may do almost nothing, on any member."""
    bad, seen = [], []

    def look(state, server, user=None):
        seen.append(state)
        for name, got in answers(server, user).items():
            want = MAY[state].get(name, 13)
            if got != want:
                bad.append(f"{state}: {name} is {'ALLOWED' if got == 0 else got}, MongoDB says {want}")
        if not server.up:
            bad.append(f"{state}: one of these stopped the server")
            server.start()

    class Slowly(cluster.ReplicaSet):
        def first_steps(self, ask):
            look("before it is a set", self.servers[0])
            r = ask({"replSetInitiate": self.config})
            if not r["ok"]:
                raise RuntimeError(f"replSetInitiate: {r}")
            for s, k in ((self.servers[0], "isWritablePrimary"), (self.servers[1], "secondary"), (self.servers[2], "secondary")):
                end = time.time() + 40
                while not s.stranger({"hello": 1}).get(k) and time.time() < end:
                    time.sleep(0.1)
            look("secondary, no user yet", self.servers[1])
            look("primary, no user yet", self.servers[0])
            super().first_steps(lambda c: {"ok": 1} if "replSetInitiate" in c else ask(c))

    rs = Slowly(cx.binary, 3, args=["--keyFile", key_file()], net=False, name="set0")
    cx.open.append(rs)
    c = rs.client(w=3)
    c.app.c.insert_one({"_id": 1})
    c.admin.command("createUser", "other", pwd="other", roles=[{"role": "readWrite", "db": "elsewhere"}])
    p, s = rs.primary(), rs.secondaries()[0]
    for state, server in ("primary", p), ("secondary", s):
        look(state, server)
        look(f"{state}, other user", server, ("other", "other"))
        r = server.stranger({"createUser": "second", "pwd": "x", "roles": ["root"]})
        if r.get("code") != 13:
            bad.append(f"{state}: a stranger makes a second user: {str(r)[:200]}")
        for user in (cluster.USER[0], "wrong"), ("nobody", "x"), ("other", ""), ("__system", "wrong key", "local"):
            try:
                server.stranger({"ping": 1}, user=user)
                bad.append(f"{state}: {user} may sign in")
            except Exception as e:
                if type(e).__name__ not in ("Refused", "Lost"):
                    raise
    if c.app.c.count_documents({}) != 1 or c.admin.command("usersInfo", "admin")["users"][0]["roles"] != [{"role": "root", "db": "admin"}]:
        bad.append("something was changed")
    cx.note.append(f"{len(ASKS) * len(seen)} requests")
    return bad[:15]


@test("Access control (--auth)", "Users and security")
def key_files_that_are_no_good(cx):
    """A key file that others may read, or that isn't a key, stops the server instead of leaving it open."""
    bad = []
    good = "c2FuZHBpcGVyIGtleQ=="
    for what, path, starts in [
        ("good", key_file(good), True), ("readable by the owner only", key_file(good, 0o600), True), ("readable by the group", key_file(good, 0o440), False), ("readable by all", key_file(good, 0o644), False), ("not there", "/nowhere/key", False), ("a folder", cluster.ROOT, False),
        ("empty", key_file(""), False), ("too short", key_file("abc"), False), ("six characters", key_file("abcdef"), True), ("1024 characters", key_file("x" * 1024), True), ("1025 characters", key_file("x" * 1025), False), ("not base64", key_file("has a dash - and é"), False), ("over two lines", key_file("c2Fu\nZHBp"), True), ("a list of two", key_file("- key1key1\n- key2key2\n"), True),
    ]:
        s = Server(cx.binary, ["--replSet", "x", "--keyFile", path])
        try:
            s.start()
            runs = True
            if s.stranger({"find": "x"}, "app").get("code") != 13:
                bad.append(f"{what}: it runs, and strangers may read")
        except RuntimeError as e:
            runs = False
            if s.process.poll() is None:   # hanging is not refusing
                bad.append(f"a key file {what}: the server neither serves nor stops: {e}"[:400])
        if runs != starts:
            bad.append(f"a key file {what}: the server {'starts' if runs else 'refuses to start'}, MongoDB doesn't agree")
        s.kill()
    return bad


@test("Replication")
def a_member_with_another_key(cx):
    """It is in the configuration and has the wrong key: it gets nothing, says nothing, and the set goes on. With the right key it joins."""
    key = key_file()
    rs, bad = cx.set(3, net=False, args=["--keyFile", key]), []
    c = rs.client(w="majority")
    c.app.c.insert_many([{"_id": i} for i in range(1000)])
    for args in ["--keyFile", key_file("YW5vdGhlciBrZXk=")], []:
        s = Server(cx.binary, ["--replSet", rs.name, "--oplogSize", "400", *args], name=f"odd{len(args)}").start()
        reconfig(rs, lambda f: f["members"].append({"_id": 9, "host": s.address, "priority": 0, "votes": 0}))
        end = time.time() + 6
        while time.time() < end:
            c.app.c.insert_one({})
            m = next(x for x in admin(rs.primary(), "replSetGetStatus")["members"] if x["name"] == s.address)
            h = s.stranger({"hello": 1})
            if m["state"] in (1, 2) or h.get("secondary") or h["isWritablePrimary"]:
                bad.append(f"a member with {'another' if args else 'no'} key is a {m['stateStr']}, and says {h.get('secondary')}")
                break
            time.sleep(0.1)
        s.stop()
        shutil.rmtree(s.dir)
        os.mkdir(s.dir)
        s.args, s.user, s._client = ["--replSet", rs.name, "--oplogSize", "400", "--keyFile", key], cluster.USER, None
        s.start()
        rs.servers.append(s)
        rs.wait_healthy()
        if s.client(readPreference="secondaryPreferred").app.c.count_documents({}) != c.app.c.count_documents({}):
            bad.append("with the right key it has other data")
        rs.servers.remove(s)
        reconfig(rs, lambda f: f.update(members=[x for x in f["members"] if x["_id"] != 9]))
        s.stop()
    return bad


@test("Replication")
def keys_replaced_one_by_one(cx):
    """Old key, both, new key: every member restarts twice under load, and the set is never without a primary for long."""
    old, new = "b2xkIGtleSBvZiB0aGUgc2V0", "bmV3IGtleSBvZiB0aGUgc2V0"
    paths = [key_file(old), key_file(f"- {old}\n- {new}\n"), key_file(f"- {new}\n- {old}\n"), key_file(new)]
    rs = cx.set(3, net=False, args=["--keyFile", paths[0]])
    todo = [(s, p) for p in paths[1:] for s in cx.R.sample(rs.servers, 3)]
    done = len(todo)

    def next_(rs):
        if todo:
            s, path = todo.pop(0)
            s.stop()
            s.args[s.args.index("--keyFile") + 1] = path
            s.start()
            rs.wait_healthy(lag=1)
    bad = cx.storm(rs, next_, watch=3, every=(0, 0.1), seconds=max(cx.seconds, 25))
    if todo:
        bad.append(f"only {done - len(todo)} of {done} restarts done")
    return bad


@test("Replication")
def everything_at_once_with_a_key_file(cx):
    """Kills, step-downs and splits in a set that signs in, by clients that sign in."""
    def any_(rs):
        s, k = cx.R.choice(rs.servers), cx.R.randrange(4)
        if k == 0:
            s.kill()
            time.sleep(cx.R.choice([0, 1]))
            s.start()
        elif k == 1:
            rs.net.split([s], [x for x in rs.servers if x is not s])
            time.sleep(cx.R.uniform(0.5, 3))
            rs.net.heal()
        elif k == 2:
            s.pause()
            time.sleep(cx.R.uniform(0.5, 3))
            s.resume()
        else:
            try:
                admin(rs.primary(), "replSetStepDown", 1, force=True)
            except PyMongoError:
                pass
    return cx.storm(cx.set(3, args=["--keyFile", key_file()]), any_, every=(0.5, 2), watch=3)
