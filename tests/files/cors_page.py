"""A page from another port, in Chromium: it puts and gets a file with links once the bucket has a rule. Run: python3 tests/files/cors_page.py
Needs node with playwright; says so and ends well without it."""
import http.server, json, subprocess, sys, threading
from server import Server, free_port

SCRIPT = """
let chromium;
try { ({ chromium } = require('playwright')); } catch { console.log('none'); process.exit(0); }
(async () => {
  const [page, put, get, none] = process.argv.slice(1);
  const b = await chromium.launch();
  const p = await b.newPage();
  await p.goto(page);
  console.log(JSON.stringify(await p.evaluate(async ([put, get, none]) => {
    const go = async (...a) => { try { const r = await fetch(...a); return [r.status, await r.text(), !!r.headers.get('etag')]; } catch { return 'blocked'; } };
    return [await go(put, { method: 'PUT', body: 'from a page', headers: { 'Content-Type': 'text/plain' } }), await go(get), await go(none)];
  }, [put, get, none])));
  await b.close();
})();
"""


class Page(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.end_headers()
        self.wfile.write(b"<!doctype html><title>page</title>")

    def log_message(self, *_):
        pass


with Server() as s:
    port = free_port()
    threading.Thread(target=http.server.HTTPServer(("127.0.0.1", port), Page).serve_forever, daemon=True).start()
    s.s3.create_bucket(Bucket="web")
    link = lambda what, key, **more: s.s3.generate_presigned_url(what, Params={"Bucket": "web", "Key": key, **more})
    links = [link("put_object", "a", ContentType="text/plain"), link("get_object", "a"), link("get_object", "none")]

    def visit():
        r = subprocess.run(["node", "-e", SCRIPT, f"http://127.0.0.1:{port}/", *links], capture_output=True, text=True, timeout=60)
        assert r.returncode == 0, r.stderr
        if r.stdout.strip() == "none":
            print("no playwright: not tested")
            sys.exit(0)
        return json.loads(r.stdout)

    assert visit() == ["blocked"] * 3
    s.s3.put_bucket_cors(Bucket="web", CORSConfiguration={"CORSRules": [{"AllowedOrigins": [f"http://127.0.0.1:{port}"], "AllowedMethods": ["GET", "PUT"], "AllowedHeaders": ["*"], "ExposeHeaders": ["ETag"]}]})
    put, get, none = visit()
    assert put == [200, "", True] and get == [200, "from a page", True] and none[0] == 404 and "NoSuchKey" in none[1], (put, get, none)
print("ok")
