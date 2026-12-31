"""Events of files that go to targets by S3's own setting: a web address, Kafka, Redis, PostgreSQL and RabbitMQ, each a real one that this
program starts. Run: python3 tests/files/targets.py [part ...]

It needs redis-server, rabbitmq-server and PostgreSQL's programs, and KAFKA with the folder of an unpacked Kafka (several with colons between
them), as well as `pip install kafka-python-ng redis pika "psycopg[binary]"`. What is not there is left out, and that is said at the end."""
import contextlib, glob, json, os, pwd, random, shutil, signal, socket, subprocess, sys, tempfile, time, urllib.parse, urllib.request
from concurrent.futures import ThreadPoolExecutor
import pymongo
from botocore.exceptions import ClientError
import server
from events import HURRY, OPEN, Load, Program, fails, files_of, manage, md5, until
from server import Server, free_port

CREATED, REMOVED = "s3:ObjectCreated:*", "s3:ObjectRemoved:*"


class Missing(Exception):
    pass


def target(db, what, **more):
    return db.admin.command("manageFileTargets", what, **more)


def make(db, name, kind, **more):
    return target(db, "create", target={"name": name, "kind": kind, **more})


def about(db, name):
    return next(t for t in target(db, "list")["targets"] if t["name"] == name)


def rule(name, kind, events=(CREATED, REMOVED), id=None, prefix=None, suffix=None, arn="arn:kalkidb:sqs::{}:{}"):
    rules = [{"Name": k, "Value": v} for k, v in [("prefix", prefix), ("suffix", suffix)] if v]
    return {"QueueArn": arn.format(name, kind), "Events": list(events), **({"Id": id} if id else {}), **({"Filter": {"Key": {"FilterRules": rules}}} if rules else {})}


def send(s, bucket, *rules):
    s.s3.put_bucket_notification_configuration(Bucket=bucket, NotificationConfiguration={"QueueConfigurations": list(rules)} if rules else {})


def refused(f, code, word=""):
    try:
        f()
    except ClientError as e:
        assert e.response["Error"]["Code"] == code and word in str(e), e
        return
    raise AssertionError("it was not refused")


def tests_well(db, name):
    r = target(db, "test", name=name)
    assert r["told"], r


def fails_test(db, name, word):
    r = target(db, "test", name=name)
    assert not r["told"] and word.lower() in r["why"].lower(), r


def sent(db, name):
    until(f"nothing waits for {name}", lambda: about(db, name)["waiting"] == 0 and db.kalkidb_files.tells.count_documents({"t": "target:" + name}) == 0, 60)


def said(m):
    """(what, key, sum) of a message in a queue."""
    m = json.loads(m)
    [r] = m["Records"]
    o = r["s3"]["object"]
    key = urllib.parse.unquote_plus(o["key"])
    assert m["EventName"] == "s3:" + r["eventName"] and m["Key"] == r["s3"]["bucket"]["name"] + "/" + key, m
    return r["eventName"].split(":")[1], key, o.get("eTag")


def some_files(s, bucket="docs"):
    """Stores and deletes a few, and gives what has to be told of them."""
    s.s3.put_object(Bucket=bucket, Key="a b+ü\"'.png", Body=b"hello")
    s.s3.put_object(Bucket=bucket, Key="x", Body=b"1")
    s.s3.put_object(Bucket=bucket, Key="x", Body=b"2")
    s.s3.copy_object(Bucket=bucket, Key="copy", CopySource=f"{bucket}/x")
    s.s3.delete_object(Bucket=bucket, Key="x")
    return [("Put", "a b+ü\"'.png", md5(b"hello")), ("Put", "x", md5(b"1")), ("Put", "x", md5(b"2")), ("Copy", "copy", md5(b"2")), ("Delete", "x", None)]


# ---- the programs that are told ----

@contextlib.contextmanager
def folder():
    home = tempfile.mkdtemp(prefix="kalkidb-targets-")
    os.chmod(home, 0o755)
    # (run.py gives each test a folder that only root may enter)
    if not os.geteuid() and os.path.basename(os.path.dirname(home)).startswith("files-"):
        os.chmod(os.path.dirname(home), 0o755)
    try:
        yield home
    finally:
        shutil.rmtree(home, ignore_errors=True)


def as_user(name):
    """PostgreSQL and RabbitMQ don't run as root."""
    if os.geteuid():
        return {}
    try:
        u = pwd.getpwnam(name)
    except KeyError:
        raise Missing(f"no user {name}")
    return {"user": u.pw_uid, "group": u.pw_gid, "extra_groups": []}


def wait_port(port, process, log, most=60):
    end = time.time() + most
    while True:
        with contextlib.suppress(OSError):
            socket.create_connection(("127.0.0.1", port), 1).close()
            return
        assert process.poll() is None and time.time() < end, open(log).read()[-3000:]
        time.sleep(0.1)


def certificate(home):
    """An authority, and a certificate for localhost: the paths of the authority, the certificate and its key."""
    ca, ca_key, cert, key, ask, more = (os.path.join(home, n) for n in ["ca.pem", "ca.key", "c.pem", "c.key", "c.csr", "more"])
    with open(more, "w") as f:
        f.write("subjectAltName=DNS:localhost\nbasicConstraints=CA:FALSE\n")
    for args in [["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", ca_key, "-out", ca, "-days", "2", "-subj", "/CN=Test"], ["req", "-newkey", "rsa:2048", "-nodes", "-keyout", key, "-out", ask, "-subj", "/CN=localhost"],
                 ["x509", "-req", "-in", ask, "-CA", ca, "-CAkey", ca_key, "-CAcreateserial", "-out", cert, "-days", "2", "-extfile", more]]:
        subprocess.run(["openssl", *args], check=True, capture_output=True)
    return ca, cert, key


class Redis:
    def __init__(self, home, *options, port=None):
        if not shutil.which("redis-server"):
            raise Missing("redis-server")
        self.port, self.log = port or free_port(), os.path.join(home, "redis.log")
        self.process = subprocess.Popen(["redis-server", "--port", str(self.port), "--dir", home, "--save", "", "--appendonly", "yes", "--appendfsync", "always", *options], stdout=open(self.log, "ab"), stderr=subprocess.STDOUT)
        wait_port(self.port, self.process, self.log)

    def end(self):
        self.process.kill()
        self.process.wait()


class Postgres:
    def __init__(self, home):
        found = sorted(glob.glob("/usr/lib/postgresql/*/bin")) or [os.path.dirname(shutil.which("initdb") or "")]
        if not os.path.exists(os.path.join(found[-1], "initdb")):
            raise Missing("PostgreSQL")
        self.bin, self.home, self.user = found[-1], os.path.join(home, "pg"), as_user("postgres")
        os.mkdir(self.home, 0o700)
        if self.user:
            os.chown(self.home, self.user["user"], self.user["group"])
        run = lambda *a: subprocess.run(a, check=True, capture_output=True, cwd="/", **self.user)
        run(f"{self.bin}/initdb", "-D", self.home, "-U", "postgres", "-A", "trust", "-E", "UTF8", "--no-sync")
        ca, cert, key = certificate(home)
        for f in [cert, key]:
            shutil.copy(f, self.home)
            os.chmod(os.path.join(self.home, os.path.basename(f)), 0o600)
            if self.user:
                os.chown(os.path.join(self.home, os.path.basename(f)), self.user["user"], self.user["group"])
        self.ca, self.port, self.log = ca, free_port(), os.path.join(home, "pg.log")
        with open(os.path.join(self.home, "pg_hba.conf"), "w") as f:
            f.write("host all postgres all trust\nhostssl all tls all scram-sha-256\nhost all tls all reject\nhost all scram all scram-sha-256\nhost all old all md5\nhost all plain all password\n")
        self.start()
        self.sql("SET password_encryption = 'md5'; CREATE ROLE old LOGIN PASSWORD 'pw'; SET password_encryption = 'scram-sha-256'; CREATE ROLE scram LOGIN PASSWORD 'pä$ß'; CREATE ROLE plain LOGIN PASSWORD 'pw'; CREATE ROLE tls LOGIN PASSWORD 'pw'")
        self.sql("GRANT ALL ON SCHEMA public TO PUBLIC; CREATE SCHEMA audit; GRANT ALL ON SCHEMA audit TO PUBLIC")

    def start(self):
        self.process = subprocess.Popen([f"{self.bin}/postgres", "-D", self.home, "-p", str(self.port), "-c", "listen_addresses=127.0.0.1", "-c", "unix_socket_directories=", "-c", "ssl=on", "-c", "ssl_cert_file=c.pem", "-c", "ssl_key_file=c.key", "-c", "fsync=off"],
                                        stdout=open(self.log, "ab"), stderr=subprocess.STDOUT, cwd="/", **self.user)
        wait_port(self.port, self.process, self.log)

    def sql(self, q):
        import psycopg
        end = time.time() + 20
        while True:
            try:
                with psycopg.connect(host="127.0.0.1", port=self.port, user="postgres", dbname="postgres", autocommit=True) as c:
                    r = c.execute(q)
                    return r.fetchall() if r.description else None
            except psycopg.OperationalError:
                if time.time() > end:
                    raise
                time.sleep(0.1)

    def end(self):
        self.process.send_signal(signal.SIGINT)
        self.process.wait(30)


class Rabbit:
    def __init__(self, home):
        if not shutil.which("rabbitmq-server"):
            raise Missing("rabbitmq-server")
        self.user, self.home, self.port, self.tls_port = as_user("rabbitmq"), os.path.join(home, "rabbit"), free_port(), free_port()
        os.mkdir(self.home, 0o700)
        self.ca, cert, key = certificate(home)
        for f in [cert, key, self.ca]:
            shutil.copy(f, self.home)
        with open(os.path.join(self.home, "rabbitmq.conf"), "w") as f:
            f.write(f"listeners.tcp.1 = 127.0.0.1:{self.port}\nlisteners.ssl.1 = 127.0.0.1:{self.tls_port}\nssl_options.cacertfile = {self.home}/ca.pem\nssl_options.certfile = {self.home}/c.pem\nssl_options.keyfile = {self.home}/c.key\nloopback_users = none\n")
        if self.user:
            for d in [self.home, *glob.glob(self.home + "/*")]:
                os.chown(d, self.user["user"], self.user["group"])
        self.log = os.path.join(home, "rabbit.log")
        env = {"PATH": os.environ["PATH"], "HOME": self.home, "RABBITMQ_NODENAME": f"t{self.port}@localhost", "RABBITMQ_MNESIA_BASE": self.home + "/data", "RABBITMQ_LOG_BASE": self.home + "/logs", "RABBITMQ_CONFIG_FILE": self.home + "/rabbitmq.conf",
               "RABBITMQ_DIST_PORT": str(free_port()), "RABBITMQ_ENABLED_PLUGINS_FILE": self.home + "/plugins", "RABBITMQ_PID_FILE": self.home + "/pid", "ERL_EPMD_PORT": str(free_port())}
        # (Debian's own script changes the user, which takes root)
        exe = max(glob.glob("/usr/lib/rabbitmq/lib/*/sbin/rabbitmq-server")) if glob.glob("/usr/lib/rabbitmq/lib/*/sbin/rabbitmq-server") else "rabbitmq-server"
        self.process = subprocess.Popen([exe], env=env, stdout=open(self.log, "ab"), stderr=subprocess.STDOUT, cwd="/", start_new_session=True, **self.user)
        wait_port(self.port, self.process, self.log, 90)
        wait_port(self.tls_port, self.process, self.log)

    def channel(self):
        import pika
        return pika.BlockingConnection(pika.ConnectionParameters("127.0.0.1", self.port)).channel()

    def end(self):
        with contextlib.suppress(ProcessLookupError):
            os.killpg(self.process.pid, signal.SIGKILL)
        self.process.wait()


class Kafka:
    """`brokers` of them. Each has a port without a sign-in, one with SASL and one with SASL and TLS."""

    def __init__(self, home, exe, brokers=1, advertised="127.0.0.1"):
        self.exe, self.home = exe, os.path.join(home, "kafka")
        os.mkdir(self.home)
        self.ca, cert, key = certificate(home)
        self.old = os.path.isdir(f"{exe}/config/kraft") and not glob.glob(f"{exe}/libs/kafka-clients-[34]*")
        pem = os.path.join(self.home, "all.p12")
        subprocess.run(["openssl", "pkcs12", "-export", "-in", cert, "-inkey", key, "-out", pem, "-passout", "pass:secret"], check=True, capture_output=True)
        self.env = {**os.environ, "KAFKA_HEAP_OPTS": "-Xmx384m -Xms128m", "JAVA_TOOL_OPTIONS": ""}
        self.ports = [[free_port() for _ in range(4)] for _ in range(brokers)]
        voters = ",".join(f"{i + 1}@127.0.0.1:{p[3]}" for i, p in enumerate(self.ports))
        users = 'org.apache.kafka.common.security.plain.PlainLoginModule required user_app="p w";'
        self.files, self.processes = [], []
        for i, p in enumerate(self.ports):
            names = ["PLAINTEXT", "SASL_PLAINTEXT", "SASL_SSL"]
            lines = {"process.roles": "broker,controller", "node.id": i + 1, "controller.quorum.voters": voters, "controller.listener.names": "CONTROLLER", "inter.broker.listener.name": "PLAINTEXT",
                     "listeners": ",".join([f"{n}://127.0.0.1:{q}" for n, q in zip(names, p)] + [f"CONTROLLER://127.0.0.1:{p[3]}"]),
                     "advertised.listeners": ",".join(f"{n}://{'localhost' if n == 'SASL_SSL' else advertised}:{q}" for n, q in zip(names, p)),
                     "listener.security.protocol.map": "CONTROLLER:PLAINTEXT,PLAINTEXT:PLAINTEXT,SASL_PLAINTEXT:SASL_PLAINTEXT,SASL_SSL:SASL_SSL", "log.dirs": f"{self.home}/{i}", "num.partitions": 3,
                     "offsets.topic.replication.factor": 1, "transaction.state.log.replication.factor": 1, "transaction.state.log.min.isr": 1, "group.initial.rebalance.delay.ms": 0,
                     "sasl.enabled.mechanisms": "PLAIN,SCRAM-SHA-256,SCRAM-SHA-512", "ssl.keystore.location": pem, "ssl.keystore.password": "secret", "ssl.key.password": "secret", "ssl.keystore.type": "PKCS12", "default.replication.factor": brokers,
                     **{f"listener.name.{n.lower()}.plain.sasl.jaas.config": users for n in names[1:]},
                     **{f"listener.name.{n.lower()}.scram-sha-{b}.sasl.jaas.config": "org.apache.kafka.common.security.scram.ScramLoginModule required;" for n in names[1:] for b in (256, 512)}}
            self.files.append(f"{self.home}/{i}.properties")
            with open(self.files[-1], "w") as f:
                f.writelines(f"{k}={v}\n" for k, v in lines.items())
            more = [] if self.old else ["--add-scram", "SCRAM-SHA-256=[name=app,password=p w]", "--add-scram", "SCRAM-SHA-512=[name=app,password=p w]"]
            subprocess.run([f"{exe}/bin/kafka-storage.sh", "format", "-t", "MkU3OEVBNTcwNTJENDM2Qg", "-c", self.files[-1], *more], env={**self.env, "LOG_DIR": f"{self.home}/logs"}, check=True, capture_output=True)
        self.log = f"{home}/kafka.log"
        for i in range(brokers):
            self.processes.append(self.start(i))
        for i, p in enumerate(self.ports):
            wait_port(p[0], self.processes[i], self.log, 90)

    def start(self, i):
        return subprocess.Popen([f"{self.exe}/bin/kafka-server-start.sh", self.files[i]], env={**self.env, "LOG_DIR": f"{self.home}/logs{i}"}, stdout=open(self.log, "ab"), stderr=subprocess.STDOUT)

    def hosts(self, kind=0):
        return ",".join(f"{'localhost' if kind == 2 else '127.0.0.1'}:{p[kind]}" for p in self.ports)

    def topic(self, name, parts=3, copies=1, **config):
        from kafka.admin import KafkaAdminClient, NewTopic
        end = time.time() + 40
        while True:
            try:
                a = KafkaAdminClient(bootstrap_servers=self.hosts().split(","))
                a.create_topics([NewTopic(name, parts, copies, topic_configs=config)])
                return a.close()
            except Exception:
                if time.time() > end:
                    raise
                time.sleep(0.5)

    def messages(self, topic, n, most=30):
        """At least so many, by part of the topic."""
        from kafka import KafkaConsumer
        c = KafkaConsumer(topic, bootstrap_servers=self.hosts().split(","), auto_offset_reset="earliest", group_id=None)
        got, end, late = [], time.time() + most, None
        while time.time() < min(end, late or end):
            for all in c.poll(200).values():
                got += all
            if len(got) >= n and not late:
                late = time.time() + 0.7
        c.close()
        assert len(got) >= n, f"{len(got)} of {n} messages in {topic}"
        return got

    def end(self):
        for p in self.processes:
            p.kill()
            p.wait()


@contextlib.contextmanager
def running(kind, *args, **more):
    with folder() as home:
        p = kind(home, *args, **more)
        try:
            yield p
        finally:
            p.end()


# ---- the parts ----

def settings():
    with Server(*OPEN) as s:
        db, s3 = s.db, s.s3
        for b in ["docs", "other"]:
            s3.create_bucket(Bucket=b)
        good = {"name": "main", "kind": "redis", "host": "127.0.0.1:1", "key": "files"}
        new = lambda **more: target(db, "create", target={k: v for k, v in {**good, **more}.items() if v is not None})
        for bad, word in [({"name": "a b"}, "1 to 64"), ({"name": ""}, "1 to 64"), ({"name": None}, "missing"), ({"kind": "mysql"}, "can't send events to mysql"), ({"kind": "x"}, "has to be one of"), ({"key": None}, "needs \"key\""), ({"topic": "x"}, "has no place"),
                          ({"host": "a,b"}, "one machine"), ({"host": "http://a"}, "looks like"), ({"host": "a:0"}, "looks like"), ({"host": "10.0.0.1"}, "--fileEventsTo"), ({"tls": "yes"}, "has no place"), ({"port": 5}, "has no place"), ({"format": "x"}, "list, stream, hash")]:
            fails(lambda: new(**bad), 2, word)
        fails(lambda: target(db, "make"), 2, "has to be one of")
        fails(lambda: target(db, "create", name="x"), 2, "has no place")
        assert new(password="hush7", user="app")["arn"] == "arn:kalkidb:sqs::main:redis"
        fails(new, 2, "already")
        a = about(db, "main")
        assert a == {**good, "user": "app", "format": "list", "database": "0", "tls": False, "on": True, "hasPassword": True, "arn": "arn:kalkidb:sqs::main:redis", "buckets": [], "waiting": 0}, a
        # nobody sees a password, wherever they look
        db.admin.command("profile", 2)
        target(db, "update", target={"name": "main", "password": "hush8"})
        users = db["$external"].command("usersInfo", 1)["users"]
        seen = str(users) + str(list(db.admin["system.users"].find())) + str(list(db.admin["system.profile"].find())) + str(db.admin.command("manageS3Keys", "list")) + open(s.log.name).read()
        assert "s3.targets" in seen and not any(w in seen for w in ["hush", b"hush".hex(), "'secret'"]) and "s3.targets" not in str(db.admin.command("manageS3Keys", "list"))
        # it goes to no other server
        target(db, "update", target={"name": "main", "key": "k2"})
        assert about(db, "main")["hasPassword"]
        target(db, "update", target={"name": "main", "host": "127.0.0.1:2"})
        assert not about(db, "main")["hasPassword"] and about(db, "main")["key"] == "k2"
        fails(lambda: target(db, "update", target={"name": "main", "kind": "kafka"}), 2, "stays")
        fails(lambda: target(db, "renew", name="main"), 2, "Only a webhook")
        fails(lambda: target(db, "delete", name="none"), 4)
        # who may
        db.app.command("createUser", "app", pwd="p", roles=["readWrite", {"role": "read", "db": "kalkidb_files"}])
        app = pymongo.MongoClient("127.0.0.1", s.port, username="app", password="p", authSource="app")
        assert len(target(app, "list")["targets"]) == 1
        for what, more in [("create", {"target": good}), ("update", {"target": good}), ("delete", {"name": "main"}), ("test", {"name": "main"})]:
            fails(lambda: target(app, what, **more), 13)
        # S3's own setting, there and back
        make(db, "log", "kafka", host="127.0.0.1:1,localhost:2", topic="t")
        mine = [rule("main", "redis", id="one", prefix="in & out/ü ", suffix=".png"), rule("log", "kafka", ["s3:ObjectCreated:Put", "s3:ObjectRemoved:DeleteMarkerCreated"], id="two", arn="arn:minio:sqs:us-east-1:{}:{}")]
        send(s, "docs", *mine)
        get = lambda c=s3, b="docs": {k: v for k, v in c.get_bucket_notification_configuration(Bucket=b).items() if k != "ResponseMetadata"}
        low = lambda c: json.loads(json.dumps(c).replace('"Prefix"', '"prefix"').replace('"Suffix"', '"suffix"'))
        assert low(get()) == {"QueueConfigurations": mine}, get()
        listed = manage(db, "list", bucket="docs")["addresses"]
        assert [(r["id"], r["target"], r["events"]) for r in listed] == [("one", "main", [CREATED, REMOVED]), ("two", "log", mine[1]["Events"])], listed
        assert about(db, "main")["buckets"] == ["docs"]
        fails(lambda: target(db, "delete", name="main"), 2, "still used by the bucket docs")
        put = lambda *r: send(s, "docs", *r)
        refused(lambda: put(rule("none", "redis")), "InvalidArgument", "no target")
        refused(lambda: put(rule("main", "kafka")), "InvalidArgument", "another kind")
        refused(lambda: put(rule("main", "redis", arn="{}{}")), "InvalidArgument", "names no target")
        refused(lambda: put(rule("main", "redis", ["s3:ObjectRestore:*"])), "InvalidArgument", "can't be told")
        refused(lambda: put(rule("main", "redis", id="a"), rule("main", "redis", ["s3:ObjectCreated:Put"], id="b", prefix="x")), "InvalidArgument", "overlap")
        refused(lambda: put(rule("main", "redis", id="a"), rule("log", "kafka", id="a")), "InvalidArgument", "Two rules")
        refused(lambda: put(rule("q", "", arn="arn:aws:sqs:us-east-1:1:{}{}")), "NotImplemented", "manageFileTargets")
        assert low(get()) == {"QueueConfigurations": mine}, "a refused setting changed something"
        # a key that may only read doesn't see where it goes, but may ask
        reader = s.client(*s.new_key([{"bucket": None, "level": "write"}]))
        refused(lambda: get(reader), "AccessDenied")
        assert get(reader, "other") == {}
        refused(lambda: reader.put_bucket_notification_configuration(Bucket="docs", NotificationConfiguration={}), "AccessDenied")
        # by command, beside a web address, which no program with S3's setting takes away
        p = Program()
        old = manage(db, "create", bucket="docs", url=p.url)["id"]
        fails(lambda: manage(db, "create", bucket="docs", url=p.url, target="main"), 2, "not to both")
        fails(lambda: manage(db, "create", bucket="docs", target="none"), 4)
        fails(lambda: manage(db, "create", bucket="none", target="main"), 26)
        i = manage(db, "create", bucket="other", target="main", events=["stored"])["id"]
        assert get(b="other")["QueueConfigurations"] == [rule("main", "redis", [CREATED], id=i)], get(b="other")
        manage(db, "update", bucket="other", id=i, events=["s3:ObjectRemoved:Delete"], prefix="p")
        assert get(b="other")["QueueConfigurations"][0]["Events"] == ["s3:ObjectRemoved:Delete"]
        for what, more in [("update", {"on": False}), ("renew", {}), ("test", {})]:
            fails(lambda: manage(db, what, bucket="other", id=i, **more), 2, "names a target")
        send(s, "docs")
        assert get() == {} and [a["id"] for a in manage(db, "list", bucket="docs")["addresses"]] == [old]
        manage(db, "delete", bucket="other", id=i)
        assert "sends" not in db.kalkidb_files.buckets.find_one({"_id": "other"})
        target(db, "delete", name="log")
        s.stop()
        s.start()
        assert [t["name"] for t in target(s.db, "list")["targets"]] == ["main"]
        p.end()


def names():
    """What each event is called, and that a rule gets only what it names: to a web address, which is told as those of a bucket are."""
    with Server(*OPEN) as s:
        s3, db = s.s3, s.db
        s3.create_bucket(Bucket="docs")
        all = {}
        for name, events in {"all": [CREATED, REMOVED], "copy": ["s3:ObjectCreated:Copy"], "post": ["s3:ObjectCreated:Post", "s3:ObjectCreated:CompleteMultipartUpload"], "mark": ["s3:ObjectRemoved:DeleteMarkerCreated"], "gone": ["s3:ObjectRemoved:Delete"]}.items():
            p = all[name] = Program()
            p.events, p.secret = events, make(db, name, "webhook", url=p.url)["secret"]
        send(s, "docs", *[rule(n, "webhook", p.events, id="rule " + n) for n, p in all.items()])
        own = Program()
        own.secret = manage(db, "create", bucket="docs", url=own.url)["secret"]
        s3.put_object(Bucket="docs", Key="put", Body=b"1")
        s3.copy_object(Bucket="docs", Key="copy", CopySource="docs/put")
        form = s3.generate_presigned_post("docs", "post")
        edge = "----x"
        body = "".join(f'--{edge}\r\nContent-Disposition: form-data; name="{k}"\r\n\r\n{v}\r\n' for k, v in form["fields"].items()) + f'--{edge}\r\nContent-Disposition: form-data; name="file"; filename="f"\r\n\r\n1\r\n--{edge}--\r\n'
        urllib.request.urlopen(urllib.request.Request(form["url"], body.encode(), {"Content-Type": f"multipart/form-data; boundary={edge}"})).read()
        up = s3.create_multipart_upload(Bucket="docs", Key="parts")["UploadId"]
        part = s3.upload_part(Bucket="docs", Key="parts", UploadId=up, PartNumber=1, Body=b"1")["ETag"]
        s3.complete_multipart_upload(Bucket="docs", Key="parts", UploadId=up, MultipartUpload={"Parts": [{"PartNumber": 1, "ETag": part}]})
        s3.put_object(Bucket="docs", Key="put", Body=b"2")
        s3.delete_object(Bucket="docs", Key="put")
        s3.put_bucket_versioning(Bucket="docs", VersioningConfiguration={"Status": "Enabled"})
        v = s3.put_object(Bucket="docs", Key="v", Body=b"1")["VersionId"]
        s3.delete_object(Bucket="docs", Key="v")
        s3.delete_object(Bucket="docs", Key="v", VersionId=v)
        want = [("Created:Put", "put"), ("Created:Copy", "copy"), ("Created:Post", "post"), ("Created:CompleteMultipartUpload", "parts"), ("Created:Put", "put"), ("Removed:Delete", "put"), ("Created:Put", "v"), ("Removed:DeleteMarkerCreated", "v"), ("Removed:Delete", "v")]
        short = lambda p: [(e.what[6:], e.key) for e in p.got]
        until("all messages", lambda: len(all["all"].got) >= 9 and len(own.got) >= 9 and all["gone"].got[1:])
        time.sleep(0.5)
        assert short(all["all"]) == want, short(all["all"])
        for name, i in {"copy": [1], "post": [2, 3], "mark": [7], "gone": [5, 8]}.items():
            assert short(all[name]) == [want[j] for j in i], (name, short(all[name]))
        assert short(own) == [("Created:Put", k) if w in ("Created:Copy", "Created:Post") else (w, k) for w, k in want], "what web addresses of a bucket are told has changed"
        assert all["all"].got[0].r["s3"]["configurationId"] == "rule all" and not any(p.wrong for p in all.values())
        old = all["all"].secret
        all["all"].secret = target(db, "renew", name="all")["secret"]
        tests_well(db, "all")
        assert old != all["all"].secret and not all["all"].wrong and json.loads(all["all"].raw[-1][2])["Event"] == "s3:TestEvent"
        [p.end() for p in [*all.values(), own]]


def redis():
    import redis
    with folder() as home, Server(*OPEN) as s:
        r = Redis(home, "--requirepass", "p w", "--databases", "4")
        c = lambda db=0: redis.Redis(port=r.port, password="p w", db=db)
        c().acl_setuser("app", enabled=True, passwords=["+pü"], keys=["files*"], commands=["+@all"])
        s.s3.create_bucket(Bucket="docs")
        at = {"host": f"127.0.0.1:{r.port}", "password": "p w"}
        for f in ["list", "stream", "hash"]:
            make(s.db, f, "redis", key="files:" + f, format=f, database="2", **at)
            tests_well(s.db, f)
        make(s.db, "acl", "redis", host=at["host"], user="app", password="pü", key="files:acl")
        make(s.db, "none", "redis", host=at["host"], key="k")
        make(s.db, "wrong", "redis", host=at["host"], password="x", key="k")
        fails_test(s.db, "none", "NOAUTH")
        fails_test(s.db, "wrong", "WRONGPASS")
        tests_well(s.db, "acl")
        target(s.db, "update", target={"name": "acl", "key": "others"})
        fails_test(s.db, "acl", "NOPERM")
        d = c(2)
        assert json.loads(d.lpop("files:list"))["Event"] == "s3:TestEvent" and d.xlen("files:stream") == 1 and not d.exists("files:hash")
        d.delete("files:stream")
        send(s, "docs", *[rule(f, "redis") for f in ["list", "stream", "hash"]])
        want = some_files(s)
        [sent(s.db, f) for f in ["list", "stream", "hash"]]
        assert [said(m) for m in d.lrange("files:list", 0, -1)] == want, d.lrange("files:list", 0, -1)
        assert [said(m[b"event"]) for _, m in d.xrange("files:stream")] == want
        kept = {k.decode(): said(v) for k, v in d.hgetall("files:hash").items()}
        assert kept == {"docs/a b+ü\"'.png": want[0], "docs/copy": want[3]}, kept
        # a key of another kind, and then it is right again
        d.rename("files:list", "files:old")
        d.set("files:list", "x")
        s.s3.put_object(Bucket="docs", Key="later", Body=b"3")
        until("a failure", lambda: "WRONGTYPE" in about(s.db, "list").get("failing", {}).get("why", ""))
        fails_test(s.db, "list", "WRONGTYPE")
        d.delete("files:list")
        sent(s.db, "list")
        assert [said(m)[1] for m in d.lrange("files:list", 0, -1)] == ["later"] and "failing" not in about(s.db, "list")
        # Redis is away: uploads go on, what they were comes later and in order, and a pause keeps it, too
        r.end()
        start = time.time()
        for n in range(60):
            s.s3.put_object(Bucket="docs", Key=f"{n % 3}", Body=str(n).encode())
        assert time.time() - start < 10, "uploads wait for Redis"
        until("a failure", lambda: "can't be reached" in about(s.db, "list").get("failing", {}).get("why", ""))
        target(s.db, "update", target={"name": "list", "on": False})
        r = Redis(home, "--requirepass", "p w", "--databases", "4", port=r.port)
        sent(s.db, "stream")
        assert about(s.db, "list")["waiting"] == 60
        target(s.db, "update", target={"name": "list", "on": True})
        sent(s.db, "list")
        assert [said(m)[2] for m in c(2).lrange("files:list", 1, -1)] == [md5(str(n).encode()) for n in range(60)]
        r.end()


def redis_tls():
    import redis
    with folder() as home:
        ca, cert, key = certificate(home)
        r = Redis(home, "--tls-port", str(tls := free_port()), "--tls-cert-file", cert, "--tls-key-file", key, "--tls-ca-cert-file", ca, "--tls-auth-clients", "no", "--requirepass", "x")
        with Server(*OPEN, env={"SSL_CERT_FILE": ca}) as s:
            make(s.db, "good", "redis", host=f"localhost:{tls}", tls=True, key="k", password="x")
            make(s.db, "name", "redis", host=f"127.0.0.1:{tls}", tls=True, key="k", password="x")
            make(s.db, "plain", "redis", host=f"localhost:{r.port}", tls=True, key="k", password="x")
            tests_well(s.db, "good")
            fails_test(s.db, "name", "certificate")
            assert not target(s.db, "test", name="plain")["told"]
            assert redis.Redis(port=r.port, password="x").llen("k") == 1
        r.end()


def postgres():
    with running(Postgres) as pg, Server(*OPEN, env={"SSL_CERT_FILE": pg.ca}) as s:
        s.s3.create_bucket(Bucket="docs")
        at = {"host": f"127.0.0.1:{pg.port}", "database": "postgres"}
        make(s.db, "log", "postgresql", table="audit.File_events", user="scram", password="pä$ß", **at)
        make(s.db, "mirror", "postgresql", table="files", user="old", password="pw", format="mirror", **at)
        make(s.db, "plain", "postgresql", table="files2", user="plain", password="pw", **at)
        make(s.db, "tls", "postgresql", table="files3", user="tls", password="pw", tls=True, host=f"localhost:{pg.port}", database="postgres")
        make(s.db, "trust", "postgresql", table="files4", user="postgres", **at)
        for n in ["log", "mirror", "plain", "tls", "trust"]:
            tests_well(s.db, n)
        assert pg.sql('SELECT count(*) FROM audit."File_events"') == [(0,)] and pg.sql("SELECT count(*) FROM files") == [(0,)], "a test left something behind"
        for n, change, word in [("wrong", {"password": "x"}, "authentication failed"), ("base", {"database": "none"}, "does not exist"), ("schema", {"table": "none.x"}, "none"), ("open", {"user": "tls", "password": "pw"}, "reject")]:
            make(s.db, n, "postgresql", **{**at, "table": "t", "user": "scram", "password": "pä$ß", **change})
            fails_test(s.db, n, word)
        send(s, "docs", rule("log", "postgresql"), rule("mirror", "postgresql"), rule("tls", "postgresql", prefix="a"))
        want = some_files(s)
        [sent(s.db, n) for n in ["log", "mirror", "tls"]]
        rows = pg.sql('SELECT key, event_data::text, event_time > now() - interval \'1 minute\' FROM audit."File_events" ORDER BY sequencer')
        assert [said(r[1]) for r in rows] == want and all(r[2] for r in rows) and rows[1][0] == "docs/x", rows
        there = lambda: {k: said(v)[2] for k, v in pg.sql("SELECT key, value::text FROM files")}
        assert there() == {"docs/a b+ü\"'.png": md5(b"hello"), "docs/copy": md5(b"2")}, there()
        assert pg.sql("SELECT key FROM files3") == [("docs/a b+ü\"'.png",)]
        # an old version goes, and the file stays; the newest goes, and the one before it is there again
        s.s3.put_bucket_versioning(Bucket="docs", VersioningConfiguration={"Status": "Enabled"})
        one, two = (s.s3.put_object(Bucket="docs", Key="v", Body=b)["VersionId"] for b in [b"1", b"2"])
        three = s.s3.put_object(Bucket="docs", Key="v", Body=b"3")["VersionId"]
        s.s3.delete_object(Bucket="docs", Key="v", VersionId=one)
        sent(s.db, "mirror")
        assert there()["docs/v"] == md5(b"3")
        s.s3.delete_object(Bucket="docs", Key="v", VersionId=three)
        sent(s.db, "mirror")
        assert there()["docs/v"] == md5(b"2")
        s.s3.delete_object(Bucket="docs", Key="v")
        sent(s.db, "mirror")
        assert "docs/v" not in there()
        # one message that the table doesn't take holds up only its own file
        pg.sql("ALTER TABLE files ADD CHECK (key <> 'docs/bad')")
        for k in ["bad", "good1", "bad", "good2"]:
            s.s3.put_object(Bucket="docs", Key=k, Body=b"5")
        until("the others", lambda: {"docs/good1", "docs/good2"} <= set(there()))
        until("a failure", lambda: "check constraint" in about(s.db, "mirror").get("failing", {}).get("why", ""))
        assert about(s.db, "mirror")["waiting"] == 2
        pg.sql("ALTER TABLE files DROP CONSTRAINT files_key_check")
        target(s.db, "update", target={"name": "mirror", "on": True})
        sent(s.db, "mirror")
        assert "docs/bad" in there()


def kills():
    """This server and PostgreSQL are killed while files change: the mirror is what is there, and the log has each change once and in order."""
    with running(Postgres) as pg, Server(*OPEN) as s:
        s.s3.create_bucket(Bucket="docs")
        at = {"host": f"127.0.0.1:{pg.port}", "database": "postgres", "user": "postgres"}
        make(s.db, "log", "postgresql", table="log", **at)
        make(s.db, "mirror", "postgresql", table="mirror", format="mirror", **at)
        send(s, "docs", rule("log", "postgresql"), rule("mirror", "postgresql"))
        load = Load(lambda: s.s3)
        for n in range(6):
            time.sleep(random.uniform(0.5, 1.5))
            if n % 2:
                pg.process.send_signal(signal.SIGQUIT)
                pg.process.wait()
                pg.start()
            else:
                s.stop(kill=True)
                s.start()
        load.end()
        [sent(s.db, n) for n in ["log", "mirror"]]
        there = {k.split("/", 1)[1]: said(v)[2] for k, v in pg.sql("SELECT key, value::text FROM mirror")}
        assert there == files_of(s.s3), "the mirror is not what is there"
        told = {}
        for k, v in pg.sql("SELECT key, event_data::text FROM log ORDER BY key, sequencer"):
            told.setdefault(k.split("/", 1)[1], []).append(said(v)[2])
        for key, all in load.history.items():
            at = 0
            for sum in all:
                assert sum in told.get(key, [])[at:], f"{key}: {all} was done, and told was {told.get(key)}"
                at = told[key].index(sum, at) + 1
        n = sum_of = len([1 for h in load.history.values() for _ in h])
        assert n > 100, n
        return f"{sum_of} changes under 6 kills in PostgreSQL"


def rabbit():
    import pika
    with running(Rabbit) as r, Server(*OPEN, env={"SSL_CERT_FILE": r.ca}) as s:
        s.s3.create_bucket(Bucket="docs")
        c = r.channel()
        c.queue_declare("files", durable=True)
        c.exchange_declare("events", "topic")
        at = {"host": f"127.0.0.1:{r.port}", "password": "guest"}
        make(s.db, "queue", "amqp", routingKey="files", **at)
        make(s.db, "exchange", "amqp", exchange="events", routingKey="files.changed", **at)
        make(s.db, "tls", "amqp", routingKey="files", host=f"localhost:{r.tls_port}", tls=True, password="guest")
        tests_well(s.db, "queue")
        tests_well(s.db, "tls")
        fails_test(s.db, "exchange", "No queue is bound")
        q = c.queue_declare("", exclusive=True).method.queue
        c.queue_bind(q, "events", "files.#")
        tests_well(s.db, "exchange")
        for n, change, word in [("none", {"routingKey": "none"}, "no queue none"), ("wrong", {"password": "x"}, "ACCESS_REFUSED"), ("vhost", {"vhost": "x"}, "vhost"), ("nowhere", {"exchange": "none"}, "no exchange")]:
            make(s.db, n, "amqp", **{**at, "routingKey": "files", **change})
            fails_test(s.db, n, word)
        c.queue_purge("files"), c.queue_purge(q)
        send(s, "docs", rule("queue", "amqp"), rule("exchange", "amqp", [REMOVED]))
        want = some_files(s)
        sent(s.db, "queue"), sent(s.db, "exchange")

        def get(q):
            got = []
            while (m := c.basic_get(q, auto_ack=True))[0]:
                assert m[1].content_type == "application/json" and m[1].delivery_mode == 2 and abs(m[1].timestamp - time.time()) < 60 and m[1].message_id == json.loads(m[2])["Records"][0]["s3"]["object"]["sequencer"]
                got.append(said(m[2]))
            return got
        assert get("files") == want
        assert get(q) == want[-1:]
        # a full queue: nothing is lost, and nothing out of order
        c.queue_declare("small", arguments={"x-max-length": 5, "x-overflow": "reject-publish"})
        make(s.db, "small", "amqp", routingKey="small", **at)
        send(s, "docs", rule("small", "amqp"))
        for n in range(30):
            s.s3.put_object(Bucket="docs", Key="n", Body=str(n).encode())
        until("a failure", lambda: "full" in about(s.db, "small").get("failing", {}).get("why", ""))
        got = []

        def drain():
            got.extend(get("small"))
            return len(got) >= 30
        until("the rest", drain, 60)
        sums = [g[2] for g in got]
        assert set(sums) == {md5(str(n).encode()) for n in range(30)} and sums[-1] == md5(b"29"), sums


def kafkas():
    all = [k for k in os.environ.get("KAFKA", "").split(":") if k]
    if not all or not shutil.which("java"):
        raise Missing("Kafka")
    return all


def kafka():
    from kafka.partitioner.default import murmur2
    for exe in kafkas():
        with running(Kafka, exe) as k, Server(*OPEN, env={"SSL_CERT_FILE": k.ca}) as s:
            s.s3.create_bucket(Bucket="docs")
            k.topic("files", 6)
            make(s.db, "open", "kafka", host="127.0.0.1:1," + k.hosts(), topic="files")
            tests_well(s.db, "open")
            sign = {"user": "app", "password": "p w"}
            make(s.db, "plain", "kafka", host=k.hosts(1), topic="signed", **sign)
            make(s.db, "wrong", "kafka", host=k.hosts(1), topic="signed", user="app", password="x")
            make(s.db, "tls", "kafka", host=k.hosts(2), topic="signed", tls=True, **sign)
            make(s.db, "nobody", "kafka", host=k.hosts(1), topic="signed")
            until("a topic that Kafka makes by itself", lambda: target(s.db, "test", name="plain")["told"])
            tests_well(s.db, "tls")
            fails_test(s.db, "wrong", "doesn't let the user in")
            assert not target(s.db, "test", name="nobody")["told"]
            if not k.old:
                for b in ["256", "512"]:
                    make(s.db, "scram" + b, "kafka", host=k.hosts(1), topic="signed", mechanism="SCRAM-SHA-" + b, **sign)
                    make(s.db, "bad" + b, "kafka", host=k.hosts(2), topic="signed", tls=True, mechanism="SCRAM-SHA-" + b, user="app", password="x")
                    tests_well(s.db, "scram" + b)
                    fails_test(s.db, "bad" + b, "doesn't let the user in")
            send(s, "docs", rule("open", "kafka"))
            want = some_files(s)
            for n in range(300):
                s.s3.put_object(Bucket="docs", Key=f"n{n % 40}", Body=str(n).encode())
            sent(s.db, "open")
            got = [m for m in k.messages("files", 306) if b"TestEvent" not in m.value]
            assert len(got) == 305, len(got)
            by = {}
            for m in sorted(got, key=lambda m: m.offset):
                what = said(m.value)
                assert m.key.decode() == "docs/" + what[1] and m.partition == (murmur2(m.key) & 0x7fffffff) % 6 and abs(m.timestamp / 1000 - time.time()) < 120, m
                by.setdefault(what[1], []).append(what)
            assert len({m.partition for m in got}) == 6 and by["x"] == [w for w in want if w[1] == "x"]
            assert all([w[2] for w in by[f"n{i}"]] == [md5(str(n).encode()) for n in range(i, 300, 40)] for i in range(40)), "messages of a file are out of order"
            # a message that is too large for the topic holds up only its own file
            k.topic("tiny", 1, **{"max.message.bytes": "1100"})
            make(s.db, "tiny", "kafka", host=k.hosts(), topic="tiny")
            send(s, "docs", rule("tiny", "kafka"))
            s.s3.put_object(Bucket="docs", Key="l" * 900, Body=b"")
            s.s3.put_object(Bucket="docs", Key="short", Body=b"")
            until("the refusal", lambda: "too large" in about(s.db, "tiny").get("failing", {}).get("why", ""))
            until("only the large one waits", lambda: about(s.db, "tiny")["waiting"] == 1)
            assert [said(m.value)[1] for m in k.messages("tiny", 1)] == ["short"]


def kafka_brokers():
    """Three brokers, of which each leads some parts of the topic. One is killed under load: nothing is lost."""
    with running(Kafka, kafkas()[0], brokers=3) as k, Server(*OPEN) as s:
        s.s3.create_bucket(Bucket="docs")
        k.topic("files", 6, 3, **{"min.insync.replicas": "2"})
        make(s.db, "all", "kafka", host=k.hosts(), topic="files")
        until("a good test", lambda: target(s.db, "test", name="all")["told"])
        send(s, "docs", rule("all", "kafka"))
        load = Load(lambda: s.s3)
        time.sleep(3)
        k.processes[1].kill()
        k.processes[1].wait()
        time.sleep(6)
        k.processes[1] = k.start(1)
        time.sleep(4)
        load.end()
        sent(s.db, "all")
        k.ports = [p for i, p in enumerate(k.ports) if i != 1]
        n = sum(map(len, load.history.values()))
        by = {}
        for m in sorted(k.messages("files", n), key=lambda m: m.offset):
            if b"TestEvent" not in m.value:
                by.setdefault(said(m.value)[1], []).append(said(m.value)[2])
        now = files_of(s.s3)
        for key, all in load.history.items():
            assert set(all) <= set(by.get(key, [])) and by[key][-1] == now.get(key), f"{key}: {all} was done, and told was {by.get(key)}"
        return f"{n} changes while one of three brokers was killed"


def private():
    """A target is no way into the network: neither its own name, nor one that a Kafka broker names."""
    with Server() as s:
        fails(lambda: make(s.db, "a", "redis", host="127.0.0.1", key="k"), 2, "--fileEventsTo")
        fails(lambda: make(s.db, "a", "webhook", url="http://localhost/"), 2, "--fileEventsTo")
        fails(lambda: make(s.db, "a", "kafka", host="example.com,[::1]:9092", topic="t"), 2, "--fileEventsTo")
        for i, (kind, more) in enumerate([("redis", {"key": "k"}), ("postgresql", {"database": "d", "table": "t", "user": "u"}), ("amqp", {"routingKey": "q"}), ("kafka", {"topic": "t"})]):
            make(s.db, f"t{i}", kind, host="127.1:9", **more)
            r = target(s.db, "test", name=f"t{i}")
            assert not r["told"] and ("private network" in r["why"] or "resolved" in r["why"]), r
    # a stand-in for a broker, which sends the server to another address
    import struct, threading
    text = lambda t: struct.pack(">h", len(t)) + t
    door = socket.create_server(("127.0.0.1", 0))

    def serve():
        while True:
            try:
                c, _ = door.accept()
            except OSError:
                return
            with c, contextlib.suppress(Exception):
                while True:
                    n = struct.unpack(">i", c.recv(4, socket.MSG_WAITALL))[0]
                    b = c.recv(n, socket.MSG_WAITALL)
                    api, _, at = struct.unpack(">hhi", b[:8])
                    a = struct.pack(">hi", 0, 2) + struct.pack(">hhh", 0, 0, 9) + struct.pack(">hhh", 3, 0, 9) if api == 18 else \
                        struct.pack(">ii", 0, 1) + struct.pack(">i", 1) + text(b"10.0.0.1") + struct.pack(">ihh", 80, -1, -1) + struct.pack(">ii", 1, 1) + struct.pack(">h", 0) + text(b"t") + b"\0" + struct.pack(">i", 1) + struct.pack(">hii", 0, 0, 1) + struct.pack(">ii", 1, 1) * 2
                    a = struct.pack(">i", at) + a
                    c.sendall(struct.pack(">i", len(a)) + a)
    threading.Thread(target=serve, daemon=True).start()
    with Server(*OPEN) as s:
        make(s.db, "k", "kafka", host=f"127.0.0.1:{door.getsockname()[1]}", topic="t")
        r = target(s.db, "test", name="k")
        assert not r["told"] and "names 10.0.0.1:80" in r["why"] and "private network" in r["why"], r
        # others that speak nonsense, or nothing
        for kind, more in [("redis", {"key": "k", "password": "x"}), ("postgresql", {"database": "d", "table": "t", "user": "u"}), ("amqp", {"routingKey": "q"})]:
            make(s.db, kind, kind, host=f"127.0.0.1:{s.s3_port}", **more)
            r = target(s.db, "test", name=kind)
            assert not r["told"] and r["why"], r
    door.close()


def limits():
    """A target that is away for long doesn't fill the disk, and is told again when it is back."""
    with Server(*OPEN, env=HURRY) as s:
        s.s3.create_bucket(Bucket="docs")
        p = Program()
        port = p.port
        make(s.db, "away", "webhook", url=p.url)
        p.end()
        send(s, "docs", rule("away", "webhook"))
        with ThreadPoolExecutor(8) as pool:
            list(pool.map(lambda n: s.s3.put_object(Bucket="docs", Key=f"{n}", Body=b""), range(500)))
        until("fewer messages", lambda: s.db.kalkidb_files.tells.count_documents({}) <= 315)
        until("all of them too old", lambda: s.db.kalkidb_files.tells.count_documents({}) == 0, 60)
        log = open(s.log.name).read()
        assert "oldest are dropped" in log and "the target away (Webhook) was not told of" in log, log[-2000:]
        q = Program(port=port)
        s.s3.put_object(Bucket="docs", Key="new", Body=b"")
        until("news again", lambda: q.of("new"), 40)
        q.end()


PARTS = [settings, names, private, limits, redis, redis_tls, postgres, kills, rabbit, kafka, kafka_brokers]

if __name__ == "__main__":
    wanted = [f for f in PARTS if f.__name__ in sys.argv[1:]] or PARTS
    notes, bad = [], 0
    with ThreadPoolExecutor(4) as pool:
        for f, r in [(f, pool.submit(f)) for f in wanted]:
            try:
                notes.append(r.result() or f.__name__)
                print("ok:", f.__name__, flush=True)
            except (Missing, ImportError) as e:
                notes.append(f"{f.__name__} left out ({e} is not here)")
                print("left out:", f.__name__, e, flush=True)
            except Exception:
                import traceback
                bad += 1
                print("FAILED:", f.__name__, flush=True)
                traceback.print_exc()
    print(", ".join(notes))
    sys.exit(bad > 0)
