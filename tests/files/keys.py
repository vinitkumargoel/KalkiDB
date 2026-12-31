"""Keys for files: what each may do, when they stop, that no command shows a secret, and that nobody but the server changes the database of
the files. Run: python3 tests/files/keys.py"""
import datetime, glob, http.client, os, socket, subprocess, sys, tempfile, time
import bson, pymongo
from botocore.exceptions import ClientError
from pymongo.errors import OperationFailure
from server import EXE, Server, free_port


def barred(f):
    """The database refuses it, for lack of a right."""
    try:
        f()
    except pymongo.errors.OperationFailure as e:
        assert e.code == 13, e
    else:
        raise AssertionError("not refused")


def refused(f, code="AccessDenied"):
    try:
        f()
    except ClientError as e:
        got = (e.response["Error"]["Code"], str(e.response["ResponseMetadata"]["HTTPStatusCode"]))
        assert code in got, (code, e)
        return e.response["Error"].get("Message", "")
    raise AssertionError(f"not refused: {code}")


def fails(f, code, *words):
    try:
        f()
    except OperationFailure as e:
        assert e.code == code and all(w in str(e) for w in words), e
    else:
        raise AssertionError(f"went well, and should not: {code} {words}")


def manage(db, what, **more):
    r = db.admin.command("manageS3Keys", what, **more)
    return {k: v for k, v in r.items() if k not in ("ok", "$clusterTime", "operationTime")}


def shown(db, id):
    return next(k for k in manage(db, "list")["keys"] if k["id"] == id)


def levels(s):
    """A key opens its buckets and nothing else."""
    for b in ("photos", "papers"):
        s.s3.create_bucket(Bucket=b)
        s.s3.put_object(Bucket=b, Key="a", Body=b"x")
    can = {}
    for level in ("read", "write", "manage"):
        c = s.client(*s.new_key([{"bucket": "photos", "level": level}]))
        assert c.get_object(Bucket="photos", Key="a")["Body"].read() == b"x"
        c.head_bucket(Bucket="photos")
        for f in (lambda: c.get_object(Bucket="papers", Key="a"), lambda: c.put_object(Bucket="papers", Key="b", Body=b""), lambda: c.delete_object(Bucket="papers", Key="a"),
                  lambda: c.list_objects_v2(Bucket="papers"), lambda: c.create_bucket(Bucket="papers"), lambda: c.create_bucket(Bucket="other"), lambda: c.delete_bucket(Bucket="papers"),
                  lambda: c.get_object(Bucket="none", Key="a")):
            refused(f)
        refused(lambda: c.head_object(Bucket="papers", Key="a"), "403")
        refused(lambda: c.head_bucket(Bucket="papers"), "403")
        tries = {"write": lambda: c.put_object(Bucket="photos", Key="b", Body=b"y"), "delete": lambda: c.delete_object(Bucket="photos", Key="b"), "make": lambda: c.create_bucket(Bucket="photos")}
        can[level] = []
        for name, f in tries.items():
            try:
                f()
                can[level].append(name)
            except ClientError as e:
                if e.response["Error"]["Code"] != "AccessDenied":
                    can[level].append(name)  # (the bucket is there already)
    assert can == {"read": [], "write": ["write", "delete"], "manage": ["write", "delete", "make"]}, can
    every = s.client(*s.new_key([{"bucket": None, "level": "read"}, {"bucket": "photos", "level": "write"}]))
    every.get_object(Bucket="papers", Key="a"), every.put_object(Bucket="photos", Key="a", Body=b"x")
    refused(lambda: every.put_object(Bucket="papers", Key="a", Body=b""))


def ends(s):
    """Changes hold from the next request on, on a connection that is open already too."""
    id, secret = s.new_key([{"bucket": "photos", "level": "read"}])
    c = s.client(id, secret)
    get = lambda c=c: c.get_object(Bucket="photos", Key="a")["Body"].read()
    get()
    get()
    k = shown(s.db, id)
    assert k["calls"] == 2 and k["owner"] == "root" and k["access"] == [{"bucket": "photos", "level": "read"}] and not k["stopped"] and "last" in k and "expires" not in k, k
    manage(s.db, "update", id=id, stopped=True)
    assert "stopped" in refused(get)
    manage(s.db, "update", id=id, label="other")
    k = shown(s.db, id)
    assert k["stopped"] and k["label"] == "other" and k["access"] == [{"bucket": "photos", "level": "read"}]
    manage(s.db, "update", id=id, stopped=False)
    get()
    manage(s.db, "update", id=id, access=[{"bucket": "papers", "level": "read"}])
    refused(get)
    manage(s.db, "update", id=id, access=[{"bucket": "photos", "level": "read"}])
    now = datetime.datetime.now(datetime.timezone.utc)
    manage(s.db, "update", id=id, expires=now + datetime.timedelta(seconds=1.5))
    get()
    time.sleep(1.8)
    assert "expired" in refused(get)
    manage(s.db, "update", id=id, expires=None)
    get()
    manage(s.db, "update", id=id, **{"from": ["10.0.0.0/8"]})
    assert "address" in refused(get)
    manage(s.db, "update", id=id, **{"from": []})
    get()
    new = manage(s.db, "renew", id=id)
    assert new["id"] == id and new["secret"] != secret
    refused(get, "SignatureDoesNotMatch")
    get(s.client(id, new["secret"]))
    link = s.client(id, new["secret"]).generate_presigned_url("get_object", Params={"Bucket": "photos", "Key": "a"}, ExpiresIn=600)
    host, path = link.split("//")[1].split("/", 1)
    status = lambda: (lambda h: (h.request("GET", "/" + path), h.getresponse().status)[1])(http.client.HTTPConnection(host))
    assert status() == 200
    manage(s.db, "delete", id=id)
    refused(lambda: get(s.client(id, new["secret"])), "InvalidAccessKeyId")
    assert status() == 403
    fails(lambda: manage(s.db, "renew", id=id), 11)
    assert not s.db.admin.command("rolesInfo", "s3." + id)["roles"]


def mistakes(s):
    """Whatever the command doesn't understand is an error."""
    one = [{"bucket": "photos", "level": "read"}]
    for more in ({}, {"access": []}, {"access": [{"level": "read"}]}, {"access": [{"buckets": "a", "level": "read"}]}, {"access": [{"bucket": "A b", "level": "read"}]}, {"access": [{"bucket": "a", "level": "all"}]},
                 {"access": one, "Expires": 1}, {"access": one, "expires": datetime.datetime(2020, 1, 1)}, {"access": one, "from": ["x"]}, {"access": one, "stopped": True}, {"access": one, "id": "KALKIX"}):
        fails(lambda: manage(s.db, "create", **{"label": "x", **more}), 2)
    fails(lambda: manage(s.db, "create", access=one), 2)
    fails(lambda: manage(s.db, "make"), 2, "manageS3Keys has to be one of")
    fails(lambda: manage(s.db, "update", id="KALKINONE", label="x"), 11)
    fails(lambda: s.db.other.command("manageS3Keys", "list"), 13)
    id, _ = s.new_key(one)
    fails(lambda: manage(s.db, "update", id=id, **{"from": ["nonsense"]}), 2)
    # only who may manage users
    for name, roles in {"plain": ["readWriteAnyDatabase"], "boss": ["userAdminAnyDatabase"]}.items():
        s.db.admin.command("createUser", name, pwd="x", roles=roles)
    with pymongo.MongoClient("127.0.0.1", s.port, username="plain", password="x") as c:
        for what, more in {"list": {}, "create": {"label": "x", "access": one}, "renew": {"id": id}, "delete": {"id": id}, "update": {"id": id, "label": "y"}}.items():
            fails(lambda: manage(c, what, **more), 13)
    with pymongo.MongoClient("127.0.0.1", s.port, username="boss", password="x") as c:
        manage(c, "delete", id=manage(c, "create", label="x", access=one)["id"])


def hidden(s):
    """No command tells a secret, and none loses it."""
    db = s.db
    db.command = db.admin.command
    db.command("setParameter", 1, logLevel=0)
    db.command("profile", 2)
    id, first = s.new_key()
    user = {"user": "s3." + id, "db": "$external"}
    second = manage(db, "renew", id=id)["secret"]
    c = s.client(id, second)
    works = lambda: c.head_bucket(Bucket="photos")
    works()
    said = {
        "list": manage(db, "list"),
        "usersInfo": [db.command("usersInfo", user, showCredentials=True, showPrivileges=True, showCustomData=True, showAuthenticationRestrictions=True), db.command("usersInfo", {"forAllDBs": True}), db["$external"].command("usersInfo", 1)],
        "rolesInfo": db.command("rolesInfo", "s3." + id, showPrivileges=True),
        "system.users": list(db.admin["system.users"].find()),
        "aggregate": list(db.admin["system.users"].aggregate([{"$project": {"x": {"$objectToArray": "$customData.s3"}}}])),
        "distinct": db.admin["system.users"].distinct("customData.s3.secret"),
        "lookup": list(db.admin.aggregate([{"$documents": [{"a": 1}]}, {"$lookup": {"from": "system.users", "pipeline": [], "as": "x"}}])),
        "getLog": db.command("getLog", "global"),
        "currentOp": list(db.admin.aggregate([{"$currentOp": {"allUsers": True, "idleConnections": True}}])),
        "profile": list(db.admin["system.profile"].find()),
    }
    if s.oplog:
        said["oplog"] = list(db.local["oplog.rs"].find())
        assert len(said["oplog"]) > 5
    assert "label" in str(said["system.users"]) and "manageS3Keys" in str(said["profile"])
    logs = "".join(open(f, errors="replace").read() for f in [s.log.name, *glob.glob(s.dir + "/logs/**/*", recursive=True)] if os.path.isfile(f))
    assert id in logs
    for name, x in {**said, "logs": logs}.items():
        for secret in (first, second):
            assert secret not in str(x), f"{name} tells it"
    # nor does it help to ask whether it fits
    for q in ({"customData.s3.secret": second}, {"customData.s3.secret": {"$exists": True}}, {"$expr": {"$eq": ["$customData.s3.secret", second]}}):
        assert db.admin["system.users"].count_documents(q) == 0 and not db.command("usersInfo", {"forAllDBs": True}, filter=q)["users"], q
        assert db.admin["system.users"].update_one(q, {"$set": {"customData.found": 1}}).matched_count == 0
    # who edits what they see doesn't take it away, nor bring it to light
    me = {"_id": "$external.s3." + id}
    db.admin["system.users"].update_one(me, {"$rename": {"customData.s3.secret": "customData.x"}})
    db.admin["system.users"].update_one(me, {"$set": {"customData.y": 1}})
    works()
    seen = db.command("usersInfo", user)["users"][0]["customData"]
    db["$external"].command("updateUser", "s3." + id, customData=seen)
    works()
    # and a dump that is taken back leaves the keys that are there as they are
    db.admin.tempusers.insert_many(list(db.admin["system.users"].find()))
    db.command("_mergeAuthzCollections", tempUsersCollection="admin.tempusers", db="", drop=False)
    works()
    # a key that is only in the dump has to be renewed
    db.admin.temproles.insert_many(list(db.admin["system.roles"].find()))
    manage(db, "delete", id=id)
    refused(works, "403")
    db.command("_mergeAuthzCollections", tempUsersCollection="admin.tempusers", tempRolesCollection="admin.temproles", db="", drop=False)
    assert shown(db, id)["renew"]
    refused(works, "403")
    s.client(id, manage(db, "renew", id=id)["secret"]).head_bucket(Bucket="photos")
    assert "renew" not in shown(db, id)
    # what a key may do is set by the commands for keys alone, however a user is written, and whatever else is changed on it stays
    mine = {"secret": "s" * 40, "stopped": False, "access": [{"bucket": None, "level": "manage"}]}
    ext, users = db["$external"], db.admin["system.users"]
    for name, field in ("s3.KALKIBYHAND", "s3"), ("app.0123456789abcdef", "app"), ("agent.0123456789abcdef", "agent"):
        barred(lambda: ext.command("createUser", name, roles=[], customData={field: mine}))
    new = manage(db, "create", label="mine", access=[{"bucket": "photos", "level": "read"}])
    id, who = new["id"], {"user": "s3." + new["id"], "db": "$external"}
    before = ext.command("usersInfo", who)["users"][0]["customData"]
    barred(lambda: ext.command("updateUser", who["user"], customData={"s3": mine}))
    ext.command("updateUser", who["user"], customData={"a": 1})
    users.update_one(who, {"$set": {"customData.s3": mine}})
    users.replace_one(who, {**users.find_one(who), "customData": {"s3": mine, "b": 1}})
    now = ext.command("usersInfo", who)["users"][0]["customData"]
    assert now["s3"] == before["s3"], now
    works = s.client(id, new["secret"])
    works.head_bucket(Bucket="photos")
    refused(lambda: works.put_object(Bucket="photos", Key="x", Body=b""), "AccessDenied")
    refused(lambda: s.client(id, "s" * 40).head_bucket(Bucket="photos"), "403")
    manage(db, "delete", id=id)
    db.command("profile", 0)


def closed(c, auth=True):
    """Nobody writes to the database of the files."""
    f, other = c.kalkidb_files, c.elsewhere
    other.a.insert_one({"_id": 1})
    before, names = list(f.objects.find()), sorted(f.list_collection_names())
    assert set(names) - {"keys"} == {"buckets", "objects", "parts", "uploads"}, names   # (keys: when each was used last)
    assert before and f.objects.count_documents({}) and list(f.objects.list_indexes()) and "kalkidb_files" in c.list_database_names() and f.command("validate", "objects")["valid"]
    uuid = next(x for x in f.list_collections() if x["name"] == "objects")["info"]["uuid"]
    op = lambda **o: lambda: c.admin.command("applyOps", [o])
    tries = {
        "insert": lambda: f.objects.insert_one({"_id": 1}), "new collection": lambda: f.x.insert_one({}), "update": lambda: f.objects.update_many({}, {"$set": {"n": 0}}), "delete": lambda: f.objects.delete_many({}),
        "findAndModify": lambda: f.objects.find_one_and_delete({}), "upsert": lambda: f.command("findAndModify", "objects", query={"_id": 7}, update={"a": 1}, upsert=True),
        "bulkWrite": lambda: c.admin.command("bulkWrite", 1, ops=[{"insert": 0, "document": {"_id": 1}}], nsInfo=[{"ns": "kalkidb_files.objects"}]),
        "bulk delete": lambda: c.admin.command("bulkWrite", 1, ops=[{"delete": 0, "filter": {}, "multi": True}], nsInfo=[{"ns": "kalkidb_files.objects"}]),
        "$out": lambda: other.a.aggregate([{"$out": {"db": "kalkidb_files", "coll": "objects"}}]), "$out new": lambda: other.a.aggregate([{"$out": {"db": "kalkidb_files", "coll": "x"}}]),
        "$merge": lambda: other.a.aggregate([{"$merge": {"into": {"db": "kalkidb_files", "coll": "objects"}}}]), "own $out": lambda: f.objects.aggregate([{"$out": "x"}]),
        "mapReduce": lambda: other.command("mapReduce", "a", map=bson.Code("function() { emit(1, 1) }"), reduce=bson.Code("function() { return 1 }"), out={"replace": "x", "db": "kalkidb_files"}),
        "create": lambda: f.create_collection("x"), "view": lambda: f.create_collection("x", viewOn="objects", pipeline=[]), "drop": lambda: f.drop_collection("objects") or f.command("drop", "objects"), "dropDatabase": lambda: c.drop_database("kalkidb_files"),
        "createIndexes": lambda: f.objects.create_index("n"), "dropIndexes": lambda: f.objects.drop_index("place"), "collMod": lambda: f.command("collMod", "objects", validator={"a": 1}),
        "convertToCapped": lambda: f.command("convertToCapped", "objects", size=4096), "clone": lambda: f.command("cloneCollectionAsCapped", "objects", toCollection="x", size=4096),
        "rename": lambda: c.admin.command("renameCollection", "kalkidb_files.objects", to="kalkidb_files.x"), "rename away": lambda: c.admin.command("renameCollection", "kalkidb_files.objects", to="elsewhere.x"),
        "rename into": lambda: c.admin.command("renameCollection", "elsewhere.a", to="kalkidb_files.x"), "rename over": lambda: c.admin.command("renameCollection", "elsewhere.a", to="kalkidb_files.objects", dropTarget=True),
        "op i": op(op="i", ns="kalkidb_files.objects", o={"_id": 1}), "op d": op(op="d", ns="kalkidb_files.objects", o={"_id": before[0]["_id"]}), "op u": op(op="u", ns="kalkidb_files.objects", o2={"_id": before[0]["_id"]}, o={"$set": {"n": 0}}),
        "op by uuid": op(op="d", ns="elsewhere.a", ui=uuid, o={"_id": before[0]["_id"]}), "op drop": op(op="c", ns="kalkidb_files.$cmd", o={"drop": "objects"}), "op drop by uuid": op(op="c", ns="elsewhere.$cmd", ui=uuid, o={"drop": "a"}),
        "op rename by uuid": op(op="c", ns="elsewhere.$cmd", ui=uuid, o={"renameCollection": "elsewhere.a", "to": "elsewhere.b"}), "op create by uuid": op(op="c", ns="elsewhere.$cmd", ui=uuid, o={"create": "b"}),
        "op dropDatabase": op(op="c", ns="kalkidb_files.$cmd", o={"dropDatabase": 1}), "op in op": op(op="c", ns="admin.$cmd", o={"applyOps": [{"op": "d", "ns": "kalkidb_files.objects", "o": {"_id": before[0]["_id"]}}]}),
    }
    if auth:
        tries["profile"] = lambda: f.command("profile", 2)
    went = []
    for name, t in tries.items():
        try:
            t()
            went.append(name)
        except OperationFailure as e:
            if e.code != 13 or "belongs to file storage" not in str(e):
                went.append((name, str(e)))
    assert not went, went
    assert list(f.objects.find()) == before and sorted(f.list_collection_names()) == names, f.list_collection_names()
    assert len(list(f.objects.list_indexes())) == 3 and c.elsewhere.list_collection_names() == ["a"]


def readers(s):
    """Who has the right may read it, and may be given that right."""
    s.db.kalkidb_files.command("createUser", "reader", pwd="x", roles=["read"])
    with pymongo.MongoClient("127.0.0.1", s.port, username="reader", password="x", authSource="kalkidb_files") as c:
        assert c.kalkidb_files.objects.find_one()
        fails(lambda: c.kalkidb_files.objects.delete_many({}), 13)


def raw(s, id, secret, via):
    """A request that says it came by other servers."""
    c = s.client(id, secret)
    c.meta.events.register("before-send.s3", lambda request, **_: request.headers.__setitem__("X-Forwarded-For", via))
    return lambda: c.head_bucket(Bucket="photos")


def proxies():
    with Server("--s3Proxy", "127.0.0.1") as s:
        s.s3.create_bucket(Bucket="photos")
        id, secret = s.new_key(**{"from": ["10.0.0.0/8"]})
        raw(s, id, secret, "10.1.2.3")()
        raw(s, id, secret, "9.9.9.9, 10.1.2.3")()
        refused(raw(s, id, secret, "10.1.2.3, 9.9.9.9"), "403")
        refused(raw(s, id, secret, ""), "403")
        assert "--s3Proxy" in str(s.db.admin.command("getCmdLineOpts"))
    with Server() as s:
        s.s3.create_bucket(Bucket="photos")
        refused(raw(s, *s.new_key(**{"from": ["10.0.0.0/8"]}), "10.1.2.3"), "403")
    for options, word in ((["--s3Proxy", "127.0.0.1"], "--s3Proxy goes with --s3"), (["--auth", "--s3", "0", "--s3Proxy", "example.com"], "example.com"), (["--s3", "0"], "--auth")):
        r = subprocess.run([EXE, "--dbpath", tempfile.mkdtemp(), *options], capture_output=True, text=True, timeout=20)
        assert r.returncode and word in r.stdout + r.stderr, r


def quiet(s):
    """The log hears of refused keys, but not of each."""
    id, secret = s.new_key()
    manage(s.db, "update", id=id, stopped=True)
    for _ in range(20):
        refused(lambda: s.client(id, secret).head_bucket(Bucket="photos"), "403")
        refused(lambda: s.client("KALKINOBODY", secret).head_bucket(Bucket="photos"), "403")
    log = open(s.log.name).read()
    assert log.count(f"refused s3.{id} (test) from 127.0.0.1: This key has been stopped.") == 1 and 1 <= log.count("with a key that nobody has or a wrong secret") <= 2, log[-3000:]


def without_auth(dir):
    """A server that doesn't ask who someone is doesn't let them do it either."""
    port = free_port()
    p = subprocess.Popen([EXE, "--dbpath", dir, "--port", str(port), "--dashboard", "off"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        c = pymongo.MongoClient("127.0.0.1", port)
        c.drop_database("elsewhere")
        closed(c, auth=False)
        fails(lambda: manage(c, "list"), 2, "--auth")
        assert "secret" not in str(list(c.admin["system.users"].find()))
    finally:
        p.terminate()
        p.wait(30)


with tempfile.TemporaryDirectory() as dir:
    with Server(dir=dir) as s:
        s.oplog = False
        levels(s)
        ends(s)
        mistakes(s)
        quiet(s)
        hidden(s)
        closed(s.db)
        readers(s)
        id, secret = s.new_key([{"bucket": "photos", "level": "read"}])
        s.stop(kill=True)
        s.start()
        s.client(id, secret).get_object(Bucket="photos", Key="a")
        k = shown(s.db, id)
        assert k["calls"] == 1 and k["access"] == [{"bucket": "photos", "level": "read"}]
    without_auth(dir)
proxies()


# a replica set of one member, which has an oplog
class Set(Server):
    oplog = True

    def start(self):
        key = os.path.join(self.dir, "key")
        if not os.path.exists(key):
            with open(key, "w") as f:
                f.write("keyfileforthistest")
            os.chmod(key, 0o600)
            self.options = ("--replSet", "rs", "--keyFile", key)
            self.fresh = True
        super().start()


with tempfile.TemporaryDirectory() as dir:
    s = Set(dir=dir)
    try:
        c = pymongo.MongoClient("127.0.0.1", s.port, directConnection=True)
        c.admin.command("replSetInitiate", {"_id": "rs", "members": [{"_id": 0, "host": f"127.0.0.1:{s.port}"}]})
        for _ in range(100):
            if c.admin.command("hello")["isWritablePrimary"]:
                break
            time.sleep(0.1)
        c.admin.command("createUser", "root", pwd="root", roles=["root"])
        s.s3.create_bucket(Bucket="photos")
        s.s3.put_object(Bucket="photos", Key="a", Body=b"x")
        hidden(s)
        closed(s.db)
    finally:
        s.stop()
print("ok")
