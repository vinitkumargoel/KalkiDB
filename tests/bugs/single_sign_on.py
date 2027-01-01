"""Single sign-on with a provider that is slow, away or careless: others can still sign in, and nobody is taken for somebody else."""
import base64, http.client, http.server, json, urllib.parse
from lab import *
try:
    from cryptography.hazmat.primitives import hashes
    from cryptography.hazmat.primitives.asymmetric import padding, rsa
except ImportError:
    skip("needs: pip install cryptography")

b64 = lambda b: base64.urlsafe_b64encode(b).rstrip(b"=").decode()
num = lambda n: b64(n.to_bytes((n.bit_length() + 7) // 8, "big"))
new_key = lambda: rsa.generate_private_key(65537, 2048)
bad = []
def check(good, what):
    print("ok  " if good else "BUG ", what)
    if not good:
        bad.append(what)


class Provider:
    def __init__(self):
        self.key, self.codes, self.slow, self.none, self.asked = new_key(), {}, {}, False, 0
        me = self
        class Page(http.server.BaseHTTPRequestHandler):
            def give(self, doc):
                body = json.dumps(doc).encode()
                self.send_response(200)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
            def do_GET(self):
                time.sleep(me.slow.get(self.path, 0))
                n = me.key.public_key().public_numbers()
                me.asked += self.path == "/keys"
                keys = [] if me.none else [{"kty": "RSA", "kid": "r", "use": "sig", "alg": "RS256", "n": num(n.n), "e": num(n.e)}]
                self.give({"keys": keys} if self.path == "/keys" else {"issuer": me.url, "authorization_endpoint": me.url + "/in", "token_endpoint": me.url + "/token", "jwks_uri": me.url + "/keys"})
            def do_POST(self):
                form = dict(urllib.parse.parse_qsl(self.rfile.read(int(self.headers["Content-Length"])).decode()))
                if form["code"] == "made up":
                    time.sleep(8)
                    return self.send_error(400)
                self.give({"id_token": me.codes.pop(form["code"]), "access_token": "x"})
            def log_message(self, *_):
                pass
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Page)
        server.daemon_threads = True
        self.url = f"http://127.0.0.1:{server.server_port}"
        threading.Thread(target=server.serve_forever, daemon=True).start()

    def token(self, by=None, **more):
        claims = {"iss": self.url, "sub": "17", "aud": "dash", "exp": int(time.time()) + 300, "email": "ann@example.com", "email_verified": True, **more}
        text = b64(b'{"alg":"RS256","kid":"r"}') + "." + b64(json.dumps(claims).encode())
        return text + "." + b64((by or self.key).sign(text.encode(), padding.PKCS1v15(), hashes.SHA256()))


class Door:
    """A server with a provider of its own, and who comes to it."""
    def __init__(self, **env):
        self.p, self.dash, self.s3 = Provider(), port(), port()
        self.s = Server("--auth", "--dashboard", f"127.0.0.1:{self.dash}", "--s3", f"127.0.0.1:{self.s3}", start=False)
        self.s.env = {"KALKIDB_SSO_ISSUER": self.p.url, "KALKIDB_SSO_CLIENT_ID": "dash", "KALKIDB_SSO_CLIENT_SECRET": "s", "KALKIDB_ROOT_USERNAME": "boss", "KALKIDB_ROOT_PASSWORD": "pw-pw-pw-1", **env}
        if not self.s.start():
            setup(self.s.log())
        pymongo.MongoClient("127.0.0.1", self.s.port, username="boss", password="pw-pw-pw-1", directConnection=True)["$external"].command("createUser", "ann@example.com", roles=[{"role": "readWrite", "db": "shop"}])

    def ask(self, path, body=None, cookie="", at=None, kind="application/bson", timeout=40, by="127.0.0.1"):
        l = http.client.HTTPConnection("127.0.0.1", at or self.dash, timeout=timeout, source_address=(by, 0))
        head = {"Host": f"localhost:{at or self.dash}", "Cookie": cookie}
        if body is not None:
            head |= {"Content-Type": kind} | ({} if at else {"Origin": f"http://localhost:{self.dash}"})
        l.request("GET" if body is None else "POST", path, body, head)
        r = l.getresponse()
        said = r.read()
        l.close()
        return r.status, r.headers, said

    def sign_in(self, **claims):
        """Who is signed in then, or None."""
        status, head, said = self.ask("/sso/start")
        if status != 302:
            return None
        cookie, q = head["Set-Cookie"].split(";")[0], dict(urllib.parse.parse_qsl(urllib.parse.urlsplit(head["Location"]).query))
        self.p.codes["c"] = self.p.token(nonce=q["nonce"], **claims)
        status, head, said = self.ask("/sso/callback?" + urllib.parse.urlencode({"code": "c", "state": q["state"]}), cookie=cookie)
        cookies = [c.split(";")[0] for c in head.get_all("Set-Cookie") or []]
        status, _, said = self.ask("/api/state", bson.encode({}), cookie="; ".join(cookies))
        return bson.decode(said).get("user") if status == 200 else None

    def temporary(self, token):
        """The status of an answer to who wants a temporary key."""
        status, _, said = self.ask("/", urllib.parse.urlencode({"Action": "AssumeRoleWithWebIdentity", "Version": "2011-06-15", "RoleArn": "arn:aws:iam::000000000000:role/any", "RoleSessionName": "phone", "WebIdentityToken": token}), at=self.s3, kind="application/x-www-form-urlencoded")
        if status != 200:
            print("  ", said.decode()[:300])
        return status

    def password(self):
        t = time.time()
        status = attempt(lambda: self.ask("/api/signin", bson.encode({"user": "boss", "pwd": "pw-pw-pw-1"}), timeout=10)[0])
        return status, time.time() - t

    def many(self, n, f, at_once=50):
        import concurrent.futures
        with concurrent.futures.ThreadPoolExecutor(at_once) as p:
            def one(_):
                try:
                    return f()
                except (OSError, http.client.HTTPException) as e:   # the server ends, or refuses at once
                    return str(e)
            return list(p.map(one, range(n)))


d = Door()
if not d.sign_in() or d.temporary(d.p.token()) != 200:
    setup(f"signing in does not work at all: {d.sign_in()}, {d.temporary(d.p.token())}")
d.many(1100, lambda: d.ask("/sso/start")[0], 8)
check(d.sign_in() is not None, "somebody can sign in after many have only begun to")
for v in ("False", "0", "no", ""):
    check(d.sign_in(email_verified=v) is None and d.temporary(d.p.token(email_verified=v)) != 200, f"an address that is checked {v!r} is not checked")
d.sign_in(email="ghost-page@example.com")
d.temporary(d.p.token(email="ghost-key@example.com"))
def noted():
    said = d.s.log()
    for at, _, files in os.walk(os.path.join(d.s.dir, "logs")):
        said += "".join(open(os.path.join(at, f), errors="replace").read() for f in files)
    return said
for who in ("ghost-page", "ghost-key"):
    check(until(lambda: who in noted(), 5), f"the log tells of {who}, who was refused")
# the provider's list of keys comes slowly, and somebody has wrong tokens
wrong = d.p.token(by=new_key())
d.p.slow["/keys"] = 8
time.sleep(31)   # the server asks again only after so long
n = d.p.asked
t = threading.Thread(target=lambda: d.many(40, lambda: d.temporary(wrong)))
t.start()
time.sleep(2)
t0 = time.time()
said = attempt(lambda: d.temporary(d.p.token()))
check(said == 200 and time.time() - t0 < 4, f"a good token is taken while the provider is slow: {said} after {time.time() - t0:.1f} s")
t.join()
# and then it has none any more
d.p.slow.clear()
d.p.none = True
time.sleep(31)
d.temporary(wrong)
time.sleep(1)
check(d.temporary(d.p.token()) != 200, "keys that the provider has taken back are not used")
d.s.kill()

d = Door()
d.p.slow = {"/.well-known/openid-configuration": 30}
t = threading.Thread(target=lambda: d.many(100, lambda: d.ask("/sso/start", timeout=35)[0], 100))
t.start()
time.sleep(1.5)
said = [d.password() for _ in range(3)]
check(all(s == 200 and w < 5 for s, w in said), f"a password still works while the provider does not answer: {said}")
d.s.kill()

d = Door()
if not d.sign_in():   # (the server knows the provider's addresses then)
    setup("nobody can sign in")
def made_up():
    status, head, said = d.ask("/sso/start", by="127.0.0.2")
    q = dict(urllib.parse.parse_qsl(urllib.parse.urlsplit(head["Location"]).query))
    return d.ask("/sso/callback?" + urllib.parse.urlencode({"code": "made up", "state": q["state"]}), cookie=head["Set-Cookie"].split(";")[0], by="127.0.0.2")[0]
t = threading.Thread(target=lambda: d.many(40, made_up, 12))
t.start()
time.sleep(2)
said = [attempt(d.sign_in) for _ in range(5)]
check(all(s and "ann" in str(s) for s in said), f"who makes up codes at one address keeps nobody else out: {said}")
t.join()
d.s.kill()

d = Door(KALKIDB_SSO_CLAIM="preferred_username")
check(d.sign_in(preferred_username="boss") is None, "a name that people choose at the provider is no user with a password")
check(d.sign_in(preferred_username="ann@example.com") is not None, "it is the user that was made for it")
verdict(bool(bad), "; ".join(bad) if bad else "all as it should be")
