"""Making, changing, showing and removing roles, and what the built-in roles hold."""
AREA = "Users and security"
CASES = []
SETS = [f"roles.*.{f}" for f in ("roles", "inheritedRoles", "privileges", "inheritedPrivileges", "privileges.*.actions", "inheritedPrivileges.*.actions")]


def case(feature, name, *steps, **more):
    CASES.append({"area": AREA, "feature": feature, "name": name, "on": "auth", "steps": list(steps), "sets": SETS, **more})


def no(cmd):
    return {"run": cmd, "fails": True}


def table(feature, rows, before=(), after=(), ok=True):
    for name, cmd in rows.items():
        steps = cmd if isinstance(cmd, list) else [cmd]
        case(feature, name, *before, *(steps if ok else [no(c) for c in steps]), *after)


def priv(actions, db="@db", collection="c", **resource):
    return {"resource": resource or {"db": db, "collection": collection}, "actions": actions}


def role(name="r", privileges=(), roles=(), **more):
    return {"createRole": name, "privileges": list(privileges), "roles": list(roles), **more}


def show(who="r", **more):
    return {"rolesInfo": who, "showPrivileges": True, "showAuthenticationRestrictions": True, **more}


ALL = {"rolesInfo": 1, "showPrivileges": True}
FIND, INSERT = priv(["find"]), priv(["insert"])
IP = [{"clientSource": ["127.0.0.1"], "serverAddress": ["10.0.0.0/8"]}]
CLUSTER = {"cluster": True}

# ---- createRole ----
table("createRole", {
    "empty": role(),
    "one privilege": role(privileges=[FIND]),
    "one built-in role as text": role(roles=["read"]),
    "one built-in role as document": role(roles=[{"role": "read", "db": "@db"}]),
    "several of both": role(privileges=[FIND, priv(["insert", "remove"], collection="d")], roles=["read", "dbAdmin"]),
    "every collection of the database": role(privileges=[priv(["find"], collection="")]),
    "the same privilege twice": role(privileges=[FIND, FIND]),
    "two privileges on one collection": role(privileges=[FIND, INSERT]),
    "the same action twice": role(privileges=[priv(["find", "find"])]),
    "actions in another order": role(privileges=[priv(["update", "find", "insert"])]),
    "the same role twice": role(roles=["read", "read"]),
    "a system collection": role(privileges=[priv(["find"], collection="system.profile")]),
    "a collection name with dots": role(privileges=[priv(["find"], collection="a.b.c")]),
    "clientSource and serverAddress": role(authenticationRestrictions=IP),
    "restrictions empty": role(authenticationRestrictions=[]),
    "name with a dot": role("a.b"),
    "name with a space": role(" a "),
    "name in other scripts": role("роль角色"),
    "name of a built-in role in other capitals": role("READ"),
    "name of a role that only admin has": role("clusterAdmin"),
    "comment and writeConcern": role(comment={"a": 1}, writeConcern={"w": "majority"}),
    "resource with an unknown field": role("r", [{"resource": {"db": "@db", "collection": "c", "x": 1}, "actions": ["find"]}]),
    "privilege with an unknown field": role("r", [{**FIND, "x": 1}]),
    "restriction that is no address": role("r", authenticationRestrictions=[{"clientSource": ["here"]}]),
}, after=[show(), ALL])
table("createRole", {
    "again": [role()],
    "name of a built-in role": role("read"),
    "name of another built-in role": role("dbOwner"),
    "name empty": role(""),
    "name a number": role(1),
    "name a document": role({"role": "r", "db": "@db"}),
    "no privileges field": {"createRole": "x", "roles": []},
    "no roles field": {"createRole": "x", "privileges": []},
    "privileges null": {"createRole": "x", "privileges": None, "roles": []},
    "privileges a document": {"createRole": "x", "privileges": FIND, "roles": []},
    "roles a text": {"createRole": "x", "privileges": [], "roles": "read"},
    "action that does not exist": role("x", [priv(["fly"])]),
    "action a number": role("x", [priv([1])]),
    "actions a text": role("x", [{"resource": {"db": "@db", "collection": "c"}, "actions": "find"}]),
    "no actions": role("x", [{"resource": {"db": "@db", "collection": "c"}}]),
    "actions empty": role("x", privileges=[priv([])]),
    "no resource": role("x", [{"actions": ["find"]}]),
    "resource empty": role("x", [{"resource": {}, "actions": ["find"]}]),
    "resource without the collection": role("x", [{"resource": {"db": "@db"}, "actions": ["find"]}]),
    "resource without the database": role("x", [{"resource": {"collection": "c"}, "actions": ["find"]}]),
    "resource with a number": role("x", [{"resource": {"db": 1, "collection": "c"}, "actions": ["find"]}]),
    "resource cluster and collection": role("x", [{"resource": {"cluster": True, "db": "@db", "collection": "c"}, "actions": ["find"]}]),
    "privilege of another database": role("x", [priv(["find"], db="elsewhere")]),
    "privilege of every database": role("x", [priv(["find"], db="", collection="")]),
    "privilege of the cluster": role("x", [{"resource": CLUSTER, "actions": ["serverStatus"]}]),
    "anyResource": role("x", [{"resource": {"anyResource": True}, "actions": ["find"]}]),
    "role that does not exist": role("x", roles=["nope"]),
    "role of another database": role("x", roles=[{"role": "read", "db": "elsewhere"}]),
    "role of admin": role("x", roles=[{"role": "root", "db": "admin"}]),
    "role without its database": role("x", roles=[{"role": "read"}]),
    "restriction with an unknown field": role("x", authenticationRestrictions=[{"x": ["::1"]}]),
    "unknown option": role("x", x=1),
}, before=[role(privileges=[FIND])], after=[ALL], ok=False)
A = "@db_r"
table("createRole", {
    "in admin: the cluster": role(A, [{"resource": CLUSTER, "actions": ["serverStatus", "killop"]}]),
    "in admin: cluster false": role(A, [{"resource": CLUSTER, "actions": ["top"]}]),
    "in admin: every database": role(A, [priv(["find"], db="", collection="")]),
    "in admin: one collection name everywhere": role(A, [priv(["find"], db="", collection="c")]),
    "in admin: another database": role(A, [priv(["find", "insert"], db="x"), priv(["find"], db="x", collection="")]),
    "in admin: time series buckets": role(A, [{"resource": {"db": "@db", "system_buckets": "c"}, "actions": ["find"]}]),
    "in admin: anyResource": role(A, [{"resource": {"anyResource": True}, "actions": ["anyAction"]}]),
    "in admin: roles of any database": role(A, roles=[{"role": "read", "db": "x"}, {"role": "dbOwner", "db": "y"}, "readAnyDatabase", "clusterMonitor"]),
}, after=[{**show(A), "$db": "admin"}, {"dropRole": A, "$db": "admin"}])
for c in CASES:
    if c["name"].startswith("in admin"):
        c["steps"][0]["$db"] = "admin"
case("createRole", "with itself as a role", no(role(roles=["r"])), ALL)
case("createRole", "a chain of ten", *[role(f"r{i}", [priv(["find"], collection=f"c{i}")], [f"r{i - 1}"] if i else []) for i in range(10)], show("r9"), show("r0"))
case("createRole", "a diamond", role("a", [FIND]), role("b", [INSERT], ["a"]), role("c", [priv(["remove"])], ["a"]), role("d", [], ["b", "c"]), show("d"))
case("createRole", "a role and a user of the same name", role("same", [FIND]), {"createUser": "same", "pwd": "x", "roles": ["same"]}, {"usersInfo": "same", "showPrivileges": True}, show("same"), ignore=["users.*.userId"])
case("createRole", "a hundred roles", *[role(f"r{i:03}", [priv(["find"], collection=f"c{i}")]) for i in range(100)], role("all", [], [f"r{i:03}" for i in range(100)]), show("all"))
case("createRole", "in $external", no({**role(), "$db": "$external"}))
case("createRole", "in local", no({**role("@db_r"), "$db": "local"}))

# ---- updateRole ----
BASE = [role("a", [FIND]), role("b", [INSERT], ["a"]), role(privileges=[FIND, priv(["find", "insert"], collection="d")], roles=["read"])]
table("updateRole", {
    "privileges": {"updateRole": "r", "privileges": [INSERT]}, "privileges to none": {"updateRole": "r", "privileges": []}, "roles": {"updateRole": "r", "roles": ["a", "readWrite"]}, "roles to none": {"updateRole": "r", "roles": []},
    "both": {"updateRole": "r", "privileges": [], "roles": ["b"]}, "restrictions": {"updateRole": "r", "authenticationRestrictions": [{"clientSource": ["::1"]}]}, "restrictions to none": [{"updateRole": "r", "authenticationRestrictions": IP}, {"updateRole": "r", "authenticationRestrictions": []}],
    "to what it is already": {"updateRole": "r", "roles": ["read"]}, "comment": {"updateRole": "r", "roles": [], "comment": "x", "writeConcern": {"w": 1}},
}, before=BASE, after=[show()])
table("updateRole", {
    "nothing to change": {"updateRole": "r"}, "that does not exist": {"updateRole": "x", "roles": []}, "built-in": {"updateRole": "read", "roles": []}, "built-in of admin": {"updateRole": "root", "roles": [], "$db": "admin"},
    "with itself": {"updateRole": "r", "roles": ["r"]}, "a circle": {"updateRole": "a", "roles": ["b"]}, "role that does not exist": {"updateRole": "r", "roles": ["nope"]}, "privilege of another database": {"updateRole": "r", "privileges": [priv(["find"], db="x")]},
    "action that does not exist": {"updateRole": "r", "privileges": [priv(["fly"])]}, "unknown option": {"updateRole": "r", "roles": [], "x": 1}, "name empty": {"updateRole": "", "roles": []}, "name a number": {"updateRole": 5, "roles": []}, "privileges null": {"updateRole": "r", "privileges": None},
}, before=BASE, after=[show(), show("a")], ok=False)

# ---- dropRole, dropAllRolesFromDatabase ----
HOLDER = {"createUser": "u", "pwd": "pw", "roles": ["b", "r", "read"]}
WHO = {"usersInfo": "u", "showPrivileges": True}
UID = {"ignore": ["users.*.userId"], "sets": SETS + ["users.*." + f for f in ("roles", "inheritedRoles", "inheritedPrivileges", "inheritedPrivileges.*.actions")]}
case("dropRole", "one that a user and a role hold", *BASE, HOLDER, {"dropRole": "a"}, ALL, WHO, {"dropRole": "b"}, ALL, WHO, **UID)
case("dropRole", "twice", *BASE, {"dropRole": "a"}, no({"dropRole": "a"}), ALL)
case("dropRole", "and make it again", *BASE, HOLDER, {"dropRole": "r"}, role(privileges=[INSERT]), WHO, **UID)
table("dropRole", {"built-in": {"dropRole": "read"}, "that does not exist": {"dropRole": "x"}, "of another database": {"dropRole": "r", "$db": "@db_2"}, "name empty": {"dropRole": ""}, "name a number": {"dropRole": 1}, "name a document": {"dropRole": {"role": "r", "db": "@db"}}, "unknown option": {"dropRole": "r", "x": 1}},
      before=BASE, after=[ALL], ok=False)
case("dropAllRolesFromDatabase", "with holders", *BASE, HOLDER, {**role(privileges=[]), "$db": "@db_2"}, {"dropAllRolesFromDatabase": 1}, ALL, WHO, {"rolesInfo": 1, "$db": "@db_2"}, {"dropAllRolesFromDatabase": 1, "$db": "@db_2"}, **UID)
case("dropAllRolesFromDatabase", "none there", {"dropAllRolesFromDatabase": 1}, {"dropAllRolesFromDatabase": 1, "writeConcern": {"w": "majority"}, "comment": 1})
case("dropAllRolesFromDatabase", "unknown option", role(), no({"dropAllRolesFromDatabase": 1, "x": 1}), ALL)
case("dropAllRolesFromDatabase", "dropDatabase keeps the roles", role(privileges=[FIND]), {"insert": "c", "documents": [{"_id": 1}]}, {"dropDatabase": 1}, ALL)

# ---- privileges and roles of a role ----
D = priv(["find"], collection="d")
for cmd in ("grantPrivilegesToRole", "revokePrivilegesFromRole"):
    table(cmd, {
        "one": {cmd: "r", "privileges": [FIND]}, "part of the actions": {cmd: "r", "privileges": [D]}, "more actions than it has": {cmd: "r", "privileges": [priv(["find", "insert", "remove"], collection="d")]}, "two on one collection": {cmd: "r", "privileges": [D, priv(["insert"], collection="d")]},
        "a collection it lacks": {cmd: "r", "privileges": [priv(["find"], collection="e")]}, "the whole database": {cmd: "r", "privileges": [priv(["find"], collection="")]}, "twice": [{cmd: "r", "privileges": [D]}] * 2, "several": {cmd: "r", "privileges": [FIND, D]},
        "comment": {cmd: "r", "privileges": [D], "comment": "x", "writeConcern": {"w": 1}},
    }, before=BASE, after=[show()])
    table(cmd, {
        "empty list": {cmd: "r", "privileges": []}, "no list": {cmd: "r"}, "null": {cmd: "r", "privileges": None}, "a document": {cmd: "r", "privileges": FIND}, "action that does not exist": {cmd: "r", "privileges": [priv(["fly"])]}, "no actions": {cmd: "r", "privileges": [{"resource": FIND["resource"]}]},
        "role that does not exist": {cmd: "x", "privileges": [FIND]}, "built-in role": {cmd: "read", "privileges": [FIND]}, "name empty": {cmd: "", "privileges": [FIND]}, "name a number": {cmd: 1, "privileges": [FIND]}, "unknown option": {cmd: "r", "privileges": [FIND], "x": 1},
    }, before=BASE, after=[show()], ok=False)
for what, p in (("another database", priv(["find"], db="x")), ("the cluster", {"resource": CLUSTER, "actions": ["top"]})):
    case("grantPrivilegesToRole", what, *BASE, no({"grantPrivilegesToRole": "r", "privileges": [p]}), show())
    case("revokePrivilegesFromRole", what, *BASE, {"revokePrivilegesFromRole": "r", "privileges": [p]}, show())
for cmd in ("grantRolesToRole", "revokeRolesFromRole"):
    table(cmd, {
        "one as text": {cmd: "r", "roles": ["a"]}, "one as document": {cmd: "r", "roles": [{"role": "read", "db": "@db"}]}, "several": {cmd: "r", "roles": ["a", "b", "readWrite"]}, "twice": [{cmd: "r", "roles": ["read"]}] * 2, "one it has or lacks": {cmd: "r", "roles": ["dbAdmin"]},
        "comment": {cmd: "r", "roles": ["read"], "comment": 5, "writeConcern": {"w": 1}},
    }, before=BASE, after=[show()])
    table(cmd, {
        "empty list": {cmd: "r", "roles": []}, "no list": {cmd: "r"}, "null": {cmd: "r", "roles": None}, "a text": {cmd: "r", "roles": "read"}, "role without its database": {cmd: "r", "roles": [{"role": "read"}]},
        "to a role that does not exist": {cmd: "x", "roles": ["read"]}, "to a built-in role": {cmd: "read", "roles": ["a"]}, "name empty": {cmd: "", "roles": ["read"]}, "name a number": {cmd: 1, "roles": ["read"]}, "unknown option": {cmd: "r", "roles": ["read"], "x": 1},
    }, before=BASE, after=[show()], ok=False)
case("grantRolesToRole", "a circle of three", role("x"), role("y", roles=["x"]), role("z", roles=["y"]), no({"grantRolesToRole": "x", "roles": ["z"]}), no({"grantRolesToRole": "x", "roles": ["x"]}), show("x"), show("z"))
case("grantRolesToRole", "that does not exist", *BASE, no({"grantRolesToRole": "r", "roles": ["read", "nope"]}), show())
case("revokeRolesFromRole", "that does not exist", *BASE, {"revokeRolesFromRole": "r", "roles": ["read", "nope"]}, show())
case("grantRolesToRole", "a role of another database", *BASE, no({"grantRolesToRole": "r", "roles": [{"role": "read", "db": "x"}]}), show())
case("grantRolesToRole", "reaches the users above", *BASE, HOLDER, {"grantRolesToRole": "a", "roles": ["dbAdmin"]}, WHO, {"revokeRolesFromRole": "a", "roles": ["dbAdmin"]}, WHO, **UID)
case("grantPrivilegesToRole", "reaches the users above", *BASE, HOLDER, {"grantPrivilegesToRole": "a", "privileges": [priv(["remove"], collection="z")]}, WHO, {"revokePrivilegesFromRole": "a", "privileges": [priv(["remove"], collection="z")]}, WHO, **UID)

# ---- rolesInfo ----
table("rolesInfo", {
    "all": {"rolesInfo": 1}, "all with privileges": ALL, "one": {"rolesInfo": "r"}, "one with everything": show(), "one by document": {"rolesInfo": {"role": "b", "db": "@db"}}, "that does not exist": {"rolesInfo": "nope"}, "a list of names": {"rolesInfo": ["b", "a", "nope"]},
    "a list of both": {"rolesInfo": ["r", {"role": "read", "db": "x"}, {"role": "root", "db": "admin"}], "showPrivileges": True}, "a list with one twice": {"rolesInfo": ["a", "a"]}, "a built-in role": {"rolesInfo": "read"}, "a built-in role of another database": {"rolesInfo": {"role": "readWrite", "db": "zzz"}, "showPrivileges": True},
    "showPrivileges false": {"rolesInfo": "r", "showPrivileges": False}, "asUserFragment": {"rolesInfo": ["r", "b"], "showPrivileges": "asUserFragment"}, "asUserFragment of none": {"rolesInfo": "nope", "showPrivileges": "asUserFragment"}, "restrictions": [{"updateRole": "r", "authenticationRestrictions": IP}, {"rolesInfo": "r", "showAuthenticationRestrictions": True}],
    "a role of admin asked in another database": {"rolesInfo": "root"}, "an empty list": {"rolesInfo": []}, "name empty": {"rolesInfo": ""}, "comment": {"rolesInfo": 1, "comment": "x"},
}, before=BASE)
for c in CASES[-19:]:
    if "Fragment" in c["name"]:
        c["sets"] = SETS + ["userFragment." + f for f in ("roles", "inheritedRoles", "inheritedPrivileges", "inheritedPrivileges.*.actions")]
case("rolesInfo", "all with the built-in ones", *BASE, {"rolesInfo": 1, "showBuiltinRoles": True}, sets=SETS + ["roles"])
case("rolesInfo", "all of admin", {"rolesInfo": ["__system", "root"], "$db": "admin", "showPrivileges": False})
table("rolesInfo", {
    "0": {"rolesInfo": 0}, "2": {"rolesInfo": 2}, "null": {"rolesInfo": None}, "document without the database": {"rolesInfo": {"role": "r"}}, "document without the name": {"rolesInfo": {"db": "@db"}}, "a number in a list": {"rolesInfo": ["r", 1]},
    "showPrivileges a word": {"rolesInfo": "r", "showPrivileges": "all"}, "showBuiltinRoles a word": {"rolesInfo": 1, "showBuiltinRoles": "yes"}, "unknown option": {"rolesInfo": 1, "x": 1}, "forAllDBs": {"rolesInfo": {"forAllDBs": True}}, "filter": {"rolesInfo": 1, "filter": {"role": "r"}},
}, before=BASE, ok=False)

case("Built-in role: enableSharding", "its privileges", {**show("enableSharding"), "$db": "admin"}, show("enableSharding"), {"createUser": "u", "pwd": "x", "roles": ["enableSharding"]})

# ---- what the built-in roles hold ----
for r in ("read", "readWrite", "dbAdmin", "dbOwner", "userAdmin"):
    for db, where in (("@db", "of a database"), ("admin", "of admin"), ("config", "of config"), ("local", "of local")):
        case(f"Built-in role: {r}", f"its privileges, {where}", {**show(r), "$db": db})
for r in ("readAnyDatabase", "readWriteAnyDatabase", "dbAdminAnyDatabase", "userAdminAnyDatabase", "clusterMonitor", "clusterManager", "hostManager", "clusterAdmin", "backup", "restore", "root", "directShardOperations", "searchCoordinator", "__system"):
    case(f"Built-in role: {r}", "its privileges", {**show(r), "$db": "admin"})
    case(f"Built-in role: {r}", "is only in admin", no({"createUser": "u", "pwd": "x", "roles": [r]}))
