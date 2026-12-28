"""Documents that change shards by themselves, collections that get another shard key, snapshots over shards, and results that a failover cuts short."""
import collections
import os
import random
import threading
import time

from pymongo import ReturnDocument
from pymongo.errors import PyMongoError
from pymongo.read_concern import ReadConcern

import load
from shards import RACES
from tests import admin, test

BUSY = load.TROUBLE | RACES | {11000, 72, 338, 342, 246, 10065600}


class Crowd:
    """Threads that call their function again and again. An error that nothing explains is a problem found."""

    def __init__(self, cx, rs, jobs, fine=()):
        self.stop, self.bad, self.count, self.fine = False, [], collections.Counter(), set(fine)
        self.threads = [threading.Thread(target=self.go, args=(cx, rs, f, i), daemon=True) for f, k in jobs for i in range(k)]
        for t in self.threads:
            t.start()

    def go(self, cx, rs, f, i):
        c, R = rs.client(w="majority"), random.Random(f"{cx.seed} {f.__name__} {i}")
        while not self.stop and len(self.bad) < 5:
            try:
                f(self, c, R, i)
                self.count[f.__name__] += 1
            except PyMongoError as e:
                self.count["error"] += 1
                if getattr(e, "code", None) not in self.fine and not e.has_error_label("TransientTransactionError"):
                    self.bad.append(f"{f.__name__}: {e!r}"[:400])
                time.sleep(0.02)
            except Exception as e:
                self.bad.append(f"{f.__name__}: {type(e).__name__}: {e}"[:400])
        c.close()

    def end(self):
        self.stop = True
        for t in self.threads:
            t.join(90)
            if t.is_alive():
                self.bad.append("a client still waits after 90 seconds")
        return self.bad[:5]


def moving(cx, rs, count, name, every=0.2, may=()):
    """Moves a random piece of a collection to the other shard."""
    c = rs.routers[cx.R.randrange(2)].client()
    try:
        k = cx.R.choice(list(c.config.chunks.find({"uuid": c.config.collections.find_one({"_id": name})["uuid"]})))
        c.admin.command({"moveChunk": name, "bounds": [k["min"], k["max"]], "to": "shard1" if k["shard"] == "shard0" else "shard0"})
        count["move"] += 1
    except PyMongoError as e:
        if getattr(e, "code", None) not in RACES | load.TROUBLE | set(may):
            raise
        count["no move"] += 1
    time.sleep(cx.R.uniform(0, every))



def counting(cx, change, sharded=True):
    """Transactions read a number and write the next one, with every read concern. None may write over what another one wrote
    after the document has gone to another shard."""
    rs = cx.sharded()
    c, bad = rs.client(w="majority"), []
    if sharded:
        rs.admin({"shardCollection": "app.h", "key": {"_id": 1}})
    c.app.h.insert_many([{"_id": i, "k": -i, "n": 0} for i in range(8)])
    if sharded:
        rs.admin({"split": "app.h", "middle": {"_id": 4}})
    sure, maybe = collections.Counter(), collections.Counter()

    def count(s, c, R, i):
        id_ = R.randrange(8)
        with c.start_session() as t:
            t.start_transaction(read_concern=ReadConcern(how := R.choice(["local", "majority", "snapshot"])))
            d = c.app.h.find_one({"_id": id_}, session=t)
            if not d and how == "snapshot":
                return  # from before all this, as nobody told the router the time
            n = d["n"]
            time.sleep(R.choice([0, 0, 0.02, 0.1]))
            u = c.app.h.update_one({"_id": id_}, {"$set": {"n": n + 1}}, session=t)
            assert u.modified_count == 1, f"{id_} with n = {n} was not there to change, {how}, {u.raw_result}"
            try:
                t.commit_transaction()
            except PyMongoError as e:
                if not e.has_error_label("TransientTransactionError"):
                    maybe[id_] += 1
                raise
        sure[id_] += 1  # each thread counts between two steps of the others

    s = Crowd(cx, rs, [(count, 8)], fine=BUSY)
    end = time.time() + cx.seconds
    while time.time() < end and not s.bad:
        change(rs, s.count)
    bad += s.end()
    for d in c.app.h.find():
        if not sure[d["_id"]] <= d["n"] <= sure[d["_id"]] + maybe[d["_id"]]:
            bad.append(f"{d}, but {sure[d['_id']]} transactions confirmed the next number, and {maybe[d['_id']]} may have")
    cx.note.append(str(dict(s.count)))
    return bad + ([] if any(s.count[k] for k in ("move", "reshard")) else [f"nothing changed its place: {dict(s.count)}"])


@test("Sharding")
def a_piece_moves_between_read_and_write(cx):
    return counting(cx, lambda rs, n: moving(cx, rs, n, "app.h", every=0.05))


def changing(cx, rs, count, name, cmd):
    try:
        rs.routers[cx.R.randrange(2)].client().admin.command(cmd)
        count[name] += 1
    except PyMongoError as e:
        if getattr(e, "code", None) not in RACES | load.TROUBLE:
            raise
        count[f"no {name}, {e.code}"] += 1
    time.sleep(cx.R.uniform(0, 0.1))


@test("Sharding")
def another_shard_key_between_read_and_write(cx):
    keys = [{"k": 1}, {"_id": "hashed"}, {"_id": 1}]
    return counting(cx, lambda rs, n: changing(cx, rs, n, "reshard", {"reshardCollection": "app.h", "key": keys[n["reshard"] % 3], "numInitialChunks": 2}))


@test("Sharding")
def a_database_moves_between_read_and_write(cx):
    return counting(cx, lambda rs, n: changing(cx, rs, n, "move", {"movePrimary": "app", "to": f"shard{cx.R.randrange(2)}"}), sharded=False)


@test("Sharding")
def a_move_outlives_its_shards(cx):
    """The shard a piece comes from, or goes to, dies in the middle and comes back. The move goes on by itself, and nothing is lost."""
    rs = cx.sharded()
    c = rs.client(w="majority")
    rs.admin({"shardCollection": "app.m", "key": {"_id": 1}})
    n = 60_000
    c.app.m.insert_many([{"_id": i, "x": "x" * 1000} for i in range(n)])  # the driver fills a message of 48 MB
    bad, at = [], c.config.chunks.find_one()["shard"]
    for turn in range(4):
        to = "shard1" if at == "shard0" else "shard0"
        dying = next(s for s in rs.sets if s.name == (at if turn % 2 else to)).servers[0]
        killer = threading.Timer(cx.R.uniform(0, 0.4), dying.kill)
        killer.start()
        back = threading.Timer(1.5, dying.start)
        back.start()
        try:
            rs.admin({"moveChunk": "app.m", "find": {"_id": 0}, "to": to})
        except PyMongoError as e:
            bad.append(f"{'source' if turn % 2 else 'target'} died: {e!r}"[:300])
        back.join()
        at = c.config.chunks.find_one()["shard"]
        there = c.app.m.count_documents({})
        if there != n:
            bad.append(f"{there} of {n} documents after move {turn}")
    return bad


@test("Sharding")
def what_one_shard_has_shown_the_other_shows(cx):
    """A transaction writes to both shards. Once a linearizable read has seen it on one, the next one sees it on the other."""
    rs = cx.sharded()
    c = rs.client(w="majority")
    rs.admin({"shardCollection": "app.t", "key": {"k": 1}})
    rs.admin({"split": "app.t", "middle": {"k": 0}})
    rs.admin({"moveChunk": "app.t", "find": {"k": 0}, "to": "shard1"})
    c.app.t.insert_many([{"_id": i, "k": i, "n": 0} for i in (-1, 1)])

    def write(s, c, R, i):
        with c.start_session() as t, t.start_transaction():
            for k in R.sample((-1, 1), 2):
                c.app.t.update_one({"k": k}, {"$inc": {"n": 1}}, session=t)

    def read(s, c, R, i):
        t = c.app.get_collection("t", read_concern=ReadConcern("linearizable"))
        a, b = R.sample((-1, 1), 2)
        x, y = t.find_one({"k": a})["n"], t.find_one({"k": b})["n"]
        assert x <= y, f"{x} on one shard, and then only {y} on the other"

    s = Crowd(cx, rs, [(write, 2), (read, 4)], fine=BUSY)
    end = time.time() + cx.seconds
    while time.time() < end and not s.bad:
        time.sleep(0.1)
    cx.note.append(str(dict(s.count)))
    return s.end()


@test("Sharding")
def snapshots_while_pieces_move(cx):
    """Money goes from account to account over both shards while pieces move. Every snapshot shows all of it, and the same each time it is read."""
    rs = cx.sharded()
    n, each = 200, 100
    c = rs.client(w="majority")
    rs.admin({"shardCollection": "app.m", "key": {"k": 1}})
    for at in range(25, n, 25):
        rs.admin({"split": "app.m", "middle": {"k": at}})
    c.app.m.insert_many([{"_id": i, "k": i, "n": each} for i in range(n)])
    c.app.m.create_index("n")

    def pay(s, c, R, i):
        a, b = R.sample(range(n), 2)
        with c.start_session() as x, x.start_transaction():
            m = R.randrange(1, 5)
            c.app.m.update_one({"k": a}, {"$inc": {"n": -m}}, session=x)
            c.app.m.update_one({"k": b}, {"$inc": {"n": m}}, session=x)

    def total(s, how, docs):
        if len(docs) != n or sum(d["n"] for d in docs) != n * each:
            s.bad.append(f"{how}: {len(docs)} of {n} accounts with {sum(d['n'] for d in docs)} of {n * each}")

    def look(s, c, R, i):
        """Reads the same snapshot several times in different ways."""
        kind = R.choice(["session", "transaction"])
        with c.start_session(snapshot=kind == "session") as x:
            if kind == "transaction":
                x.start_transaction(read_concern=ReadConcern("snapshot"))
            first = None
            for _ in range(4):
                how = R.choice(["find", "sorted by an index", "in parts"])
                q = c.app.m.find({}, session=x, batch_size=R.choice([7, 30, 1000]))
                if how == "sorted by an index":
                    q = q.sort("n")
                docs = []
                for d in q:
                    docs.append(d)
                    if how == "in parts" and R.random() < 0.03:
                        time.sleep(0.03)
                total(s, f"{kind}, {how}", docs)
                docs.sort(key=lambda d: d["_id"])
                if first is not None and docs != first:
                    s.bad.append(f"{kind}, {how}: the same snapshot shows something else than before")
                first = docs
                g = list(c.app.m.aggregate([{"$group": {"_id": None, "n": {"$sum": "$n"}, "c": {"$sum": 1}}}], session=x))
                if g[0]["n"] != n * each or g[0]["c"] != n:
                    s.bad.append(f"{kind}, $group: {g}")
                time.sleep(R.uniform(0, 0.1))
            if kind == "transaction":
                x.commit_transaction()

    s = Crowd(cx, rs, [(pay, 5), (look, 5)], fine={112, 246, 251, 239, 13388, 314})
    end = time.time() + cx.seconds
    while time.time() < end and len(s.bad) < 5:
        moving(cx, rs, s.count, "app.m")
    bad = s.end()
    total(s, "in the end", list(c.app.m.find()))
    cx.note.append(str(dict(s.count)))
    return bad + s.bad[len(bad):] + ([] if min(s.count[k] for k in ("pay", "look", "move")) > 2 else [f"too little happened: {dict(s.count)}"])


@test("Sharding")
def groups_replaced_over_two_shards(cx):
    """Nothing moves and nothing fails. Transactions put five new documents in the place of five old ones, or add one to each, on one shard,
    and write to the other shard too. Every group has five documents at any time."""
    rs = cx.sharded()
    groups, five = 60, 5
    c = rs.client(w="majority")
    for name, shard in (("docs", "shard1"), ("other", "shard0")):
        rs.admin({"shardCollection": f"app.{name}", "key": {"g": 1}})
        rs.admin({"moveChunk": f"app.{name}", "find": {"g": 0}, "to": shard})
    c.app.docs.insert_many([{"_id": f"first-{g}-{i}", "g": g, "n": 0} for g in range(groups) for i in range(five)])
    added, ids, lock = collections.Counter(), iter(range(1 << 60)), threading.Lock()

    def change(s, c, R, i):
        g, early, add = R.randrange(groups), R.random() < 0.5, R.random() < 0.5
        with c.start_session() as x:
            with x.start_transaction():
                if early:  # the shard written to first sees the transaction through
                    c.app.other.insert_one({"g": 0}, session=x)
                if add:
                    n = c.app.docs.update_many({"g": g}, {"$inc": {"n": 1}}, session=x).matched_count
                else:
                    old = list(c.app.docs.find({"g": g}, session=x))
                    n = sum(d["g"] == g for d in old)
                    with lock:
                        new = [f"new-{next(ids)}" for _ in range(five)]
                    c.app.docs.insert_many([{"_id": k, "g": g, "n": old[0]["n"]} for k in new], session=x)
                    gone = c.app.docs.delete_many({"g": g, "_id": {"$in": [d["_id"] for d in old]}}, session=x).deleted_count
                    n = n if gone == len(old) else -gone
                if n != five:
                    s.bad.append(f"a group of {n} documents")
                if not early:
                    c.app.other.insert_one({"g": 0}, session=x)
            if add:
                with lock:
                    added[g] += 1

    s = Crowd(cx, rs, [(change, 12)], fine={112, 246, 251})
    end = time.time() + cx.seconds
    while time.time() < end and len(s.bad) < 5:
        time.sleep(0.2)
    bad = s.end()
    there = list(c.app.docs.find())
    have = collections.Counter(d["g"] for d in there)
    if wrong := {g: have[g] for g in range(groups) if have[g] != five}:
        bad.append(f"groups without five documents: {str(wrong)[:200]}")
    if wrong := [(d["g"], d["n"], added[d["g"]]) for d in there if d["n"] != added[d["g"]]]:
        bad.append(f"{len(wrong)} documents count something else than was confirmed: (g, there, confirmed) {wrong[:3]}")
    cx.note.append(str(dict(s.count)))
    return bad + ([] if s.count["change"] > 50 else [f"too little happened: {dict(s.count)}"])


@test("Sharding")
def an_update_of_all_while_pieces_move(cx):
    """Transactions update every document while pieces move. Each must meet all of them, or be refused."""
    rs = cx.sharded()
    n = 2000
    c = rs.client(w="majority")
    rs.admin({"shardCollection": "app.u", "key": {"_id": 1}})
    for at in (500, 1000, 1500):
        rs.admin({"split": "app.u", "middle": {"_id": at}})
    with c.start_session() as first:
        c.app.u.insert_many([{"_id": i, "x": 0} for i in range(n)], session=first)
        after = first.cluster_time

    def update(s, c, R, i):
        with c.start_session() as x:
            x.advance_cluster_time(after)  # the other router may not have heard of the documents, and choose a snapshot from before
            x.start_transaction(read_concern=ReadConcern(R.choice(["local", "snapshot"])))
            got = c.app.u.update_many({}, {"$inc": {"x": 1}}, session=x).matched_count
            if got != n:
                s.bad.append(f"an update met {got} of {n} documents")
            x.commit_transaction()

    s = Crowd(cx, rs, [(update, 4)], fine={112, 246, 251, 239, 13388, 314})
    end = time.time() + cx.seconds
    while time.time() < end and len(s.bad) < 5:
        moving(cx, rs, s.count, "app.u")
    bad = s.end()
    x = collections.Counter(d["x"] for d in c.app.u.find())
    if len(x) != 1:
        bad.append(f"documents were updated a different number of times: {dict(x)}")
    cx.note.append(str(dict(s.count)))
    return bad + s.bad[len(bad):] + ([] if min(s.count[k] for k in ("update", "move")) > 2 else [f"too little happened: {dict(s.count)}"])


@test("Sharding")
def majority_writes_keep_their_pace(cx):
    """A write that waits for a majority is not held up on a cluster whose shards have three members."""
    rs = cx.sharded(members=3)
    rs.admin({"shardCollection": "app.p", "key": {"_id": "hashed"}})

    def write(s, c, R, i):
        c.app.p.insert_one({"x": i})

    s = Crowd(cx, rs, [(write, 8)])
    time.sleep(5)
    bad = s.end()
    cx.note.append(f"{s.count['write'] / 5:.0f} writes a second")
    return bad + ([] if s.count["write"] > 1000 else [f"{s.count['write']} writes in 5 seconds"])


@test("Sharding")
def documents_change_their_shard(cx):
    """Clients change shard keys, so that documents go from shard to shard, by several commands, alone and in transactions, several clients on one document."""
    rs = cx.sharded()
    n = 60
    c = rs.client(w="majority")
    rs.admin({"shardCollection": "app.s", "key": {"k": 1}})
    for at in (100, 200, 300, 400, 500):
        rs.admin({"split": "app.s", "middle": {"k": at}})
    c.app.s.insert_many([{"_id": i, "k": i * 10, "n": 0, "x": "x" * 300} for i in range(n)])
    done, unsure, lock = collections.Counter(), collections.Counter(), threading.Lock()

    def change(s, c, R, i):
        id_ = R.randrange(n)
        try:
            one(s, c, R, id_)
        except PyMongoError as e:
            if getattr(e, "code", None) == 262:  # out of time: it may have happened
                with lock:
                    unsure[id_] += 1
            raise

    def one(s, c, R, id_):
        d = c.app.s.find_one({"_id": id_})
        if d is None:  # on its way at this moment
            return
        q, to = {"_id": id_, "k": d["k"]}, R.randrange(600)
        kind = R.choice(["update", "modify", "replace", "pipeline", "transaction", "count only"])
        if kind == "update":
            got = c.app.s.update_one(q, {"$set": {"k": to}, "$inc": {"n": 1}}).matched_count
        elif kind == "modify":
            got = c.app.s.find_one_and_update(q, {"$set": {"k": to}, "$inc": {"n": 1}}, return_document=ReturnDocument.AFTER)
            if got and got["k"] != to:
                s.bad.append(f"findAndModify answers with k: {got['k']}, not {to}")
        elif kind == "replace":
            got = c.app.s.replace_one({**q, "n": d["n"]}, {"k": to, "n": d["n"] + 1, "x": d["x"]}).matched_count
        elif kind == "pipeline":
            got = c.app.s.update_one(q, [{"$set": {"k": to, "n": {"$add": ["$n", 1]}}}]).matched_count
        elif kind == "transaction":
            with c.start_session() as x, x.start_transaction():
                got = c.app.s.update_one(q, {"$set": {"k": to}}, session=x).matched_count
                if got:
                    c.app.s.update_one({"_id": id_, "k": to}, {"$inc": {"n": 1}}, session=x)
        else:
            got = c.app.s.update_one({"_id": id_}, {"$inc": {"n": 1}}).matched_count
        with lock:
            done[id_] += 1 if got else 0
            s.count[f"{kind}: {'yes' if got else 'no'}"] += 1

    # 11000: the old copy on the shard it comes back to isn't cleaned up yet; MongoDB says so too
    s = Crowd(cx, rs, [(change, 8)], fine={112, 246, 251, 13388, 11000, 262, 24})
    end = time.time() + cx.seconds
    while time.time() < end and len(s.bad) < 5:
        moving(cx, rs, s.count, "app.s", 0.6, may={125, 11000})  # documents came back to where the piece goes
    bad = s.end()
    there = list(c.app.s.find())
    ids = collections.Counter(d["_id"] for d in there)
    if set(ids) != set(range(n)) or max(ids.values()) > 1:
        bad.append(f"gone {sorted(set(range(n)) - set(ids))}, twice {[k for k, v in ids.items() if v > 1]}")
    wrong = [(d["_id"], d["n"], done[d["_id"]]) for d in there if not 0 <= d["n"] - done[d["_id"]] <= unsure[d["_id"]]]
    if wrong:
        bad.append(f"documents that count something else than was confirmed: (_id, there, confirmed) {wrong[:5]}")
    for d in there:
        if (e := c.app.s.find_one({"k": d["k"], "_id": d["_id"]})) != d:
            bad.append(f"found by its key, {d['_id']} is {e}")
            break
    cx.note.append(str(dict(s.count)))
    return bad


@test("Sharding")
def last_write_before_a_piece_changes_hands(cx):
    """A piece moves to and fro. Again and again the secondaries stand still for a moment, with exactly one confirmed write that they
    don't have yet: it may well be the last one before the piece changes hands, and has to come along."""
    rs = cx.sharded(members=3)
    c, count, bad, want = rs.client(w=1), collections.Counter(), [], {}
    rs.admin({"shardCollection": "app.h", "key": {"k": 1}})
    # enough to copy that the move is still at it when the write comes
    c.app.h.insert_many([{"_id": -i, "k": -i, "x": "x" * 500} for i in range(1, 6000)])
    end, n = time.time() + cx.seconds, 0
    while time.time() < end and not bad:
        n += 1
        at = rs.sets[int(c.config.chunks.find_one()["shard"][-1])]
        first = at.primary()
        others = [s for s in at.servers if s is not first]
        t = threading.Thread(target=moving, args=(cx, rs, count, "app.h", 0, {11000}), daemon=True)
        t.start()
        time.sleep(cx.R.uniform(0.02, 0.2))
        try:
            c.app.h.with_options(write_concern=load.MAJORITY).update_one({"k": 0}, {"$inc": {"n": 1}}, upsert=True)
            [s.pause() for s in others]
            if n % 3 == 0 and n - 2 in want:
                c.app.h.delete_one({"_id": n - 2, "k": n - 2})
                del want[n - 2]
            else:
                c.app.h.insert_one({"_id": n, "k": n})
                want[n] = n
            t.join(0.6)  # less than an election takes
        except PyMongoError as e:
            if e.code != 133:  # the router did not know a primary, so nothing was written
                raise
            count["no primary"] += 1
        finally:
            [s.resume() for s in others]
        t.join(60)
        there = {d["_id"]: d["k"] for d in c.app.h.find({"k": {"$gt": 0}})}
        if there != want:
            bad.append(f"no server failed, and after {count['move']} moves: gone {sorted(want.keys() - there.keys())}, came back {sorted(there.keys() - want.keys())}")
        time.sleep(1.2)  # the old copy is cleaned up
    if not count["move"]:
        bad.append("not a single move")
    cx.note.append(f"{dict(count)}, {n} writes")
    return bad


@test("Sharding")
def pieces_move_after_a_primary_steps_down(cx):
    """The primary of a shard gives its place up, and stays there as a secondary: nobody's connection breaks. All that needs the new
    primary finds it by itself, also what the config server does with the shards."""
    rs = cx.sharded(members=3)
    c, bad = rs.client(w="majority"), []
    rs.admin({"shardCollection": "app.h", "key": {"k": 1}})
    c.app.h.insert_many([{"_id": i, "k": i} for i in range(100)])

    def still_works(when):
        for _ in range(2):  # to the shard and away from it
            to = "shard1" if c.config.chunks.find_one()["shard"] == "shard0" else "shard0"
            for cmd in ({"moveChunk": "app.h", "find": {"k": 1}, "to": to}, {"collMod": "app.h", "validationLevel": "strict"}, {"createIndexes": "h", "indexes": [{"key": {"k": 1, "z": 1}, "name": "z"}]}):
                end = time.time() + 15
                while True:
                    try:
                        c[("admin" if "moveChunk" in cmd else "app")].command(cmd if "moveChunk" in cmd else {**cmd, next(iter(cmd)): "h"})
                        break
                    except PyMongoError as e:
                        if time.time() > end:
                            bad.append(f"{when}, {next(iter(cmd))} to {to} still fails after 15 s: {e}"[:300])
                            return
                        time.sleep(0.5)
            time.sleep(1.2)
        c.app.h.update_many({}, {"$inc": {"n": 1}})
        if (n := c.app.h.count_documents({})) != 100:
            bad.append(f"{when} there are {n} documents, not 100")

    still_works("at first")
    for i in (0, 1):
        old = rs.sets[i].primary()
        old.client().admin.command({"replSetStepDown": 10, "secondaryCatchUpPeriodSecs": 5})
        rs.wait_healthy()
        still_works(f"after shard{i} changed its primary")
    return bad


def tried(f):
    """The error of a call, if it has one."""
    try:
        f()
    except PyMongoError as e:
        return e


@test("Sharding")
def indexes_made_while_a_piece_moves(cx):
    """An index is made or dropped just as the first piece of a collection goes to a shard that has nothing of it yet. Both shards
    must have the same indexes then: without a unique one, one of them would let in doubles."""
    rs = cx.sharded()
    c, bad, R = rs.client(w="majority"), [], random.Random(cx.seed)
    end, n, changed, moved = time.time() + cx.seconds, 0, 0, 0
    while time.time() < end:
        n, name = n + 1, f"i{n}"
        x, drops = c.app[name], n % 3 == 0
        rs.admin({"shardCollection": f"app.{name}", "key": {"u": 1}})
        rs.admin({"split": f"app.{name}", "middle": {"u": 10000}})
        x.insert_many([{"u": i, "v": i, "pad": "x" * 100} for i in range(20000)])
        if drops:
            x.create_index("v", name="old")
        home = c.config.databases.find_one({"_id": "app"})["primary"]
        answer = []
        move = threading.Timer(R.uniform(0, 0.06), lambda: answer.append(tried(lambda: rs.admin({"moveChunk": f"app.{name}", "find": {"u": 15000}, "to": "shard1" if home == "shard0" else "shard0", "_waitForDelete": True}))))
        move.start()
        said = tried(lambda: x.drop_index("old") if drops else x.create_index([("u", 1), ("v", 1)], unique=True, name="new"))
        move.join()
        changed, moved = changed + (said is None), moved + (answer == [None])
        at = [s.primary().client().app[name] for s in rs.sets[:2]]
        has = [sorted(i["name"] for i in k.list_indexes()) for k in at if k.count_documents({})]
        if said is None and any(h != has[0] or ("old" if drops else "new") in h == drops for h in has):
            bad.append(f"{'dropped' if drops else 'made'} an index while a piece moved: the shards have {has}")
        x.drop()
    if not changed or not moved:
        bad.append(f"too little happened: {changed} index changes and {moved} moves went through, of {n} of each")
    cx.note.append(f"{n} collections, {changed} index changes, {moved} moves")
    return bad


@test("Sharding")
def documents_come_back_while_a_piece_moves(cx):
    """Documents are deleted and inserted again while their piece is copied, so that the copy meets some of them twice."""
    rs = cx.sharded()
    c, bad, n, stop = rs.client(w="majority"), [], 3000, []
    rs.admin({"shardCollection": "app.b", "key": {"_id": 1}})
    c.app.b.insert_many([{"_id": i, "p": "x" * 500} for i in range(n)])

    def again(k):
        at, r = rs.client(), random.Random(cx.seed + k)
        try:
            while not stop:
                i = r.randrange(n // 4) * 4 + k
                if at.app.b.delete_one({"_id": i}).deleted_count != 1:
                    bad.append(f"document {i} was not there")
                at.app.b.insert_one({"_id": i, "p": "x" * 500})
        except Exception as e:   # a DuplicateKeyError is a copy of what was just deleted
            bad.append(f"a writer stopped: {type(e).__name__}: {e}"[:400])

    ts = [threading.Thread(target=again, args=(k,)) for k in range(4)]
    [t.start() for t in ts]
    end, moves = time.time() + cx.seconds, 0
    while time.time() < end and not bad:
        to = "shard1" if c.config.chunks.find_one()["shard"] == "shard0" else "shard0"
        if e := tried(lambda: rs.admin({"moveChunk": "app.b", "find": {"_id": 0}, "to": to, "_waitForDelete": True})):
            bad.append(f"move {moves} failed: {e}"[:300])
        moves += 1
    stop.append(1)
    [t.join() for t in ts]
    if (have := c.app.b.count_documents({})) != n:
        bad.append(f"{have} documents, not {n}")
    cx.note.append(f"{moves} moves")
    return bad


def resharding(cx, trouble=None, **o):
    rs = cx.sharded(**o)
    n, writers = 1200, 6
    c = rs.client(w="majority")
    rs.admin({"shardCollection": "app.r", "key": {"k": 1}})
    rs.admin({"split": "app.r", "middle": {"k": n // 2}})
    rs.admin({"moveChunk": "app.r", "find": {"k": n}, "to": "shard1"})
    docs = {i: {"_id": i, "k": i, "j": (i * 7919) % n, "n": 0, "x": "x" * 200} for i in range(n)}
    c.app.r.insert_many(list(docs.values()))
    c.app.r.create_index("n")
    c.app.r.create_index([("j", 1), ("k", 1)])
    may = {i: [d] for i, d in docs.items()}

    def write(s, c, R, i):
        id_ = R.randrange(n // writers) * writers + i
        d0, key = docs[id_], {f: docs[id_][f] for f in ("_id", "k", "j")}
        old = may[id_]
        kind = R.choice(["inc", "delete", "insert", "replace"])
        x = R.randrange(10**9)
        new = [{"inc": d and {**d, "n": d["n"] + 1}, "delete": None, "insert": d or {**d0, "n": x}, "replace": d and {**d0, "n": x}}[kind] for d in old]
        may[id_] = old + new
        at = c.app.r
        got = {
            "inc": lambda: at.update_one(key, {"$inc": {"n": 1}}).matched_count,
            "delete": lambda: at.delete_one(key).deleted_count,
            "insert": lambda: at.update_one(key, {"$setOnInsert": {"n": x, "x": d0["x"]}}, upsert=True).matched_count,
            "replace": lambda: at.replace_one(key, {**d0, "n": x}).matched_count,
        }[kind]()
        fits = [b for a, b in zip(old, new) if got == (a is not None)]
        if not fits:
            s.bad.append(f"{kind} of {id_} answers {got}, it was one of {[a and a['n'] for a in old][:4]}")
            fits = [at.find_one(key)]
        may[id_] = fits

    def read(s, c, R, i):
        id_ = R.randrange(n)
        field = R.choice(["_id", "k", "j"])
        got = list(c.app.r.find({field: docs[id_][field]}))
        if len(got) > 1 or got and got[0]["_id"] != id_:
            s.bad.append(f"find by {field} shows {[d['_id'] for d in got]}, wanted {id_}")

    s = Crowd(cx, rs, [(write, writers), (read, 2)], fine=BUSY | {None} if trouble else {13388})
    keys = [{"j": 1}, {"_id": "hashed"}, {"k": 1, "j": 1}, {"k": 1}]
    end, t = time.time() + cx.seconds, 0
    while time.time() < end and len(s.bad) < 5:
        key = keys[t % len(keys)]
        t += 1
        err = []

        def change():
            try:
                rs.routers[t % 2].client().admin.command({"reshardCollection": "app.r", "key": key, "numInitialChunks": 4})
            except PyMongoError as e:
                err.append(e)
        if trouble:
            w = threading.Thread(target=change)
            w.start()
            trouble(rs)
            w.join(90)
            if w.is_alive():
                s.bad.append("reshardCollection doesn't end within 90 s after a server died")
                break
        else:
            change()
        s.count["resharded" if not err else "not resharded"] += 1
        if err and not trouble:
            s.bad.append(f"reshardCollection to {key}: {err[0]!r}"[:400])
        is_ = c.config.collections.find_one({"_id": "app.r"})
        if not err and not trouble and is_["key"] != key:
            s.bad.append(f"resharded to {key}, and the key is {is_['key']}")
    if trouble:
        rs.heal()
        rs.wait_healthy()
        time.sleep(2)
    bad = s.end()
    until = time.time() + 60
    while time.time() < until:  # a half done change ends by itself
        try:
            if not (c.config.reshardingOperations.count_documents({}) or c.config.collections.count_documents({"_id": {"$regex": "resharding"}})):
                break
        except PyMongoError:
            pass
        time.sleep(0.5)
    else:
        bad.append("a change of the shard key is still unfinished a minute later")
    there = {d["_id"]: d for d in c.app.r.find()}
    wrong = [(i, there.get(i), may[i][:3]) for i in range(n) if there.get(i) not in may[i]]
    if wrong:
        bad.append(f"{len(wrong)} documents differ from what was confirmed, like {wrong[0]}"[:900])
    total = c.app.r.count_documents({})
    if total != len(there):
        bad.append(f"{total} documents counted, {len(there)} different ones")
    for f in ("k", "j", "_id"):
        for i in cx.R.sample(range(n), 100):
            got = [d["_id"] for d in c.app.r.find({f: docs[i][f]})]
            if got != ([i] if i in there else []):
                bad.append(f"in the end, find by {f} shows {got} for {i}, which is {'there' if i in there else 'gone'}")
                break
    until = time.time() + 30
    while any(names := [sorted(x for x in r.primary().client().app.list_collection_names() if "resharding" in x) for r in rs.sets[:2]]) and time.time() < until:
        time.sleep(0.5)
    if any(names):
        bad.append(f"left behind on the shards: {names}")
    have = [sorted(r.primary().client().app.r.index_information()) for r in rs.sets[:2] if "r" in r.primary().client().app.list_collection_names()]
    if any(not {"n_1", "j_1_k_1"} <= set(h) for h in have):
        bad.append(f"indexes are gone: {have}")
    cx.note.append(str(dict(s.count)))
    return bad + ([] if s.count["resharded"] else [f"too little happened: {dict(s.count)}"])


@test("Sharding")
def another_shard_key_under_load(cx):
    """A collection gets one shard key after the other while clients write and read it."""
    return resharding(cx)


@test("Sharding")
def another_shard_key_while_servers_die(cx):
    """The same, and a shard, the config server or a router is killed in the middle. The collection has the old key or the new one, and every document."""
    def trouble(rs):
        time.sleep(cx.R.uniform(0, 1.5))
        s = cx.R.choice(rs.servers)
        s.kill()
        time.sleep(cx.R.choice([0, 0.5]))
        s.start()
    return resharding(cx, trouble)


@test("Sharding")
def another_change_before_the_last_is_carried_out(cx):
    """A collection has got a new shard key, but one shard could not give the copy its name yet. Whatever changes the collection next
    must finish that first: what that shard has under the name is still the old collection."""
    rs, bad, n = cx.sharded(args=["--setParameter", "enableTestCommands=1"]), [], 1000
    c = rs.client(w="majority")
    halt = lambda mode: rs.sets[1].primary().client().admin.command({"configureFailPoint": "failCommand", "mode": mode, "data": {"failCommands": ["renameCollection"], "errorCode": 8000, "failInternalCommands": True}})
    nexts = {
        "reshardCollection": lambda ns: {"reshardCollection": ns, "key": {"k": 1}, "numInitialChunks": 2},
        "moveChunk": lambda ns: {"moveChunk": ns, "find": {"k": 1, "j": 0}, "to": "shard1"},
        "renameCollection": lambda ns: {"renameCollection": ns, "to": ns + "2"},
    }
    for name, cmd in nexts.items():
        ns = f"app.{name}"
        rs.admin({"shardCollection": ns, "key": {"k": 1}})
        # few on shard1, so that with the next key many go there and none leaves it
        rs.admin({"split": ns, "middle": {"k": n - 100}})
        rs.admin({"moveChunk": ns, "find": {"k": n}, "to": "shard1"})
        c.app[name].insert_many([{"_id": i, "k": i, "j": 0} for i in range(n)])
        time.sleep(2.5)  # what the move left behind is cleaned up
        halt("alwaysOn")
        for change in ({"reshardCollection": ns, "key": {"k": 1, "j": 1}, "numInitialChunks": 2}, cmd(ns)):
            try:
                rs.admin(change)
                bad.append(f"{next(iter(change))} says that it is done, but shard1 could not do its part")
            except PyMongoError as e:
                if e.code != 8000:
                    bad.append(f"{name}: {e!r}"[:300])
        halt("off")
        rs.admin(cmd(ns))
        got = [d["_id"] for x in (name, name + "2") for d in c.app[x].find()]
        if sorted(got) != list(range(n)):
            bad.append(f"after {name} {len(got)} documents, {len(set(got))} different ones, of {n}")
        if c.config.ddl.count_documents({}):
            bad.append(f"something is still to be carried out after {name}")
    return bad


@test("Sharding")
def a_new_name_after_a_move(cx):
    """A collection is renamed while a shard still has documents that have moved away. They are not seen under the new name, nor after
    another rename, and are cleaned up in the end. A new collection of the old name is left alone."""
    rs, bad, n = cx.sharded(), [], 100
    c = rs.client(w="majority")
    for wait in (0, 0.3, 0.9):
        a, b, d = (f"{x}{int(wait * 10)}" for x in "abd")
        rs.admin({"shardCollection": f"app.{a}", "key": {"k": 1}})
        rs.admin({"split": f"app.{a}", "middle": {"k": n // 2}})
        c.app[a].insert_many([{"_id": i, "k": i} for i in range(n)])
        chunk = c.config.chunks.find_one({"uuid": c.config.collections.find_one({"_id": f"app.{a}"})["uuid"]})
        rs.admin({"moveChunk": f"app.{a}", "find": {"k": n}, "to": "shard1" if chunk["shard"] == "shard0" else "shard0"})
        opened = c.app[a].find({}, batch_size=2)
        next(opened)
        time.sleep(wait)
        for old, new in ((a, b), (b, d)):
            c.app[old].rename(new)
            c.app[old].insert_many([{"_id": i, "k": i} for i in range(n)])
            end = time.time() + (0.5 if new == b else 4)
            while time.time() < end and not bad:
                for x in (new, old):
                    got = [len(list(c.app[x].find())), c.app[x].count_documents({}), c.app[x].count_documents({"k": {"$gte": n // 2}}) * 2]
                    if got != [n] * 3:
                        bad.append(f"renamed {wait} s after the move, {x} shows {got} documents, not {n}")
                time.sleep(0.05)
        try:
            opened.close()
        except PyMongoError:
            pass
        end, there = time.time() + 15, None
        while time.time() < end and there != n:
            there = sum(len(list(r.primary().client().app[d].find())) for r in rs.sets[:2])
            time.sleep(0.2)
        if there != n:
            bad.append(f"the shards still have {there} documents of {d}, not {n}")
    return bad


@test("Sharding")
def indexes_keep_their_collation(cx):
    """In a collection with a collation, an index that has none stays without one, and the others keep theirs: where a chunk arrives, after
    another shard key, and in what $out replaces."""
    rs, bad = cx.sharded(), []
    c = rs.client(w="majority")
    simple, weak = {"locale": "simple"}, {"locale": "en", "strength": 2}
    words = [w for i in range(20) for w in (f"w{i}", f"W{i}")]
    shown = lambda at, name: {x["name"]: (x.get("collation") or {}).get("strength") for x in at.app[name].list_indexes()}
    had = {"_id_": 2, "k_1": None, "own": 2, "bytes": None, "words": None, "other": 3}

    def fill(name):
        c.app.create_collection(name, collation=weak)
        t = c.app[name]
        t.create_index("k", collation=simple)
        t.create_index("a", name="own")
        t.create_index("b", name="bytes", collation=simple)
        t.create_index([("s", "text")], name="words", collation=simple)
        t.create_index("c", name="other", collation={"locale": "en"})
        t.insert_many([{"_id": i, "k": w, "a": w, "b": w, "c": w, "s": w, "n": i} for i, w in enumerate(words)])

    def look(when, name, want):
        for at in [c] + [r.primary().client() for r in rs.sets[:2]]:
            if name in at.app.list_collection_names() and shown(at, name) != want:
                bad.append(f"{when}: the indexes have the strengths {shown(at, name)}, not {want}")
        for q, how, n in (({"b": "w1"}, simple, 1), ({"b": "w1"}, None, 2), ({"k": "W2"}, simple, 1), ({"a": "W2"}, None, 2)):
            got = len(list(c.app[name].find(q, collation=how)))
            if got != n:
                bad.append(f"{when}: {got} documents for {q} by {how}, not {n}")

    fill("t")
    rs.admin({"shardCollection": "app.t", "key": {"k": 1}, "collation": simple})
    rs.admin({"split": "app.t", "middle": {"k": "a"}})
    home = c.config.databases.find_one({"_id": "app"})["primary"]
    try:
        rs.admin({"moveChunk": "app.t", "find": {"k": "w1"}, "to": "shard1" if home == "shard0" else "shard0"})
        look("after a move", "t", had)
    except PyMongoError as e:
        bad.append(f"moveChunk: {e!r}"[:250])
    try:
        rs.admin({"reshardCollection": "app.t", "key": {"n": 1}, "numInitialChunks": 2})
        look("after another shard key", "t", {**had, "n_1": None})
    except PyMongoError as e:
        bad.append(f"reshardCollection: {e!r}"[:250])
    if os.path.isdir(cx.binary):
        cx.note.append("MongoDB's $out gives them the collation of the collection, and fails with a text index")
        return bad
    fill("o")
    try:
        c.app.t.aggregate([{"$out": "o"}])
        look("after $out", "o", had)
    except PyMongoError as e:
        bad.append(f"$out: {e!r}"[:250])
    return bad


@test("$merge", "Aggregation stages")
def merged_by_part_of_the_id(cx):
    """$merge through a router, into sharded and other collections, by a part of _id or by a field that some documents lack: what is
    new is added as it is, and what is there is changed. Many at once, a few of them special."""
    rs, bad = cx.sharded(), []
    c = rs.client(w="majority")
    c.app.parts.insert_many([{"_id": {"k": i, "from": "new"}, "v": i} for i in range(40)])
    c.app.lacks.insert_many([{"_id": i, **({"k": i} if i != 25 else {}), "v": i} for i in range(40)])
    changed = {"merge": {"own": 1}, "replace": {}, "keepExisting": {"own": 1, "v": "old"}, "pipeline": {"own": 1, "v": "old", "p": 1}}
    for source, on in (("parts", "_id.k"), ("lacks", "k")):
        for sharded in (False, True):
            for mode, had in changed.items():
                if on == "_id.k" and mode == "pipeline":
                    continue  # MongoDB refuses this
                name = f"{source}_{mode}_{sharded}"
                if sharded:
                    c.app[name].create_index(on, unique=True)
                    rs.admin({"shardCollection": f"app.{name}", "key": {on: 1}})
                    rs.admin({"split": f"app.{name}", "middle": {on: 20}})
                    rs.admin({"moveChunk": f"app.{name}", "find": {on: 30}, "to": "shard1" if c.config.databases.find_one({"_id": "app"})["primary"] == "shard0" else "shard0"})
                else:
                    c.app[name].create_index(on, unique=True)
                there = [{**d, "own": 1, "v": "old"} for d in c.app[source].find({"v": {"$lt": 10}})]
                c.app[name].insert_many(there)
                want = {d["v"]: {**d, **({"v": d["v"], **had} if d["v"] < 10 else {})} for d in c.app[source].find()}
                try:
                    c.app[source].aggregate([{"$merge": {"into": name, "on": on, "whenMatched": [{"$set": {"p": 1}}] if mode == "pipeline" else mode, "whenNotMatched": "insert"}}])
                except PyMongoError as e:
                    bad.append(f"{name}: {e!r}"[:250])
                    continue
                key = lambda d: repr(sorted(d.items(), key=lambda x: x[0]))
                got = sorted(map(key, c.app[name].find()))
                if got != sorted(map(key, want.values())):
                    bad.append(f"{name}: wrong are {[x for x in got if x not in set(map(key, want.values()))][:2]}, there are {len(got)}")
    return bad


@test("$out", "Aggregation stages")
def results_cut_short_by_a_failover(cx):
    """$out and $merge, asked at a primary or a secondary, while the primary dies or steps down. $out leaves the old collection or the new one."""
    rs, bad, count, end = cx.set(3), [], collections.Counter(), time.time() + cx.seconds
    n = 4000
    c = rs.client(w="majority")
    c.app.src.insert_many([{"_id": i, "x": "x" * 100} for i in range(n)])
    c.app.out.insert_many([{"_id": i, "v": 0} for i in range(n)])
    c.app.out.create_index("v")
    c.app.merged.insert_many([{"_id": i, "v": 0, "own": i} for i in range(n)])
    v, was = 0, {0}
    merged = {0}
    while time.time() < end and len(bad) < 5:
        v += 1
        rs.wait_healthy()
        p = rs.primary()
        kind = cx.R.choice(["out", "merge"])
        at = cx.R.choice([p, cx.R.choice([s for s in rs.servers if s is not p])])
        stage = {"$out": "out"} if kind == "out" else {"$merge": {"into": "merged", "whenMatched": "merge", "whenNotMatched": "fail"}}
        answer = []

        def ask():
            try:
                answer.append(at.raw({"aggregate": "src", "pipeline": [{"$project": {"v": {"$literal": v}}}, stage], "cursor": {}, "$readPreference": {"mode": "secondaryPreferred"}, "writeConcern": {"w": "majority", "wtimeout": 20000}}, "app"))
            except Exception as e:
                answer.append({"ok": 0, "lost": repr(e)})
        t = threading.Thread(target=ask)
        t.start()
        time.sleep(cx.R.uniform(0, 0.12))
        how = cx.R.choice(["kill", "step down", "nothing"])
        if how == "kill":
            p.kill()
            rs.primary(among=[s for s in rs.servers if s is not p])
            p.start()
        elif how == "step down":
            try:
                admin(p, "replSetStepDown", 2, force=True)
            except PyMongoError:
                pass
        t.join(60)
        if t.is_alive():
            return bad + [f"{kind} still has no answer a minute after '{how}'"]
        ok = answer[0].get("ok") == 1 and "writeConcernError" not in answer[0]
        if how == "nothing" and not ok:
            bad.append(f"{kind} at {'the primary' if at is p else 'a secondary'}: {answer[0]}"[:400])
        count[f"{kind}, {how}: {'done' if ok else 'cut short'}"] += 1
        rs.wait_healthy()
        if kind == "out":
            got = collections.Counter(d["v"] for d in c.app.out.find())
            if len(got) != 1 or sum(got.values()) != n or not set(got) <= ({v} if ok else was | {v}):
                bad.append(f"$out number {v}, '{how}', {'confirmed' if ok else 'cut short'}: the collection holds {dict(got)}, before it was {was}")
            was = set(got)
            if "v_1" not in c.app.out.index_information():
                bad.append(f"after $out and '{how}' the index is gone")
        else:
            got = collections.Counter(d["v"] for d in c.app.merged.find({"own": {"$gte": 0}}))
            if sum(got.values()) != n or not set(got) <= ({v} if ok else merged | {v}):
                bad.append(f"$merge number {v}, '{how}', {'confirmed' if ok else 'cut short'}: the collection holds {dict(got)}, before it was {merged}")
            merged = set(got)
        until = time.time() + 10
        while (left := [x for x in rs.primary().client().app.list_collection_names() if x not in ("src", "out", "merged")]) and time.time() < until:
            time.sleep(0.2)
        if left:
            bad.append(f"after {kind} and '{how}' {left} is left behind")
    rs.wait_healthy()
    cx.note.append(str(dict(count)))
    return bad + load.same_everywhere(rs)
