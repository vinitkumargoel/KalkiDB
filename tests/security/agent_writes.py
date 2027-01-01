#!/usr/bin/env python3
"""Attacks what AI agents may change: no write without the switch or the approval for it, and a trail of all of them that nobody can change.
usage: agent_writes.py [--show] [--binary target/release/kalkidb] [--only name]

Prints one JSON object per check and exits with 1 if one fails."""
import concurrent.futures
import datetime
import json
import os
import re
import signal
import subprocess
import threading
import time

import agents
from agents import DATA, PW, SECRET, Agent, Lab, servers
from dashboard import Web, same
from common.wire import Wire

ACTS = ["insert", "update", "delete", "create", "drop"]
TOOLS = {"insert": ["insert_documents"], "update": ["update_documents"], "delete": ["delete_documents"], "create": ["create_collection", "create_index"], "drop": ["drop"]}
TESTS = []


def test(f):
    TESTS.append(f)
    return f


def may(mode, *acts):
    """What an entry says when an agent may do these."""
    return {a: "ask" if mode == "allow" and a == "drop" else mode for a in acts or ACTS}


class Shop(Lab):
    """A lab with some short words for what these checks ask for again and again."""
    def writer(self, mode, *acts, coll="customers", **more):
        return self.agent([{"db": "shop", **({"coll": coll} if coll else {}), "may": may(mode, *acts)}], **more)

    def all(self, coll="customers"):
        return self.run({"find": coll, "sort": {"_id": 1}, "batchSize": 1000, "$db": "shop"})["cursor"]["firstBatch"]

    def write(self, id, web=None):
        return (web or self.web).ask("agents", {"do": "write", "write": id})

    def decide(self, id, what="approve", web=None, **more):
        return (web or self.web).ask("agents", {"do": what, "write": id, **more})

    def writes(self, **more):
        """The trail of changes to data, the newest first."""
        return [w for w in self.manage("writes", **more)["writes"] if "kind" in w]


def asks(a, tool, **args):
    """Asks for a change. The number of it."""
    text, wrong = a.call(tool, database="shop", **{"collection": "customers", **args})
    assert not wrong and "Nothing has been changed yet" in text, text
    return re.search(r"number is ([0-9a-f]{16})\b", text)[1]


def does(a, tool, **args):
    text, wrong = a.call(tool, database="shop", **{"collection": "customers", **args})
    assert not wrong and "Nothing has been changed yet" not in text, text
    return text


ONE = {"filter": {"_id": 1}, "update": {"$set": {"city": "Bergen"}}}
CALLS = [("insert_documents", {"documents": [{"_id": 100}]}), ("update_documents", ONE), ("delete_documents", {"filter": {"_id": 2}}), ("create_collection", {"collection": "fresh"}), ("create_index", {"keys": {"city": 1}}), ("drop", {})]


# ---- what may be changed ----

@test
def nothing_without_a_switch(b):
    lab = Shop(b)
    before = lab.all()
    for access in ([{"db": "shop"}], [{"db": "shop", "may": {}}], [{"db": "shop", "may": may("off")}], [{"db": "shop", "may": {"insert": True, "update": 1, "delete": "yes"}}]):
        a = lab.agent(access)
        same(a.tools(), DATA)
        for tool, args in [*CALLS, ("check_approval", {})]:
            assert "no such tool" in a.refused(tool, **args) or "Unknown tool" in a.refused(tool, **args)
    # each switch opens its own tools, in its own place
    for i, act in enumerate(ACTS):
        a = lab.writer("ask", act)
        same(a.tools(), DATA + TOOLS[act] + ["check_approval"])
        for tool, args in CALLS:
            if tool not in TOOLS[act]:
                a.refused(tool, database="shop", **{"collection": "customers", **args})
            else:
                for db, coll in (("shop", "orders"), ("shop", "none"), ("other", "things"), ("admin", "agentWrites"), ("admin", "agentChanges"), ("local", "agentLog"), ("shop", "system.views"), ("shop", "")):
                    text = a.refused(tool, **{**args, "database": db, "collection": coll})
                    assert "may not" in text, (tool, db, coll, text)
    same((lab.all(), lab.writes()), (before, []))
    # pipelines still only read
    a = lab.writer("allow", coll=None)
    for stage in ({"$out": "x"}, {"$merge": {"into": "customers"}}):
        assert "only read" in a.refused("aggregate", database="shop", collection="customers", pipeline=[stage])


@test
def the_collection_counts_more_than_its_database(b):
    lab = Shop(b)
    a = lab.agent([{"db": "shop", "may": may("allow")}, {"db": "shop", "coll": "customers", "may": may("ask", "update")}, {"db": "shop", "coll": "orders", "hide": ["mail"]}])
    asks(a, "update_documents", **ONE)
    a.refused("delete_documents", database="shop", collection="customers", filter={"_id": 1})
    # where something is hidden nothing can be changed
    assert "hidden" in a.refused("delete_documents", database="shop", collection="orders", filter={"_id": 1})
    does(a, "delete_documents", collection="salaries", filter={"_id": 1})
    for access in ([{"db": "shop", "coll": "orders", "hide": ["mail"], "may": may("ask", "insert")}], [{"db": "shop", "hide": ["mail"]}, {"db": "shop", "coll": "orders", "may": may("ask", "insert")}], [{"db": "shop", "hide": ["mail"], "may": may("ask", "insert")}],
                   [{"db": "shop", "may": {"drop": "allow"}}]):
        r = lab.web.ask("agents", {"do": "new", "label": "x", "access": access})
        assert r["ok"] == 0 and ("hidden" in r["errmsg"] or "ask" in r["errmsg"]), (access, r)


@test
def allowed_changes(b):
    lab = Shop(b)
    a = lab.writer("allow", modern=True)
    same("2 documents were added." , does(a, "insert_documents", documents=[{"_id": 100, "at": {"$date": "2026-01-31T00:00:00Z"}}, {"name": "new"}]))
    d = lab.all()
    same((d[20]["at"].isoformat()[:10], str(type(d[21]["_id"]).__name__)), ("2026-01-31", "ObjectId"))
    same("3 documents were changed", does(a, "update_documents", filter={"_id": {"$lt": 3}}, update={"$set": {"city": "Bergen"}}).split(".")[0])
    # as text, and as a pipeline
    does(a, "update_documents", filter='{"_id": 3}', update='[{"$set": {"name": {"$concat": ["$name", "!"]}}}, {"$unset": "city"}]')
    same(lab.all()[3], {"_id": 3, "name": "c3!"})
    assert "nothing was changed" in does(a, "update_documents", filter={"_id": 777}, update={"$set": {"x": 1}})
    same("2 documents were deleted.", does(a, "delete_documents", filter={"_id": {"$in": [4, 5]}}))
    does(a, "create_index", keys={"city": 1, "name": -1})
    same([i["name"] for i in lab.run({"listIndexes": "customers", "$db": "shop"})["cursor"]["firstBatch"]], ["_id_", "city_1_name_-1"])
    assert "already" in does(a, "update_documents", filter={"_id": 1}, update={"$set": {"city": "Bergen"}})
    # the trail, with each document before and after
    w = lab.writes()
    same([(x["act"], x["state"], x.get("done")) for x in w], [("update", "done", 0), ("create index", "done", 0), ("delete", "done", 2), ("update", "done", 1), ("update", "done", 3), ("insert", "done", 2)])
    same({(x["label"], x["client"], x["from"], x["approval"]) for x in w}, {("Tester", "tester 1", "127.0.0.1", False)})
    r = lab.write(w[3]["_id"])
    same([{k: json.loads(v) for k, v in c.items()} for c in r["changes"]], [{"before": {"_id": 3, "name": "c3", "city": "Oslo"}, "after": {"_id": 3, "name": "c3!"}}])
    same([sorted(c) for c in lab.write(w[2]["_id"])["changes"] + lab.write(w[5]["_id"])["changes"]], [["before"]] * 2 + [["after"]] * 2)
    same(json.loads(r["write"]["asked"])["filter"], {"_id": 3})
    same([(e["tool"], e["outcome"]) for e in lab.log(a)][:2], [("update_documents", "ok"), ("create_index", "ok")])
    same(lab.log(a)[0]["write"], w[0]["_id"])


@test
def changes_that_are_refused(b):
    lab = Shop(b)
    before = lab.all()
    a = lab.writer("allow", limits={"writes": 5})
    here = {"database": "shop", "collection": "customers"}
    up = {"$set": {"x": 1}}
    for args, word in [({"filter": {}, "update": up}, "empty"), ({"update": up}, "filter is needed"), ({"filter": {"_id": {"$gte": 0}}, "update": up}, "more than 5"), ({"filter": {"_id": 1}}, "update is needed"), ({"filter": {"_id": 1}, "update": {"x": 1}}, "operators"),
                       ({"filter": {"_id": 1}, "update": {}}, "operators"), ({"filter": {"_id": 1}, "update": []}, "operators"), ({"filter": {"_id": 1}, "update": [{"$out": "x"}]}, "operators"), ({"filter": {"_id": 1}, "update": [{"$lookup": {}}]}, "operators"),
                       ({"filter": {"$where": "true"}, "update": up}, "JavaScript"), ({"filter": {"$expr": {"$function": {"body": "x", "args": [], "lang": "js"}}}, "update": up}, "JavaScript"),
                       ({"filter": {"_id": 1}, "update": [{"$set": {"x": {"$function": {"body": "x", "args": [], "lang": "js"}}}}]}, "JavaScript"), ({"filter": {"_id": 1}, "update": {"$set": {"_id": 9}}}, "_id"), ({"filter": {"_id": 1}, "update": up, "upsert": True}, "no argument")]:
        text = a.refused("update_documents", **here, **args)
        assert word in text, (args, text)
    for args, word in [({"filter": {}}, "empty"), ({"filter": {"$comment": "x"}}, "more than 5"), ({"filter": {"$or": [{}]}}, "more than 5"), ({}, "needed")]:
        assert word in a.refused("delete_documents", **here, **args), args
    for docs, word in [([], "1 to 5"), ([{}] * 6, "1 to 5"), ([1], "object"), ("nonsense", "documents"), ([{"_id": 1}], "duplicate")]:
        text = a.refused("insert_documents", **here, documents=docs)
        assert word in text, (docs, text)
    for name in ("a$b", ".x", "x" * 191, "customers"):
        a = lab.writer("allow", coll=None)
        a.refused("create_collection", database="shop", collection=name)
    lab.run({"create": "peek", "viewOn": "customers", "pipeline": [], "$db": "shop"})
    assert "view" in a.refused("delete_documents", database="shop", collection="peek", filter={"_id": 1})
    assert "no collection" in a.refused("insert_documents", database="shop", collection="none", documents=[{}])
    for index in ("_id_", "none", ""):
        assert "no index" in a.refused("drop", **here, index=index)
    same(lab.all(), before)


@test
def a_stop_in_the_middle_of_several(b):
    lab = Shop(b)
    a = lab.writer("allow")
    lab.run({"createIndexes": "customers", "indexes": [{"key": {"name": 1}, "name": "name", "unique": True}], "$db": "shop"})
    # the third has a name that is there already: two are added, and the trail says two
    assert "2 document(s)" in a.refused("insert_documents", database="shop", collection="customers", documents=[{"name": "x"}, {"name": "y"}, {"name": "c1"}, {"name": "z"}])
    w = lab.writes()[0]
    same((w["state"], w["done"], len(lab.write(w["_id"])["changes"]), len(lab.all())), ("failed", 2, 2, 22))
    assert "1 document(s)" in a.refused("update_documents", database="shop", collection="customers", filter={"_id": {"$lt": 9}}, update={"$set": {"name": "same"}})
    w = lab.writes()[0]
    changes = lab.write(w["_id"])["changes"]
    same((w["state"], w["done"], [sorted(c) for c in changes], json.loads(changes[0]["after"])["name"]), ("failed", 1, [["after", "before"]], "same"))


# ---- approval ----

@test
def approval(b):
    lab = Shop(b)
    before = lab.all()
    a = lab.writer("ask")
    ids = [asks(a, tool, **args) for tool, args in CALLS if tool != "create_collection"]
    same(lab.all(), before)
    same([(w["_id"], w["state"]) for w in lab.writes()], [(i, "waiting") for i in reversed(ids)])
    same([w["_id"] for w in lab.manage("writes", state="waiting", most=2)["writes"]], ids[:2:-1])
    # what a person sees of it
    w = lab.write(ids[1])["write"]
    same((w["count"], json.loads(w["asked"]), [json.loads(s) for s in w["sample"]]), (1, ONE, [before[1]]))
    # asking for the same again gives the same number
    same(asks(a, "update_documents", **ONE), ids[1])
    assert "Still waiting" in a.call("check_approval", number=ids[1])[0]
    # only its own agent hears of it
    assert "None of your" in lab.writer("ask").refused("check_approval", number=ids[1])
    same([lab.decide(i)["ok"] for i in ids[:4]], [1] * 4)
    d = lab.all()
    same((len(d), d[1]["city"], d[2]["_id"], d[-1]["_id"]), (20, "Bergen", 3, 100))
    assert "Approved. 1 document was changed" in a.call("check_approval", number=ids[1])[0]
    r = lab.write(ids[1])
    same((r["write"]["by"], json.loads(r["changes"][0]["before"]), json.loads(r["changes"][0]["after"])), ("boss", before[1], {**before[1], "city": "Bergen"}))
    # no, with a reason, and it can't be decided twice
    same(lab.decide(ids[4], "refuse", why="Not on a Friday.")["ok"], 1)
    text = a.call("check_approval", number=ids[4])[0]
    assert "Refused by a person" in text and "Not on a Friday." in text, text
    for i in ids:
        for what in ("approve", "refuse"):
            assert "already" in lab.decide(i, what)["errmsg"]
    for i in ("", "x", None, 5):
        same(lab.decide(i)["ok"], 0)
    same(len(lab.all()), 20)
    i = asks(a, "drop")
    same(lab.decide(i)["ok"], 1)
    same(lab.all(), [])
    # one that takes the place of what was to be dropped stays
    lab.many("shop", "customers", [{"_id": 1}])
    i = asks(a, "drop")
    lab.run({"drop": "customers", "$db": "shop"})
    lab.many("shop", "customers", [{"_id": 2}])
    same((lab.decide(i)["ok"], lab.all(), lab.writes()[0]["state"]), (0, [{"_id": 2}], "failed"))


@test
def only_what_was_approved(b):
    lab = Shop(b)
    a = lab.writer("ask")
    i = asks(a, "delete_documents", filter={"city": "Oslo", "_id": {"$lt": 4}})
    # meanwhile one no longer fits, one is gone, one has changed but still fits, and a new one fits
    lab.run({"update": "customers", "updates": [{"q": {"_id": 0}, "u": {"$set": {"city": "Rome"}}}, {"q": {"_id": 2}, "u": {"$set": {"name": "new"}}}], "$db": "shop"})
    lab.run({"delete": "customers", "deletes": [{"q": {"_id": 1}, "limit": 1}], "$db": "shop"})
    lab.many("shop", "customers", [{"_id": -1, "city": "Oslo"}])
    r = lab.decide(i)
    same((r["ok"], r["done"], r["skipped"]), (1, 2, 2))
    same([d["_id"] for d in lab.all()][:3], [-1, 0, 4])
    same(sorted(json.loads(c["before"])["name"] for c in lab.write(i)["changes"]), ["c3", "new"])


@test
def many_waiting(b):
    lab = Shop(b)
    a = lab.writer("ask")
    ids = [asks(a, "delete_documents", filter={"_id": i}) for i in range(20)]
    assert "waiting" in a.refused("delete_documents", database="shop", collection="customers", filter={"name": "c1"})
    lab.decide(ids[0], "refuse")
    asks(a, "delete_documents", filter={"name": "c1"})


@test
def two_approvals_at_once(b):
    lab = Shop(b)
    a = lab.writer("ask")
    webs = [Web(lab.web.port) for _ in range(8)]
    for w in webs:
        same(w.sign_in(), "ok")
    lab.many("shop", "count", [{"_id": 1, "n": 0}])
    a = lab.writer("ask", coll="count")
    with concurrent.futures.ThreadPoolExecutor(8) as pool:
        for i in range(1, 16):
            id, gate = asks(a, "update_documents", collection="count", filter={"_id": 1}, update={"$inc": {"n": 1}}), threading.Barrier(8)

            def go(k):
                gate.wait()
                return lab.decide(id, "refuse" if k == 7 else "approve", webs[k])["ok"]
            oks = list(pool.map(go, range(8)))
            same(sum(oks), 1)
            state = lab.write(id)["write"]["state"]
            same(state, "refused" if oks[7] else "done")
    done = [w for w in lab.writes() if w["state"] == "done"]
    same(lab.all("count"), [{"_id": 1, "n": len(done)}])


@test
def who_may_approve(b):
    lab = Shop(b)
    a = lab.writer("ask")
    lab.run({"createRole": "sees", "privileges": [{"resource": {"db": "$external", "collection": ""}, "actions": ["viewUser"]}], "roles": [], "$db": "admin"})
    for name, roles in [("writes", ["readWriteAnyDatabase"]), ("sees", ["sees", "readWriteAnyDatabase"]), ("users", ["userAdminAnyDatabase"]), ("reads", ["userAdminAnyDatabase", "readAnyDatabase"]), ("both", ["userAdminAnyDatabase", "readWriteAnyDatabase"])]:
        lab.run({"createUser": name, "pwd": PW, "roles": roles, "$db": "admin"})
    before = lab.all()
    i = asks(a, "delete_documents", filter={"_id": 1})
    for name in ("writes", "sees", "users", "reads"):
        w = Web(lab.web.port)
        same(w.sign_in(name), "ok")
        r = lab.decide(i, web=w)
        same((name, r["ok"], r["code"]), (name, 0, 13))
        r = lab.write(i, w)
        # who may not read the documents gets none of them here
        same((name, r["ok"], "sample" in r.get("write", {}), r.get("closed")), (name, *((0, False, None) if name == "writes" else (1, False, True) if name == "users" else (1, True, None))))
    same((lab.all(), lab.write(i)["write"]["state"]), (before, "waiting"))
    w = Web(lab.web.port)
    same(w.sign_in("both"), "ok")
    same((lab.decide(i, web=w)["ok"], lab.write(i)["write"]["by"], len(lab.all())), (1, "both", 19))
    # who can only manage agents can still refuse
    i = asks(a, "delete_documents", filter={"_id": 2})
    w = Web(lab.web.port)
    same(w.sign_in("users"), "ok")
    same(lab.decide(i, "refuse", web=w)["ok"], 1)


@test
def agents_that_changed_meanwhile(b):
    lab = Shop(b)
    before = lab.all()
    a = lab.writer("ask")
    i = asks(a, "delete_documents", filter={"_id": 1})
    lab.manage("stop", id=a.id)
    assert "stopped" in lab.decide(i)["errmsg"]
    lab.manage("stop", id=a.id, stopped=False)
    lab.manage("change", id=a.id, label="Tester", access=[{"db": "shop", "coll": "customers", "may": may("ask", "insert")}])
    assert "may not" in lab.decide(i)["errmsg"]
    lab.manage("delete", id=a.id)
    assert "no such agent" in lab.decide(i)["errmsg"]
    same(lab.decide(i, "refuse")["ok"], 1)
    same(lab.all(), before)
    # the trail knows who did what with the agent
    acts = [(w["act"], w["by"], w["state"]) for w in lab.manage("writes", agent=a.id)["writes"] if "kind" not in w]
    same(acts, [("deleted", "boss", "done"), ("changed", "boss", "done"), ("started", "boss", "done"), ("stopped", "boss", "done"), ("made", "boss", "done")])


# ---- the server stops ----

@test
def a_restart_while_it_waits(b):
    lab = Shop(b)
    a = lab.writer("ask")
    i, j = asks(a, "delete_documents", filter={"_id": 1}), asks(a, "delete_documents", filter={"_id": 2})
    same(lab.decide(i)["ok"], 1)
    lab.s.restart("kill")
    lab.web, lab.db = Web(lab.web.port), Wire(lab.s.port, ("boss", PW))
    same(lab.web.sign_in(), "ok")
    same((lab.write(i)["write"]["state"], lab.write(j)["write"]["state"]), ("done", "waiting"))
    assert "already" in lab.decide(i)["errmsg"]
    same(lab.decide(j)["ok"], 1)
    same([d["_id"] for d in lab.all()][:2], [0, 3])


@test
def a_crash_in_the_middle(b):
    lab = Shop(b)
    a = lab.writer("ask", coll="orders", limits={"writes": 1000, "seconds": 60})
    direct = lab.writer("allow", coll="orders", limits={"writes": 1000, "seconds": 60})
    seen = set()
    lab.many("shop", "orders", [{"_id": i} for i in range(500, 1000)])
    n = 0
    while "interrupted" not in seen or n < 6:
        n += 1
        assert n < 25, f"the server was never stopped in the middle: {seen}"
        # each time a value that the documents don't have yet
        change = {"collection": "orders", "filter": {"_id": {"$gte": 0}}, "update": {"$set": {"round": n}}}
        i = asks(a, "update_documents", **change) if n % 2 else None

        def go():
            try:
                lab.decide(i) if i else direct.call("update_documents", database="shop", **change)
            except Exception:
                pass
        t = threading.Thread(target=go)
        t.start()
        time.sleep(n % 8 * 0.008)
        lab.s.restart("kill")
        t.join()
        lab.web, lab.db = Web(lab.web.port), Wire(lab.s.port, ("boss", PW))
        same(lab.web.sign_in(), "ok")
        i = i or next((w["_id"] for w in lab.writes() if not w["approval"] and json.loads(lab.write(w["_id"])["write"]["asked"])["update"]["$set"]["round"] == n), None)
        if not i:
            continue
        w, now = lab.write(i)["write"], {d["_id"]: d for d in lab.all("orders")}
        changed = {k for k, d in now.items() if d.get("round") == n}
        seen.add(w["state"])
        if w["state"] == "waiting":
            same(changed, set())
            continue
        assert w["state"] in ("interrupted", "done"), w
        # whatever has changed stands in the trail, with what it was before
        rows, skip = [], 0
        while True:
            r = lab.web.ask("agents", {"do": "write", "write": i, "skip": skip})
            rows += r["changes"]
            skip += len(r["changes"])
            if not r["more"]:
                break
        kept = {json.loads(c["before"])["_id"] for c in rows}
        assert changed <= kept, (w["state"], len(changed), len(kept), sorted(changed - kept)[:5])
        assert all(json.loads(c["before"]).get("round") != n for c in rows)
        # it is not taken up again
        time.sleep(0.3)
        same(sum(d.get("round") == n for d in lab.all("orders")), len(changed))
        if w["state"] == "interrupted":
            assert "already" in lab.decide(i)["errmsg"]
    return ", ".join(sorted(seen))


@test
def what_is_old(b):
    """What nobody decides in a day is given up, and entries go after the days that were set."""
    lab = Shop(b, "--agentHistory", "30")
    a, direct = lab.writer("ask"), lab.writer("allow")
    late, still = asks(a, "delete_documents", filter={"_id": 1}), asks(a, "delete_documents", filter={"_id": 2})
    does(direct, "update_documents", **ONE)
    does(direct, "update_documents", filter={"_id": 5}, update={"$set": {"x": 1}})
    new, old = [w["_id"] for w in lab.writes() if w["state"] == "done"]
    # only a server that asks for no sign-in lets anybody at the trail: that is how the times get into the past here
    lab.s.stop(signal.SIGTERM)
    port = servers.free_port()
    free = subprocess.Popen([b.binary, "--dbpath", f"{lab.s.home}/data", "--port", str(port), "--dashboard", "off"], stderr=subprocess.DEVNULL)
    try:
        for _ in range(200):
            try:
                w = Wire(port)
                break
            except OSError:
                time.sleep(.05)
        ago = lambda days, hours=0: datetime.datetime.now(datetime.timezone.utc) - datetime.timedelta(days=days, hours=hours)
        for id, at in ((late, ago(1, 1)), (still, ago(0, 23)), (old, ago(31)), (new, ago(29))):
            same(w.run({"update": "agentWrites", "updates": [{"q": {"_id": id}, "u": {"$set": {"at": at}}}], "$db": "admin"})["n"], 1)
        for id, at in ((old, ago(31)), (new, ago(29))):
            same(w.run({"update": "agentChanges", "updates": [{"q": {"write": id}, "u": {"$set": {"at": at}}}], "$db": "admin"})["n"], 1)
    finally:
        free.terminate()
        free.wait(20)
    lab.s.start()
    lab.web, lab.db = Web(lab.web.port), Wire(lab.s.port, ("boss", PW))
    same(lab.web.sign_in(), "ok")
    same({w["_id"]: w["state"] for w in lab.writes()}, {late: "expired", still: "waiting", new: "done"})
    same([c["write"] for c in lab.run({"find": "agentChanges", "$db": "admin"})["cursor"]["firstBatch"]], [new])
    assert "already" in lab.decide(late)["errmsg"] and "Nobody" in a.call("check_approval", number=late)[0]
    same((lab.decide(still)["ok"], len(lab.all())), (1, 19))


@test
def a_replica_set(b):
    """The trail is on both members. Only the primary makes changes, and the approval can come after another member has taken over."""
    members, doors, dashes, path = agents.replica_set(b)
    web = Web(dashes[0])
    same(web.sign_in(), "ok")
    new = web.ask("agents", {"do": "new", "label": "x", "access": [{"db": "shop", "may": may("ask", "update", "insert")}, {"db": "shop", "coll": "free", "may": may("allow")}]})
    same(new["ok"], 1)
    first, second = (Agent(p, new["key"]) for p in doors)
    boss = lambda i: Wire(members[i].port, ("boss", PW))
    for coll in ("things", "free"):
        same(boss(0).run({"insert": coll, "documents": [{"_id": 1, "n": 1}], "writeConcern": {"w": 2}, "$db": "shop"})["ok"], 1)
    for _ in range(100):
        if second.rpc("ping")[0] == 200:
            break
        time.sleep(.05)
    up = {"database": "shop", "filter": {"_id": 1}, "update": {"$set": {"n": 2}}}
    assert "primary" in second.refused("update_documents", collection="free", **up)
    text, wrong = first.call("update_documents", collection="free", **up)
    same((text, wrong), ("1 document was changed.", False))
    i = asks(first, "update_documents", collection="things", filter=up["filter"], update=up["update"])
    # the other member shows it, but can't decide while it only copies
    web = Web(dashes[1])
    same(web.sign_in(), "ok")
    for _ in range(100):
        r = web.ask("agents", {"do": "write", "write": i})
        if r["ok"]:
            break
        time.sleep(.05)
    same(r["write"]["state"], "waiting")
    r = web.ask("agents", {"do": "approve", "write": i})
    assert r["ok"] == 0 and "primary" in r["errmsg"], r
    boss(0).run({"replSetStepDown": 20, "secondaryCatchUpPeriodSecs": 5, "$db": "admin"})
    for _ in range(400):
        r = web.ask("agents", {"do": "approve", "write": i})
        if r["ok"]:
            break
        assert "primary" in r["errmsg"], r
        time.sleep(.05)
    same((r["ok"], r.get("done")), (1, 1))
    assert "already" in web.ask("agents", {"do": "approve", "write": i})["errmsg"]
    same(boss(1).run({"find": "things", "$db": "shop"})["cursor"]["firstBatch"], [{"_id": 1, "n": 2}])
    os.unlink(path)


# ---- the trail ----

@test
def nobody_changes_the_trail(b):
    lab = Shop(b)
    a = lab.writer("allow")
    does(a, "update_documents", **ONE)
    does(a, "delete_documents", filter={"_id": 2})
    read = lambda c: lab.run({"find": c, "sort": {"_id": 1}, "$db": "admin"})["cursor"]["firstBatch"]
    ids = {c["name"]: c["info"]["uuid"] for c in lab.run({"listCollections": 1, "$db": "admin"})["cursor"]["firstBatch"] if c["name"].startswith("agent")}
    before = {c: read(c) for c in ids}
    same(sorted(ids), ["agentChanges", "agentWrites"])
    lab.many("shop", "own", [{"_id": 1}])
    own = [c for c in lab.run({"listCollections": 1, "$db": "shop"})["cursor"]["firstBatch"] if c["name"] == "own"][0]["info"]["uuid"]
    for c, id in ids.items():
        ns, first = f"admin.{c}", before[c][0]["_id"]
        ops = [{"insert": c, "documents": [{"x": 1}]}, {"update": c, "updates": [{"q": {}, "u": {"$set": {"by": "me"}}, "multi": True}]}, {"update": c, "updates": [{"q": {"_id": 5}, "u": {"x": 1}, "upsert": True}]}, {"delete": c, "deletes": [{"q": {}, "limit": 0}]},
               {"findAndModify": c, "query": {}, "remove": True}, {"findAndModify": c, "query": {}, "update": {"$set": {"x": 1}}}, {"drop": c}, {"create": c}, {"createIndexes": c, "indexes": [{"key": {"at": 1}, "name": "ttl", "expireAfterSeconds": 0}]}, {"dropIndexes": c, "index": "*"},
               {"collMod": c, "validationLevel": "off"}, {"collMod": c, "index": {"name": "at", "expireAfterSeconds": 0}}, {"convertToCapped": c, "size": 4096}, {"cloneCollectionAsCapped": "system.version", "toCollection": c, "size": 4096}, {"dropDatabase": 1},
               {"renameCollection": ns, "to": "admin.x"}, {"renameCollection": ns, "to": "shop.x"}, {"renameCollection": "shop.own", "to": ns, "dropTarget": True}, {"renameCollection": "admin.system.version", "to": ns, "dropTarget": True},
               {"aggregate": 1, "pipeline": [{"$documents": [{"_id": first}]}, {"$merge": {"into": {"db": "admin", "coll": c}, "whenMatched": "replace"}}], "cursor": {}}, {"aggregate": 1, "pipeline": [{"$documents": [{"_id": first}]}, {"$out": {"db": "admin", "coll": c}}], "cursor": {}},
               {"bulkWrite": 1, "ops": [{"delete": 0, "filter": {}, "multi": True}], "nsInfo": [{"ns": ns}]}, {"bulkWrite": 1, "ops": [{"insert": 0, "document": {"x": 1}}], "nsInfo": [{"ns": ns}]},
               {"mapReduce": "system.version", "map": "function(){emit(1,1)}", "reduce": "function(){return 1}", "out": {"replace": c}}]
        entry = lambda **e: {"applyOps": [{"o": {}, **e}]}
        ops += [entry(op="d", ns=ns, o={"_id": first}), entry(op="i", ns=ns, o={"_id": 9}), entry(op="u", ns=ns, o2={"_id": first}, o={"$v": 2, "diff": {"u": {"by": "x"}}}), entry(op="c", ns="admin.$cmd", o={"drop": c}),
                entry(op="d", ns="shop.own", ui=id, o={"_id": first}), entry(op="u", ns="shop.own", ui=id, o2={"_id": first}, o={"$set": {"by": "x"}}), entry(op="c", ns="shop.$cmd", ui=id, o={"drop": "own"}), entry(op="c", ns="shop.$cmd", ui=id, o={"create": "taken"}),
                entry(op="c", ns="admin.$cmd", ui=own, o={"create": c}), entry(op="c", ns="shop.$cmd", ui=id, o={"renameCollection": "shop.own", "to": "shop.x"}), entry(op="c", ns="admin.$cmd", o={"applyOps": [{"op": "d", "ns": ns, "o": {"_id": first}}]}),
                entry(op="c", ns="shop.$cmd", ui=id, o={"collMod": "own", "validationLevel": "off"}), entry(op="c", ns="shop.$cmd", ui=id, o={"dropIndexes": "own", "index": "at"})]
        for op in ops:
            r = lab.db.run({**op, "$db": "admin"})
            r = next(iter(r.get("cursor", {}).get("firstBatch", [])), r)
            # refused for want of a right, and not because the attack has a mistake in it
            assert r["ok"] == 0 and r["code"] in ((20,) if "dropDatabase" in op or op.get("renameCollection") == "admin.system.version" else (31320, 31321) if "aggregate" in op or "mapReduce" in op else (13,)), (op, r)
            same((op, {c: read(c) for c in ids} == before), (op, True))
        r = lab.db.run({"find": id, "$db": "admin"})
        r = lab.db.run({"delete": id, "deletes": [{"q": {}, "limit": 0}], "$db": "admin"})
        same({c: read(c) for c in ids} == before, True)
    # rights to read everything don't open it, only those that show agents too
    lab.run({"createUser": "reader", "pwd": PW, "roles": ["readAnyDatabase", {"role": "read", "db": "admin"}], "$db": "admin"})
    r = Wire(lab.s.port, ("reader", PW))
    for op in ({"find": "agentChanges"}, {"count": "agentWrites"}, {"aggregate": "agentChanges", "pipeline": [{"$limit": 1}], "cursor": {}}, {"aggregate": 1, "pipeline": [{"$documents": [{}]}, {"$lookup": {"from": "agentChanges", "pipeline": [], "as": "x"}}], "cursor": {}}):
        same((op, r.run({**op, "$db": "admin"}).get("code")), (op, 13))


@test
def old_entries_go(b):
    lab = Shop(b, "--agentHistory", "0")
    does(lab.writer("allow"), "update_documents", **ONE)
    lab.s.restart("kill")
    lab.web = Web(lab.web.port)
    same(lab.web.sign_in(), "ok")
    same(len(lab.writes()), 1)
    for wrong in ("-1", "x", "99999"):
        assert "--agentHistory" in b.refuses("--auth", "--mcp", "0", "--agentHistory", wrong)


@test
def changing_at_the_same_moment(b):
    """Others change the same documents all the time. Each entry of the trail still says what its change found and left."""
    lab = Shop(b)
    lab.many("shop", "count", [{"_id": i, "n": 0, "by": 0} for i in range(20)])
    a = lab.writer("allow", coll="count", limits={"once": 8})
    stop = threading.Event()

    def noise():
        w = Wire(lab.s.port, ("boss", PW))
        n = 0
        while not stop.is_set():
            w.run({"update": "count", "updates": [{"q": {"_id": n % 20}, "u": {"$inc": {"n": 1}}}], "$db": "shop"})
            n += 1
        return n
    with concurrent.futures.ThreadPoolExecutor(6) as pool:
        others = pool.submit(noise)
        texts = list(pool.map(lambda i: Agent(lab.port, a.key).call("update_documents", database="shop", collection="count", filter={"_id": {"$gte": 0}}, update={"$inc": {"by": 1}}), range(8)))
        stop.set()
        others.result()
    assert not any(wrong for _, wrong in texts), texts
    total = 0
    for w in lab.writes():
        r = lab.write(w["_id"])
        for c in r["changes"]:
            x, y = json.loads(c["before"]), json.loads(c["after"])
            same((y["by"], y["n"]), (x["by"] + 1, x["n"]))
        same(len(r["changes"]), w["done"])
        total += w["done"]
    same(sum(d["by"] for d in lab.all("count")), total)
    return f"{total} changes of 160 went through"


@test
def what_a_filter_may_not_ask(b):
    """The change runs with the rights of whoever approves it, and the agent sees which documents it met."""
    lab = Shop(b)
    a = lab.writer("ask")
    for f in ({"$expr": {"$in": ["root", "$$USER_ROLES.role"]}}, {"_id": 1, "$or": [{"$expr": {"$gt": [{"$size": "$$USER_ROLES"}, 0]}}, {"x": 1}]}):
        for tool, more in (("update_documents", {"update": {"$set": {"seen": 1}}}), ("delete_documents", {})):
            assert "USER_ROLES" in a.refused(tool, database="shop", collection="customers", filter=f, **more), f
    does(lab.writer("allow"), "update_documents", filter={"city": "Oslo", "$expr": {"$lt": ["$_id", 3]}}, update={"$set": {"seen": 1}})
    same(sum(d.get("seen", 0) for d in lab.all()), 3)


@test
def no_change_too_large_to_be_written_down(b):
    lab = Shop(b)
    lab.many("shop", "large", [{"_id": i, "s": "x" * 400_000} for i in range(3)])
    a = lab.writer("allow", coll="large")
    a.refused("update_documents", database="shop", collection="large", filter={"s": {"$exists": True}}, update=[{"$set": {"s": {"$concat": ["$s"] * 20}}}])
    same([len(d["s"]) for d in lab.all("large")], [400_000] * 3)
    trail = lab.writes()[0]
    same(trail.get("done", 0), 0)
    does(a, "update_documents", collection="large", filter={"_id": 1}, update={"$set": {"n": 1}})
    same([d.get("n") for d in lab.all("large")], [None, 1, None])


@test
def a_client_that_leaves(b):
    """What it asked for ends soon, and its next call need not wait for that."""
    import socket
    lab = Shop(b)
    a = lab.agent([{"db": "shop"}], limits={"once": 1, "seconds": 40}, scans=True)
    add = lambda n, what: {"$reduce": {"input": {"$range": [0, n]}, "initialValue": 0, "in": {"$add": ["$$value", what]}}}
    slow = [{"$limit": 1}, {"$project": {"x": add(1_000_000, add(1000, "$$this"))}}]
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "aggregate", "arguments": {"database": "shop", "collection": "orders", "pipeline": slow}}}).encode()
    c = socket.create_connection(("127.0.0.1", lab.port))
    c.sendall(f"POST /mcp HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nAuthorization: Bearer {a.key}\r\nContent-Length: {len(body)}\r\n\r\n".encode() + body)
    time.sleep(1)
    assert a.call("list_collections")[1], "the first call ended already"
    c.close()
    start = time.time()
    while a.call("list_collections")[1]:
        assert time.time() - start < 8, "it still runs"
        time.sleep(.3)


if __name__ == "__main__":
    agents.main(TESTS, "agent writes")
