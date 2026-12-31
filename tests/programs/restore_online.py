#!/usr/bin/env python3
"""restoreBackup on servers of its own: databases come back under new names, from --backupTo and from createBackup, and nothing
that is there is written over. Needs `pip install pymongo`.

usage: python3 tests/programs/restore_online.py [kalkidb]"""
import datetime, os, shutil, socket, subprocess, sys, tempfile, time
import pymongo
from pymongo.errors import OperationFailure

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
BINARY = sys.argv[1] if len(sys.argv) > 1 else f"{ROOT}/target/debug/kalkidb"
SERVERS, FOLDERS, FAILED = [], [], []


def folder():
    FOLDERS.append(tempfile.mkdtemp(prefix="restore-online-"))
    return FOLDERS[-1]


def free():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def start(*options):
    data, port = folder(), free()
    p = subprocess.Popen([BINARY, "--dbpath", data, "--port", str(port), "--dashboard", "off", *options], stdout=subprocess.DEVNULL, stderr=open(f"{data}.log", "w"))
    SERVERS.append(p)
    client = pymongo.MongoClient(f"mongodb://127.0.0.1:{port}/?directConnection=true", serverSelectionTimeoutMS=20000, tz_aware=True)
    client.admin.command("ping")
    return client, data


def check(what, got, want):
    if got != want:
        FAILED.append(what)
        print(f"FAIL {what}: {got!r}, not {want!r}")
    else:
        print(f"ok   {what}")


def refused(client, command, part):
    try:
        client.admin.command(command)
    except OperationFailure as e:
        return part in str(e) or str(e)
    return "it was done"


def state(client, db):
    """All that a database holds, to compare."""
    d, out = client[db], {}
    for c in d.list_collections():
        name = c["name"]
        if name.startswith("system."):
            continue
        indexes = [] if c["type"] == "view" else sorted((i["name"], dict(i["key"]), i.get("unique", False)) for i in d[name].list_indexes())
        docs = sorted((repr(x) for x in d[name].find({}, {"_id": 0} if c["type"] == "timeseries" else None)))
        if c["type"] == "collection" and "timeseries" not in c.get("options", {}):
            indexes = (indexes, [(i["name"], i["type"], i["latestDefinition"]) for i in d[name].list_search_indexes()])
        out[name] = (c["type"], {k: v for k, v in c.get("options", {}).items() if k != "expireAfterSeconds"}, indexes, docs)
    return out


def fill(client):
    shop = client.shop
    shop.create_collection("orders", validator={"total": {"$gte": 0}})
    shop.orders.insert_many([{"_id": i, "total": i, "who": f"user {i}"} for i in range(5000)])
    shop.orders.create_index("who", unique=True)
    shop.orders.create_index("made", expireAfterSeconds=60)
    shop.orders.insert_one({"_id": "old", "total": 1, "who": "old one", "made": datetime.datetime(2000, 1, 1)}, bypass_document_validation=True)
    shop.create_collection("log", capped=True, size=100000)
    shop.log.insert_many([{"n": i} for i in range(10)])
    shop.create_collection("temps", timeseries={"timeField": "at", "metaField": "room"})
    shop.temps.insert_many([{"at": datetime.datetime(2026, 1, 1, i), "room": "a", "c": i} for i in range(20)])
    shop.command("create", "big", viewOn="orders", pipeline=[{"$match": {"total": {"$gt": 4000}}}])
    client.crm.people.insert_one({"name": "Ana"})
    client.crm.people.create_search_index({"definition": {"mappings": {"dynamic": True}}})
    shop.orders.create_search_index({"name": "near", "type": "vectorSearch", "definition": {"fields": [{"type": "vector", "path": "v", "numDimensions": 3, "similarity": "cosine"}]}})


try:
    archive, key = folder(), f"{folder()}/key"
    with open(key, "w") as f:
        f.write("a secret of more than thirty two characters, for this test only")
    c, data = start("--replSet", "rs0", "--backupTo", archive, "--backupKey", key, "--backupEvery", "1")
    c.admin.command({"replSetInitiate": {"_id": "rs0", "members": [{"_id": 0, "host": "%s:%d" % c.address}]}})
    while not c.admin.command("hello")["isWritablePrimary"]:
        time.sleep(0.1)
    # without the TTL monitor the old document stays in the source
    c.admin.command({"setParameter": 1, "ttlMonitorEnabled": False})
    fill(c)
    before = {db: state(c, db) for db in ("shop", "crm")}
    c.admin.command("createBackup", backupDir=f"{data}/backup-1")
    time.sleep(2.5)
    moment = datetime.datetime.now(datetime.timezone.utc)
    time.sleep(2.5)
    c.shop.orders.delete_many({})
    c.shop.drop_collection("log")
    c.drop_database("crm")
    c.shop.after.insert_one({"x": 1})
    now = state(c, "shop")
    changed = datetime.datetime.now(datetime.timezone.utc)
    while True:
        b = c.admin.command("serverStatus")["kalkidb"]["backup"]
        if b.get("savedUpTo") and b["savedUpTo"].replace(tzinfo=datetime.timezone.utc) > changed + datetime.timedelta(seconds=1):
            break
        time.sleep(0.5)

    spans = c.admin.command({"restoreStatus": 1, "moments": True})["moments"]
    check("the moments that can be restored", bool(spans) and spans[0]["from"] < moment.replace(tzinfo=None) < spans[-1]["to"], True)

    r = c.admin.command({"restoreBackup": 1, "before": moment, "suffix": "_then"})
    check("databases made", r["databases"], ["crm_then", "shop_then"])
    check("shop as it was", state(c, "shop_then"), before["shop"])
    check("crm as it was", state(c, "crm_then"), before["crm"])
    check("shop as it is now is untouched", state(c, "shop"), now)
    check("expiry is taken off", [i.get("expireAfterSeconds") for i in c.shop_then.orders.list_indexes() if i["name"] == "made_1"], [None])
    check("and said", any("expireAfterSeconds" in n for n in r["notes"]), True)
    check("the status", c.admin.command("restoreStatus")["last"]["running"], False)
    check("the stage is gone", os.path.exists(f"{data}/restore-stage"), False)

    check("never into a database that is there", refused(c, {"restoreBackup": 1, "before": moment, "suffix": "_then"}, "there already"), True)
    check("which stays as it was", state(c, "shop_then"), before["shop"])
    check("and no other is made", "crm_then2" in c.list_database_names(), False)
    c.shop_x.mine.insert_one({"keep": 1})
    check("nor beside what is there", refused(c, {"restoreBackup": 1, "before": moment, "suffix": "_x"}, "there already"), True)
    check("nothing added or taken", (c.shop_x.list_collection_names(), "crm_x" in c.list_database_names()), (["mine"], False))

    r = c.admin.command({"restoreBackup": 1, "before": moment, "database": "shop", "collection": "orders", "suffix": "_one"})
    check("one collection", (r["databases"], c.shop_one.list_collection_names(), c.shop_one.orders.count_documents({})), (["shop_one"], ["orders"], 5001))
    r = c.admin.command({"restoreBackup": 1, "database": "shop", "suffix": "_new"})
    check("the newest", state(c, "shop_new"), now)
    r = c.admin.command({"restoreBackup": 1, "backupDir": "backup-1", "suffix": "_copy"})
    check("from a copy of createBackup", (state(c, "shop_copy"), state(c, "crm_copy")), (before["shop"], before["crm"]))
    check("the copy stays", os.path.exists(f"{data}/backup-1/catalog"), True)

    check("a database that is not there", refused(c, {"restoreBackup": 1, "database": "nope"}, "no database nope"), True)
    check("a moment before the backup", refused(c, {"restoreBackup": 1, "before": datetime.datetime(2000, 1, 1)}, "no full backup"), True)
    check("no suffix", refused(c, {"restoreBackup": 1, "suffix": ""}, "suffix"), True)
    check("the server's own", refused(c, {"restoreBackup": 1, "database": "admin"}, "not restored"), True)
    check("no such copy", refused(c, {"restoreBackup": 1, "backupDir": "backup-none"}, "no backup"), True)

    # without --backupTo, and with users
    a, data = start("--auth")
    a.admin.command("createUser", "root", pwd="a long password", roles=["root"])
    root = pymongo.MongoClient("mongodb://root:a%%20long%%20password@%s:%d/?directConnection=true" % a.address)
    root.admin.command("createUser", "app", pwd="a long password", roles=["readWriteAnyDatabase"])
    root.shop.orders.insert_one({"_id": 1})
    root.admin.command("createBackup", backupDir=f"{data}/backup-1")
    app = pymongo.MongoClient("mongodb://app:a%%20long%%20password@%s:%d/?directConnection=true" % a.address)
    check("not for every user", refused(app, {"restoreBackup": 1, "backupDir": "backup-1"}, "not authorized"), True)
    r = root.admin.command({"restoreBackup": 1, "backupDir": f"{data}/backup-1"})
    check("root may", (r["databases"], list(root.shop_restored.orders.find())), (["shop_restored"], [{"_id": 1}]))
    check("no continuous backup", refused(root, {"restoreBackup": 1}, "no continuous backup"), True)
finally:
    for f in FOLDERS:
        if os.path.exists(f"{f}.log"):
            print(*[l for l in open(f"{f}.log").read().splitlines() if any(w in l for w in ("panic", "fatal", "rror", "restore"))][-15:], sep="\n")
    for p in SERVERS:
        p.kill()
    for f in FOLDERS:
        shutil.rmtree(f, ignore_errors=True)
        if os.path.exists(f"{f}.log"):
            os.remove(f"{f}.log")

print("FAILED: " + ", ".join(FAILED) if FAILED else "OK")
sys.exit(1 if FAILED else 0)
