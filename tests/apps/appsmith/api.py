"""A small client for Appsmith's web API: signs in, and sends the headers that its own pages send."""
import http.client, json, os, urllib.parse, uuid


class Failed(Exception):
    pass


class Api:
    def __init__(self, port):
        self.port, self.c, self.cookies = port, None, {}

    def raw(self, method, path, body=None, headers=None):
        h = {"X-Requested-By": "Appsmith", "Origin": f"http://127.0.0.1:{self.port}", "Accept": "application/json", **(headers or {})}
        if self.cookies:
            h["Cookie"] = "; ".join(f"{k}={v}" for k, v in self.cookies.items())
        for attempt in (0, 1):
            try:
                if not self.c:
                    self.c = http.client.HTTPConnection("127.0.0.1", self.port, timeout=float(os.environ.get("TIMEOUT", 120)))
                self.c.request(method, urllib.parse.quote(path, safe="/?=&%:,"), body, h)
                r = self.c.getresponse()
                data = r.read()
                break
            except (http.client.RemoteDisconnected, BrokenPipeError, ConnectionResetError):
                self.c = None
                if attempt:
                    raise
            except TimeoutError:
                self.c = None
                raise Failed(f"{method} {path[:100]}: 0 no answer in time")
        for v in r.headers.get_all("set-cookie") or []:
            k, _, v = v.split(";")[0].partition("=")
            self.cookies[k] = v
        return r.status, r.headers, data

    def call(self, method, path, body=None, files=None):
        headers = {"Content-Type": "application/json"}
        data = None if body is None else json.dumps(body)
        if files:
            b = uuid.uuid4().hex
            data = b"".join(f'--{b}\r\nContent-Disposition: form-data; name="{n}"{f"; filename={chr(34)}{fn}{chr(34)}" if fn else ""}\r\nContent-Type: {t}\r\n\r\n'.encode() + d + b"\r\n" for n, fn, t, d in files) + f"--{b}--\r\n".encode()
            headers = {"Content-Type": f"multipart/form-data; boundary={b}"}
        s, _, d = self.raw(method, "/api/v1" + path, data, headers)
        try:
            j = json.loads(d or b"{}")
        except ValueError:
            j = {"text": d[:300].decode("utf8", "replace")}
        if s >= 400 or (isinstance(j, dict) and j.get("responseMeta", {}).get("success") is False):
            raise Failed(f"{method} {path[:120]}: {s} {json.dumps(j)[:600]}")
        return j.get("data") if isinstance(j, dict) and "responseMeta" in j else j

    def form(self, path, **f):
        s, h, d = self.raw("POST", path, urllib.parse.urlencode(f), {"Content-Type": "application/x-www-form-urlencoded"})
        if s >= 400 or "error" in (h.get("Location") or ""):
            raise Failed(f"{path}: {s} {h.get('Location')} {d[:200]}")

    def first(self, email="admin@example.com", password="Passw0rd-long"):
        """Makes the first user, or signs in if there is one."""
        if self.call("GET", "/users/me")["isEmptyInstance"]:
            self.form("/api/v1/users/super", email=email, password=password, name="Admin", allowCollectingAnonymousData="false", proficiency="advanced", useCase="work")
        else:
            self.login(email, password)
        return self

    def login(self, email="admin@example.com", password="Passw0rd-long"):
        self.form("/api/v1/login", username=email, password=password)
        return self
