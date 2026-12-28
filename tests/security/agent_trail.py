#!/usr/bin/env python3
"""Kills, cuts the power of, freezes, cuts off and replaces servers while AI agents change documents that others change too, and
compares what is left with the trail of what agents changed. It has to keep these promises whatever happens:

1. Whatever an agent has changed or deleted has an entry, and "before" is exactly what the document was just before.
2. "after" is exactly what the agent made of it, and stands only at changes that are there to stay.
3. A change that is said to be done, to the agent or in the trail, is done: with as many documents as it says, each once, and no entry too many.
4. One that failed in the middle has entries for just the documents that it changed, unless the primary was lost with it.
5. Nobody else's confirmed write is lost, nor put back by an agent.
6. All members of a set hold the same documents and the same trail.

usage: sudo agent_trail.py [--binary target/release/kalkidb] [--sets 0,1,3] [--seconds 60] [--seed 1]
Prints one JSON object per kind of server (0: no replica set) and exits with 1 if one fails. It needs what tests/chaos needs."""
import argparse
import base64
import collections
import json
import os
import random
import re
import sys
import threading
import time
import traceback

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
sys.path.append(os.path.join(HERE, "../chaos"))
import cluster
import pymongo
from agents import Agent
from dashboard import Web
from pymongo.errors import PyMongoError
from pymongo.write_concern import WriteConcern

DOCS, WRITERS = 240, 3


class Door(cluster.Server):
    """A server with a dashboard and a door for agents."""
    def __init__(self, *a, **k):
        super().__init__(*a, **k)
        self.dash, self.door = cluster.free_port(), cluster.free_port()

    def command(self):
        return [*super().command(), "--dashboard", f"127.0.0.1:{self.dash}", "--mcp", f"127.0.0.1:{self.door}"]


class One(cluster.Alone):
    def __init__(self, binary, disk_mb):
        super().__init__(binary, disk_mb, ["--auth"])
        s, self.net = self.servers[0], None
        s.user = cluster.USER
        r = s.stranger({"createUser": s.user[0], "pwd": s.user[1], "roles": ["root"]})
        assert r["ok"] == 1, r

    def client(self, **o):
        return self.servers[0].client(**{"serverSelectionTimeoutMS": 20000, "retryWrites": False, **o})


def same(got, want, *about):
    assert got == want, f"{about}: {got!r}, not {want!r}"


class Run:
    def __init__(self, binary, members, rnd):
        self.rnd, self.members, self.seen = rnd, members, collections.Counter()
        cluster.Server = Door
        if members:
            key = cluster.key_file(base64.b64encode(rnd.randbytes(60)).decode())
            self.set = cluster.ReplicaSet(binary, members, 700, ["--keyFile", key], name=f"trail{members}")
        else:
            self.set = One(binary, 700)
        p = self.set.primary()
        r = self.web(p).ask("agents", {"do": "new", "label": "x", "access": [{"db": "shop", "may": {k: "allow" for k in ("insert", "update", "delete")}}], "limits": {"writes": 1000, "minute": 600, "seconds": 60}})
        assert r["ok"] == 1, r
        self.key, self.took = r["key"], .1

    def web(self, s):
        w = Web(s.dash)
        same(w.sign_in(*cluster.USER), "ok")
        return w

    # ---- what goes on ----

    def write(self, client, r, stop, sure, rnd):
        """Somebody else, who adds a word to one document after the other."""
        n = 0
        colls = {c: client.shop.get_collection(c, write_concern=WriteConcern("majority")) for c in (f"up{r}", f"del{r}")}
        while not stop.is_set():
            c, i, n = rnd.choice(list(colls)), rnd.randrange(DOCS), n + 1
            word = f"w{id(sure)}-{n}"
            try:
                if colls[c].update_one({"_id": i}, {"$push": {"h": word}}).matched_count:
                    sure.append((c, i, word))
            except PyMongoError:
                time.sleep(.01)
            time.sleep(rnd.random() * .004)

    def agent(self, server, r, stop, told, rnd):
        a, n = Agent(server.door, self.key), 0
        while not stop.is_set():
            n += 1
            word, low = f"a{r}-{n}", rnd.choice([0, 0, rnd.randrange(DOCS)])
            which = {"_id": {"$gte": low, "$lt": low + rnd.choice([30, 120, DOCS])}, "x": {"$ne": word}}
            kind = rnd.choice(["push", "push", "some", "stop", "delete"])
            push = {"$concatArrays": ["$h", [word]]}
            # "some" leaves every third document as it is, and "stop" meets a value that has to be unique
            change = {"push": {"$push": {"h": word}}, "some": [{"$set": {"h": {"$cond": [{"$eq": [{"$mod": ["$_id", 3]}, 0]}, "$h", push]}}}],
                      "stop": [{"$set": {"h": push, "u": {"$cond": [{"$eq": ["$_id", low + rnd.randrange(60)]}, "taken", "$$REMOVE"]}}}]}.get(kind)
            start = time.time()
            try:
                if kind == "delete":
                    which["_id"]["$lt"] = low + rnd.choice([3, 60])
                    text, wrong = a.call("delete_documents", database="shop", collection=f"del{r}", filter=which)
                else:
                    text, wrong = a.call("update_documents", database="shop", collection=f"up{r}", filter=which, update=change)
            except Exception:
                return  # the server is gone
            told[word] = text, wrong
            if not wrong and kind == "push":
                self.took = .8 * self.took + .2 * (time.time() - start)

    def harm(self, p):
        """Does something bad to the primary. Says what."""
        rnd, others = self.rnd, [s for s in self.set.servers if s.up and s.port != p.port]
        kind = rnd.choice(["kill", "power"] if not others else ["kill", "power", "all", "freeze", "split", "step", "back"])
        if kind == "kill":
            p.kill()
        elif kind == "power":
            p.power_cut(rnd)
        elif kind == "all":
            for s in rnd.sample(self.set.servers, len(self.set.servers)):
                s.power_cut(rnd)
        elif kind == "freeze":  # it goes on in the middle, when another one has taken over
            p.pause()
            time.sleep(rnd.choice([.5, 4]))
            p.resume()
        elif kind == "split":  # what it still writes is undone later
            self.set.net.split([p], others)
            time.sleep(rnd.choice([.3, 4]))
            self.set.net.heal()
        else:  # "back": it is soon the primary again
            for s in others if kind == "back" else []:
                s.raw({"replSetFreeze": 4})
            try:
                p.raw({"replSetStepDown": 1 if kind == "back" else 10, "secondaryCatchUpPeriodSecs": 0, "force": True})
            except cluster.Lost:
                pass
            time.sleep(rnd.choice([.1, 2.5]))
        return kind

    def round(self, r):
        rnd, p = self.rnd, self.set.primary()
        docs = lambda: [{"_id": i, "h": [], "at": i * .5, "deep": {"z": None, "a": [i, str(i)]}, "text": "x" * rnd.choice([1, 100, 3000])} for i in range(DOCS)]
        with self.set.client() as c:
            first = {f"up{r}": docs(), f"del{r}": docs()}
            for name, all in first.items():
                c.shop.get_collection(name, write_concern=WriteConcern("majority")).insert_many(all)
            c.shop[f"up{r}"].create_index("u", unique=True, sparse=True)
            c.shop[f"up{r}"].insert_one({"_id": -1, "h": [], "u": "taken"})
        for _ in range(200):  # (a new primary may learn of the agent a moment later)
            if Agent(p.door, self.key).rpc("ping")[0] == 200:
                break
            time.sleep(.05)
        stop, told, sure = threading.Event(), {}, [[] for _ in range(WRITERS)]
        clients = [self.set.client(serverSelectionTimeoutMS=1000, retryWrites=False) for _ in sure]
        writers = [threading.Thread(target=self.write, args=(c, r, stop, s, random.Random(rnd.random()))) for c, s in zip(clients, sure)]
        agent = threading.Thread(target=self.agent, args=(p, r, stop, told, random.Random(rnd.random())))
        for t in [*writers, agent]:
            t.start()
        time.sleep(rnd.random() * min(4 * self.took, 5) + .05)
        kind = self.harm(p) if rnd.random() < .9 else "nothing"
        time.sleep(.1)
        stop.set()
        self.set.heal()
        for t in [*writers, agent]:
            t.join()
        for c in clients:
            c.close()
        self.seen[kind] += 1
        now = self.set.wait_healthy()
        # (the next change or look at the trail ends what was interrupted)
        assert self.web(now).ask("agents", {"do": "writes"})["ok"] == 1
        self.set.wait_healthy()
        try:
            self.judge(r, first, told, [x for s in sure for x in s], kind)
        except AssertionError as e:
            raise AssertionError(f"round {r}, {kind}: {e}") from e

    # ---- what is left ----

    def judge(self, r, first, told, sure, kind):
        up, gone = f"up{r}", f"del{r}"
        left = []
        for s in self.set.servers:
            db = s.client()
            read = lambda d, c, **q: list(db[d].get_collection(c, read_preference=pymongo.ReadPreference.SECONDARY_PREFERRED).find(q).sort("_id"))
            writes = read("admin", "agentWrites", coll={"$in": [up, gone]})
            left.append((read("shop", up), read("shop", gone), writes, read("admin", "agentChanges", write={"$in": [w["_id"] for w in writes]})))
        for x in left[1:]:
            assert x == left[0], "the members don't hold the same"
        docs, writes = {up: {d["_id"]: d for d in left[0][0]}, gone: {d["_id"]: d for d in left[0][1]}}, left[0][2]
        rows = collections.defaultdict(list)
        for c in left[0][3]:
            rows[c["write"]].append(c)
        # without a replica set, a power cut takes the last moments of everything with it
        lost = self.members == 0 and kind == "power"
        known = {re.search(r'"\$ne":"([^"]+)"', w["asked"])[1]: w for w in writes}
        begun = {d["_id"]: d for d in first[up]}
        for d in docs[up].values():
            for word in d["h"]:
                assert word[0] == "w" or word in known, f"{word} has changed {d['_id']}, and the trail doesn't know it"
        went = collections.defaultdict(list)
        for word, w in known.items():
            state, mine, about = w["state"], rows[w["_id"]], (word, w["state"])
            self.seen[state] += 1
            assert state in ("done", "failed", "interrupted", "running") and (state != "running" or self.members > 1), about
            ids = [c["before"]["_id"] for c in mine]
            same(len(set(ids)), len(ids), about, "a document twice")
            if w["coll"] == gone:
                assert not any("after" in c for c in mine), about
                done = {i for i in ids if i not in docs[gone]}
                for c in mine:
                    went[c["before"]["_id"]].append((state, c["before"]))
                if state == "done":
                    same(done, set(ids), about, "said to be deleted")
            else:
                done = {i for i, d in docs[up].items() if word in d["h"]}
                assert done <= set(ids), (about, "changed, but not in the trail", done - set(ids))
                for c in mine:
                    i, before = c["before"]["_id"], c["before"]
                    h = docs[up][i]["h"]
                    same(before["h"], h[:len(before["h"])], about, i, "what was there before")
                    same({k: v for k, v in before.items() if k != "h"}, {k: v for k, v in begun[i].items() if k != "h"}, about, i)
                    if i in done:
                        same(h.count(word), 1, about, i)
                        same(h.index(word), len(before["h"]), about, i, "before")
                    if "after" in c:
                        assert i in done, (about, i, "has an after, but was not changed")
                        same(c["after"], {**before, "h": [*before["h"], word]}, about, i)
                assert state not in ("done", "failed") or w["done"] <= len(done), (about, w["done"], len(done))
            if state == "done" or state == "failed" and word in told and "duplicate" in told[word][0] and kind != "all":
                same((len(ids), w["done"]), (len(done), len(done)), about, "entries and what was said")
                assert w["coll"] == gone or all("after" in c for c in mine), (about, "without an after")
            if state == "done":
                same(w["done"] + w["skipped"], w["count"], about)
        for word, (text, wrong) in told.items():
            if lost or wrong or "nothing was changed" in text:
                continue
            same(known[word]["state"], "done", word, text)
            same(int(re.match(r"(\d+) document", text)[1]), known[word]["done"], word, text)
        for d in first[gone]:
            if d["_id"] not in docs[gone]:
                assert went[d["_id"]], f"{d['_id']} was deleted, and the trail doesn't know it"
        for c, i, word in [] if lost else sure:
            if c == up or i in docs[gone]:
                assert word in docs[c][i]["h"], f"the confirmed {word} is lost from {c} {i}"
            else:
                assert any(word in before["h"] for _, before in went[i]), f"{i} was deleted with {word}, which the trail doesn't know"


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--binary", default=os.path.join(HERE, "../../target/release/kalkidb"))
    p.add_argument("--sets", default="0,1,3")
    p.add_argument("--seconds", type=float, default=60)
    p.add_argument("--seed", type=int, default=1)
    a = p.parse_args()
    bad = 0
    for members in map(int, a.sets.split(",")):
        run, why, r = None, None, 0
        try:
            run = Run(os.path.abspath(a.binary), members, random.Random(a.seed * 10 + members))
            end = time.time() + a.seconds
            while time.time() < end:
                r += 1
                run.round(r)
            assert run.seen["done"] and (a.seconds < 60 or run.seen["interrupted"]), "nothing was interrupted"
        except Exception as e:
            why, bad = "".join(traceback.format_exception(e))[-3000:], 1
        finally:
            if run:
                run.set.close()
        print(json.dumps({"name": f"agent_trail {members}", "ok": why is None, "rounds": r, "seen": dict(run.seen) if run else {}, **({"why": why} if why else {})}), flush=True)
    sys.exit(bad)


if __name__ == "__main__":
    main()
