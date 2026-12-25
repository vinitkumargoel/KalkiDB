"""Making, changing, showing and removing users. Every user lives in the case's own database, so cases can run side by side."""
from bson import Binary, Int64, ObjectId

AREA = "Users and security"
CASES = []
SALTS = ["users.*.userId", "users.*.credentials.*.salt", "users.*.credentials.*.storedKey", "users.*.credentials.*.serverKey"]
SETS = ["users.*.roles", "users.*.mechanisms", "users.*.inheritedRoles", "users.*.inheritedPrivileges", "users.*.inheritedPrivileges.*.actions"]
READ, WRITE = {"role": "read", "db": "@db"}, {"role": "readWrite", "db": "@db"}
ANY = {"role": "readAnyDatabase", "db": "admin"}


def case(feature, name, *steps, **more):
    CASES.append({"area": AREA, "feature": feature, "name": name, "on": "auth", "steps": list(steps), "ignore": SALTS, "sets": SETS, **more})


def no(cmd, **more):
    """A step that MongoDB refuses."""
    return {"run": cmd, "fails": True, **more}


def user(name="u", **more):
    return {"createUser": name, "pwd": "pw", "roles": [], **more}


def show(who=1, **more):
    return {"usersInfo": who, **more}


def table(feature, rows, before=(), after=(), ok=True):
    """One case per row: the steps before, the command, the steps after."""
    for name, cmd in rows.items():
        steps = cmd if isinstance(cmd, list) else [cmd]
        case(feature, name, *before, *(steps if ok else [no(c) for c in steps]), *after)


ALL = show(showCredentials=True, showPrivileges=False)
FULL = show("u", showCredentials=True, showPrivileges=True, showAuthenticationRestrictions=True)
IP = [{"clientSource": ["127.0.0.1"]}]
DEEP = {}
for _ in range(60):
    DEEP = {"a": DEEP}

# ---- createUser ----
table("createUser", {
    "mechanism twice": user(mechanisms=["SCRAM-SHA-256", "SCRAM-SHA-256"]),
    "role __system": user(roles=[{"role": "__system", "db": "admin"}]),
    "role with an unknown field": user(roles=[{**READ, "x": 1}]),
    "no roles": user(),
    "role as text": user(roles=["read"]),
    "role as document": user(roles=[READ]),
    "role of another database": user(roles=[{"role": "read", "db": "elsewhere"}]),
    "role of a database that is not there": user(roles=[{"role": "readWrite", "db": "never_made"}]),
    "roles of admin": user(roles=[{"role": "root", "db": "admin"}, {"role": "clusterMonitor", "db": "admin"}]),
    "roles in both forms": user(roles=["dbAdmin", {"role": "read", "db": "x"}, "readWrite"]),
    "the same role twice": user(roles=["read", "read", READ]),
    "role document with fields swapped": user(roles=[{"db": "@db", "role": "read"}]),
    "fields in another order": {"createUser": "u", "roles": ["read"], "customData": {"a": 1}, "mechanisms": ["SCRAM-SHA-256"], "pwd": "pw"},
    "customData empty": user(customData={}),
    "customData of many types": user(customData={"n": 1, "l": Int64(5), "d": 1.5, "a": [1, {"b": None}], "bin": Binary(b"\0\1"), "id": ObjectId(b"abcdefghijkl"), "$odd": 1, "a.b": 2, "": 3}),
    "customData deep": user(customData=DEEP),
    "customData long": user(customData={"t": "x" * 100000}),
    "customData names a role": user(customData={"roles": [{"role": "root", "db": "admin"}]}),
    "only SCRAM-SHA-1": user(mechanisms=["SCRAM-SHA-1"]),
    "only SCRAM-SHA-256": user(mechanisms=["SCRAM-SHA-256"]),
    "both mechanisms named": user(mechanisms=["SCRAM-SHA-256", "SCRAM-SHA-1"]),
    "both mechanisms the other way round": user(mechanisms=["SCRAM-SHA-1", "SCRAM-SHA-256"]),
    "digestPassword true": user(digestPassword=True),
    "digestPassword null": user(digestPassword=None),
    "digestPassword false with SCRAM-SHA-1": user(digestPassword=False, mechanisms=["SCRAM-SHA-1"], pwd="0123456789abcdef0123456789abcdef"),
    "digestPassword false with a password that is no digest": user(digestPassword=False, mechanisms=["SCRAM-SHA-1"]),
    "clientSource": user(authenticationRestrictions=IP),
    "serverAddress": user(authenticationRestrictions=[{"serverAddress": ["10.0.0.1"]}]),
    "both restrictions, ranges and IPv6": user(authenticationRestrictions=[{"clientSource": ["10.0.0.0/8", "::1"], "serverAddress": ["127.0.0.0/8", "fe80::/10"]}, {"clientSource": ["192.168.1.7"]}]),
    "restrictions empty": user(authenticationRestrictions=[]),
    "name with a dot": user("a.b"),
    "name with a space": user(" a b "),
    "name with a dollar sign": user("$u"),
    "name with a slash and colon": user("a/b:c@d"),
    "name with an equals sign and comma": user("a=b,c=2C"),
    "name in other scripts": user("пользователь用户😀"),
    "name of 1000 characters": user("u" * 1000),
    "name __system": user("__system"),
    "password in other scripts": user(pwd="пароль密码é"),
    "password of 10000 characters": user(pwd="p" * 10000),
    "password with control characters under SCRAM-SHA-1": user(pwd="a\x07b", mechanisms=["SCRAM-SHA-1"]),
    "comment": user(comment={"why": "test"}),
    "writeConcern majority": user(writeConcern={"w": "majority", "wtimeout": 1000}),
    "writeConcern 1": user(writeConcern={"w": 1}),
    "maxTimeMS": user(maxTimeMS=60000),
}, after=[ALL, FULL])
for m in (["SCRAM-SHA-1"], ["SCRAM-SHA-256"]):
    case("createUser", f"signs in after {m[0]} only", user("u", roles=["read"], mechanisms=m), {"hello": 1, "saslSupportedMechs": "@db.u"}, only=["saslSupportedMechs", "ok"])

table("createUser", {
    "password with an unassigned character": user(pwd="пароль密码😀"),
    "restriction as text": user(authenticationRestrictions=[{"clientSource": "127.0.0.1"}]),
    "no pwd": {"createUser": "u", "roles": []},
    "pwd empty": user(pwd=""),
    "pwd a number": user(pwd=5),
    "pwd null": user(pwd=None),
    "no roles field": {"createUser": "u", "pwd": "pw"},
    "roles null": user(roles=None),
    "roles a text": user(roles="read"),
    "roles a document": user(roles=READ),
    "role a number": user(roles=[5]),
    "role an empty text": user(roles=[""]),
    "role an empty document": user(roles=[{}]),
    "role without its database": user(roles=[{"role": "read"}]),
    "role without its name": user(roles=[{"db": "@db"}]),
    "role name a number": user(roles=[{"role": 1, "db": "@db"}]),
    "role database a number": user(roles=[{"role": "read", "db": 1}]),
    "role that does not exist": user(roles=["nope"]),
    "one good role, one that does not exist": user(roles=["read", "nope"]),
    "role of admin asked in another database": user(roles=["root"]),
    "readAnyDatabase outside admin": user(roles=["readAnyDatabase"]),
    "clusterAdmin outside admin": user(roles=["clusterAdmin"]),
    "role in other capitals": user(roles=["Read"]),
    "name empty": user(""),
    "name a number": user(1),
    "name null": user(None),
    "name a document": user({"user": "u", "db": "@db"}),
    "name with a zero character": user("a\0b"),
    "customData a text": user(customData="x"),
    "customData a list": user(customData=[1]),
    "customData a number": user(customData=1),
    "mechanisms empty": user(mechanisms=[]),
    "mechanism unknown": user(mechanisms=["SCRAM-SHA-512"]),
    "mechanism in small letters": user(mechanisms=["scram-sha-256"]),
    "mechanism PLAIN": user(mechanisms=["PLAIN"]),
    "mechanism MONGODB-X509": user(mechanisms=["MONGODB-X509"]),
    "mechanisms a text": user(mechanisms="SCRAM-SHA-256"),
    "mechanism a number": user(mechanisms=[1]),
    "one good mechanism, one unknown": user(mechanisms=["SCRAM-SHA-256", "x"]),
    "digestPassword false": user(digestPassword=False),
    "digestPassword false with SCRAM-SHA-256": user(digestPassword=False, mechanisms=["SCRAM-SHA-256"]),
    "digestPassword a text": user(digestPassword="yes"),
    "password with a control character": user(pwd="a\x07b"),
    "password that mixes directions": user(pwd="\u0627a1"),
    "restriction that is no address": user(authenticationRestrictions=[{"clientSource": ["example.com"]}]),
    "restriction range too long": user(authenticationRestrictions=[{"clientSource": ["10.0.0.0/33"]}]),
    "restriction with an unknown field": user(authenticationRestrictions=[{"from": ["127.0.0.1"]}]),
    "restriction empty": user(authenticationRestrictions=[{}]),
    "restriction not a list": user(authenticationRestrictions={"clientSource": ["127.0.0.1"]}),
    "restriction address a number": user(authenticationRestrictions=[{"clientSource": [1]}]),
    "restriction address empty": user(authenticationRestrictions=[{"clientSource": [""]}]),
    "unknown option": user(passwordHint="x"),
    "option twice in other capitals": user(PWD="pw"),
    "writeConcern of 5 members": user(writeConcern={"w": 5}),
    "writeConcern of the wrong type": user(writeConcern=1),
    "readConcern snapshot": user(readConcern={"level": "snapshot"}),
}, after=[ALL], ok=False)
case("createUser", "the same name twice", user(roles=["read"], customData={"a": 1}), no(user(pwd="other", roles=["dbOwner"])), FULL)
case("createUser", "the same name in two databases", user(roles=["read"]), {**user(roles=["readWrite"]), "$db": "@db_2"}, show(), {**show(), "$db": "@db_2"},
     {"dropUser": "u", "$db": "@db_2"}, show())
case("createUser", "names that differ only in capitals", user("Bob"), user("bob"), show())
case("createUser", "names that look alike", user("caf\u00e9"), user("cafe\u0301"), show())
case("createUser", "in the local database", no({**user("@db_u"), "$db": "local"}))
case("createUser", "in the config database", {**user("@db_u"), "$db": "config"}, {"usersInfo": "@db_u", "$db": "config"}, {"dropUser": "@db_u", "$db": "config"})
case("createUser", "again after dropUser", user(customData={"a": 1}, roles=["read"]), {"dropUser": "u"}, user(), FULL)
case("createUser", "with a role made before", {"createRole": "r", "privileges": [], "roles": ["read"]}, user(roles=["r"]), FULL)
case("createUser", "a hundred users", *[user(f"u{i:03}", roles=["read"] if i % 2 else [], mechanisms=["SCRAM-SHA-1"]) for i in range(100)], show())
case("createUser", "in $external with a password", no({**user("@db_x"), "$db": "$external"}))
case("createUser", "in $external without one", {"createUser": "CN=@db", "roles": [READ], "$db": "$external"}, {"usersInfo": "CN=@db", "showCredentials": True, "$db": "$external"},
     no({"updateUser": "CN=@db", "pwd": "x", "$db": "$external"}), {"updateUser": "CN=@db", "roles": [WRITE], "$db": "$external"}, {"usersInfo": "CN=@db", "$db": "$external"}, {"dropUser": "CN=@db", "$db": "$external"})
case("createUser", "in $external with a mechanism", {"createUser": "CN=@db_m", "roles": [], "mechanisms": ["SCRAM-SHA-1"], "$db": "$external"},
     {"usersInfo": "CN=@db_m", "$db": "$external"}, {"dropUser": "CN=@db_m", "$db": "$external"})

# ---- updateUser ----
MADE = [{"createRole": "r", "privileges": [], "roles": []}, user(roles=["read"], customData={"a": 1}), user("other", roles=["read"])]
table("updateUser", {
    "restriction that is no address": {"updateUser": "u", "authenticationRestrictions": [{"clientSource": ["x"]}]},
    "roles": {"updateUser": "u", "roles": ["readWrite", "r", ANY]},
    "roles to none": {"updateUser": "u", "roles": []},
    "roles twice": {"updateUser": "u", "roles": ["r", "r"]},
    "pwd": {"updateUser": "u", "pwd": "new"},
    "customData": {"updateUser": "u", "customData": {"b": 2}},
    "customData empty": {"updateUser": "u", "customData": {}},
    "everything at once": {"updateUser": "u", "pwd": "new", "roles": ["dbOwner"], "customData": {"c": [1]}, "mechanisms": ["SCRAM-SHA-1"], "authenticationRestrictions": IP},
    "fewer mechanisms": {"updateUser": "u", "mechanisms": ["SCRAM-SHA-256"]},
    "fewer mechanisms, twice": [{"updateUser": "u", "mechanisms": ["SCRAM-SHA-1"]}, {"updateUser": "u", "pwd": "x", "mechanisms": ["SCRAM-SHA-256"]}],
    "pwd keeps both mechanisms": [{"updateUser": "u", "mechanisms": ["SCRAM-SHA-1"]}, {"updateUser": "u", "pwd": "x"}],
    "restrictions": {"updateUser": "u", "authenticationRestrictions": IP},
    "restrictions taken away": [{"updateUser": "u", "authenticationRestrictions": IP}, {"updateUser": "u", "authenticationRestrictions": []}],
    "to what it is already": {"updateUser": "u", "roles": ["read"], "customData": {"a": 1}},
    "comment and writeConcern": {"updateUser": "u", "roles": [], "comment": "c", "writeConcern": {"w": 1}},
    "digestPassword false": {"updateUser": "u", "pwd": "0123456789abcdef0123456789abcdef", "digestPassword": False, "mechanisms": ["SCRAM-SHA-1"]},
}, before=MADE, after=[ALL, FULL])
table("updateUser", {
    "nothing to change": {"updateUser": "u"},
    "a user that does not exist": {"updateUser": "nobody", "roles": []},
    "a user of another database": {"updateUser": "u", "roles": [], "$db": "@db_2"},
    "name empty": {"updateUser": "", "roles": []},
    "name a number": {"updateUser": 1, "roles": []},
    "name a document": {"updateUser": {"user": "u", "db": "@db"}, "roles": []},
    "role that does not exist": {"updateUser": "u", "roles": ["read", "nope"], "customData": {"b": 1}},
    "roles null": {"updateUser": "u", "roles": None},
    "pwd empty": {"updateUser": "u", "pwd": ""},
    "pwd a number": {"updateUser": "u", "pwd": 1},
    "customData a text": {"updateUser": "u", "customData": "x"},
    "mechanisms empty": {"updateUser": "u", "mechanisms": []},
    "mechanism unknown": {"updateUser": "u", "mechanisms": ["x"]},
    "digestPassword without pwd": {"updateUser": "u", "digestPassword": True},
    "a new name": {"updateUser": "u", "user": "v"},
    "unknown option": {"updateUser": "u", "roles": [], "x": 1},
}, before=MADE, after=[ALL], ok=False)
case("updateUser", "a mechanism added without the password", user(mechanisms=["SCRAM-SHA-256"]), no({"updateUser": "u", "mechanisms": ["SCRAM-SHA-1"]}), no({"updateUser": "u", "mechanisms": ["SCRAM-SHA-1", "SCRAM-SHA-256"]}), ALL)

# ---- dropUser, dropAllUsersFromDatabase ----
table("dropUser", {"one of two": {"dropUser": "u"}, "both": [{"dropUser": "u"}, {"dropUser": "other"}], "with comment and writeConcern": {"dropUser": "u", "comment": 1, "writeConcern": {"w": "majority"}}}, before=MADE, after=[show()])
table("dropUser", {"that does not exist": {"dropUser": "nobody"}, "of another database": {"dropUser": "u", "$db": "@db_2"}, "name empty": {"dropUser": ""}, "name a number": {"dropUser": 1}, "name a document": {"dropUser": {"user": "u", "db": "@db"}},
                   "name a list": {"dropUser": ["u", "other"]}, "unknown option": {"dropUser": "u", "x": 1}}, before=MADE, after=[show()], ok=False)
case("dropUser", "twice", user(), {"dropUser": "u"}, no({"dropUser": "u"}), show())
case("dropUser", "dropDatabase keeps the users", user(roles=["read"]), {"insert": "c", "documents": [{"_id": 1}]}, {"dropDatabase": 1}, show("u"))
case("dropAllUsersFromDatabase", "two users", *MADE, {**user(), "$db": "@db_2"}, {"dropAllUsersFromDatabase": 1}, show(), {**show(), "$db": "@db_2"}, {"dropAllUsersFromDatabase": 1, "$db": "@db_2"})
case("dropAllUsersFromDatabase", "none there", {"dropAllUsersFromDatabase": 1}, {"dropAllUsersFromDatabase": 1, "comment": "x", "writeConcern": {"w": 1}})
case("dropAllUsersFromDatabase", "argument of another type", user(), {"dropAllUsersFromDatabase": "x"}, show())
case("dropAllUsersFromDatabase", "roles stay", *MADE, {"dropAllUsersFromDatabase": 1}, {"rolesInfo": 1})
case("dropAllUsersFromDatabase", "unknown option", user(), no({"dropAllUsersFromDatabase": 1, "x": 1}), show())

# ---- grantRolesToUser, revokeRolesFromUser ----
for cmd, start in (("grantRolesToUser", ["read"]), ("revokeRolesFromUser", ["read", "readWrite", "r", ANY])):
    before = [MADE[0], user(roles=start, customData={"keep": 1})]
    table(cmd, {
        "one as text": {cmd: "u", "roles": ["readWrite"]},
        "one as document": {cmd: "u", "roles": [WRITE]},
        "one of admin": {cmd: "u", "roles": [ANY]},
        "several": {cmd: "u", "roles": ["readWrite", "r", ANY]},
        "one twice": {cmd: "u", "roles": ["r", "r"]},
        "that it has or lacks already": [{cmd: "u", "roles": ["read"]}, {cmd: "u", "roles": ["read"]}],
        "one made by hand": {cmd: "u", "roles": ["r"]},
        "of another database": {cmd: "u", "roles": [{"role": "read", "db": "x"}]},
        "comment and writeConcern": {cmd: "u", "roles": ["r"], "comment": "c", "writeConcern": {"w": "majority"}},
    }, before=before, after=[FULL], )
    table(cmd, {
        "no list": {cmd: "u"}, "list empty": {cmd: "u", "roles": []}, "a text for a list": {cmd: "u", "roles": "read"}, "null for a list": {cmd: "u", "roles": None}, "a number for a role": {cmd: "u", "roles": [1]},
        "role that does not exist": {cmd: "u", "roles": ["nope"]}, "one good, one that does not exist": {cmd: "u", "roles": ["readWrite", "nope"]}, "role without its database": {cmd: "u", "roles": [{"role": "read"}]},
        "user that does not exist": {cmd: "nobody", "roles": ["read"]}, "user of another database": {cmd: "u", "roles": ["read"], "$db": "@db_2"}, "name empty": {cmd: "", "roles": ["read"]}, "name a number": {cmd: 1, "roles": ["read"]},
        "unknown option": {cmd: "u", "roles": ["read"], "x": 1},
    }, before=before, after=[FULL], ok=False)
case("grantRolesToUser", "twenty roles one after another", user(), *[{"grantRolesToUser": "u", "roles": [{"role": "read", "db": f"d{i}"}]} for i in range(20)], FULL)
case("revokeRolesFromUser", "a role that was dropped", MADE[0], user(roles=["r", "read"]), {"dropRole": "r"}, show("u"), no({"revokeRolesFromUser": "u", "roles": ["r"]}), show("u"))

# ---- usersInfo ----
PEOPLE = [{"createRole": "r", "privileges": [{"resource": {"db": "@db", "collection": "c"}, "actions": ["find", "insert"]}], "roles": ["read"]}, user("a", roles=["r"], customData={"n": 1, "team": "x"}, authenticationRestrictions=IP),
          user("b", roles=["dbOwner", ANY], customData={"n": 2}, mechanisms=["SCRAM-SHA-1"]), user("c", mechanisms=["SCRAM-SHA-256"]), {**user("a", roles=[READ]), "$db": "@db_2"}]
GONE = [{"dropAllUsersFromDatabase": 1, "$db": "@db_2"}]
table("usersInfo", {
    "empty text": show(""),
    "all of a database": show(),
    "all, with 1 as a double": show(1.0),
    "one by name": show("a"),
    "one that does not exist": show("nobody"),
    "one by document": show({"user": "a", "db": "@db_2"}),
    "one by document that does not exist": show({"user": "b", "db": "@db_2"}),
    "a list of names": show(["c", "a", "nobody"]),
    "a list of documents": show([{"user": "a", "db": "@db"}, {"user": "a", "db": "@db_2"}]),
    "a list of both": show(["b", {"user": "a", "db": "@db_2"}]),
    "a list with one name twice": show(["a", "a"]),
    "a list of one": show(["a"]),
    "showCredentials": show(showCredentials=True),
    "showCredentials false": show(showCredentials=False),
    "showCredentials of one": show("b", showCredentials=True),
    "showCustomData false": show(showCustomData=False),
    "showCustomData true": show("a", showCustomData=True),
    "showPrivileges of one": show("a", showPrivileges=True),
    "showPrivileges of a list": show(["a", "c"], showPrivileges=True),
    "showAuthenticationRestrictions of one": show("a", showAuthenticationRestrictions=True),
    "showAuthenticationRestrictions false": show("a", showAuthenticationRestrictions=False),
    "everything of one": show("a", showAuthenticationRestrictions=True, showPrivileges=True, showCredentials=True, showCustomData=False),
    "filter": show(filter={"customData.n": {"$gte": 2}}),
    "filter on a role": show(filter={"roles.role": "r"}),
    "filter on the name": show(filter={"user": {"$regex": "^[bc]"}}),
    "filter on mechanisms": show(filter={"mechanisms": "SCRAM-SHA-1"}),
    "filter that finds none": show(filter={"user": "z"}),
    "filter with a name": show("a", filter={"customData.n": 2}),
    "every database, filtered": show({"forAllDBs": True}, filter={"user": "a", "db": {"$in": ["@db", "@db_2"]}}),
    "every database, with credentials": show({"forAllDBs": True}, filter={"db": "@db"}, showCredentials=True),
    "comment and maxTimeMS": show(comment="x", maxTimeMS=5000),
    "readConcern local": show("a", readConcern={"level": "local"}),
}, before=PEOPLE, after=GONE)
table("usersInfo", {
    "filter with showPrivileges": show("a", filter={}, showPrivileges=True),
    "showPrivileges of a whole database": show(showPrivileges=True),
    "showPrivileges of every database": show({"forAllDBs": True}, showPrivileges=True),
    "showAuthenticationRestrictions of a whole database": show(showAuthenticationRestrictions=True),
    "a text for true": show(showCredentials="yes"),
    "filter a text": show(filter="x"),
    "filter with an unknown operator": show(filter={"user": {"$nope": 1}}),
    "0 for all": show(0),
    "2 for all": show(2),
    "null": show(None),
    "true": show(True),
    "document without the name": show({"db": "@db"}),
    "document with an unknown field": show({"user": "a", "db": "@db", "x": 1}),
    "forAllDBs false": show({"forAllDBs": False}),
    "a number in a list": show(["a", 1]),
    "unknown option": show(x=1),
    "showUsers": show(showBuiltinRoles=True),
}, before=PEOPLE, after=GONE, ok=False)
case("usersInfo", "a list of nobody", *PEOPLE, no(show([])), *GONE)
case("usersInfo", "document without the database", *PEOPLE, no(show({"user": "a"})), *GONE)
