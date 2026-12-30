#!/usr/bin/env python3
"""What a signed-in user may do without the right to: one small check per weakness of findings.md.
usage: permissions.py [--binary target/release/kalkidb] [--mongodb] [--only word]

Copy it to tests/security/. It starts its own servers: a replica set of one and a cluster of two shards, all with sign-in.
Prints one JSON object per check and exits with 1 if one fails. With --mongodb a real MongoDB is tested: everything must pass there."""
import argparse, concurrent.futures, json, os, signal, sys, time, traceback

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.environ.get("KALKIDB_HARNESS") or os.path.join(HERE, "../harness"))
import mongodb
import servers
from bson import Binary, Int64
from common.wire import Lost, Refused, Wire

DENIED, CHECKS = 13, []
MAP = {"map": "function(){emit(this._id, 1)}", "reduce": "function(k, v){return 1}"}


def check(on, what):
    return lambda f: CHECKS.append((f.__name__, on, what, f)) or f


def agg(c, *stages): return {"aggregate": c, "pipeline": list(stages), "cursor": {}}
def on(db, coll=""): return {"db": db, "collection": coll}
CLUSTER = {"cluster": True}


class Place:
    """A server, with its administrator and the users of one check."""
    def __init__(self, port):
        self.port = port; self.boss = self.link("boss")
    def link(self, name, db="admin", pw="pw"):
        w = Wire(self.port, (name, pw, db), 8)
        return lambda d, c: w.run({**c, "$db": d})
    def do(self, db, c):
        r = self.boss(db, c)
        assert r["ok"] == 1 and not r.get("writeErrors"), (c, r)
        return r
    def user(self, name, privileges=(), roles=(), db="admin"):
        """A user with one role of its own that has these rights: (resource, actions)."""
        self.do("admin", {"createRole": name, "privileges": [{"resource": r, "actions": a} for r, a in privileges], "roles": list(roles)})
        self.do(db, {"createUser": name, "pwd": "pw", "roles": [{"role": name, "db": "admin"}]})
        return self.link(name, db)
    def two(self, a, b):
        """Two databases on the same shard, with a user each who may read and write that one only."""
        for d in (a, b): self.do("admin", {"enableSharding": d, "primaryShard": "shard0"}); self.do(d, {"insert": "c", "documents": [{"_id": 1, "of": d}]})
        return [self.user(f"rw_{d}", roles=[{"role": "readWrite", "db": d}]) for d in (a, b)]


def refused(r, code=DENIED):
    """None if this was refused, otherwise what came instead."""
    e = (r.get("writeErrors") or [r])[0]
    return None if e.get("code") == code else f"{code} expected, came: {json.dumps(r, default=str)[:260]}"


def lsid(n): return {"id": Binary(bytes([n]) * 16, 4)}


# 1. sessions of different users at a router
@check("router", "another user's write in a session of the same id does not end an open transaction")
def session_transaction(s):
    ann, ben = s.two("s1a", "s1b")
    t = {"lsid": lsid(1), "txnNumber": Int64(1), "autocommit": False}
    r = ann("s1a", {"insert": "c", "documents": [{"_id": 2}], **t, "startTransaction": True}); assert r["ok"] == 1, r
    ben("s1b", {"insert": "c", "documents": [{"_id": 2}], "lsid": lsid(1), "txnNumber": Int64(2)})
    r = ann("admin", {"commitTransaction": 1, **t})
    return None if r["ok"] == 1 else f"the commit failed: {r.get('errmsg')}"


@check("router", "a repeated findAndModify never gives another user's document")
def session_document(s):
    ann, ben = s.two("s2a", "s2b")
    c = {"findAndModify": "c", "query": {"_id": 1}, "update": {"$set": {"x": 1}}, "lsid": lsid(2), "txnNumber": Int64(1)}
    r = ann("s2a", c); assert r["ok"] == 1, r
    r = ben("s2b", c)
    return None if r["ok"] == 1 and r["value"]["of"] == "s2b" else f"got {r.get('value', r)}"


@check("router", "a write is not taken for the repeat of another user's")
def session_write_lost(s):
    ann, ben = s.two("s3a", "s3b")
    for u, d in ((ann, "s3a"), (ben, "s3b")): r = u(d, {"insert": "c", "documents": [{"_id": 2}], "lsid": lsid(3), "txnNumber": Int64(1)}); assert r["ok"] == 1 and r["n"] == 1, r
    return None if s.do("s3b", {"count": "c"})["n"] == 2 else "answered with n: 1, but nothing was stored"


# 2. _mergeAuthzCollections
def template(s, db, name):
    s.do(db, {"createUser": name, "pwd": "known", "roles": []})
    return s.do("admin", {"find": "system.users", "filter": {"user": name}})["cursor"]["firstBatch"][0]["credentials"]


@check("set", "createUser, createRole and grantRole do not suffice to replace an existing user")
def merge_user(s):
    u = s.user("maker", [(on("mu"), ["createUser", "createRole", "grantRole", "find", "insert"])])
    s.do("mu", {"createUser": "vic", "pwd": "pw", "roles": ["read"], "authenticationRestrictions": [{"clientSource": ["10.0.0.0/8"]}]})
    r = u("mu", {"updateUser": "vic", "pwd": "known"}); assert r.get("code") == DENIED, r
    s.do("mu", {"insert": "t", "documents": [{"_id": "mu.vic", "user": "vic", "db": "mu", "credentials": template(s, "mu", "tmpl"), "roles": [{"role": "read", "db": "mu"}]}]})
    r = u("admin", {"_mergeAuthzCollections": 1, "tempUsersCollection": "mu.t", "drop": False, "db": "mu"})
    try: s.link("vic", "mu", "known")
    except Refused: return refused(r)
    return "signed in as the other user with the new password, and its limit to other addresses is gone"


@check("set", "createUser, createRole and grantRole do not suffice to replace an existing role")
def merge_role(s):
    u = s.user("maker_r", [(on("mr"), ["createUser", "createRole", "grantRole", "find"])])
    s.do("mr", {"createRole": "r", "privileges": [{"resource": on("mr"), "actions": ["find"]}], "roles": []})
    s.do("mr", {"insert": "t", "documents": [{"_id": "mr.r", "role": "r", "db": "mr", "privileges": [], "roles": []}]})
    r = u("admin", {"_mergeAuthzCollections": 1, "tempRolesCollection": "mr.t", "drop": False, "db": "mr"})
    left = s.do("mr", {"rolesInfo": "r", "showPrivileges": True})["roles"][0]["privileges"]
    return refused(r) if left else "the privileges of the role were taken away"


# 3. dataSize at a router
@check("router", "dataSize needs find on the collection")
def data_size(s):
    s.do("ds", {"insert": "c", "documents": [{"_id": 1}]})
    return refused(s.user("ds_none")("ds", {"dataSize": "ds.c"}))


# 4. the catalog stages and $queryStats
@check("set", "listDatabases does not suffice for $listCatalog of everything")
def list_catalog_all(s):
    s.do("lca", {"create": "c", "validator": {"secret": 1}})
    return refused(s.user("lca", [(CLUSTER, ["listDatabases"])])("admin", agg(1, {"$listCatalog": {}})))


@check("set", "$listCatalog of a collection needs listIndexes too")
def list_catalog_one(s):
    s.do("lco", {"create": "c"})
    return refused(s.user("lco", [(on("lco", "c"), ["listCollections"])])("lco", agg("c", {"$listCatalog": {}})))


@check("set", "listDatabases does not suffice for $listClusterCatalog in admin")
def list_cluster_catalog(s): return refused(s.user("lcc", [(CLUSTER, ["listDatabases"])])("admin", agg(1, {"$listClusterCatalog": {}})))


@check("set", "$queryStats with plain names needs queryStatsReadTransformed too")
def query_stats(s): return refused(s.user("qs", [(CLUSTER, ["queryStatsRead"])])("admin", agg(1, {"$queryStats": {}})))


# 5. open cursors after the rights are gone
def fading(name, place, privileges, db, command, fill=None):
    """Opens a cursor with these rights, takes them away and asks for more."""
    def run(s):
        for i in range(3): s.do(name, {"create": f"c{i}"})
        u = s.user(name, privileges); r = u(db, command); assert r["ok"] == 1 and r["cursor"]["id"], r
        s.do("admin", {"updateRole": name, "privileges": []}); s.do(name, {"insert": "c0", "documents": [{"_id": "later"}]})
        c = r["cursor"]; d, coll = c["ns"].split(".", 1)
        for _ in range(3):
            r = u(d, {"getMore": Int64(c["id"]), "collection": coll, **({"maxTimeMS": 500} if "$changeStream" in str(command) else {})})
            if r["ok"] != 1 or r["cursor"]["nextBatch"]: break
        return refused(r)
    run.__name__ = name; check(place, f"a cursor stops when its rights are taken away: {name}")(run)


ANY, FEW = on(""), {"cursor": {"batchSize": 0}}
for place in ("set", "router"):
    p = "fade_" + place
    fading(p + "_stream_db", place, [(on(p + "_stream_db"), ["changeStream", "find"])], p + "_stream_db", agg(1, {"$changeStream": {}}))
    fading(p + "_stream_all", place, [(ANY, ["changeStream", "find"])], "admin", agg(1, {"$changeStream": {"allChangesForCluster": True}}))
    fading(p + "_collections", place, [(on(p + "_collections"), ["listCollections"])], p + "_collections", {"listCollections": 1, **FEW})
    fading(p + "_indexes", place, [(on(p + "_indexes"), ["listIndexes"])], p + "_indexes", {"listIndexes": "c0", **FEW})
    fading(p + "_current_op", place, [(CLUSTER, ["inprog"])], "admin", {**agg(1, {"$currentOp": {"allUsers": True}}), **FEW})
CATALOG = [(CLUSTER, ["listDatabases", "listClusterCatalog"]), ({"anyResource": True}, ["listCollections", "listIndexes"])]
fading("fade_list_catalog", "set", CATALOG, "admin", {**agg(1, {"$listCatalog": {}}), **FEW})
fading("fade_cluster_catalog", "set", CATALOG, "admin", {**agg(1, {"$listClusterCatalog": {}}), **FEW})


# 6. bypassDocumentValidation needs its right where the documents go
def bypass(name, command):
    def run(s):
        s.do(name, {"create": "strict", "validator": {"ok": True}}); s.do(name, {"insert": "from", "documents": [{"_id": 1}]})
        u = s.user(name, [(on(name, "from"), ["find", "bypassDocumentValidation"]), (on(name, "strict"), ["find", "insert", "update", "remove"])])
        r = u(name, {**command, "bypassDocumentValidation": True}); n = s.do(name, {"count": "strict"})["n"]
        return f"{n} document that breaks the rule was stored" if n else refused(r)
    run.__name__ = name; check("set", f"bypassDocumentValidation needs its right on the target: {name}")(run)


bypass("bypass_map_reduce", {"mapReduce": "from", **MAP, "out": {"merge": "strict"}})
bypass("bypass_merge", agg("from", {"$merge": "strict"}))
bypass("bypass_out", agg("from", {"$out": "strict"}))


# 7. explain at a router
@check("router", "explain of bulkWrite needs the rights on what would be written")
def explain_bulk(s):
    u = s.user("xb", [(on("admin"), ["find"])])
    return refused(u("admin", {"explain": {"bulkWrite": 1, "ops": [{"update": 0, "filter": {}, "updateMods": {"$set": {"a": 1}}}], "nsInfo": [{"ns": "config.shards"}]}}))


@check("router", "explain of mapReduce needs the rights on its target")
def explain_map_reduce(s):
    s.do("xm", {"insert": "c", "documents": [{"_id": 1}]})
    return refused(s.user("xm", [(on("xm", "c"), ["find"])])("xm", {"explain": {"mapReduce": "c", **MAP, "out": {"merge": "other"}}}))


# 8. stages inside others
@check("set", "$listSessions of all users inside $unionWith needs listSessions")
def nested_sessions(s):
    u = s.user("ns", [(on("config", "system.sessions"), ["find"])])
    return refused(u("config", agg("system.sessions", {"$unionWith": {"coll": "system.sessions", "pipeline": [{"$listSessions": {"allUsers": True}}]}})))


# 9. the name behind a UUID
@check("set", "aggregate with collectionUUID checks the rights before it names the collection")
def uuid_name(s):
    s.do("un", {"create": "hidden"}); s.do("un", {"create": "open"})
    i = next(c["info"]["uuid"] for c in s.do("un", {"listCollections": 1})["cursor"]["firstBatch"] if c["name"] == "hidden")
    return refused(s.user("un")("un", {**agg("open"), "collectionUUID": i}))


# 10. names of databases
@check("router", "listCollections does not tell whether a database exists")
def missing_database(s):
    s.do("there", {"create": "c"}); u = s.user("md"); r = u("there", {"listCollections": 1}); assert r.get("code") == DENIED, r
    return refused(u("not_there", {"listCollections": 1}))


# 11. options between routers and shards
@check("shard", "a user's write at a shard cannot be hidden from change streams")
def quiet_write(s):
    u = s.user("qw", roles=[{"role": "readWrite", "db": "qw"}])
    return refused(u("qw", {"insert": "c", "documents": [{"_id": 1}], "_quiet": True}), 40415)


@check("shard", "a user of a database at a shard cannot write to config.movedStatements")
def moved_note(s):
    u = s.user("mn", roles=[{"role": "readWrite", "db": "mn"}]); s.do("mn", {"insert": "c", "documents": [{"_id": 1}]})
    return refused(u("mn", {"delete": "c", "deletes": [{"q": {"_id": 1}, "limit": 1}], "_moved": {"lsid": lsid(9), "txnNumber": Int64(1), "stmt": 0}}), 40415)


def start(lab, real):
    """Ports of the replica set, the router and a shard."""
    key = f"{lab.home}/key"
    with open(key, "w") as f: f.write("a2V5" * 20)
    os.chmod(key, 0o400); KEY = ["--keyFile", key]
    def member(name, *more):
        s = (lab.mongod if real else lab.kalkidb)(name, *more, "--replSet", name, *KEY, "--auth")
        w = Wire(s.port); r = w.run({"replSetInitiate": {"_id": name, "members": [{"_id": 0, "host": f"127.0.0.1:{s.port}"}], **({"configsvr": True} if name == "config" else {})}, "$db": "admin"}); assert r["ok"] == 1, r
        end = time.time() + 30
        while not w.run({"hello": 1, "$db": "admin"}).get("isWritablePrimary"):
            assert time.time() < end, "no primary"; time.sleep(.05)
        if name != "config": boss(s)
        return s
    def boss(s): servers.command(s, {"createUser": "boss", "pwd": "pw", "roles": ["root"]})
    with concurrent.futures.ThreadPoolExecutor(4) as pool:
        rs, config, *shards = pool.map(lambda a: member(*a), [("rs",), ("config", "--configsvr"), ("shard0", "--shardsvr"), ("shard1", "--shardsvr")])
    program = [*mongodb.program("mongos"), "--bind_ip", "127.0.0.1"] if real else [lab.binary]
    router = lab.add("router", [*program, "--port", "{port}", "--configdb", f"config/127.0.0.1:{config.port}", *KEY]); boss(router)
    w = Wire(router.port, ("boss", "pw"))
    for i, s in enumerate(shards): r = w.run({"addShard": f"shard{i}/127.0.0.1:{s.port}", "$db": "admin"}); assert r["ok"] == 1, r
    return {"set": rs.port, "router": router.port, "shard": shards[0].port}


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--binary", default=os.path.join(HERE, "../../target/release/kalkidb")); p.add_argument("--mongodb", action="store_true"); p.add_argument("--only", default=""); p.add_argument("--show", action="store_true")
    a = p.parse_args(); signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))
    lab, bad = servers.Lab(os.path.abspath(a.binary)), 0
    try:
        ports = start(lab, a.mongodb)
        def run(c):
            name, place, what, f = c
            try: r = f(Place(ports[place]))
            except (AssertionError, Lost, Refused, OSError, KeyError) as e: r = "the check itself failed: " + "".join(traceback.format_exception(e)[-2:])[-600:]
            return {"test": f"permissions: {name}", "on": place, "what": what, "ok": r is None, **({"why": r} if r else {})}
        with concurrent.futures.ThreadPoolExecutor(4) as pool:
            for r in pool.map(run, [c for c in CHECKS if a.only in c[0]]): print(json.dumps(r), flush=True); bad += not r["ok"]
    finally: lab.close()
    print(f"{bad} failed", file=sys.stderr); sys.exit(bool(bad))


if __name__ == "__main__": main()
