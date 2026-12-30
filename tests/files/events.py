"""Programs that are told of new and deleted files: what they get, when they are away, after kills and with another primary, and where the
server refuses to send anything. Run: python3 tests/files/events.py [part ...]"""
import hashlib, hmac, http.server, json, os, random, shutil, socket, ssl, subprocess, sys, tempfile, threading, time, urllib.parse
from concurrent.futures import ThreadPoolExecutor
import pymongo
from botocore.exceptions import BotoCoreError, ClientError
from pymongo.errors import OperationFailure, PyMongoError
import server
from server import MEMBERS, Server, free_port

TROUBLE = (BotoCoreError, ClientError, PyMongoError)
OPEN = ["--fileEventsTo", "127.0.0.1"]
HURRY = {"KALKIDB_FILES_HURRY": "1"}


def until(what, f, most=30):
    end = time.time() + most
    while not (r := f()):
        assert time.time() < end, f"in vain: {what}"
        time.sleep(0.05)
    return r


def fails(f, code, word=""):
    try:
        f()
    except OperationFailure as e:
        assert e.code == code and word in str(e), e
        return str(e)
    raise AssertionError("it was not refused")


class Program:
    """One that is told. `answer(key)` gives the status for a message about this file."""

    def __init__(self, answer=lambda key: 200, port=None, cert=None):
        self.got, self.raw, self.wrong, self.answer, self.secret = [], [], [], answer, None
        me = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def do_POST(self):
                body = self.rfile.read(int(self.headers["Content-Length"]))
                self.close_connection = me.closed
                me.raw.append((self.path, {k.lower(): v for k, v in self.headers.items()}, body))
                d = json.loads(body)
                t, v = (p.split("=")[1] for p in self.headers["x-kalkidb-signature"].split(","))
                if me.secret and v != hmac.new(me.secret.encode(), t.encode() + b"." + body, hashlib.sha256).hexdigest() or abs(int(t) - time.time()) > 60:
                    me.wrong.append(body)
                all = [Event(r) for r in d.get("Records", [])]
                status = 503 if random.random() < me.flaky else max([me.answer(e.key) for e in all] or [200])
                if status == 200:
                    me.got += all
                self.send_response(status)
                if status == 302:
                    self.send_header("Location", f"http://127.0.0.1:{me.port}/elsewhere")
                self.send_header("Content-Length", "2")
                self.end_headers()
                self.wfile.write(b"ok")

            def log_message(self, *_):
                pass

        self.closed, self.flaky = False, 0
        self.web = http.server.ThreadingHTTPServer(("127.0.0.1", port or 0), Handler)
        self.web.daemon_threads = True
        if cert:
            c = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            c.load_cert_chain(*cert)
            self.web.socket = c.wrap_socket(self.web.socket, server_side=True)
        self.port = self.web.server_port
        self.url = f"http://127.0.0.1:{self.port}/told?by=me"
        threading.Thread(target=self.web.serve_forever, args=(0.05,), daemon=True).start()

    def end(self):
        self.closed = True
        self.web.shutdown()
        self.web.server_close()

    def of(self, key):
        return [(e.what, e.etag) for e in self.got if e.key == key]


class Event:
    def __init__(self, r):
        o = r["s3"]["object"]
        self.r, self.key, self.what, self.etag, self.order = r, urllib.parse.unquote_plus(o["key"]), r["eventName"], o.get("eTag"), o["sequencer"]
        self.bucket = r["s3"]["bucket"]["name"]


def manage(db, what, **more):
    return db.admin.command("manageFileEvents", what, **more)


def tell(db, bucket, program, **more):
    r = manage(db, "create", bucket=bucket, url=program.url, **more)
    program.secret = r["secret"]
    return r["id"]


def state(db, bucket):
    return manage(db, "list", bucket=bucket)["addresses"][0]


def md5(b):
    return hashlib.md5(b).hexdigest()


def settings():
    with Server(*OPEN) as s:
        s.s3.create_bucket(Bucket="docs")
        p = Program()
        new = lambda **more: manage(s.db, "create", **{"bucket": "docs", "url": p.url, **more})
        for bad in [{"url": "x"}, {"url": "ftp://a/"}, {"url": "http://u:p@127.0.0.1/"}, {"url": "http://a/\r\nb: c"}, {"events": ["made"]}, {"events": []}, {"prefix": 5}, {"wanted": 1}, {"on": False}, {"prefix": "x" * 1025}]:
            fails(lambda: new(**bad), 2)
        fails(lambda: new(bucket="none"), 26)
        fails(lambda: manage(s.db, "make"), 2, "has to be one of")
        for private in ["http://10.0.0.1/", "http://169.254.169.254/latest/", "http://[::1]/", "http://192.168.1.1/"]:
            fails(lambda: new(url=private), 2, "--fileEventsTo")
        r = new(prefix="in/", events=["stored"])
        assert set(r) >= {"id", "secret"} and len(r["secret"]) == 64
        # nobody sees the secret, or what it is made of
        a = state(s.db, "docs")
        assert a == {"bucket": "docs", "id": r["id"], "url": p.url, "events": ["stored"], "prefix": "in/", "on": True, "waiting": 0}, a
        key = "s3.events"
        user = [u for u in s.db["$external"].command("usersInfo", 1)["users"] if u["user"] == key]
        assert len(user) == 1 and "secret" not in str(user), user
        everything = str([list(s.db.kalkidb_files[c].find()) for c in s.db.kalkidb_files.list_collection_names()]) + str(list(s.db.admin["system.users"].find()))
        assert r["secret"] not in everything and "'secret'" not in everything
        assert key not in str(s.db.admin.command("manageS3Keys", "list")) and "events" not in str([k["id"] for k in s.db.admin.command("manageS3Keys", "list")["keys"]])
        # who may
        s.db.app.command("createUser", "app", pwd="p", roles=["readWrite", {"role": "read", "db": "kalkidb_files"}])
        app = pymongo.MongoClient("127.0.0.1", s.port, username="app", password="p", authSource="app")
        assert len(manage(app, "list")["addresses"]) == 1
        for what, more in [("create", {"url": p.url}), ("delete", {"id": r["id"]}), ("test", {"id": r["id"]}), ("renew", {"id": r["id"]})]:
            fails(lambda: manage(app, what, bucket="docs", **more), 13)
        # changes
        manage(s.db, "update", bucket="docs", id=r["id"], on=False, prefix="")
        a = state(s.db, "docs")
        assert not a["on"] and "prefix" not in a and a["events"] == ["stored"] and a["url"] == p.url
        assert manage(s.db, "renew", bucket="docs", id=r["id"])["secret"] != r["secret"]
        fails(lambda: manage(s.db, "delete", bucket="docs", id="0"), 4)
        manage(s.db, "delete", bucket="docs", id=r["id"])
        assert manage(s.db, "list")["addresses"] == [] and "tells" not in s.db.kalkidb_files.buckets.find_one({"_id": "docs"})
        for _ in range(10):
            new()
        fails(new, 2, "can have 10")
        # as S3 has it
        s.s3.put_bucket_notification_configuration(Bucket="docs", NotificationConfiguration={})
        got = s.s3.get_bucket_notification_configuration(Bucket="docs")
        assert set(got) == {"ResponseMetadata"} and len(manage(s.db, "list", bucket="docs")["addresses"]) == 10
        for c in [{"QueueConfigurations": [{"QueueArn": "arn:aws:sqs:us-east-1:1:q", "Events": ["s3:ObjectCreated:*"]}]}, {"EventBridgeConfiguration": {}}]:
            try:
                s.s3.put_bucket_notification_configuration(Bucket="docs", NotificationConfiguration=c, SkipDestinationValidation=True)
                raise AssertionError("it was taken")
            except ClientError as e:
                assert e.response["Error"]["Code"] == "NotImplemented" and "manageFileEvents" in str(e), e
        p.end()


def messages():
    with Server(*OPEN) as s:
        s.s3.create_bucket(Bucket="docs")
        s.s3.create_bucket(Bucket="other")
        all, some = Program(), Program()
        i = tell(s.db, "docs", all)
        tell(s.db, "docs", some, prefix="img/", suffix=".png", events=["stored"])
        s.s3.put_object(Bucket="docs", Key="img/a b+ü\".png", Body=b"hello", Metadata={"a": "b"})
        s.s3.put_object(Bucket="docs", Key="text", Body=b"")
        s.s3.put_object(Bucket="other", Key="text", Body=b"")
        up = s.s3.create_multipart_upload(Bucket="docs", Key="large")["UploadId"]
        part = s.s3.upload_part(Bucket="docs", Key="large", UploadId=up, PartNumber=1, Body=b"x" * 100)["ETag"]
        s.s3.complete_multipart_upload(Bucket="docs", Key="large", UploadId=up, MultipartUpload={"Parts": [{"PartNumber": 1, "ETag": part}]})
        s.s3.copy_object(Bucket="docs", Key="copy", CopySource="docs/text")
        s.s3.delete_object(Bucket="docs", Key="text")
        s.s3.delete_object(Bucket="docs", Key="was never there")
        try:
            s.s3.put_object(Bucket="docs", Key="copy", Body=b"x", IfNoneMatch="*")
            raise AssertionError("it was stored")
        except ClientError:
            pass
        s.s3.delete_objects(Bucket="docs", Delete={"Objects": [{"Key": k} for k in ["large", "copy", "nothing", "img/a b+ü\".png"]]})
        until("all messages", lambda: len(all.got) >= 8 and len(some.got) >= 1)
        time.sleep(0.5)
        one, gone = "ObjectCreated:Put", "ObjectRemoved:Delete"
        said = [(e.what, e.key) for e in all.got]
        assert said[:5] == [(one, "img/a b+ü\".png"), (one, "text"), ("ObjectCreated:CompleteMultipartUpload", "large"), (one, "copy"), (gone, "text")], said
        assert sorted(said[5:]) == sorted([(gone, k) for k in ["large", "copy", "img/a b+ü\".png"]]), said
        assert [(e.what, e.key) for e in some.got] == said[:1]
        assert not all.wrong and not some.wrong and [e.order for e in all.got] == sorted(e.order for e in all.got)
        r = all.got[0].r
        assert r["s3"]["object"]["size"] == 5 and r["s3"]["object"]["eTag"] == md5(b"hello") and r["eventSource"] == "aws:s3" and r["s3"]["configurationId"] == i and all.got[0].bucket == "docs", r
        path, headers, _ = all.raw[0]
        assert path == "/told?by=me" and headers["content-type"] == "application/json" and int(headers["x-kalkidb-message"]) > 0
        assert s.db.kalkidb_files.tells.count_documents({}) == 0 and "told" in state(s.db, "docs")
        # a test message, and a new secret
        assert manage(s.db, "test", bucket="docs", id=i)["told"] and json.loads(all.raw[-1][2])["Event"] == "s3:TestEvent" and not all.wrong
        all.secret = manage(s.db, "renew", bucket="docs", id=i)["secret"]
        s.s3.put_object(Bucket="docs", Key="new", Body=b"1")
        until("a message with the new secret", lambda: all.of("new"))
        assert not all.wrong
        # switched off: nothing is noted
        manage(s.db, "update", bucket="docs", id=i, on=False)
        s.s3.put_object(Bucket="docs", Key="off", Body=b"1")
        manage(s.db, "update", bucket="docs", id=i, on=True)
        # many at once for few files: the order of each file is that of its content
        def load(n):
            for j in range(40):
                s.s3.put_object(Bucket="docs", Key=f"hot{j % 3}", Body=f"{n} {j}".encode())
        with ThreadPoolExecutor(8) as pool:
            list(pool.map(load, range(8)))
        until("all of them", lambda: sum(e.key.startswith("hot") for e in all.got) >= 320)
        for k in ["hot0", "hot1", "hot2"]:
            assert all.of(k)[-1][1] == s.s3.head_object(Bucket="docs", Key=k)["ETag"].strip('"'), k
            orders = [e.order for e in all.got if e.key == k]
            assert orders == sorted(set(orders))
        assert not all.of("off") and not all.wrong and len(all.raw) < len(all.got) + 5
        # a bucket that goes takes its messages with it
        all.end(), some.end()
        s.s3.put_object(Bucket="other", Key="x", Body=b"")
        tell(s.db, "other", all)
        s.s3.delete_object(Bucket="other", Key="x")
        s.s3.delete_object(Bucket="other", Key="text")
        s.s3.delete_bucket(Bucket="other")
        until("no messages for a bucket that is gone", lambda: s.db.kalkidb_files.tells.count_documents({"b": "other"}) == 0)


def versions():
    """What is told in a bucket that keeps versions: a deletion makes a mark, and whatever is there again after one is told as stored."""
    with Server(*OPEN) as s:
        s3, B = s.s3, {"Bucket": "docs"}
        s3.create_bucket(**B)
        s3.put_bucket_versioning(**B, VersioningConfiguration={"Status": "Enabled"})
        p = Program()
        tell(s.db, "docs", p)
        put = lambda body: s3.put_object(**B, Key="a", Body=body)["VersionId"]
        one, two = put(b"1"), put(b"2")
        s3.delete_object(**B, Key="a", VersionId=one)  # an old one: the file is as it was, and its id says which one went
        three = put(b"3")
        s3.delete_object(**B, Key="a", VersionId=three)  # the one before it is there again
        mark = s3.delete_object(**B, Key="a")["VersionId"]
        s3.delete_object(**B, Key="a", VersionId=mark)  # and again
        s3.delete_object(**B, Key="a", VersionId=two)  # the last one goes for good
        s3.delete_objects(**B, Delete={"Objects": [{"Key": "a"}, {"Key": "b"}]})
        put(b"4")
        until("all messages", lambda: len(p.got) >= 9)
        time.sleep(0.5)
        stored, marked, gone = "ObjectCreated:Put", "ObjectRemoved:DeleteMarkerCreated", "ObjectRemoved:Delete"
        said = p.of("a")
        assert said == [(stored, md5(b"1")), (stored, md5(b"2")), (gone, None), (stored, md5(b"3")), (stored, md5(b"2")), (marked, None), (stored, md5(b"2")), (gone, None), (stored, md5(b"4"))], said
        assert p.got[0].r["s3"]["object"]["versionId"] == one and not p.wrong
        assert [r.r["s3"]["object"].get("versionId") for r in p.got if r.r["eventName"] == gone] == [one, two]


def trouble():
    """A program that is away, one that refuses a message, one that leads elsewhere, one that never answers."""
    with Server(*OPEN) as s:
        s.s3.create_bucket(Bucket="docs")
        p = Program()
        i, port = tell(s.db, "docs", p), p.port
        p.end()
        for n in range(120):
            s.s3.put_object(Bucket="docs", Key=f"{n % 60}", Body=str(n).encode())
        a = until("a failure", lambda: (lambda a: a if a.get("failing") else None)(state(s.db, "docs")))
        assert a["waiting"] == 120 and "can't be reached" in a["failing"]["why"], a
        s.stop()       # they outlive a stop, too
        s.start()
        q = Program(lambda key: 400 if key == "7" and not healed else 200, port=port)
        q.secret, healed = p.secret, []
        until("all but those of one file", lambda: len({e.key for e in q.got}) == 59 and len(q.got) >= 118)
        until("only the refused ones wait", lambda: state(s.db, "docs")["waiting"] == 2)
        assert not q.of("7") and "status" in state(s.db, "docs")["failing"]["why"]
        s.s3.put_object(Bucket="docs", Key="8", Body=b"later")
        until("others go on", lambda: len(q.of("8")) == 3)
        healed.append(1)
        manage(s.db, "update", bucket="docs", id=i, on=True)    # (tries at once)
        until("the refused ones", lambda: len(q.of("7")) == 2)
        assert [e for _, e in q.of("7")] == [md5(b"7"), md5(b"67")] and not q.wrong
        until("no more trouble", lambda: "failing" not in state(s.db, "docs"))
        assert all([e for _, e in q.of(str(k))][:2] == [md5(str(k).encode()), md5(str(k + 60).encode())] for k in range(60))
        # nobody is led elsewhere
        r = Program(lambda key: 302)
        manage(s.db, "update", bucket="docs", id=i, url=r.url)
        s.s3.put_object(Bucket="docs", Key="led", Body=b"")
        until("a try", lambda: r.raw)
        time.sleep(1.5)
        assert {path for path, *_ in r.raw} == {"/told?by=me"} and not r.got
        # one that takes a connection and says nothing: uploads don't wait
        deaf = socket.create_server(("127.0.0.1", 0))
        manage(s.db, "update", bucket="docs", id=i, url=f"http://127.0.0.1:{deaf.getsockname()[1]}/")
        start = time.time()
        for n in range(20):
            s.s3.put_object(Bucket="docs", Key=f"deaf{n}", Body=b"")
        assert time.time() - start < 5, "uploads wait"
        start = time.time()
        r2 = manage(s.db, "test", bucket="docs", id=i)
        assert not r2["told"] and 5 < time.time() - start < 15, r2
        q.end(), r.end(), deaf.close()
        log = open(s.log.name).read()
        assert "/told" not in log and q.secret not in log, "the log tells too much"


def private():
    """Without the option nothing goes to this machine, whatever name it has."""
    with Server() as s:
        s.s3.create_bucket(Bucket="docs")
        p = Program()
        for url in [p.url, p.url.replace("127.0.0.1", "localhost"), p.url.replace("127.0.0.1", "[::ffff:127.0.0.1]")]:
            fails(lambda: manage(s.db, "create", bucket="docs", url=url), 2, "--fileEventsTo")
        ids = [manage(s.db, "create", bucket="docs", url=p.url.replace("127.0.0.1", name))["id"] for name in ["127.1", "2130706433", "0x7f000001", "0", socket.gethostname()]]
        s.s3.put_object(Bucket="docs", Key="a", Body=b"")
        for i in ids:
            r = manage(s.db, "test", bucket="docs", id=i)
            assert not r["told"] and ("private network" in r["why"] or "resolved" in r["why"]), r
        time.sleep(1)
        assert not p.raw, "it was told all the same"
        p.end()


def limits():
    """Too old and too many: they are dropped, with a line in the log."""
    probe = Server(*OPEN, env=HURRY)
    with probe as s:
        s.s3.create_bucket(Bucket="docs")
        p = Program()
        tell(s.db, "docs", p)
        port = p.port
        p.end()
        with ThreadPoolExecutor(8) as pool:
            list(pool.map(lambda n: s.s3.put_object(Bucket="docs", Key=f"{n}", Body=b""), range(500)))
        until("fewer messages", lambda: s.db.kalkidb_files.tells.count_documents({}) <= 315)
        until("all of them too old", lambda: s.db.kalkidb_files.tells.count_documents({}) == 0, 60)
        log = open(s.log.name).read()
        assert "oldest are dropped" in log and "was not told of" in log, log[-2000:]
        q = Program(port=port)
        q.secret = p.secret
        s.s3.put_object(Bucket="docs", Key="new", Body=b"")
        until("news again", lambda: q.of("new"), 40)
        q.end()


def check(p, history, now, unsure):
    """`history`: by key what was confirmed, in order: a sum, or None for deleted. `now`: what the server has. Every confirmed change was told,
    in order, and the last thing that was told of a file is what it is."""
    for key, all in history.items():
        said = [None if w.startswith("ObjectRemoved") else e for w, e in p.of(key)]
        at = 0
        for sum in all:
            assert sum in said[at:], f"{key}: {all} was done, and told was {said}"
            at = said.index(sum, at)
        if said or key in now:
            assert said and said[-1] == now.get(key), f"{key} is {now.get(key)}, and told was {said}"
    for key in unsure - set(history):
        said = [None if w.startswith("ObjectRemoved") else e for w, e in p.of(key)]
        assert (said[-1] if said else None) == now.get(key), f"{key} is {now.get(key)}, and told was {said}"


class Load:
    """Changes files until it is told to stop. Each thread has its own."""

    def __init__(self, s3):
        self.s3, self.history, self.unsure, self.ended = s3, {}, set(), threading.Event()
        self.threads = [threading.Thread(target=self.run, args=(n,)) for n in range(6)]
        [t.start() for t in self.threads]

    def run(self, n):
        R, i = random.Random(n), 0
        while not self.ended.is_set():
            i += 1
            key = f"{n}/{R.randrange(6)}" if R.random() < 0.7 else f"{n}/once{i}"
            body = f"{n} {i}".encode()
            try:
                if self.history.get(key, [None])[-1] and R.random() < 0.4:
                    self.unsure.add(key)
                    self.s3().delete_object(Bucket="docs", Key=key)
                    self.history.setdefault(key, []).append(None)
                else:
                    self.unsure.add(key)
                    self.s3().put_object(Bucket="docs", Key=key, Body=body)
                    self.history.setdefault(key, []).append(md5(body))
            except TROUBLE:
                time.sleep(0.05)

    def end(self):
        self.ended.set()
        [t.join() for t in self.threads]


def files_of(s3):
    pages = s3.get_paginator("list_objects_v2").paginate(Bucket="docs")
    return {o["Key"]: o["ETag"].strip('"') for page in pages for o in page.get("Contents", [])}


def kills():
    with Server(*OPEN) as s:
        s.s3.create_bucket(Bucket="docs")
        s.s3.put_object(Bucket="docs", Key="before", Body=b"")
        p = Program()
        p.flaky = 0.1
        tell(s.db, "docs", p)
        load = Load(lambda: s.s3)
        for _ in range(8):
            time.sleep(random.uniform(0.3, 2))
            s.stop(kill=True)
            s.start()
        load.end()
        until("nothing waits", lambda: s.db.kalkidb_files.tells.count_documents({}) == 0, 60)
        check(p, load.history, {k: v for k, v in files_of(s.s3).items() if k != "before"}, load.unsure)
        assert not p.wrong and not p.of("before")
        n = sum(map(len, load.history.values()))
        assert n > 200, n
        p.end()
        return f"{n} changes under 8 kills, {len(p.got)} messages"


def members():
    home = tempfile.mkdtemp(prefix="kalkidb-files-")
    key_file = os.path.join(home, "key")
    with open(os.open(key_file, os.O_WRONLY | os.O_CREAT, 0o600), "w") as f:
        f.write(MEMBERS)
    all = []
    try:
        for n in range(3):
            os.mkdir(os.path.join(home, str(n)))
            all.append(Member("--replSet", "rs", "--keyFile", key_file, *OPEN, dir=os.path.join(home, str(n))))
        hosts = [{"_id": n, "host": m.host} for n, m in enumerate(all)]
        config = {"_id": "rs", "members": hosts, "settings": {"electionTimeoutMillis": 1000, "heartbeatIntervalMillis": 200}}
        for m in all:
            pymongo.MongoClient(m.host, directConnection=True).admin.command("ping")
        pymongo.MongoClient(all[0].host, directConnection=True).admin.command("replSetInitiate", config)

        def primary():
            def look():
                for m in all:
                    try:
                        if m.process.poll() is None and pymongo.MongoClient(m.host, directConnection=True, serverSelectionTimeoutMS=300).admin.command("hello")["isWritablePrimary"]:
                            return m
                    except PyMongoError:
                        pass
            return until("a primary", look)

        first = primary()
        pymongo.MongoClient(first.host, directConnection=True).admin.command("createUser", "root", pwd="root", roles=["root"])
        r = first.db.admin.command("manageS3Keys", "create", label="t", access=[{"bucket": None, "level": "manage"}])
        for m in all:
            m.made = (r["id"], r["secret"])
        first.s3.create_bucket(Bucket="docs")
        p = Program()
        tell(first.db, "docs", p)
        at = [first]
        load = Load(lambda: at[0].s3)
        for _ in range(4):
            time.sleep(1.5)
            m = primary()
            m.stop(kill=True)
            at[0] = primary()
            m.start()
        time.sleep(1)
        load.end()
        m = primary()
        until("nothing waits", lambda: m.db.kalkidb_files.tells.count_documents({}) == 0, 60)
        check(p, load.history, files_of(m.s3), load.unsure)
        assert not p.wrong
        n = sum(len(h) for h in load.history.values())
        assert n > 50, n
        # change streams see the same
        with m.db.kalkidb_files.objects.watch([{"$match": {"fullDocument.b": "docs"}}]) as w:
            m.s3.put_object(Bucket="docs", Key="watched", Body=b"1")
            assert w.next()["fullDocument"]["k"] == "watched"
        p.end()
        return f"{n} changes under 4 changes of the primary, {len(p.got)} messages"
    finally:
        for m in all:
            m.stop(kill=True)
        shutil.rmtree(home, ignore_errors=True)


class Member(Server):
    def start(self):
        self.log = open(os.path.join(self.dir, "out.log"), "ab")
        args = [server.EXE, "--dbpath", self.dir, "--port", self.port, "--auth", "--dashboard", "off", "--s3", self.s3_port, *self.options]
        self.process = server.subprocess.Popen([str(a) for a in args], env=self.env, stdout=self.log, stderr=self.log)
        self.host = f"127.0.0.1:{self.port}"
        self.db = pymongo.MongoClient(self.host, username="root", password="root", directConnection=True, serverSelectionTimeoutMS=5000)
        self.own = None

    @property
    def s3(self):
        self.own = self.own or self.client(connect_timeout=2, read_timeout=40)
        return self.own


def marks():
    """What a crash leaves between a file and its message: messages without a mark. The file shows whether they are true."""
    with Server(*OPEN, inside=True) as s:
        s.s3.create_bucket(Bucket="docs")
        p = Program()
        port = p.port
        tell(s.db, "docs", p)
        p.end()
        for key in ["is", "was", "gone"]:
            s.s3.put_object(Bucket="docs", Key=key, Body=key.encode())
        s.s3.delete_object(Bucket="docs", Key="gone")
        until("marks", lambda: s.db.kalkidb_files.tells.count_documents({"ok": True}) == 4)
        tells = s.inside.kalkidb_files.tells
        one = tells.find_one({"k": "was"})
        tells.insert_one({**one, "_id": one["_id"] + 1, "e": "never", "k": "is"})          # an upload that was never done
        gone = tells.find_one({"k": "gone", "what": "ObjectRemoved:Delete"})
        tells.insert_one({**gone, "_id": gone["_id"] + 1, "k": "was"})                     # a delete that was never done
        tells.update_many({}, {"$unset": {"ok": 1}})
        s.stop(kill=True)
        s.start()
        q = Program(port=port)
        q.secret = p.secret
        until("all are sorted out", lambda: tells.count_documents({}) == 0)
        assert q.of("is") == [("ObjectCreated:Put", md5(b"is"))] and q.of("was") == [("ObjectCreated:Put", md5(b"was"))] and q.of("gone") == [("ObjectRemoved:Delete", None)], [(e.key, e.what) for e in q.got]
        q.end()


def encrypted():
    """https, whose certificate has to hold."""
    home = tempfile.mkdtemp(prefix="kalkidb-files-")
    try:
        ca, ca_key, cert, key, ask, more = (os.path.join(home, n) for n in ["ca.pem", "ca.key", "c.pem", "c.key", "c.csr", "more"])
        with open(more, "w") as f:
            f.write("subjectAltName=DNS:localhost\nbasicConstraints=CA:FALSE\n")
        for args in [["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", ca_key, "-out", ca, "-days", "2", "-subj", "/CN=Test"], ["req", "-newkey", "rsa:2048", "-nodes", "-keyout", key, "-out", ask, "-subj", "/CN=localhost"],
                     ["x509", "-req", "-in", ask, "-CA", ca, "-CAkey", ca_key, "-CAcreateserial", "-out", cert, "-days", "2", "-extfile", more]]:
            subprocess.run(["openssl", *args], check=True, capture_output=True)
        with Server(*OPEN, env={"SSL_CERT_FILE": ca}) as s:
            s.s3.create_bucket(Bucket="docs")
            p = Program(cert=(cert, key))
            p.url = p.url.replace("http:", "https:").replace("127.0.0.1", "localhost")
            i = tell(s.db, "docs", p)
            s.s3.put_object(Bucket="docs", Key="a", Body=b"")
            until("a message", lambda: p.of("a"))
            assert not p.wrong
            manage(s.db, "update", bucket="docs", id=i, url=p.url.replace("localhost", "127.0.0.1"))    # not in the certificate
            r = manage(s.db, "test", bucket="docs", id=i)
            assert not r["told"] and "certificate" in r["why"], r
            p.end()
    finally:
        shutil.rmtree(home)


def full():
    """Not one byte is free, and files are deleted all the same. That is told once there is room."""
    disk = tempfile.mkdtemp(prefix="kalkidb-full-")
    if os.name != "posix" or os.geteuid() or subprocess.run(["mount", "-t", "tmpfs", "-o", "size=600m", "tmpfs", disk], capture_output=True).returncode:
        os.rmdir(disk)
        return "no small disk here, which takes root"
    try:
        with Server(*OPEN, dir=disk) as s:
            s.s3.create_bucket(Bucket="docs")
            p = Program()
            tell(s.db, "docs", p)
            s.s3.put_object(Bucket="docs", Key="a", Body=b"1")
            s.s3.put_object(Bucket="docs", Key="b", Body=b"1")
            until("two messages", lambda: len(p.got) == 2)
            with open(f"{disk}/ballast", "wb", 0) as f:
                try:
                    while f.write(bytes(1 << 20)):
                        pass
                except OSError:
                    pass
            time.sleep(1)
            # the database keeps some room of its own: that has to go, too
            try:
                for _ in range(2000):
                    s.db.app.x.insert_one({"x": "y" * 1_000_000})
                raise AssertionError("the disk never filled")
            except PyMongoError:
                pass
            s.s3.delete_object(Bucket="docs", Key="a")
            os.remove(f"{disk}/ballast")
            until("the message", lambda: p.of("a")[1:], 40)
            s.s3.put_object(Bucket="docs", Key="c", Body=b"1")
            until("news", lambda: p.of("c"))
            p.end()
    finally:
        subprocess.run(["umount", "-l", disk])
        os.rmdir(disk)


PARTS = [settings, messages, versions, trouble, private, encrypted, limits, marks, full, kills, members]

if __name__ == "__main__":
    wanted = [f for f in PARTS if f.__name__ in sys.argv[1:]] or PARTS
    said = []
    # they wait most of the time
    with ThreadPoolExecutor(len(wanted)) as pool:
        for f, r in [(f, pool.submit(f)) for f in wanted]:
            said.append(r.result() or f.__name__)
            print("ok:", f.__name__, flush=True)
    print(", ".join(said))
