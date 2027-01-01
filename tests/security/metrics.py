#!/usr/bin/env python3
"""Tries the door for Prometheus (--metrics): who may read the numbers, what is in them, and what /health says.
usage: metrics.py [--show] [--binary target/release/kalkidb] [--only name]

Prints one JSON object per check and exits with 1 if one fails. With promtool in the path, Prometheus' own program checks the page too."""
import base64
import http.client
import os
import re
import shutil
import signal
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from agents import main
from dashboard import PW, same, servers
from common.wire import Wire

TESTS = []
SAMPLE = re.compile(r'([a-z_]+)(?:\{((?:[a-z]+="(?:[^"\\\n]|\\["\\n])*",?)+)\})? (-?[0-9.]+(?:e-?[0-9]+)?)')


def test(f):
    TESTS.append(f)
    return f


def ask(port, path="/metrics", user=None, headers=None, method="GET", host="127.0.0.1"):
    """Status, headers and text of an answer."""
    l = http.client.HTTPConnection("127.0.0.1", port, timeout=40)
    h = {"Host": f"{host}:{port}", **(headers or {})}
    if user:
        h["Authorization"] = "Basic " + base64.b64encode(":".join(user).encode()).decode()
    l.request(method, path, headers=h)
    r = l.getresponse()
    return r.status, r.headers, r.read().decode()


def read(page):
    """The samples of a page, each by its name and labels."""
    o, types = {}, {}
    for line in page.splitlines():
        if line.startswith("# TYPE "):
            _, _, name, kind = line.split()
            assert name not in types and kind in ("counter", "gauge"), line
            types[name] = kind
        elif not line.startswith("# HELP "):
            m = SAMPLE.fullmatch(line)
            assert m and m[1] in types, line
            key = m[1] + (f"{{{m[2]}}}" if m[2] else "")
            assert key not in o, line
            o[key] = float(m[3])
    return o


class Admin(Wire):
    """Root's connection. Commands are for admin unless they say otherwise."""
    def __init__(self, port, user=("boss", PW)):
        super().__init__(port, user)

    def run(self, cmd=None, flags=0):
        return super().run({**cmd, "$db": cmd.get("$db", "admin")}, flags)


def lab(b, *options):
    """A server with this door and three users, a connection of root's, and the door's port."""
    port = servers.free_port()
    s, _ = b.start("--auth", "--metrics", str(port), *options)
    w = Admin(s.port)
    for name, roles in (("prometheus", ["clusterMonitor"]), ("reader", [{"role": "read", "db": "shop"}])):
        same(w.run({"createUser": name, "pwd": "secret-of-" + name, "roles": roles})["ok"], 1)
    return s, w, port


WATCHER = ("prometheus", "secret-of-prometheus")


@test
def off_unless_asked_for(b):
    s, _ = b.start("--auth")
    assert "Prometheus" not in s.log(100)
    assert "--auth" in b.refuses("--metrics", "0.0.0.0:0")


@test
def needs_a_user_who_may_watch(b):
    s, w, port = lab(b)
    status, head, text = ask(port)
    same((status, head["WWW-Authenticate"].split()[0]), (401, "Basic"))
    assert "kalkidb_" not in text
    same(ask(port, user=("reader", "secret-of-reader"))[0], 403)
    for wrong in (("prometheus", "secret"), ("nobody", "x"), ("prometheus", ""), ("", "")):
        same((wrong, ask(port, user=wrong)[0]), (wrong, 401))
    for h in ("Basic", "Basic !!", "Basic " + base64.b64encode(b"\xff:\xfe").decode(), "Bearer x"):
        same((h, ask(port, headers={"Authorization": h})[0]), (h, 401))
    status, head, text = ask(port, user=WATCHER)
    same((status, head["Content-Type"]), (200, "text/plain; version=0.0.4; charset=utf-8"))
    same(ask(port, user=("prometheus@admin", WATCHER[1]))[0], 200)
    same(w.run({"dropUser": "prometheus"})["ok"], 1)
    same(ask(port, user=WATCHER)[0], 401)


@test
def without_users_only_this_machine(b):
    port = servers.free_port()
    b.start("--metrics", str(port))
    same(ask(port)[0], 200)
    same(ask(port, host="localhost")[0], 200)
    same(ask(port, host="evil.example")[0], 403)
    same(ask(port, headers={"X-Forwarded-For": "1.2.3.4"})[0], 403)


@test
def web_pages_get_nothing(b):
    _, _, port = lab(b)
    for h in ({"Origin": "https://evil.example"}, {"Sec-Fetch-Site": "cross-site"}):
        same((h, ask(port, user=WATCHER, headers=h)[0]), (h, 403))
    for path in ("/", "/api/state", "/metrics/", "/../metrics", "/v1/command"):
        same((path, ask(port, path, WATCHER)[0]), (path, 404))
    for method in ("POST", "PUT", "DELETE", "OPTIONS"):
        same((method, ask(port, user=WATCHER, method=method)[0]), (method, 400))


@test
def guessing_is_slow(b):
    _, _, port = lab(b)
    begun = time.monotonic()
    same([ask(port, user=("prometheus", f"guess {i}"))[0] for i in range(14)], [401] * 14)
    took = time.monotonic() - begun
    assert took > 4, took   # (1, 2 and 2 seconds; ten are free)
    # the right one has to wait as well, and gets in
    begun = time.monotonic()
    same(ask(port, user=WATCHER)[0], 200)
    assert .5 < time.monotonic() - begun < 5
    same(ask(port, "/health")[0], 200)   # a load balancer goes on


@test
def numbers_are_right(b):
    s, w, port = lab(b)
    before = read(ask(port, user=WATCHER)[2])
    for i in range(20):
        w.run({"insert": "orders", "documents": [{"_id": i}, {"_id": -i - 1}], "$db": "shop"})
    w.run({"find": "orders", "$db": "shop"})
    w.run({"noSuchCommand": 1})
    page = ask(port, user=WATCHER)[2]
    now = read(page)
    more = lambda name: now[name] - before.get(name, 0)
    same(more('kalkidb_operations_total{type="insert"}'), 40)
    same(more('kalkidb_documents_total{action="inserted"}'), 40)
    same(more('kalkidb_commands_total{command="insert"}'), 20)
    same(more('kalkidb_operations_total{type="query"}'), 1)
    assert now["kalkidb_uptime_seconds"] > 0 and now["process_resident_memory_bytes"] > 1 << 20 and now["kalkidb_disk_size_bytes"] > now["kalkidb_disk_free_bytes"] > 0, now
    same(now[f'kalkidb_info{{version="{version(b)}"}}'], 1)
    # counters never go back, and reading the numbers does not add to them
    again = read(ask(port, user=WATCHER)[2])
    for name in now:
        if name.split("{")[0].endswith("_total"):
            assert again[name] >= now[name], name
    same(again['kalkidb_commands_total{command="insert"}'], now['kalkidb_commands_total{command="insert"}'])
    same(now.get('kalkidb_commands_total{command="serverStatus"}', 0) - before.get('kalkidb_commands_total{command="serverStatus"}', 0), 0)
    if tool := shutil.which("promtool"):
        r = subprocess.run([tool, "check", "metrics"], input=page, text=True, capture_output=True)
        same((r.returncode, r.stdout + r.stderr), (0, ""))
    return f"{len(now)} samples"


def version(b):
    return subprocess.run([b.binary, "--version"], capture_output=True, text=True).stdout.split()[1]


@test
def names_nothing_of_the_data(b):
    s3 = servers.free_port()
    _, w, port = lab(b, "--s3", str(s3))
    same(w.run({"insert": "very_private_collection", "documents": [{"_id": 1}], "$db": "very_private_database"})["ok"], 1)
    key = w.run({"manageS3Keys": "create", "label": "very_private_label", "access": [{"bucket": None, "level": "manage"}]})
    import boto3
    c = boto3.client("s3", endpoint_url=f"http://127.0.0.1:{s3}", aws_access_key_id=key["id"], aws_secret_access_key=key["secret"], region_name="us-east-1")
    c.create_bucket(Bucket="very-private-bucket")
    c.put_object(Bucket="very-private-bucket", Key="very/private/file", Body=b"x" * 1000)
    page = ask(port, user=WATCHER)[2]
    now = read(page)
    same((now["kalkidb_blobs"], now['kalkidb_file_requests_total{type="write"}'] >= 1, now['kalkidb_file_traffic_bytes_total{direction="in"}'] >= 1000), (1, True, True))
    for word in ("private", key["id"], "root", "reader", "prometheus"):
        assert word not in page, word


@test
def a_replica_set(b):
    port = servers.free_port()
    s, _ = b.start("--replSet", "rs", "--metrics", str(port))
    same(Admin(s.port, None).run({"replSetInitiate": {"_id": "rs", "members": [{"_id": 0, "host": f"127.0.0.1:{s.port}"}]}})["ok"], 1)
    for _ in range(100):
        now = read(ask(port)[2])
        if now.get("kalkidb_replica_primary") == 1:
            break
        time.sleep(.1)
    me = f'{{member="127.0.0.1:{s.port}"}}'
    same((now["kalkidb_replica_primary"], now["kalkidb_replica_member_up" + me], now["kalkidb_replica_lag_seconds" + me]), (1, 1, 0))
    same(ask(port, "/health")[0], 200)


@test
def health(b):
    s, _, port = lab(b)
    for path in ("/health", "/health/ready", "/health/live"):
        status, _, text = ask(port, path)
        same((path, status, text), (path, 200, "ok\n"))
        same(ask(port, path, method="HEAD")[2], "")
        same(ask(port, path, host="lb.example", headers={"X-Forwarded-For": "1.2.3.4"})[0], 200)
    s.proc.send_signal(signal.SIGTERM)
    s.proc.wait(20)
    try:
        ask(port, "/health")
        raise AssertionError("it still answers")
    except OSError:
        pass


if __name__ == "__main__":
    main(TESTS, "metrics", "Metrics for Prometheus")
