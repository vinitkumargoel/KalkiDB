#!/usr/bin/env python3
"""Runs every command as every kind of user on this server and on a real MongoDB, and compares who is refused.
usage: grid.py [--part roles|actions|narrow|nobody] [--show] [--binary target/release/kalkidb]
       grid.py --ours <port> --mongodb <port> [--user boss --password pw]     on servers already running with --auth

The users are:
  roles    one for each built-in role, held for one database and, where it exists, for admin
  actions  one for each single action MongoDB knows, on everything
  narrow   one for each single action, on one collection, on one database, and on the cluster alone
  nobody   a connection that has not signed in, and a user without roles
A cell is one user, one command and one database. Commands are written so that being allowed does no harm: they name things
that are not there or change nothing. Prints one JSON object per user and command, and exits with 1 if a cell differs."""
import argparse
import base64
import hashlib
import hmac
import json
import multiprocessing
import os
import socket
import struct
import sys

import bson
from bson import Int64, ObjectId

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "../harness"))
P = argparse.ArgumentParser()
P.add_argument("--binary", default=os.path.join(HERE, "../../target/release/kalkidb"))
P.add_argument("--ours", type=int)
P.add_argument("--mongodb", type=int)
P.add_argument("--user", default="boss")
P.add_argument("--password", default="pw")
P.add_argument("--part", action="append")
P.add_argument("--show", action="store_true", help="also explain every difference on stderr")
A = P.parse_args()
AREA, HOME = "Users and security", "grid_home"
ONE, TWO = "grid_one", "grid_two"


class Conn:
    def __init__(self, port):
        self.port = port
        self.s = socket.create_connection(("127.0.0.1", port), 60)
        self.s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        self.who = None

    def ask(self, db, cmd):
        body = b"\0" * 5 + bson.encode({**cmd, "$db": db})
        self.s.sendall(struct.pack("<iiii", 16 + len(body), 1, 0, 2013) + body)
        n = struct.unpack("<i", self.take(4))[0]
        return bson.decode(self.take(n - 4)[17:])

    def take(self, n):
        out = b""
        while len(out) < n:
            part = self.s.recv(n - len(out))
            if not part:
                raise ConnectionError("closed")
            out += part
        return out

    def sign_in(self, name, pw, db):
        bare = f"n={name},r={base64.b64encode(os.urandom(18)).decode()}"
        a = self.ask(db, {"saslStart": 1, "mechanism": "SCRAM-SHA-256", "payload": ("n,," + bare).encode(), "options": {"skipEmptyExchange": True}})
        if not a["ok"]:
            raise RuntimeError(f"port {self.port}: {name} cannot sign in: {a}")
        first = a["payload"].decode()
        p = dict(x.split("=", 1) for x in first.split(","))
        key = hmac.digest(hashlib.pbkdf2_hmac("sha256", pw.encode(), base64.b64decode(p["s"]), int(p["i"])), b"Client Key", "sha256")
        final = f"c=biws,r={p['r']}"
        proof = bytes(x ^ y for x, y in zip(key, hmac.digest(hashlib.sha256(key).digest(), f"{bare},{first},{final}".encode(), "sha256")))
        r = self.ask(db, {"saslContinue": 1, "conversationId": 1, "payload": f"{final},p={base64.b64encode(proof).decode()}".encode()})
        if not r["ok"]:
            raise RuntimeError(f"port {self.port}: {name} cannot sign in: {r}")
        return self


def admin(port):
    c = Conn(port)
    c.ask("admin", {"createUser": A.user, "pwd": A.password, "roles": ["root"]})  # only an empty server takes this
    return Conn(port).sign_in(A.user, A.password, "admin")


# ---- the commands ----
def stage(*pipeline, coll="c"):
    return {"aggregate": coll, "pipeline": list(pipeline), "cursor": {}}


READ_ROLE = [{"role": "read", "db": "@db"}]
PRIV = [{"resource": {"db": "@db", "collection": "c"}, "actions": ["find"]}]
SESSION = {"id": bson.Binary(b"0123456789abcdef", 4)}
# run in every database; @db is the one it runs in
ANYWHERE = {
    "find": {"find": "c", "limit": 1}, "find system.users": {"find": "system.users", "limit": 1}, "find system.roles": {"find": "system.roles", "limit": 1}, "find system.profile": {"find": "system.profile", "limit": 1}, "find system.js": {"find": "system.js", "limit": 1},
    "find system.version": {"find": "system.version", "limit": 1}, "find system.views": {"find": "system.views", "limit": 1}, "find system.buckets": {"find": "system.buckets.c", "limit": 1}, "find startup_log": {"find": "startup_log", "limit": 1}, "find oplog": {"find": "oplog.rs", "limit": 1},
    "find system.sessions": {"find": "system.sessions", "limit": 1}, "find noCursorTimeout": {"find": "c", "limit": 1, "noCursorTimeout": True},
    "count": {"count": "c"}, "distinct": {"distinct": "c", "key": "a"}, "getMore": {"getMore": Int64(77), "collection": "c"}, "killCursors": {"killCursors": "c", "cursors": [Int64(77)]},
    "insert": {"insert": "c", "documents": [{"_id": 1}]}, "insert bypassing the validator": {"insert": "c", "documents": [{"_id": 1}], "bypassDocumentValidation": True}, "insert system.js": {"insert": "system.js", "documents": [{"_id": "f", "value": 1}]}, "insert system.profile": {"insert": "system.profile", "documents": [{"_id": 1}]},
    "update": {"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$set": {"a": 1}}}]}, "update with upsert": {"update": "c", "updates": [{"q": {"_id": 1}, "u": {"$set": {"a": 1}}, "upsert": True}]}, "update system.users": {"update": "system.users", "updates": [{"q": {"_id": "none"}, "u": {"$set": {"a": 1}}}]},
    "delete": {"delete": "c", "deletes": [{"q": {"_id": 99}, "limit": 1}]}, "delete system.users": {"delete": "system.users", "deletes": [{"q": {"_id": "none"}, "limit": 1}]},
    "findAndModify": {"findAndModify": "c", "query": {"_id": 1}, "update": {"$set": {"a": 1}}}, "findAndModify with upsert": {"findAndModify": "c", "query": {"_id": 1}, "update": {"$set": {"a": 1}}, "upsert": True}, "findAndModify removing": {"findAndModify": "c", "query": {"_id": 99}, "remove": True},
    "aggregate": stage({"$match": {}}), "$out": stage({"$out": "grid_out"}), "$out to another database": stage({"$out": {"db": TWO, "coll": "grid_out"}}), "$merge": stage({"$merge": "grid_merge"}), "$merge that fails on new": stage({"$merge": {"into": "grid_merge", "whenNotMatched": "discard"}}),
    "$merge that only inserts": stage({"$merge": {"into": "grid_merge", "whenMatched": "keepExisting"}}), "$lookup": stage({"$lookup": {"from": "d", "localField": "a", "foreignField": "a", "as": "x"}}), "$lookup system.users": stage({"$lookup": {"from": "system.users", "pipeline": [], "as": "x"}}),
    "$unionWith": stage({"$unionWith": "d"}), "$graphLookup": stage({"$graphLookup": {"from": "d", "startWith": "$a", "connectFromField": "a", "connectToField": "b", "as": "x"}}), "$facet with $lookup": stage({"$facet": {"x": [{"$lookup": {"from": "d", "localField": "a", "foreignField": "a", "as": "x"}}]}}),
    "$collStats": stage({"$collStats": {"count": {}}}), "$collStats storage": stage({"$collStats": {"storageStats": {}}}), "$indexStats": stage({"$indexStats": {}}), "$planCacheStats": stage({"$planCacheStats": {}}), "$documents": stage({"$documents": [{"a": 1}]}, coll=1), "$listCatalog": stage({"$listCatalog": {}}),
    "$changeStream": stage({"$changeStream": {}}), "$changeStream of the database": stage({"$changeStream": {}}, coll=1), "aggregate explain": {"aggregate": "c", "pipeline": [], "explain": True}, "$listClusterCatalog": stage({"$listClusterCatalog": {}}, coll=1),
    "mapReduce": {"mapReduce": "c", "map": "function(){}", "reduce": "function(){}", "out": {"inline": 1}}, "mapReduce into a collection": {"mapReduce": "c", "map": "function(){}", "reduce": "function(){}", "out": "grid_mr"},
    "explain find": {"explain": {"find": "c"}}, "explain update": {"explain": {"update": "c", "updates": [{"q": {}, "u": {"$set": {"a": 1}}}]}}, "explain delete": {"explain": {"delete": "c", "deletes": [{"q": {}, "limit": 0}]}}, "explain aggregate": {"explain": stage()}, "explain count": {"explain": {"count": "c"}},
    "create": {"create": "grid_new"}, "create a view": {"create": "grid_view", "viewOn": "c", "pipeline": []}, "create a view of another": {"create": "grid_view2", "viewOn": "c", "pipeline": [{"$lookup": {"from": "d", "localField": "a", "foreignField": "a", "as": "x"}}]}, "drop": {"drop": "grid_nope"}, "drop system.profile": {"drop": "system.profile"},
    "createIndexes": {"createIndexes": "c", "indexes": [{"key": {"zz": 1}, "name": "zz_1"}]}, "dropIndexes": {"dropIndexes": "c", "index": "grid_nope"}, "listIndexes": {"listIndexes": "c"}, "listCollections": {"listCollections": 1}, "listCollections names": {"listCollections": 1, "nameOnly": True},
    "listCollections authorized": {"listCollections": 1, "nameOnly": True, "authorizedCollections": True}, "collMod": {"collMod": "c"}, "collStats": {"collStats": "c"}, "dbStats": {"dbStats": 1}, "dataSize": {"dataSize": "@db.c"}, "validate": {"validate": "c"}, "compact": {"compact": "grid_nope"}, "reIndex": {"reIndex": "grid_nope"},
    "convertToCapped": {"convertToCapped": "grid_nope", "size": 4096}, "cloneCollectionAsCapped": {"cloneCollectionAsCapped": "grid_nope", "toCollection": "grid_nope2", "size": 4096}, "dbHash": {"dbHash": 1}, "filemd5": {"filemd5": ObjectId(b"0" * 12), "root": "fs"}, "profile read": {"profile": -1}, "profile write": {"profile": 0},
    "planCacheClear": {"planCacheClear": "c"}, "planCacheSetFilter": {"planCacheSetFilter": "c", "query": {"a": 1}, "indexes": ["zz_1"]}, "planCacheListFilters": {"planCacheListFilters": "c"}, "planCacheClearFilters": {"planCacheClearFilters": "c"}, "validateDBMetadata": {"validateDBMetadata": 1, "apiParameters": {"version": "1", "strict": True}},
    "dbCheck": {"dbCheck": "grid_nope"}, "applyOps": {"applyOps": [{"op": "i", "ns": "@db.c", "o": {"_id": 1}}]}, "applyOps empty": {"applyOps": []}, "analyze": {"analyze": "c"}, "createSearchIndexes": {"createSearchIndexes": "c", "indexes": [{"definition": {"mappings": {"dynamic": True}}}]}, "listSearchIndexes": {"listSearchIndexes": "c"},
    "dropSearchIndex": {"dropSearchIndex": "c", "name": "x"}, "updateSearchIndex": {"updateSearchIndex": "c", "name": "x", "definition": {}}, "currentOp in this database": {"currentOp": 1}, "bulkWrite in this database": {"bulkWrite": 1, "ops": [{"insert": 0, "document": {"_id": 1}}], "nsInfo": [{"ns": "@db.c"}]},
    "createUser": {"createUser": "grid_u", "pwd": "x", "roles": []}, "createUser with a role": {"createUser": "grid_u", "pwd": "x", "roles": READ_ROLE}, "createUser with a role elsewhere": {"createUser": "grid_u", "pwd": "x", "roles": [{"role": "read", "db": "grid_three"}]}, "createUser with customData": {"createUser": "grid_u", "pwd": "x", "roles": [], "customData": {"a": 1}},
    "createUser with restrictions": {"createUser": "grid_u", "pwd": "x", "roles": [], "authenticationRestrictions": [{"clientSource": ["::1"]}]}, "updateUser pwd": {"updateUser": "grid_nobody", "pwd": "x"}, "updateUser customData": {"updateUser": "grid_nobody", "customData": {}}, "updateUser roles": {"updateUser": "grid_nobody", "roles": READ_ROLE},
    "updateUser restrictions": {"updateUser": "grid_nobody", "authenticationRestrictions": []}, "updateUser one's own password": {"updateUser": "@me", "pwd": "pw"}, "updateUser one's own customData": {"updateUser": "@me", "customData": {}}, "dropUser": {"dropUser": "grid_nobody"}, "grantRolesToUser": {"grantRolesToUser": "grid_nobody", "roles": READ_ROLE},
    "revokeRolesFromUser": {"revokeRolesFromUser": "grid_nobody", "roles": READ_ROLE}, "usersInfo": {"usersInfo": 1}, "usersInfo of oneself": {"usersInfo": "@me"}, "usersInfo of another": {"usersInfo": "grid_nobody"}, "usersInfo with credentials": {"usersInfo": 1, "showCredentials": True}, "usersInfo everywhere": {"usersInfo": {"forAllDBs": True}},
    "createRole": {"createRole": "grid_r", "privileges": [], "roles": []}, "createRole with a privilege": {"createRole": "grid_r", "privileges": PRIV, "roles": []}, "createRole with a role": {"createRole": "grid_r", "privileges": [], "roles": READ_ROLE}, "createRole with restrictions": {"createRole": "grid_r", "privileges": [], "roles": [], "authenticationRestrictions": [{"clientSource": ["::1"]}]},
    "updateRole": {"updateRole": "grid_none", "privileges": PRIV}, "updateRole roles": {"updateRole": "grid_none", "roles": READ_ROLE}, "dropRole": {"dropRole": "grid_none"}, "grantRolesToRole": {"grantRolesToRole": "grid_none", "roles": READ_ROLE}, "revokeRolesFromRole": {"revokeRolesFromRole": "grid_none", "roles": READ_ROLE},
    "grantPrivilegesToRole": {"grantPrivilegesToRole": "grid_none", "privileges": PRIV}, "revokePrivilegesFromRole": {"revokePrivilegesFromRole": "grid_none", "privileges": PRIV}, "rolesInfo": {"rolesInfo": 1}, "rolesInfo of a built-in role": {"rolesInfo": "read"}, "rolesInfo of another": {"rolesInfo": "grid_none"}, "rolesInfo of one's own": {"rolesInfo": {"role": "@role", "db": "@roledb"}},
    "invalidateUserCache": {"invalidateUserCache": 1}, "startSession": {"startSession": 1}, "endSessions": {"endSessions": [SESSION]}, "refreshSessions": {"refreshSessions": [SESSION]}, "killSessions": {"killSessions": [SESSION]}, "killSessions of all": {"killSessions": []}, "killAllSessions of nobody": {"killAllSessions": [{"user": "grid_nobody", "db": "x"}]},
    "killAllSessionsByPattern": {"killAllSessionsByPattern": [{"lsid": {**SESSION, "uid": bson.Binary(b"0" * 32)}}]}, "ping": {"ping": 1}, "hello": {"hello": 1}, "isMaster": {"isMaster": 1}, "buildInfo": {"buildInfo": 1}, "connectionStatus": {"connectionStatus": 1}, "whatsmyuri": {"whatsmyuri": 1}, "listCommands": {"listCommands": 1}, "hostInfo": {"hostInfo": 1},
    "serverStatus": {"serverStatus": 1}, "connPoolStats": {"connPoolStats": 1}, "features": {"features": 1}, "no such command": {"gridNope": 1}, "setProfilingFilterGlobally": {"setProfilingFilterGlobally": 1, "filter": "unset"}, "splitVector": {"splitVector": "@db.c", "keyPattern": {"_id": 1}, "maxChunkSize": 1},
}
# only in admin
ADMIN = {
    "listDatabases": {"listDatabases": 1}, "listDatabases names": {"listDatabases": 1, "nameOnly": True}, "listDatabases authorized false": {"listDatabases": 1, "nameOnly": True, "authorizedDatabases": False}, "listDatabases authorized true": {"listDatabases": 1, "nameOnly": True, "authorizedDatabases": True},
    "renameCollection": {"renameCollection": f"{ONE}.grid_nope", "to": f"{ONE}.grid_nope2"}, "renameCollection to another database": {"renameCollection": f"{ONE}.grid_nope", "to": f"{TWO}.grid_nope2"}, "renameCollection over another": {"renameCollection": f"{ONE}.grid_nope", "to": f"{ONE}.c", "dropTarget": True},
    "bulkWrite insert": {"bulkWrite": 1, "ops": [{"insert": 0, "document": {"_id": 1}}], "nsInfo": [{"ns": f"{ONE}.c"}]}, "bulkWrite update": {"bulkWrite": 1, "ops": [{"update": 0, "filter": {"_id": 1}, "updateMods": {"$set": {"a": 1}}}], "nsInfo": [{"ns": f"{ONE}.c"}]}, "bulkWrite upsert": {"bulkWrite": 1, "ops": [{"update": 0, "filter": {"_id": 1}, "updateMods": {"$set": {"a": 1}}, "upsert": True}], "nsInfo": [{"ns": f"{ONE}.c"}]},
    "bulkWrite delete": {"bulkWrite": 1, "ops": [{"delete": 0, "filter": {"_id": 99}}], "nsInfo": [{"ns": f"{ONE}.c"}]}, "bulkWrite in two databases": {"bulkWrite": 1, "ops": [{"insert": 0, "document": {"_id": 1}}, {"insert": 1, "document": {"_id": 1}}], "nsInfo": [{"ns": f"{ONE}.c"}, {"ns": f"{TWO}.c"}]},
    "$currentOp": stage({"$currentOp": {}}, coll=1), "$currentOp of all": stage({"$currentOp": {"allUsers": True}}, coll=1), "$currentOp idle": stage({"$currentOp": {"idleConnections": True, "idleSessions": True}}, coll=1), "$listLocalSessions": stage({"$listLocalSessions": {}}, coll=1), "$listLocalSessions of all": stage({"$listLocalSessions": {"allUsers": True}}, coll=1),
    "$queryStats": stage({"$queryStats": {}}, coll=1), "$querySettings": stage({"$querySettings": {}}, coll=1), "$listCatalog of all": stage({"$listCatalog": {}}, coll=1), "$changeStream of the cluster": stage({"$changeStream": {"allChangesForCluster": True}}, coll=1),
    "currentOp": {"currentOp": 1}, "currentOp of oneself": {"currentOp": 1, "$ownOps": True}, "killOp": {"killOp": 1, "op": 99999999}, "top": {"top": 1}, "getLog": {"getLog": "global"}, "getLog names": {"getLog": "*"}, "getCmdLineOpts": {"getCmdLineOpts": 1}, "getParameter": {"getParameter": 1, "logLevel": 1}, "getParameter all": {"getParameter": "*"},
    "setParameter": {"setParameter": 1, "logLevel": 0}, "lockInfo": {"lockInfo": 1}, "dropConnections": {"dropConnections": 1, "hostAndPort": ["example.invalid:1"]}, "fsync": {"fsync": 1}, "fsyncUnlock": {"fsyncUnlock": 1}, "logRotate": {"logRotate": 1, "comment": "grid"}, "setFeatureCompatibilityVersion": {"setFeatureCompatibilityVersion": "1.0", "confirm": True},
    "getDefaultRWConcern": {"getDefaultRWConcern": 1}, "setDefaultRWConcern": {"setDefaultRWConcern": 1, "defaultReadConcern": {"level": "local"}}, "getClusterParameter": {"getClusterParameter": "changeStreamOptions"}, "setClusterParameter": {"setClusterParameter": {"gridNope": {}}}, "setUserWriteBlockMode": {"setUserWriteBlockMode": 1, "global": False},
    "setQuerySettings": {"setQuerySettings": "0" * 64, "settings": {"queryFramework": "classic"}}, "removeQuerySettings": {"removeQuerySettings": "0" * 64}, "autoCompact": {"autoCompact": False}, "rotateCertificates": {"rotateCertificates": 1}, "shardingState": {"shardingState": 1}, "getShardMap": {"getShardMap": 1}, "configureQueryAnalyzer": {"configureQueryAnalyzer": f"{ONE}.c", "mode": "off"},
    "analyzeShardKey": {"analyzeShardKey": f"{ONE}.c", "key": {"_id": 1}}, "appendOplogNote": {"appendOplogNote": 1, "data": {}}, "replSetGetStatus": {"replSetGetStatus": 1}, "replSetGetConfig": {"replSetGetConfig": 1}, "replSetFreeze": {"replSetFreeze": 0}, "replSetInitiate": {"replSetInitiate": {"_id": "x"}}, "replSetReconfig": {"replSetReconfig": {}}, "replSetStepDown": {"replSetStepDown": 1},
    "replSetMaintenance": {"replSetMaintenance": False}, "replSetSyncFrom": {"replSetSyncFrom": "x:1"}, "replSetResizeOplog": {"replSetResizeOplog": 1, "size": 990.0}, "replSetAbortPrimaryCatchUp": {"replSetAbortPrimaryCatchUp": 1}, "getDiagnosticData": {"getDiagnosticData": 1}, "rotateFTDC": {"rotateFTDC": 1}, "abortTransaction": {"abortTransaction": 1}, "commitTransaction": {"commitTransaction": 1},
}
# never in admin: an allowed one would remove the users and roles of this test
OUTSIDE = {"dropDatabase": {"dropDatabase": 1}, "dropAllUsersFromDatabase": {"dropAllUsersFromDatabase": 1}}
# takes built-in roles of that database from everyone too, so it runs at the end, one user at a time
LAST = [("dropAllRolesFromDatabase", db, {"dropAllRolesFromDatabase": 1}) for db in (ONE, TWO)]
CELLS = [(n, db, c) for n, c in ANYWHERE.items() for db in (ONE, TWO, "admin", "config", "local")] + [(n, "admin", c) for n, c in ADMIN.items()] + [(n, db, c) for n, c in OUTSIDE.items() for db in (ONE, TWO)]
SETUP = [(db, c) for db in (ONE, TWO) for c in ({"insert": "c", "documents": [{"_id": i, "a": 1} for i in range(3)]}, {"insert": "d", "documents": [{"_id": 1, "a": 1}]})]


def fill(v, who, db):
    if isinstance(v, str):
        for a, b in (("@db", db), ("@me", who["name"]), ("@roledb", who["roles"][0]["db"] if who["roles"] else "admin"), ("@role", who["roles"][0]["role"] if who["roles"] else "read")):
            v = v.replace(a, b)
        return v
    if isinstance(v, dict):
        return {k: fill(x, who, db) for k, x in v.items()}
    if isinstance(v, list):
        return [fill(x, who, db) for x in v]
    return v


# ---- the users ----
def users(real):
    """Every user to try: name, roles, custom roles to make first, and the feature its results count for."""
    kinds = set(A.part or ("roles", "actions", "narrow", "nobody"))
    out = []
    if "roles" in kinds:
        names = [r["role"] for r in real.ask("admin", {"rolesInfo": 1, "showBuiltinRoles": True})["roles"] if r["isBuiltin"]]
        plain = [r["role"] for r in real.ask(ONE, {"rolesInfo": 1, "showBuiltinRoles": True})["roles"] if r["isBuiltin"]]
        out += [{"name": f"{r}_admin", "roles": [{"role": r, "db": "admin"}], "make": [], "feature": f"Built-in role: {r}"} for r in sorted(names)]
        out += [{"name": f"{r}_{db}", "roles": [{"role": r, "db": db}], "make": [], "feature": f"Built-in role: {r}"} for r in sorted(plain) for db in (ONE, "local", "config")]
    if kinds & {"actions", "narrow"}:
        held = real.ask("admin", {"rolesInfo": 1, "showBuiltinRoles": True, "showPrivileges": True})["roles"]
        for a in sorted({a for r in held if r["isBuiltin"] for p in r["privileges"] for a in p["actions"]} | {"anyAction"}):
            forms = {"everywhere": [{"db": "", "collection": ""}, {"cluster": True}]} if "actions" in kinds else {}
            if "narrow" in kinds:
                forms.update({"one collection": [{"db": ONE, "collection": "c"}], "one database": [{"db": ONE, "collection": ""}], "the cluster": [{"cluster": True}], "one name": [{"db": "", "collection": "c"}], "anything": [{"anyResource": True}]})
            for form, resources in forms.items():
                name = f"{a}_{form.replace(' ', '_')}"
                out.append({"name": name, "roles": [{"role": name, "db": "admin"}], "make": [{"resource": r, "actions": [a]} for r in resources], "feature": "Custom roles"})
    if "nobody" in kinds:
        out += [{"name": "no_roles", "roles": [], "make": [], "feature": "Access control (--auth)"}, {"name": None, "roles": [], "make": [], "feature": "Access control (--auth)"}]
    return out


def prepare(port, people):
    c = admin(port)
    # what an earlier run left
    for db in (HOME, ONE, TWO):
        c.ask(db, {"dropAllUsersFromDatabase": 1})
        c.ask(db, {"dropAllRolesFromDatabase": 1})
        c.ask(db, {"dropDatabase": 1})
    for db, cmd in SETUP:
        c.ask(db, cmd)
    failed = {}
    for p in people:
        if p["make"]:
            c.ask("admin", {"dropRole": p["name"]})
            r = c.ask("admin", {"createRole": p["name"], "privileges": p["make"], "roles": []})
            if not r["ok"]:
                failed[p["name"]] = r["errmsg"]
                continue
        if p["name"]:
            r = c.ask(HOME, {"createUser": p["name"], "pwd": "pw", "roles": p["roles"], "mechanisms": ["SCRAM-SHA-256"]})
            if not r["ok"]:
                failed[p["name"]] = r["errmsg"]
    return failed


def verdict(r):
    """allowed also covers a command that got past the check and then failed, except where that is only for want of the feature."""
    if r["ok"]:
        errors = r.get("writeErrors") or []
        return "refused" if any(e.get("code") == 13 for e in errors) else "allowed"
    return {13: "refused", 59: "no such command", 115: "not supported", 40324: "no such stage"}.get(r["code"], "allowed")


def row(port, person, cells=CELLS):
    """What this user may do, cell by cell."""
    c = Conn(port)
    if person["name"]:
        c.sign_in(person["name"], "pw", HOME)
    out = []
    for _, db, cmd in cells:
        try:
            r = c.ask(db, fill(cmd, person if person["name"] else {**person, "name": "x"}, db))
            out.append((verdict(r), str(r.get("errmsg", "ok"))[:160], bool(r["ok"])))
        except (ConnectionError, OSError) as e:
            out.append(("connection lost", str(e), False))
            c = Conn(port)
            if person["name"]:
                c.sign_in(person["name"], "pw", HOME)
    return out


def task(job):
    return job[0], job[1]["name"], row(*job)


def last(port, people, rows):
    c = admin(port)
    for p in people:
        got = row(port, p, LAST)
        rows[port, p["name"]] += got
        for (_, db, _), r in zip(LAST, got):
            for q in people if r[0] == "allowed" else ():
                if q["roles"] and q["roles"][0]["db"] == db:
                    c.ask(HOME, {"updateUser": q["name"], "roles": q["roles"]})


def cleanup(port, people):
    c = admin(port)
    for db in (HOME, ONE, TWO, "admin", "config", "local"):
        c.ask(db, {"dropUser": "grid_u"})
        c.ask(db, {"dropRole": "grid_r"})
        for coll in ("grid_out", "grid_merge", "grid_new", "grid_view", "grid_view2", "grid_mr"):
            c.ask(db, {"drop": coll})
        if db not in ("admin", "config", "local"):
            c.ask(db, {"dropAllUsersFromDatabase": 1})
            c.ask(db, {"dropDatabase": 1})
    for db in ("admin", "config"):
        c.ask(db, {"drop": "c"})
    for p in people:
        if p["make"]:
            c.ask("admin", {"dropRole": p["name"]})


lab = None
if not (A.ours and A.mongodb):
    from servers import ADMIN as BOSS, Lab
    lab = Lab(A.binary)
    pair = lab.pair("auth")
    A.ours, A.mongodb, (A.user, A.password, _) = pair.ours.port, pair.real.port, BOSS
try:
    people = users(admin(A.mongodb))
    missing = {port: prepare(port, people) for port in (A.mongodb, A.ours)}
    if missing[A.mongodb]:
        sys.exit(f"MongoDB refused to make: {missing[A.mongodb]}")
    rows, bad, cells, holes = {}, 0, 0, 0
    with multiprocessing.get_context("fork").Pool(4) as pool:   # forkserver, the default from Python 3.14, would import this file again
        for port, name, r in pool.imap_unordered(task, [(port, p) for port in {A.mongodb, A.ours} for p in people if p["name"] not in missing[port]], 4):
            rows[port, name] = r
    for port in {A.mongodb, A.ours}:
        last(port, [p for p in people if p["name"] not in missing[port]], rows)
    for p in people:
        a, b = rows[A.mongodb, p["name"]], rows.get((A.ours, p["name"]))
        per = {}
        for i, (name, db, _) in enumerate(CELLS + LAST):
            cells += 1
            ours = b[i] if b else ("cannot be made: " + missing[A.ours][p["name"]], "", False)
            if a[i][0] != ours[0]:
                hole = a[i][0] == "refused" and ours[2]
                holes += hole
                per.setdefault(name, []).append(f"{db}: MongoDB {a[i][0]}, ours {ours[0]}{' AND DID IT' if hole else ''}")
                if A.show:
                    print(p["name"], name, db, a[i], ours, file=sys.stderr)
            else:
                per.setdefault(name, [])
        for name, wrong in per.items():
            bad += len(wrong)
            print(json.dumps({"id": f"grid {p['name'] or 'not signed in'}: {name}", "area": AREA, "feature": p["feature"], "status": "fail" if wrong else "pass", "detail": "; ".join(wrong)[:400]}))
    for port in (A.mongodb, A.ours):
        cleanup(port, people)
    print(f"{cells} checks of who may do what, {bad} differ, {holes} of them done although MongoDB refuses", file=sys.stderr)
finally:   # also when MongoDB refuses a role, or a worker fails: our servers and their data would stay
    if lab:
        lab.close()
sys.exit(bad > 0)
