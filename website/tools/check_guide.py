#!/usr/bin/env python3
"""Runs the examples of the guide: every block of code with the title "shell" goes to a new server, page by page.

    python3 website/tools/check_guide.py target/release/kalkidb [page ...]

A page whose blocks say "shell auth" gets a server with --auth, --http and --s3. Ends with 1 if an example fails.
"""
import datetime, hashlib, hmac, json, os, pathlib, re, subprocess, sys, tempfile, time, urllib.request

PORT = 27517
GUIDE = pathlib.Path(__file__).resolve().parent.parent / "content/guide"
BLOCK = re.compile(r'^( *)```js(?: tab="[^"]*")? title="(shell[^"]*)"(?: tab="[^"]*")?\n(.*?)^\1```', re.S | re.M)


def shell(server, code, *args):
    return subprocess.run([server, "shell", "guide", "--port", str(PORT), "--quiet", "--norc", *args], input=code, capture_output=True, text=True, timeout=60)


def until(what, says):
    for _ in range(100):
        if what():
            return
        time.sleep(0.1)
    sys.exit(says)


def check(server, page):
    """The examples of one page that fail."""
    blocks = [(m[2], re.sub(rf"^{m[1]}", "", m[3], flags=re.M)) for m in BLOCK.finditer(page.read_text())]
    if not blocks:
        return []
    with tempfile.TemporaryDirectory() as dir:
        options, user = [], []
        if any("auth" in title for title, _ in blocks):
            key = pathlib.Path(dir, "key")
            key.write_text("a key for the examples")
            key.chmod(0o400)
            options = ["--keyFile", key, "--http", str(PORT + 3000), "--s3", str(PORT + 4000)]
        data = pathlib.Path(dir, "data")
        with open(pathlib.Path(dir, "log"), "w") as log:
            running = subprocess.Popen([server, "--dbpath", data, "--port", str(PORT), "--dashboard", "off", "--replSet", "rs0", *options], stderr=log)
        try:
            until(lambda: shell(server, "1").returncode == 0, "the server does not start")
            shell(server, f'rs.initiate({{ _id: "rs0", members: [{{ _id: 0, host: "localhost:{PORT}" }}] }})')
            until(lambda: "true" in shell(server, "db.hello().isWritablePrimary").stdout, "the server does not become primary")
            if options:
                shell(server, 'db.getSiblingDB("admin").createUser({ user: "admin", pwd: "x", roles: ["root"] })')
                user = ["-u", "admin", "-p", "x"]
                make_bucket(server, user)
            failed = []
            for _, code in blocks:
                done = shell(server, code.replace("/data/", f"{data}/"), *user)
                if done.returncode or "Error" in done.stderr:
                    failed.append(f"{page.name}:\n{code}\n{done.stderr.strip() or done.stdout.strip()[-500:]}")
            return failed
        finally:
            running.terminate()
            running.wait()


def make_bucket(server, user):
    """The bucket photos, by a request with a signature: S3 has no other way."""
    made = shell(server, 'const k = db.adminCommand({ manageS3Keys: "create", label: "y", access: [{ bucket: null, level: "manage" }] }); print(JSON.stringify([k.id, k.secret]))', *user)
    id, secret = json.loads(made.stdout.strip().splitlines()[-1])
    now, host, empty = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%SZ"), f"localhost:{PORT + 4000}", hashlib.sha256(b"").hexdigest()
    scope, signed = f"{now[:8]}/us-east-1/s3/aws4_request", "host;x-amz-content-sha256;x-amz-date"
    asked = f"PUT\n/photos\n\nhost:{host}\nx-amz-content-sha256:{empty}\nx-amz-date:{now}\n\n{signed}\n{empty}"
    key = ("AWS4" + secret).encode()
    for part in [*scope.split("/"), f"AWS4-HMAC-SHA256\n{now}\n{scope}\n{hashlib.sha256(asked.encode()).hexdigest()}"]:
        key = hmac.new(key, part.encode(), "sha256").digest()
    headers = {"x-amz-date": now, "x-amz-content-sha256": empty, "Authorization": f"AWS4-HMAC-SHA256 Credential={id}/{scope}, SignedHeaders={signed}, Signature={key.hex()}"}
    direct = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    direct.open(urllib.request.Request(f"http://{host}/photos", method="PUT", headers=headers), timeout=10).close()


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    server, only = os.path.abspath(sys.argv[1]), sys.argv[2:]
    failed = []
    for page in sorted(GUIDE.glob("*.md")):
        if not only or page.stem in only:
            failed += check(server, page)
    print("\n\n".join(failed) if failed else "every example works")
    sys.exit(bool(failed))


main()
