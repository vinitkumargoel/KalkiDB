"""Signing in and out: the SCRAM exchange done by hand, wrong and hostile answers, several users on one connection, and rights that change while someone is connected."""
import base64
import hashlib
import hmac
import random
import socket
import struct

import bson
from bson import Int64

from cases._make import maker, no
from lib import Ref

SETS = [f"authInfo.{f}" for f in ("authenticatedUsers", "authenticatedUserRoles", "authenticatedUserPrivileges", "authenticatedUserPrivileges.*.actions")]
CASES, case, _ = maker("Users and security", on="auth", sets=SETS, ignore=["uuid"])


def on(client, cmd, who=None, **more):
    """A step on another connection, signed in as who when given: a name, whose password is always pw."""
    return {"run": cmd, "client": client, "user": (who, "pw", "@db") if who else None, **more}


def user(name="u", roles=("read",), **more):
    return {"createUser": name, "pwd": "pw", "roles": list(roles), **more}


STATUS = {"connectionStatus": 1}
FIND = {"find": "c", "sort": {"_id": 1}}
DOCS = {"c": [{"_id": i, "a": i % 3} for i in range(10)]}


# ---- the exchange by hand ----
class Wire:
    """One connection without a driver."""

    def __init__(self, port):
        # from an address of its own: ours lets those wait who send many wrong passwords
        self.s = socket.create_connection(("127.0.0.1", port), 20, (f"127.{random.randrange(1, 255)}.{random.randrange(255)}.{random.randrange(1, 255)}", 0))

    def ask(self, cmd, db="admin"):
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


HASH = {"SCRAM-SHA-1": "sha1", "SCRAM-SHA-256": "sha256"}


def digest(mech, name, pw):
    return hashlib.md5(f"{name}:mongo:{pw}".encode()).hexdigest() if mech == "SCRAM-SHA-1" else pw


def result(r):
    """What of a reply must agree: payloads are random, so only their shape."""
    keep = {k: r[k] for k in ("ok", "code", "codeName", "done", "conversationId") if k in r}
    if isinstance(r.get("payload"), str):
        r = {**r, "payload": base64.b64decode(r["payload"])}
    if "payload" in r:
        keep["payload"] = ",".join(p.split("=", 1)[0] for p in bytes(r["payload"]).decode().split(",")) if r["payload"] else ""
    return keep


def scram(w, db, mech="SCRAM-SHA-256", name="u", pw="pw", nonce="clientnonce", start=None, change=None, options=None, last=True, raw_name=None):
    """Signs in by hand. start and change replace the first and the final message; the result is every reply in short."""
    h = HASH[mech]
    bare = f"n={raw_name or name.replace('=', '=3D').replace(',', '=2C')},r={nonce}"
    a = w.ask({"saslStart": 1, "mechanism": mech, "payload": start if start is not None else ("n,," + bare).encode(), **({"options": options} if options else {})}, db)
    out = [result(a)]
    if not a["ok"]:
        return out
    first = bytes(a["payload"]).decode()
    p = dict(x.split("=", 1) for x in first.split(","))
    out.append({"iterations": int(p["i"]), "salt": len(base64.b64decode(p["s"])), "nonce continues": p["r"].startswith(nonce) and len(p["r"]) - len(nonce)})
    salted = hashlib.pbkdf2_hmac(h, digest(mech, name, pw).encode(), base64.b64decode(p["s"]), int(p["i"]))
    key = hmac.digest(salted, b"Client Key", h)
    final = f"c=biws,r={p['r']}"
    signed = f"{bare},{first},{final}".encode()
    proof = bytes(x ^ y for x, y in zip(key, hmac.digest(hashlib.new(h, key).digest(), signed, h)))
    message = f"{final},p={base64.b64encode(proof).decode()}"
    if change:
        message = change(message, proof, p)
    b = w.ask({"saslContinue": 1, "conversationId": a["conversationId"], "payload": message.encode() if isinstance(message, str) else message}, db)
    out.append(result(b))
    if b["ok"]:
        server = hmac.digest(hmac.digest(salted, b"Server Key", h), signed, h)
        out.append({"the server proves itself": bytes(b["payload"]) == b"v=" + base64.b64encode(server)})
        if not b["done"] and last:
            out.append(result(w.ask({"saslContinue": 1, "conversationId": a["conversationId"], "payload": b""}, db)))
    return out


def who(w):
    r = w.ask({"connectionStatus": 1})
    return sorted(u["user"] for u in r["authInfo"]["authenticatedUsers"])


def allowed(w, db):
    return result(w.ask({"find": "c"}, db))


def by_hand(feature, title, made=None, end=False, **how):
    """end: compare only how it ends, for names that MongoDB refuses at the first step. Ours answers those like known names, so that names cannot be tried out."""
    def run(x):
        x.run(made or {"createUser": "u", "pwd": "pw", "roles": ["read"]})
        w = Wire(x.port)
        out = scram(w, x.db.name, **how)
        try:
            return [out[-1].get("code") if end else out, who(w), allowed(w, x.db.name)]
        except ConnectionError:
            return [out, "closed"]
    case(feature, title, run)


def make(name="u", pw="pw", mechs=None):
    return {"createUser": name, "pwd": pw, "roles": ["read"], **({"mechanisms": mechs} if mechs else {})}


def without(field):
    return lambda m, proof, p: ",".join(x for x in m.split(",") if not x.startswith(field + "="))


def b64(b):
    return base64.b64encode(b).decode()


for M in HASH:
    size = hashlib.new(HASH[M]).digest_size
    by_hand(M, "by hand", mech=M)
    by_hand(M, "without the empty last step", mech=M, options={"skipEmptyExchange": True})
    by_hand(M, "without the empty last step, turned off", mech=M, options={"skipEmptyExchange": False})
    by_hand(M, "the last step left out", mech=M, last=False)
    by_hand(M, "a nonce of one character", mech=M, nonce="x")
    by_hand(M, "a nonce of 5000 characters", mech=M, nonce="n" * 5000)
    by_hand(M, "a wrong password", mech=M, pw="wrong")
    by_hand(M, "an empty password", mech=M, pw="")
    by_hand(M, "a password with a space more", mech=M, pw="pw ")
    by_hand(M, "a user that does not exist", end=True, mech=M, name="nobody")
    by_hand(M, "a name in other capitals", end=True, mech=M, name="U")
    by_hand(M, "an account of only the other mechanism", make(mechs=[m for m in HASH if m != M]), end=True, mech=M)
    by_hand(M, "an account of only this mechanism", make(mechs=[M]), mech=M)
    for title, n in (("an equals sign and a comma", "a=b,c"), ("other scripts", "用户é"), ("a space and an at sign", "a b@c"), ("a percent sign", "a%20b"), ("300 characters", "n" * 300)):
        by_hand(M, f"a name with {title}", make(n), mech=M, name=n)
    for title, pw in (("other scripts", "пароль é"), ("quotes and a backslash", "a\"b'c\\d"), ("a comma and an equals sign", "a,b=c"), ("3000 characters", "p" * 3000), ("spaces around it", "  pw  ")):
        by_hand(M, f"a password with {title}", make(pw=pw), mech=M, pw=pw)
    by_hand(M, "a comma in the name not escaped", make("a,b"), mech=M, name="a,b", raw_name="a,b")
    by_hand(M, "an escape that does not exist", make("a=b"), mech=M, name="a=b", raw_name="a=XXb")
    for title, start in {"empty": b"", "only the header": b"n,,", "no nonce": b"n,,n=u", "an empty nonce": b"n,,n=u,r=", "no name": b"n,,r=abcdefghijkl", "an empty name": b"n,,n=,r=abcdefghijkl", "name and nonce swapped": b"n,,r=abcdefghijkl,n=u", "channel binding wanted": b"p=tls-unique,,n=u,r=abcdefghijkl",
                         "channel binding possible": b"y,,n=u,r=abcdefghijkl", "another identity": b"n,a=root,n=u,r=abcdefghijkl", "an extension": b"n,,m=x,n=u,r=abcdefghijkl", "bytes that are no text": b"\xff\xfe\x00\x01" * 10, "a zero in the name": b"n,,n=u\0x,r=abcdefghijkl", "a megabyte": b"n,,n=u,r=" + b"a" * 1000000,
                         "no header": b"n=u,r=abcdefghijkl", "only commas": b"," * 50}.items():
        def run(x, start=start, M=M):
            x.run(make())
            w = Wire(x.port)
            try:
                return [result(w.ask({"saslStart": 1, "mechanism": M, "payload": start}, x.db.name)), who(w), allowed(w, x.db.name)]
            except ConnectionError:
                return "closed"
        case(M, f"first message: {title}", run)
    for title, change in {
        "empty": lambda m, proof, p: "", "no proof": without("p"), "no nonce": without("r"), "no channel": without("c"), "an empty proof": lambda m, proof, p: m.split(",p=")[0] + ",p=", "a proof of zeros": lambda m, proof, p, size=size: m.split(",p=")[0] + ",p=" + b64(bytes(size)),
        "a proof one byte short": lambda m, proof, p: m.split(",p=")[0] + ",p=" + b64(proof[:-1]), "a proof one byte long": lambda m, proof, p: m.split(",p=")[0] + ",p=" + b64(proof + b"\0"), "one bit of the proof wrong": lambda m, proof, p: m.split(",p=")[0] + ",p=" + b64(bytes([proof[0] ^ 1]) + proof[1:]),
        "a proof that is no base64": lambda m, proof, p: m.split(",p=")[0] + ",p=!!!!", "only the client's nonce": lambda m, proof, p: m.replace(p["r"], "clientnonce"), "another nonce": lambda m, proof, p: m.replace(p["r"], "x" * len(p["r"])), "the nonce cut short": lambda m, proof, p: m.replace(p["r"], p["r"][:-1]),
        "another channel": lambda m, proof, p: m.replace("c=biws", "c=eSws"), "the proof first": lambda m, proof, p: "p=" + b64(proof) + "," + m.split(",p=")[0], "something after the proof": lambda m, proof, p: m + ",x=1", "bytes that are no text": lambda m, proof, p: b"\xff" * 60, "the proof twice": lambda m, proof, p: m + ",p=" + b64(proof),
    }.items():
        by_hand(M, f"final message: {title}", mech=M, change=change)


def conversation(name, f, feature="SCRAM-SHA-256"):
    def run(x):
        x.run(make())
        return f(x, Wire(x.port), x.db.name)
    case(feature, name, run)


START = {"saslStart": 1, "mechanism": "SCRAM-SHA-256", "payload": b"n,,n=u,r=abcdefghijkl"}


def replay(x, w, db):
    """A proof seen on one connection is worth nothing on another, nor a second time."""
    seen = []
    scram(w, db, change=lambda m, proof, p: seen.append(m) or m)
    other = Wire(x.port)
    a = other.ask({**START, "payload": b"n,,n=u,r=clientnonce"}, db)
    b = other.ask({"saslContinue": 1, "conversationId": a["conversationId"], "payload": seen[0].encode()}, db)
    fresh = Wire(x.port)
    return [result(b), who(other), result(fresh.ask({"saslContinue": 1, "conversationId": 1, "payload": seen[0].encode()}, db)), who(fresh)]


conversation("a proof used again", replay)
conversation("continue without a start", lambda x, w, db: result(w.ask({"saslContinue": 1, "conversationId": 1, "payload": b"x"}, db)))
conversation("another conversation id", lambda x, w, db: [result(w.ask(START, db)), result(w.ask({"saslContinue": 1, "conversationId": 99, "payload": b"x"}, db))])
conversation("start twice, then finish the second", lambda x, w, db: [result(w.ask(START, db)), scram(w, db), who(w)])
conversation("a command in the middle", lambda x, w, db: [result(w.ask(START, db)), allowed(w, db), result(w.ask({"ping": 1}, db)), who(w)])
conversation("finished in another database", lambda x, w, db: [result(w.ask(START, db)), result(w.ask({"saslContinue": 1, "conversationId": 1, "payload": b"c=biws,r=abcdefghijkl,p=AAAA"}, "admin")), who(w)])
conversation("a user of another database", lambda x, w, db: [scram(w, "admin"), who(w)])
conversation("wrong, then right, on one connection", lambda x, w, db: [scram(w, db, pw="no"), scram(w, db), who(w), allowed(w, db)])
conversation("right, then wrong, on one connection", lambda x, w, db: [scram(w, db), scram(w, db, pw="no"), who(w), allowed(w, db)])
conversation("the same user twice", lambda x, w, db: [scram(w, db), scram(w, db), who(w)])
# (ours ends a connection with five wrong ones)
conversation("four wrong tries, then right", lambda x, w, db: [[scram(w, db, pw=str(i))[-1] for i in range(4)], scram(w, db)[-1], who(w)])


def second_user(x, w, db):
    x.run(make("v"))
    return [scram(w, db), scram(w, db, name="v"), who(w), allowed(w, db)]


conversation("two users of one database on one connection", second_user)
conversation("signed out, then in as another", lambda x, w, db: [x.run(make("v"))["ok"], scram(w, db), result(w.ask({"logout": 1}, db)), scram(w, db, name="v"), who(w)])
for title, cmd in {"mechanism unknown": {"mechanism": "SCRAM-MD5"}, "mechanism in small letters": {"mechanism": "scram-sha-256"}, "mechanism empty": {"mechanism": ""}, "mechanism a number": {"mechanism": 1}, "mechanism PLAIN": {"mechanism": "PLAIN", "payload": b"\0u\0pw"}, "mechanism GSSAPI": {"mechanism": "GSSAPI"},
                   "payload a text": {"payload": base64.b64encode(b"n,,n=u,r=abcdefghijkl").decode()}, "payload a number": {"payload": 5}, "payload null": {"payload": None}, "payload a document": {"payload": {}}, "autoAuthorize": {"autoAuthorize": 1}, "unknown option": {"x": 1}, "options a number": {"options": 1}, "option unknown": {"options": {"x": 1}}}.items():
    conversation(f"saslStart: {title}", lambda x, w, db, cmd=cmd: [result(w.ask({**START, **cmd}, db)), who(w)])
for field in ("mechanism", "payload"):
    conversation(f"saslStart without {field}", lambda x, w, db, field=field: [result(w.ask({k: v for k, v in START.items() if k != field}, db)), who(w)])
for title, cmd in {"no conversationId": {"payload": b"x"}, "no payload": {"conversationId": 1}, "conversationId a text": {"conversationId": "1", "payload": b"x"}, "conversationId a double": {"conversationId": 1.0, "payload": b"x"}, "payload a text": {"conversationId": 1, "payload": "x"}, "unknown option": {"conversationId": 1, "payload": b"x", "x": 1}}.items():
    conversation(f"saslContinue: {title}", lambda x, w, db, cmd=cmd: [result(w.ask(START, db)), result(w.ask({"saslContinue": 1, **cmd}, db)), who(w)])


def speculative(how):
    def run(x, w, db):
        r = w.ask({"hello": 1, "saslSupportedMechs": f"{db}.u", "speculativeAuthenticate": how(db)}, "admin")
        s = r.get("speculativeAuthenticate")
        return [r["ok"], r.get("code"), sorted(r.get("saslSupportedMechs", [])), result({"ok": 1, **s}) if s else None, who(w)]
    return run


conversation("inside hello", speculative(lambda db: {**START, "db": db}))
conversation("inside hello, a user that does not exist", speculative(lambda db: {**START, "payload": b"n,,n=ghost,r=abcdefghijkl", "db": db}))
conversation("inside hello, without the database", speculative(lambda db: START))
conversation("inside hello, a broken payload", speculative(lambda db: {**START, "payload": b"zzz", "db": db}))
conversation("inside hello, mechanism unknown", speculative(lambda db: {**START, "mechanism": "x", "db": db}))
conversation("inside hello, another command", speculative(lambda db: {"dropDatabase": 1, "db": db}))
conversation("inside hello, not a document", speculative(lambda db: 1))
conversation("inside hello, empty", speculative(lambda db: {}))
conversation("inside hello, SCRAM-SHA-1", speculative(lambda db: {**START, "mechanism": "SCRAM-SHA-1", "db": db}), "SCRAM-SHA-1")
# (ours answers for a name that nobody has as for one of the users there are, so another kind of user is only there where it is asked about)
for title, value in {"both": "@db.u", "a user that does not exist": "@db.ghost", "without a dot": "u", "empty": "", "only a dot": ".", "a name with dots": "@db.a.b", "a number": 1, "a document": {"user": "u", "db": "@db"}}.items():
    case("SCRAM-SHA-256", f"saslSupportedMechs: {title}", user(), *[user("a.b", mechanisms=["SCRAM-SHA-1"])] * (value == "@db.a.b"), {"run": {"hello": 1, "saslSupportedMechs": value}, "only": ["ok", "saslSupportedMechs"], "client": "x", "user": None, "sets": ["saslSupportedMechs"], "fails": title in ("a number", "without a dot", "empty")})

# ---- signing out ----
case("logout", "ends the rights", user(), on("a", FIND, "u"), on("a", {"logout": 1}), on("a", STATUS), on("a", FIND, fails=True), setup=DOCS)
case("logout", "twice, and without having signed in", user(), on("a", {"logout": 1}, "u"), on("a", {"logout": 1}, fails=True), on("b", {"logout": 1}, fails=True))
case("logout", "in another database", user(), on("a", {"logout": 1, "$db": "elsewhere"}, "u"), on("a", STATUS), on("a", FIND), setup=DOCS)
case("logout", "other connections stay signed in", user(), on("a", FIND, "u"), on("b", FIND, "u"), on("a", {"logout": 1}), on("b", FIND), on("a", FIND, fails=True), setup=DOCS)
case("logout", "with an open cursor", user(), on("a", {**FIND, "batchSize": 2}, "u", **{"as": "f"}), on("a", {"logout": 1}), on("a", {"getMore": Ref("f.cursor.id"), "collection": "c"}, fails=True), setup=DOCS, ignore=["cursor.id"])
case("logout", "unknown option", user(), on("a", {"logout": 1, "x": 1}, "u", fails=True), on("a", STATUS))

# ---- connectionStatus ----
case("connectionStatus", "nobody", on("a", STATUS), on("a", {**STATUS, "showPrivileges": True}))
case("connectionStatus", "one user", user(roles=["read", {"role": "dbAdmin", "db": "x"}]), on("a", STATUS, "u"), on("a", {**STATUS, "showPrivileges": False}))
case("connectionStatus", "privileges", {"createRole": "r", "privileges": [{"resource": {"db": "@db", "collection": "c"}, "actions": ["find", "insert"]}, {"resource": {"db": "@db", "collection": ""}, "actions": ["find"]}], "roles": []}, user(roles=["r"]), on("a", {**STATUS, "showPrivileges": True}, "u"))
case("connectionStatus", "privileges of a role inside a role", {"createRole": "r", "privileges": [{"resource": {"db": "@db", "collection": "c"}, "actions": ["find"]}], "roles": []}, {"createRole": "s", "privileges": [], "roles": ["r"]}, user(roles=["s"]), on("a", {**STATUS, "showPrivileges": True}, "u"))
case("connectionStatus", "unknown option", no({**STATUS, "x": 1}), no({**STATUS, "showPrivileges": "yes"}))
for c in CASES:
    if c["feature"] == "connectionStatus":
        c["area"] = "Other commands"

# ---- rights that change while the user is connected ----
LIVE = "Access control (--auth)"
FEW = {**FIND, "batchSize": 2}
MORE = {"getMore": Ref("f.cursor.id"), "collection": "c", "batchSize": 3}
INSERT = {"insert": "c", "documents": [{"_id": 100}]}
CURSOR = {"setup": DOCS, "ignore": ["cursor.id", "uuid"]}
WAYS = {
    "the role is revoked": ([user()], {"revokeRolesFromUser": "u", "roles": ["read"]}),
    "the user is dropped": ([user()], {"dropUser": "u"}),
    "all users are dropped": ([user()], {"dropAllUsersFromDatabase": 1}),
    "the roles are replaced": ([user()], {"updateUser": "u", "roles": [{"role": "read", "db": "elsewhere"}]}),
    "the custom role is dropped": ([{"createRole": "r", "privileges": [], "roles": ["read"]}, user(roles=["r"])], {"dropRole": "r"}),
    "the custom role loses its privilege": ([{"createRole": "r", "privileges": [{"resource": {"db": "@db", "collection": "c"}, "actions": ["find"]}], "roles": []}, user(roles=["r"])], {"revokePrivilegesFromRole": "r", "privileges": [{"resource": {"db": "@db", "collection": "c"}, "actions": ["find"]}]}),
    "a role inside the custom role is revoked": ([{"createRole": "s", "privileges": [], "roles": ["read"]}, {"createRole": "r", "privileges": [], "roles": ["s"]}, user(roles=["r"])], {"revokeRolesFromRole": "r", "roles": ["s"]}),
    "all roles are dropped": ([{"createRole": "r", "privileges": [], "roles": ["read"]}, user(roles=["r"])], {"dropAllRolesFromDatabase": 1}),
    "the custom role is emptied": ([{"createRole": "r", "privileges": [], "roles": ["read"]}, user(roles=["r"])], {"updateRole": "r", "roles": []}),
}
for title, (made, take) in WAYS.items():
    case(LIVE, f"while connected, {title}", *made, on("a", FIND, "u"), take, on("a", FIND, fails=True), on("a", {"count": "c"}, fails=True), on("a", STATUS), **CURSOR)
    case(LIVE, f"with an open cursor, {title}", *made, on("a", FEW, "u", **{"as": "f"}), on("a", MORE), take, on("a", MORE, fails=True), **CURSOR)
case(LIVE, "rights given while connected", user(roles=[]), on("a", FIND, "u", fails=True), {"grantRolesToUser": "u", "roles": ["read"]}, on("a", FIND), on("a", INSERT, fails=True), {"grantRolesToUser": "u", "roles": ["readWrite"]}, on("a", INSERT), {"revokeRolesFromUser": "u", "roles": ["readWrite"]}, on("a", INSERT, fails=True), on("a", FIND), **CURSOR)
case(LIVE, "rights given through a custom role while connected", {"createRole": "r", "privileges": [], "roles": []}, user(roles=["r"]), on("a", FIND, "u", fails=True), {"grantPrivilegesToRole": "r", "privileges": [{"resource": {"db": "@db", "collection": "c"}, "actions": ["find"]}]}, on("a", FIND), on("a", {"find": "other"}, fails=True), **CURSOR)
case(LIVE, "a new password while connected", user(), on("a", FIND, "u"), {"updateUser": "u", "pwd": "other"}, on("a", FIND), on("a", STATUS), **CURSOR)
case(LIVE, "dropped and made again while connected", user(), on("a", FIND, "u"), {"dropUser": "u"}, user(roles=["readWrite"]), on("a", FIND, fails=True), on("a", INSERT, fails=True), on("a", STATUS), on("b", FIND, "u"), **CURSOR)
case(LIVE, "dropped and made again, unnoticed in between", user(roles=["readWrite"]), on("a", INSERT, "u"), {"dropUser": "u"}, user(roles=["read"]), on("a", {"delete": "c", "deletes": [{"q": {}, "limit": 0}]}, fails=True), FIND, **CURSOR)
case(LIVE, "the user takes its own right away", user(roles=["readWrite", "userAdmin"]), on("a", INSERT, "u"), on("a", {"revokeRolesFromUser": "u", "roles": ["readWrite", "userAdmin"]}), on("a", FIND, fails=True), on("a", {"grantRolesToUser": "u", "roles": ["userAdmin"]}, fails=True), **CURSOR)
case(LIVE, "the user drops itself", user(roles=["userAdmin"]), on("a", {"dropUser": "u"}, "u"), on("a", {"usersInfo": 1}, fails=True), on("a", STATUS))
case(LIVE, "a long query is running when the role is revoked", user(), on("a", {"aggregate": "c", "pipeline": [{"$lookup": {"from": "c", "pipeline": [], "as": "x"}}, {"$sort": {"_id": 1}}, {"$project": {"n": {"$size": "$x"}}}], "cursor": {}}, "u", background=True, **{"as": "q"}), {"join": "q"}, {"revokeRolesFromUser": "u", "roles": ["read"]}, on("a", FIND, fails=True), **CURSOR)

# ---- cursors belong to who opened them ----
TWO = [user("u"), user("v")]
case(LIVE, "another user's cursor", *TWO, on("a", FEW, "u", **{"as": "f"}), on("b", MORE, "v", fails=True), on("b", {"killCursors": "c", "cursors": [Ref("f.cursor.id")]}, fails=True), on("a", MORE), setup=DOCS, ignore=["cursor.id", "cursorsKilled", "cursorsAlive"])
case(LIVE, "one's own cursor from another connection", user(), on("a", FEW, "u", **{"as": "f"}), on("b", MORE, "u"), on("a", MORE), **CURSOR)
case(LIVE, "an administrator reads another user's cursor", user(), on("a", FEW, "u", **{"as": "f"}), no(MORE), on("a", MORE), **CURSOR)
case(LIVE, "a cursor through another collection", user(), on("a", FEW, "u", **{"as": "f"}), on("a", {**MORE, "collection": "d"}, fails=True), on("a", {**MORE, "$db": "elsewhere"}, fails=True), on("a", MORE), **CURSOR)
case(LIVE, "a cursor id that does not exist", user(), on("a", {"getMore": Int64(123456789), "collection": "c"}, "u", fails=True), on("a", {"getMore": Int64(0), "collection": "c"}, fails=True), on("a", {"getMore": Int64(123456789), "collection": "c", "$db": "elsewhere"}, fails=True), **CURSOR)
