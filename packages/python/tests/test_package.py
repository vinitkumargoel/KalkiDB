"""python -m unittest discover packages/python/tests
Checks the package, not the database: that arguments arrive, results have PyMongo's form, and errors are PyMongo's."""
import datetime, gc, multiprocessing, os, signal, subprocess, sys, tempfile, threading, time, unittest

sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))
import bson
import kalkidb
from bson import ObjectId, SON
from bson.codec_options import CodecOptions
from pymongo.errors import BulkWriteError, CollectionInvalid, DuplicateKeyError, ExecutionTimeout, InvalidOperation, OperationFailure, WriteConcernError, WriteError
from kalkidb import Client, DeleteOne, IndexModel, InsertOne, ReplaceOne, ReturnDocument, UpdateMany, UpdateOne, WriteConcern


class Base(unittest.TestCase):
    transactions = False

    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        self.client = Client(self.dir.name + "/db", self.transactions)
        self.addCleanup(self.client.close)
        self.c = self.client.shore.birds


class Writing(Base):
    def test_insert(self):
        d = {"a": 1}
        r = self.c.insert_one(d)
        self.assertIsInstance(r.inserted_id, ObjectId)
        self.assertEqual(d["_id"], r.inserted_id)
        self.assertEqual(self.c.find_one(r.inserted_id), d)
        self.assertEqual(self.c.insert_many([{"_id": 1}, {"_id": 2}]).inserted_ids, [1, 2])
        with self.assertRaises(DuplicateKeyError) as e:
            self.c.insert_one({"_id": 1})
        self.assertEqual((e.exception.code, e.exception.details["keyValue"]), (11000, {"_id": 1}))
        with self.assertRaises(BulkWriteError) as e:
            self.c.insert_many([{"_id": 3}, {"_id": 1}, {"_id": 4}, {"_id": 2}], ordered=False)
        self.assertEqual(([x["index"] for x in e.exception.details["writeErrors"]], e.exception.details["nInserted"]), ([1, 3], 2))
        with self.assertRaises(TypeError):
            self.c.insert_many([])

    def test_raw_document(self):
        import bson
        raw = bson.raw_bson.RawBSONDocument(bson.encode({"a": 1}))
        self.assertIsNone(self.c.insert_one(raw).inserted_id)  # the server makes one
        self.assertEqual(self.c.insert_many([raw]).inserted_ids, [None])
        self.assertEqual(self.c.count_documents({"a": 1}), 2)

    def test_limits_taken_back(self):
        self.c.insert_many([{"_id": i} for i in range(5)])
        self.assertEqual(len(list(self.c.find().limit(2).limit(0))), 5)
        self.assertEqual(len(list(self.c.find().limit(-2).limit(3))), 3)
        self.assertEqual(len(list(self.c.find().skip(2).skip(0))), 5)
        self.c.create_index("a")
        self.assertEqual(self.c.index_information()["a_1"], {"v": 2, "key": [("a", 1)]})

    def test_path_with_a_zero(self):
        with self.assertRaises(ValueError): Client(self.dir.name + "/x\0y")

    def test_many_documents(self):
        self.assertEqual(len(self.c.insert_many({"_id": i} for i in range(250_000)).inserted_ids), 250_000)
        self.assertEqual(self.c.estimated_document_count(), 250_000)
        self.assertEqual(sum(1 for _ in self.c.find()), 250_000)
        big = "x" * 15_000_000
        self.c.insert_many({"_id": -i, "big": big} for i in range(1, 9))
        self.assertEqual([len(d["big"]) for d in self.c.find({"_id": {"$lt": 0}})], [15_000_000] * 8)

    def test_update(self):
        self.c.insert_many([{"_id": i, "g": i % 2, "l": [1, 5]} for i in range(4)])
        r = self.c.update_one({"_id": 1}, {"$set": {"l.$[x]": 0}}, array_filters=[{"x": 5}])
        self.assertEqual((r.matched_count, r.modified_count, r.upserted_id), (1, 1, None))
        self.assertEqual(self.c.find_one(1)["l"], [1, 0])
        self.assertEqual(self.c.update_many({"g": 0}, [{"$set": {"n": {"$add": ["$_id", 1]}}}]).modified_count, 2)
        r = self.c.update_one({"_id": 9}, {"$set": {"a": 1}}, upsert=True)
        self.assertEqual((r.matched_count, r.modified_count, r.upserted_id), (0, 0, 9))
        self.assertEqual(self.c.replace_one({"_id": 9}, {"b": 1}).raw_result["nModified"], 1)
        self.assertEqual(self.c.find_one(9), {"_id": 9, "b": 1})
        self.c.update_one({}, {"$set": {"last": True}}, sort={"_id": -1})
        self.assertTrue(self.c.find_one(9)["last"])
        with self.assertRaises(ValueError):
            self.c.update_one({}, {"a": 1})
        with self.assertRaises(ValueError):
            self.c.replace_one({}, {"$set": {"a": 1}})
        with self.assertRaises(WriteError):
            self.c.update_one({}, {"$inc": {"l": 1}})
        self.assertEqual((self.c.delete_one({"g": 0}).deleted_count, self.c.delete_many({}).deleted_count), (1, 4))

    def test_find_one_and(self):
        self.c.insert_many([{"_id": i, "a": i} for i in range(3)])
        self.assertEqual(self.c.find_one_and_update({}, {"$inc": {"a": 10}}, sort=[("_id", -1)])["a"], 2)
        self.assertEqual(self.c.find_one_and_update({"_id": 2}, {"$inc": {"a": 10}}, {"_id": 0}, return_document=ReturnDocument.AFTER), {"a": 22})
        self.assertEqual(self.c.find_one_and_replace({"_id": 1}, {"b": 1}, return_document=ReturnDocument.AFTER), {"_id": 1, "b": 1})
        self.assertEqual(self.c.find_one_and_delete({"_id": 1}), {"_id": 1, "b": 1})
        self.assertIsNone(self.c.find_one_and_delete({"_id": 1}))

    def test_bulk(self):
        r = self.c.bulk_write([InsertOne({"_id": 1}), InsertOne({"_id": 2}), UpdateOne({"_id": 1}, {"$set": {"a": 1}}), UpdateMany({}, {"$inc": {"b": 1}}),
                               ReplaceOne({"_id": 5}, {"c": 1}, upsert=True), DeleteOne({"_id": 2})])
        self.assertEqual((r.inserted_count, r.matched_count, r.modified_count, r.deleted_count, r.upserted_ids), (2, 3, 3, 1, {4: 5}))
        steps = [InsertOne({"_id": 7}), UpdateOne({"_id": 1}, {"$set": {"a": 2}}), InsertOne({"_id": 1}), InsertOne({"_id": 8})]
        with self.assertRaises(BulkWriteError) as e:
            self.c.bulk_write(steps)
        self.assertEqual((e.exception.details["writeErrors"][0]["index"], self.c.find_one(8)), (2, None))
        with self.assertRaises(BulkWriteError) as e:
            self.c.bulk_write([InsertOne({"_id": 7}), DeleteOne({"_id": 5}), InsertOne({"_id": 8})], ordered=False)
        self.assertEqual((e.exception.details["writeErrors"][0]["index"], e.exception.details["nRemoved"], self.c.find_one(8)), (0, 1, {"_id": 8}))

    def test_on_disk(self):
        c = self.c.with_options(write_concern=WriteConcern(j=True))
        c.insert_one({"_id": 1})
        status = lambda: self.client.admin.command("serverStatus")["wiredTiger"]["cache"]["tracked dirty bytes in the cache"]
        self.assertEqual(status(), 0)
        self.client.flush()


class Reading(Base):
    def setUp(self):
        super().setUp()
        self.c.insert_many([{"_id": i, "g": i % 3, "s": "ab"[i % 2]} for i in range(1000)])

    def test_cursor(self):
        self.assertEqual([d["_id"] for d in self.c.find({"g": 1}, ["_id"]).sort("_id", -1).skip(1).limit(3)], [994, 991, 988])
        self.assertEqual(len(list(self.c.find(batch_size=7))), 1000)
        c = self.c.find(batch_size=10)
        next(c)
        self.assertTrue(c.alive and c.cursor_id)
        with self.assertRaises(InvalidOperation):
            c.limit(1)
        c.close()
        self.assertFalse(c.alive)
        self.assertEqual(len(c.rewind().to_list(25)), 25)
        self.assertEqual(self.client.admin.command("serverStatus")["metrics"]["cursor"]["open"]["total"], 1)
        del c
        gc.collect()
        self.assertEqual(self.client.admin.command("serverStatus")["metrics"]["cursor"]["open"]["total"], 0)
        self.assertIn("queryPlanner", self.c.find({"g": 1}).explain())

    def test_others(self):
        self.assertEqual((self.c.count_documents({"g": 1}), self.c.count_documents({"g": 1}, limit=5), self.c.count_documents({"g": 9})), (333, 5, 0))
        self.assertEqual(sorted(self.c.distinct("s", {"g": 1})), ["a", "b"])
        self.assertEqual(list(self.c.aggregate([{"$group": {"_id": "$g", "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}])), [{"_id": 0, "n": 334}, {"_id": 1, "n": 333}, {"_id": 2, "n": 333}])
        self.assertEqual(len(list(self.c.aggregate([{"$match": {}}], batch_size=9))), 1000)
        with self.assertRaises(OperationFailure) as e:
            self.c.aggregate([{"$nothing": 1}])
        self.assertEqual(e.exception.code, 40324)
        with self.assertRaises(ExecutionTimeout):
            list(self.c.find({"$where": "while (true) {}"}, max_time_ms=20))

    def test_types(self):
        utc = datetime.timezone.utc
        self.c.insert_one({"_id": "t", "at": datetime.datetime(2026, 1, 2, tzinfo=utc)})
        self.assertIsNone(self.c.find_one("t")["at"].tzinfo)
        self.assertEqual(self.c.with_options(CodecOptions(tz_aware=True)).find_one("t")["at"], datetime.datetime(2026, 1, 2, tzinfo=utc))
        self.assertIsInstance(self.c.with_options(CodecOptions(document_class=SON)).find_one("t"), SON)

    def test_collections(self):
        self.assertEqual(self.c.create_index([("g", 1), ("s", -1)], unique=False), "g_1_s_-1")
        self.assertEqual(self.c.create_indexes([IndexModel("s", name="x")]), ["x"])
        self.assertEqual(self.c.index_information()["g_1_s_-1"]["key"], [("g", 1), ("s", -1)])
        self.c.drop_index([("g", 1), ("s", -1)])
        self.c.drop_indexes()
        self.assertEqual([i["name"] for i in self.c.list_indexes()], ["_id_"])
        self.assertEqual(list(self.client.shore.nothing.list_indexes()), [])
        self.client.shore.create_collection("log", capped=True, size=1 << 20)
        self.assertEqual(self.client.shore.log.options()["capped"], True)
        with self.assertRaises(CollectionInvalid):
            self.client.shore.create_collection("log")
        self.c.rename("gulls")
        self.assertEqual(sorted(self.client.shore.list_collection_names()), ["gulls", "log"])
        self.client.shore.gulls.drop()
        self.assertEqual(self.client.shore.list_collection_names(), ["log"])
        self.assertIn("shore", self.client.list_database_names())
        self.client.drop_database("shore")
        self.assertNotIn("shore", self.client.list_database_names())
        self.assertEqual(self.client.x.y.z.full_name, "x.y.z")


class Transactions(Base):
    transactions = True

    def test_commit_and_abort(self):
        self.c.insert_one({"_id": 1, "a": 0})
        with self.client.start_session() as s:
            with s.start_transaction():
                self.c.update_one({"_id": 1}, {"$inc": {"a": 1}}, session=s)
                self.assertEqual((self.c.find_one(1)["a"], self.c.find_one(1, session=s)["a"]), (0, 1))
            self.assertEqual(self.c.find_one(1)["a"], 1)
            with self.assertRaises(ZeroDivisionError), s.start_transaction():
                self.c.update_one({"_id": 1}, {"$inc": {"a": 1}}, session=s)
                1 / 0
            self.assertEqual(self.c.find_one(1)["a"], 1)
        with self.assertRaises(InvalidOperation):
            self.c.find_one(session=s)

    def test_names_of_sessions_are_used_again(self):
        names = set()
        for i in range(20):
            with self.client.start_session() as s:
                names.add(bytes(s.session_id["id"]))
                with s.start_transaction():
                    self.c.insert_one({"_id": i}, session=s)
        self.assertEqual((len(names), self.c.count_documents({})), (1, 20))
        with self.client.start_session() as a, self.client.start_session() as b:
            self.assertNotEqual(a.session_id, b.session_id)

    def test_a_commit_that_was_not_confirmed(self):
        run, answers, sent = self.client._run, [], []

        def other(db, c, *a, **k):
            r = run(db, c, *a, **k)
            if "commitTransaction" in c:
                sent.append(c)
                r = {**r, **(answers.pop(0) if answers else {})}
            return r

        late = {"writeConcernError": {"code": 64, "errmsg": "waiting for replication timed out"}}
        self.client._run = other
        self.addCleanup(delattr, self.client, "_run")
        with self.client.start_session() as s:
            answers.append(late)
            s.start_transaction()
            self.c.insert_one({"_id": 1}, session=s)
            with self.assertRaises(WriteConcernError) as e:
                s.commit_transaction()
            self.assertTrue(e.exception.has_error_label("UnknownTransactionCommitResult"))
            s.commit_transaction()
            answers.append(late)
            runs = []
            s.with_transaction(lambda s: runs.append(self.c.insert_one({"_id": 2}, session=s)))
            self.assertEqual((len(runs), answers), (1, []))
            sent.clear()
            s.start_transaction()
            s.commit_transaction()
            s.commit_transaction()
            self.assertEqual(sent, [])
        self.assertEqual(self.c.count_documents({}), 2)

    def test_changes_that_were_not_confirmed(self):
        handle, c = self.client._handle, self.c
        c.insert_one({"_id": 1})

        class Late:
            def call(self, *a):
                return bson.encode({**bson.decode(handle.call(*a)), "writeConcernError": {"code": 64, "errmsg": "waiting for replication timed out"}})

        self.client._handle = Late()
        try:
            for what, f in {
                "insert": lambda: c.insert_one({"_id": 2}), "find_one_and_update": lambda: c.find_one_and_update({}, {"$set": {"a": 1}}), "find_one_and_replace": lambda: c.find_one_and_replace({}, {"a": 1}),
                "find_one_and_delete": lambda: c.find_one_and_delete({"_id": 9}), "create_index": lambda: c.create_index("a"), "drop_index": lambda: c.drop_index("a_1"), "out": lambda: list(c.aggregate([{"$out": "o"}])),
                "create": lambda: c.database.create_collection("x", check_exists=False), "rename": lambda: c.database.x.rename("y"), "drop": lambda: c.database.y.drop(), "drop_database": lambda: self.client.drop_database("no"),
            }.items():
                with self.subTest(what), self.assertRaises(WriteConcernError):
                    f()
            self.assertIn("writeConcernError", c.database.command("ping"))
        finally:
            self.client._handle = handle

    def test_conflicts(self):
        self.c.insert_one({"_id": 1, "a": 0})

        def work():
            with self.client.start_session() as s:
                for _ in range(50):
                    def add(s):
                        n = self.c.find_one(1, session=s)["a"]
                        self.c.update_one({"_id": 1}, {"$set": {"a": n + 1}}, session=s)
                    s.with_transaction(add)

        all = [threading.Thread(target=work) for _ in range(4)]
        [t.start() for t in all], [t.join() for t in all]
        self.assertEqual(self.c.find_one(1)["a"], 200)

    def test_changes(self):
        with self.c.watch(max_await_time_ms=50) as w:
            self.assertIsNone(w.try_next())
            self.c.insert_one({"_id": 1})
            self.assertEqual(w.next()["fullDocument"], {"_id": 1})
            token = w.resume_token
            threading.Timer(.1, lambda: self.c.delete_one({"_id": 1})).start()
            t = time.monotonic()
            self.assertEqual(w.next()["operationType"], "delete")
            self.assertLess(time.monotonic() - t, 1)
        with self.client.watch([{"$match": {"operationType": "delete"}}], resume_after=token) as w:
            self.assertEqual(w.next()["documentKey"], {"_id": 1})

    def test_closing_ends_waiting(self):
        seen = []

        def listen():
            try:
                for _ in self.c.watch(max_await_time_ms=60_000): pass
            except Exception as e: seen.append(e)

        self.c.insert_one({})
        t = threading.Thread(target=listen)
        t.start()
        time.sleep(.2)
        begin = time.monotonic()
        self.client.close()
        t.join(5)
        self.assertLess(time.monotonic() - begin, 1)
        self.assertIsInstance(seen[0], (OperationFailure, InvalidOperation))


def child(client, answers):
    try: answers.put(client.shore.birds.find_one())
    except Exception as e: answers.put(type(e).__name__ + str(e))


class Opening(Base):
    def test_again(self):
        self.c.insert_one({"_id": 1})
        other = Client(self.client.path)
        self.assertEqual(other.shore.birds.find_one(), {"_id": 1})
        self.client.close()
        with self.assertRaises(InvalidOperation):
            self.c.find_one()
        self.assertEqual(other.shore.birds.find_one(), {"_id": 1})
        other.close()
        with Client(self.client.path) as again:
            self.assertEqual(again.shore.birds.find_one(), {"_id": 1})

    def test_several(self):
        all = [Client(f"{self.dir.name}/{i}", transactions=i % 2 == 1) for i in range(5)]
        for n in range(3):
            for i, c in enumerate(all): c.a.b.insert_one({"_id": n, "i": i})
        for i, c in enumerate(all):
            self.assertEqual([d["i"] for d in c.a.b.find()], [i] * 3)
            c.close()

    def test_another_process(self):
        code = "import sys; from kalkidb import Client; Client(sys.argv[1])"
        env = {**os.environ, "PYTHONPATH": os.path.dirname(os.path.dirname(kalkidb.__file__))}
        run = lambda: subprocess.run([sys.executable, "-c", code, self.client.path], capture_output=True, text=True, env=env)
        self.assertIn("another server or application is using this directory", run().stderr)
        self.client.close()
        self.assertEqual(run().returncode, 0)

    def test_errors(self):
        file = self.dir.name + "/file"
        open(file, "w").close()
        with self.assertRaises(OSError): Client(file)
        with self.assertRaises(OperationFailure): self.client.admin.command("shutdown")

    def test_fork(self):
        ctx = multiprocessing.get_context("fork")
        answers = ctx.Queue()
        p = ctx.Process(target=child, args=(self.client, answers))
        p.start()
        self.assertIn("forked", answers.get(timeout=10))
        p.join()
        self.c.insert_one({"_id": 1})
        self.assertEqual(self.c.find_one(), {"_id": 1})

    def test_threads(self):
        def work(n):
            for i in range(300):
                self.c.insert_one({"_id": f"{n}-{i}", "n": n})
                assert self.c.find_one(f"{n}-{i}")["n"] == n
        all = [threading.Thread(target=work, args=(n,)) for n in range(100)]
        [t.start() for t in all], [t.join() for t in all]
        self.assertEqual(self.c.count_documents({}), 30_000)

    def test_log(self):
        lines = []
        kalkidb.log_to(lines.append)
        try: Client(self.dir.name + "/t", transactions=True).close()
        finally: kalkidb.log_to(None)
        self.assertTrue(any("primary" in x for x in lines))


def together(*work, seconds=2.0):
    """Runs each function again and again on a thread of its own, for so long. Returns how often each ran."""
    end, done, failed = time.monotonic() + seconds, [0] * len(work), []

    def run(i):
        try:
            while time.monotonic() < end:
                work[i]()
                done[i] += 1
        except Exception as e: failed.append(e)

    all = [threading.Thread(target=run, args=(i,)) for i in range(len(work))]
    [t.start() for t in all], [t.join() for t in all]
    assert not failed, failed
    return done


def heard(client):
    """Lines of the log come from any thread, while others are in the middle of short commands."""
    c, lines = client.shore.birds, []

    def hear(line):
        lines.append(line)
        time.sleep(.0002)  # lets other threads run while the engine waits for this

    def switch():
        kalkidb.log_to(hear)
        time.sleep(.005)
        kalkidb.log_to(None)

    def speak():
        client.admin.command("setParameter", check=False, wiredTigerConcurrentReadTransactions=len(lines) % 100 + 5)
        client.admin.command("fsync", lock=True)
        client.admin.command("fsyncUnlock")

    short = lambda: (c.insert_one({}), c.find_one())
    assert all(together(switch, switch, speak, speak, short, short))
    kalkidb.log_to(hear)
    n = len(lines)
    assert all(together(speak, speak, short, short, seconds=1)) and len(lines) > n
    kalkidb.log_to(None)


def locked(client):
    """Writes wait for fsyncUnlock, which another thread has to give."""
    c = client.shore.birds
    c.insert_one({"_id": 0, "n": 0})
    for write in (lambda: c.insert_one({}), lambda: c.update_one({"_id": 0}, {"$inc": {"n": 1}}), lambda: c.delete_one({"_id": 1})):
        client.admin.command("fsync", lock=True)
        t = threading.Thread(target=write)
        t.start()
        t.join(.1)
        assert t.is_alive()
        assert c.find_one({"_id": 0}) is not None
        client.admin.command("fsyncUnlock")
        t.join()

    def lock():
        client.admin.command("fsync", lock=True)
        time.sleep(.001)
        client.admin.command("fsyncUnlock")

    def transaction():
        with client.start_session() as s, s.start_transaction():
            c.find_one({"_id": 0}, session=s)
            client.shore.others.insert_one({}, session=s)

    client.shore.create_collection("others")
    add = lambda: c.update_one({"_id": 0}, {"$inc": {"n": 1}})
    done = together(lock, transaction, add, add, lambda: c.insert_many([{"g": 1} for _ in range(3000)]), lambda: c.delete_many({"g": 1}))
    assert all(done), done
    assert c.find_one({"_id": 0})["n"] == 1 + done[2] + done[3]
    assert client.shore.others.count_documents({}) == done[1]


def closed(client):
    """A thread that closes the database waits for a long write to end. Short commands must not make all others wait with it."""
    c = client.shore.birds
    c.insert_many({"_id": i, "n": 0, "a": "x" * 50} for i in range(200_000))
    left, turns = [], []

    def quietly(f):
        try: f()
        except (InvalidOperation, OperationFailure): pass
        left.append(time.monotonic())

    all = [threading.Thread(target=quietly, args=(f,)) for f in (lambda: c.update_many({}, {"$inc": {"n": 1}}), client.close, lambda: client.shore.others.find_one({"_id": 1}))]
    for t in all[:2]:
        t.start()
        time.sleep(.05)
    turns.append(time.monotonic())
    all[2].start()
    turns.append(time.monotonic()) # everything may have ended by now
    while len(left) < 3:
        time.sleep(.001)
        turns.append(time.monotonic())
    longest, whole = max(b - a for a, b in zip(turns, turns[1:])), turns[-1] - turns[0]
    assert whole < .1 or longest < whole / 2, (longest, whole)


def counted(client):
    """Nothing is lost or done twice, whichever way a command goes; and other threads get their turns."""
    c, others = client.shore.birds, client.shore.others
    c.insert_many({"_id": i, "n": 0} for i in range(2000))
    safe = c.with_options(write_concern=WriteConcern(j=True))
    out = open(os.devnull, "wb", 0)

    def add(to=c):
        assert to.update_one({"_id": 1}, {"$inc": {"n": 1}}).modified_count == 1

    def read():
        for i in range(50): assert c.find_one({"_id": i})["_id"] == i
        out.write(b"x")

    work = [add, add, add, lambda: add(safe), lambda: others.insert_one({"a": 1}), lambda: others.insert_many([{"a": 1}, {"a": 1}]),
            lambda: c.update_many({}, {"$inc": {"m": 1}}), lambda: list(c.find({"none": 1})), lambda: others.count_documents({"a": 1}, limit=3)]
    done = together(*work)
    assert all(done), done
    assert c.find_one({"_id": 1}) == {"_id": 1, "n": sum(done[:4]), "m": done[6]}, done
    assert others.count_documents({}) == done[4] + 2 * done[5]
    assert c.count_documents({"m": done[6]}) == 2000
    # without care for that, a loop with other short calls in it lets no other thread run for seconds
    done = together(read, lambda: time.sleep(.001))
    assert done[1] > 50, done
    done = together(read, read, read, lambda: time.sleep(.001))
    assert done[3] > 10, done


def interrupted(client):
    """A signal handler gives commands in the middle of others. Each gets its own answer."""
    c, log, ran = client.shore.birds, client.shore.log, []
    c.insert_many({"_id": i, "v": "x" * 50} for i in range(3000))

    def handler(*_):
        ran.append(c.count_documents({}))
        log.insert_one({"_id": len(ran)})

    signal.signal(signal.SIGALRM, handler)
    signal.setitimer(signal.ITIMER_REAL, .0007, .0007)
    end, i = time.monotonic() + 3, 0
    while time.monotonic() < end:
        i += 1
        assert c.find_one({"_id": i % 3000})["_id"] == i % 3000
        assert client.shore.others.insert_one({"_id": i}).inserted_id == i
        assert len(list(c.find({}).limit(500))) == 500
        assert c.update_one({"_id": i % 3000}, {"$set": {"z": i}}).modified_count == 1
    signal.setitimer(signal.ITIMER_REAL, 0)
    assert len(ran) > 50 and set(ran) == {3000}, len(ran)
    assert log.count_documents({}) == len(ran)


def alone(name, transactions):
    with tempfile.TemporaryDirectory() as dir, Client(dir + "/db", transactions) as client: globals()[name](client)


class Failing(Base):
    def test_file_that_cannot_be_read(self):
        self.c.insert_many({"_id": i, "big": "x" * 1_000_000} for i in range(70))
        self.client.flush()
        with Client(self.dir.name + "/other") as other:
            path = self.dir.name + "/db/00000.seg"
            with open(path, "rb") as f: whole = f.read()
            os.truncate(path, 8192)
            with self.assertRaises(OperationFailure) as e: list(self.c.find())
            self.assertEqual(e.exception.code, 39)
            self.assertIn("00000.seg cannot be read", str(e.exception))
            for f in (lambda: self.c.insert_one({}), lambda: self.c.find_one({"_id": 1}), self.client.flush):
                with self.assertRaises(OperationFailure) as e: f()
                self.assertEqual(e.exception.code, 39)
            other.shore.birds.insert_one({"_id": 1})
        with self.assertRaisesRegex(OSError, "closed and opened again"): Client(self.dir.name + "/db")
        self.client.close()
        with open(path, "r+b") as f: f.write(whole)
        with Client(self.dir.name + "/db") as again: self.assertEqual(again.shore.birds.count_documents({}), 70)


class Directories(Base):
    def test_renamed_while_open(self):
        path = self.dir.name + "/db"
        self.c.insert_one({"_id": 1})
        os.rename(path, path + ".old")
        try:
            with Client(path) as new: new.shore.birds.insert_one({"_id": 2})
        except OSError: pass  # an error is right as well
        self.assertEqual([d["_id"] for d in self.c.find()], [1])

    def test_lock_goes_with_its_process(self):
        """Also if that one has forked, and the other goes on."""
        program = "import os, sys, time, kalkidb; c = kalkidb.Client(sys.argv[1]); c.a.b.insert_one({}); p = os.fork(); p or (time.sleep(20), os._exit(0)); print(p, flush=True); os.kill(os.getpid(), 9)"
        path = self.dir.name + "/other"
        p = subprocess.Popen([sys.executable, "-W", "ignore", "-c", program, path], stdout=subprocess.PIPE, text=True, env={**os.environ, "PYTHONPATH": os.path.dirname(kalkidb.__path__[0])})
        child = int(p.stdout.readline())
        try:
            p.wait(20)
            with Client(path) as c: self.assertEqual(c.a.b.count_documents({}), 1)
        finally:
            os.kill(child, signal.SIGKILL)
            p.stdout.close()

    def test_command_too_large(self):
        big = "x" * (9 << 20)
        with self.assertRaises(OperationFailure): list(self.c.find({"a": {"$in": [big, big + "y"]}}))
        self.assertEqual(self.c.insert_many([{"p": big}, {"p": big}]).acknowledged, True)

    def test_close_ends_scripts(self):
        self.c.insert_many([{"a": i} for i in range(10)])
        said = []
        def run():
            try: self.client.shore.command("mapReduce", "birds", map="function(){while(true){}}", reduce="function(k,v){return 1}", out={"inline": 1})
            except Exception as e: said.append(e)
        t = threading.Thread(target=run, daemon=True)
        t.start()
        time.sleep(.5)
        closing = threading.Thread(target=self.client.close, daemon=True)
        closing.start()
        closing.join(15)
        self.assertFalse(closing.is_alive())
        t.join(5)
        self.assertEqual(len(said), 1)


class Threads(unittest.TestCase):
    """Short commands run while they hold Python's lock. If one waited for a thread that needs it, this whole process would stand
    still, and could not even say so: hence each test has a process of its own, and a limit."""

    def limited(self, name, seconds=60):
        env = {**os.environ, "PYTHONPATH": os.path.dirname(os.path.abspath(__file__))}
        for transactions in (False, True) if name != "locked" else (True,):
            with self.subTest(transactions=transactions):
                r = subprocess.run([sys.executable, "-c", f"import test_package; test_package.alone({name!r}, {transactions})"], capture_output=True, text=True, env=env, timeout=seconds)
                self.assertEqual(r.returncode, 0, r.stderr)

    def test_log_and_short_commands(self): self.limited("heard")
    def test_fsync_lock(self): self.limited("locked")
    def test_close_during_a_long_write(self): self.limited("closed")
    def test_totals_and_turns(self): self.limited("counted")
    def test_signal_handlers(self): self.limited("interrupted")


if __name__ == "__main__": unittest.main()
