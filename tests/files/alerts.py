"""Alerts by email, Slack and webhook, to receivers of the test's own: what gets there, what a restart keeps, who may set them, and a member
that goes down. Run: python3 tests/files/alerts.py [part ...]"""
import base64, hashlib, hmac, http.server, json, os, shutil, socket, socketserver, ssl, subprocess, sys, tempfile, threading, time
from email import message_from_bytes
from email.header import decode_header, make_header
import pymongo
from pymongo.errors import OperationFailure, PyMongoError
import server
from server import MEMBERS, Server, free_port

HURRY = {"KALKIDB_ALERTS_HURRY": "1"}


def until(what, f, most=30):
    end = time.time() + most
    while not (r := f()):
        assert time.time() < end, f"in vain: {what}"
        time.sleep(0.05)
    return r


def fails(f, word):
    try:
        f()
    except OperationFailure as e:
        assert word in str(e), e
        return
    raise AssertionError("it was not refused")


class Web:
    """Takes what webhooks and Slack are sent. `status`: what it answers."""

    def __init__(self):
        self.got, self.status = [], 200
        me = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_POST(self):
                body = self.rfile.read(int(self.headers["Content-Length"]))
                if me.status == 200:
                    me.got.append((self.path, {k.lower(): v for k, v in self.headers.items()}, body))
                self.send_response(me.status)
                self.send_header("Content-Length", "0")
                self.end_headers()

            def log_message(self, *_):
                pass

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_port}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def at(self, path):
        return [(h, json.loads(b), b) for p, h, b in self.got if p == path]


class Mail:
    """A mail server with just enough of SMTP. `tls`: a context, for STARTTLS."""

    def __init__(self, tls=None, user="alerts", password="s3cret"):
        self.got, self.spoken = [], []
        me = self

        class Handler(socketserver.BaseRequestHandler):
            def handle(self):
                s, secure, signed, to, sender = self.request, False, False, [], None
                f = s.makefile("rb")

                def say(t):
                    s.sendall(t.encode() + b"\r\n")

                say("220 here")
                while line := f.readline():
                    text = line.decode().rstrip("\r\n")
                    word = text.split(" ")[0].upper()
                    me.spoken.append((secure, word))
                    if word == "EHLO":
                        say("250-here")
                        if tls and not secure:
                            say("250 STARTTLS")
                        else:
                            say("250 AUTH PLAIN LOGIN")
                    elif word == "STARTTLS":
                        say("220 go on")
                        s = tls.wrap_socket(s, server_side=True)
                        f, secure = s.makefile("rb"), True
                    elif word == "AUTH":
                        signed = base64.b64decode(text.split(" ")[2]).split(b"\0") == [b"", user.encode(), password.encode()]
                        say("235 yes" if signed else "535 wrong password")
                    elif word == "MAIL":
                        sender = text[len("MAIL FROM:<") : -1]
                        say("250 ok")
                    elif word == "RCPT":
                        to.append(text[len("RCPT TO:<") : -1])
                        say("250 ok")
                    elif word == "DATA":
                        say("354 go on")
                        body = b""
                        while (l := f.readline()) != b".\r\n":
                            body += l
                        me.got.append({"from": sender, "to": to, "signed": signed, "secure": secure, "message": message_from_bytes(body)})
                        say("250 taken")
                    elif word == "QUIT":
                        say("221 bye")
                        return
                    else:
                        say("502 no")

        class Threads(socketserver.ThreadingTCPServer):
            daemon_threads = True

        self.server = Threads(("127.0.0.1", 0), Handler)
        self.port = self.server.server_address[1]
        threading.Thread(target=self.server.serve_forever, daemon=True).start()


def certificate(dir):
    cert, key = os.path.join(dir, "cert.pem"), os.path.join(dir, "key.pem")
    subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost,IP:127.0.0.1",
                    "-addext", "basicConstraints=critical,CA:FALSE", "-keyout", key, "-out", cert], check=True, capture_output=True)
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(cert, key)
    return cert, tls


def alerts(s, what, **more):
    return s.db.admin.command("manageAlerts", what, **more)


def only(s, **rules):
    """Only these are looked at."""
    names = ["disk", "backup", "member", "connections", "files", "certificate"]
    alerts(s, "setRules", rules={n: {"on": n in rules, **rules.get(n, {})} for n in names})


def text(m):
    return m.get_payload(decode=True).decode()


def sending():
    """A full disk reaches all three kinds, once, and is said to be over. A restart keeps the settings."""
    home = tempfile.mkdtemp(prefix="kalkidb-alerts-")
    cert, tls = certificate(home)
    web, mail = Web(), Mail(tls)
    data = os.path.join(home, "data")
    os.mkdir(data)
    with Server(dir=data, env={**HURRY, "SSL_CERT_FILE": cert}) as s:
        first = alerts(s, "get")
        assert first["channels"] == [] and first["active"] == [] and first["rules"]["disk"] == {"on": True, "value": 90} and first["repeatHours"] == 24, first
        only(s)
        hook = alerts(s, "setChannel", channel={"kind": "webhook", "url": web.url + "/hook"})
        slack = alerts(s, "setChannel", channel={"kind": "slack", "name": "ops", "url": web.url + "/services/T0/B0/verysecret"})
        post = alerts(s, "setChannel", channel={"kind": "email", "host": "localhost", "port": mail.port, "user": "alerts", "password": "s3cret",
                                                  "from": "db@example.com", "to": ["a@example.com", "b@example.com"]})
        assert len(hook["secret"]) == 64 and "secret" not in slack and "secret" not in post, (hook, slack, post)

        # what is secret is not shown: not here, and not in the list of users
        shown = str(alerts(s, "get")) + str(s.db.admin.command("usersInfo", {"forAllDBs": True})) + str(list(s.db.admin.system.users.find()))
        for secret in ["verysecret", "s3cret", hook["secret"]]:
            assert secret not in shown, secret
        assert alerts(s, "get")["channels"][1]["urlStart"] == web.url + "/…"

        for c in [hook, slack, post]:
            r = alerts(s, "test", id=c["id"])
            assert r["sent"], r
        assert web.at("/hook")[0][1]["state"] == "test" and len(mail.got) == 1
        web.got.clear(), mail.got.clear()

        only(s, disk={"value": 1})
        until("the alerts", lambda: web.at("/hook") and web.at("/services/T0/B0/verysecret") and mail.got)
        time.sleep(1)
        assert len(web.at("/hook")) == 1 and len(mail.got) == 1, "told more than once"
        head, body, raw = web.at("/hook")[0]
        assert body["alert"] == "disk" and body["state"] == "firing" and body["source"] == "KalkiDB" and "full" in body["message"], body
        t, v = (p.split("=")[1] for p in head["x-kalkidb-signature"].split(","))
        assert v == hmac.new(hook["secret"].encode(), t.encode() + b"." + raw, hashlib.sha256).hexdigest()
        assert web.at("/services/T0/B0/verysecret")[0][1]["text"].startswith("*The disk is filling up*")
        m = mail.got[0]
        assert m["from"] == "db@example.com" and m["to"] == ["a@example.com", "b@example.com"] and m["signed"] and m["secure"], m
        assert "disk is filling up" in str(make_header(decode_header(m["message"]["Subject"]))) and "Server: " in text(m["message"]), text(m["message"])
        assert (False, "AUTH") not in mail.spoken, "the password went without encryption"
        now = alerts(s, "get")
        assert now["active"][0]["alert"] == "disk" and now["sends"][hook["id"]]["sent"], now

        only(s, disk={"value": 100})
        until("that it is over", lambda: len(web.at("/hook")) == 2)
        assert web.at("/hook")[1][1]["state"] == "resolved", web.at("/hook")[1]
        assert not alerts(s, "get")["active"] and [h["over"] for h in alerts(s, "get")["history"]] == [True, False]

        # a place that is away gets it later
        web.got.clear()
        web.status = 500
        only(s, disk={"value": 1})
        until("a failure", lambda: "error" in alerts(s, "get")["sends"].get(hook["id"], {}))
        web.status = 200
        until("another try", lambda: web.at("/hook"))

        # changes that don't name the password keep it, a new server does not get it
        alerts(s, "setChannel", channel={"id": post["id"], "name": "Team"})
        assert alerts(s, "test", id=post["id"])["sent"]
        alerts(s, "setChannel", channel={"id": post["id"], "host": "127.0.0.1"})
        assert not alerts(s, "get")["channels"][2]["hasPassword"]
        alerts(s, "setChannel", channel={"id": post["id"], "password": "wrong"})
        r = alerts(s, "test", id=post["id"])
        assert not r["sent"] and "535" in r["error"], r
        alerts(s, "setChannel", channel={"id": post["id"], "password": "s3cret", "on": False})
        alerts(s, "deleteChannel", id=slack["id"])

    web.got.clear()
    with Server(dir=data, env={**HURRY, "SSL_CERT_FILE": cert}) as s:
        c = alerts(s, "get")
        assert [x["name"] for x in c["channels"]] == ["Webhook", "Team"] and c["rules"]["disk"] == {"on": True, "value": 1}, c
        until("the alert again", lambda: web.at("/hook"))
    shutil.rmtree(home)


def refusals():
    """Who may, and what is refused."""
    with Server(env=HURRY) as s:
        s.db.admin.command("createUser", "watcher", pwd="w", roles=["clusterMonitor"])
        s.db.admin.command("createUser", "boss", pwd="b", roles=["userAdminAnyDatabase", "readWriteAnyDatabase"])
        as_ = lambda u, p: pymongo.MongoClient("127.0.0.1", s.port, username=u, password=p, directConnection=True).admin
        assert as_("watcher", "w").command("manageAlerts", "get")["channels"] == []
        fails(lambda: as_("watcher", "w").command("manageAlerts", "setRules", rules={}), "not authorized")
        fails(lambda: as_("boss", "b").command("manageAlerts", "get"), "not authorized")
        for channel, word in [({"kind": "webhook", "url": "http://169.254.169.254/latest"}, "can't be told"), ({"kind": "webhook", "url": "ftp://x"}, "looks like"),
                              ({"kind": "pager"}, "email, slack or webhook"), ({"kind": "email", "host": "localhost", "from": "a@b", "to": []}, "1 to 20"),
                              ({"kind": "email", "host": "localhost", "from": "a@b\r\nBcc: c@d", "to": ["a@b"]}, "no email address")]:
            fails(lambda: alerts(s, "setChannel", channel=channel), word)
        fails(lambda: alerts(s, "setRules", rules={"disk": {"value": 0}}), "from 1 to 100")
        fails(lambda: alerts(s, "setRules", rules={"moon": {}}), "no alert")
        fails(lambda: alerts(s, "get", colour="red"), "no place")
        # the user that keeps the settings can't be given other ones from outside
        alerts(s, "setRules", repeatHours=5)
        fails(lambda: as_("boss", "b").client["$external"].command("updateUser", "s3.alerts", customData={"s3": {"secret": "00"}}), "can't be set")
        assert alerts(s, "get")["repeatHours"] == 5
        assert s.db.admin.command("manageS3Keys", "list")["keys"] == []


class Member(Server):
    def __init__(self, *options, dir):
        super().__init__(*options, dir=dir, env=HURRY)
        self.host = f"127.0.0.1:{self.port}"


def down():
    """A member of a set that goes down is told of by the primary, once, and its return too."""
    home, web = tempfile.mkdtemp(prefix="kalkidb-alerts-"), Web()
    key = os.path.join(home, "key")
    with open(os.open(key, os.O_WRONLY | os.O_CREAT, 0o600), "w") as f:
        f.write(MEMBERS)
    all = []
    try:
        for n in range(3):
            os.mkdir(os.path.join(home, str(n)))
            all.append(Member("--replSet", "rs", "--keyFile", key, dir=os.path.join(home, str(n))))
        hosts = [{"_id": n, "host": m.host, "priority": 1 if n == 0 else 0} for n, m in enumerate(all)]
        config = {"_id": "rs", "members": hosts, "settings": {"electionTimeoutMillis": 1000, "heartbeatIntervalMillis": 200}}
        pymongo.MongoClient(all[0].host, directConnection=True).admin.command("replSetInitiate", config)
        first = all[0]
        until("a primary", lambda: pymongo.MongoClient(first.host, directConnection=True).admin.command("hello")["isWritablePrimary"])
        until("a user", lambda: _root(first))
        first.db = pymongo.MongoClient(first.host, username="root", password="root", directConnection=True)
        only(first, member={"value": 1})
        alerts(first, "setChannel", channel={"kind": "webhook", "url": web.url + "/hook"})
        time.sleep(2)
        assert not web.got, web.at("/hook")
        all[2].process.kill()
        all[2].process.wait()
        until("the alert", lambda: web.at("/hook"))
        time.sleep(3)
        got = web.at("/hook")
        assert len(got) == 1 and got[0][1]["alert"] == "member" and all[2].host in got[0][1]["title"] and got[0][1]["server"] == first.host, got
        all[2].start()
        until("that it is back", lambda: len(web.at("/hook")) == 2)
        assert web.at("/hook")[1][1]["state"] == "resolved"
    finally:
        for m in all:
            m.process.kill()
    shutil.rmtree(home, ignore_errors=True)


def _root(m):
    try:
        pymongo.MongoClient(m.host, directConnection=True).admin.command("createUser", "root", pwd="root", roles=["root"])
    except OperationFailure:
        pass
    except PyMongoError:
        return False
    return True


def backup():
    """A backup that fails is told of."""
    home, web = tempfile.mkdtemp(prefix="kalkidb-alerts-"), Web()
    at = os.path.join(home, "backup")
    os.mkdir(at)
    with Server("--backupTo", at, "--backupEvery", "1", env=HURRY) as s:
        s.db.shop.orders.insert_one({"n": 0})
        only(s, backup={"value": 1000})
        alerts(s, "setChannel", channel={"kind": "webhook", "url": web.url + "/hook"})
        state = lambda: s.db.admin.command("serverStatus")["kalkidb"]["backup"]
        until("a first backup", lambda: state()["state"] == "ok" and state().get("lastFullBackup"), 60)
        time.sleep(1)
        assert not web.got, web.at("/hook")
        # (a file where the folder was: nobody can write there, not even root)
        shutil.rmtree(at)
        open(at, "w").close()

        def told():
            s.db.shop.orders.insert_one({"n": 1})
            time.sleep(0.2)
            return web.at("/hook")

        until("the alert", told, 90)
        assert web.at("/hook")[0][1]["alert"] == "backup", web.at("/hook")
    shutil.rmtree(home, ignore_errors=True)


PARTS = [sending, refusals, down, backup]

if __name__ == "__main__":
    for f in [f for f in PARTS if f.__name__ in sys.argv[1:]] or PARTS:
        f()
        print("ok:", f.__name__, flush=True)
