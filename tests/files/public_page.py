"""Pages in open buckets, in Chromium: those of a website run their scripts, those of another bucket don't, and its images show. Neither gets
at the dashboard's cookie. Run: python3 tests/files/public_page.py. Needs node with playwright; says so and ends well without it."""
import json, subprocess, sys
from lab import skip
from server import Server

SCRIPT = """
let chromium;
try { ({ chromium } = require('playwright')); } catch { console.log('none'); process.exit(0); }
(async () => {
  const [base] = process.argv.slice(1);
  const b = await chromium.launch(), x = await b.newContext();
  await x.addCookies([{ name: 'kalkidb_1', value: 'token', url: base, httpOnly: true, sameSite: 'Strict' }]);
  const out = {};
  for (const name of ['site', 'plain']) {
    const p = await x.newPage();
    await p.goto(`${base}/${name}/index.html`);
    await p.waitForTimeout(300);
    out[name] = [await p.title(), await p.evaluate(() => document.images[0].naturalWidth), await p.evaluate(() => getComputedStyle(document.body).color)];
  }
  const p = await x.newPage();
  await p.goto(`${base}/site/docs`);
  out.link = await p.evaluate(() => document.links[0].href);
  console.log(JSON.stringify(out));
  await b.close();
})();
"""
PIXEL = bytes.fromhex("47494638396101000100800000ffffff00000021f90401000000002c00000000010001000002024401003b")
PAGE = b"<!doctype html><title>still</title><link rel=stylesheet href=a.css><img src=a.gif><script>document.title = 'ran ' + document.cookie</script>"

with Server() as s:
    for b in "site", "plain":
        s.s3.create_bucket(Bucket=b)
        for key, body, kind in ("index.html", PAGE, "text/html"), ("a.gif", PIXEL, "image/gif"), ("a.css", b"body { color: rgb(1, 2, 3) }", "text/css"), ("docs/index.html", b"<a href=b.html>b</a>", "text/html"):
            s.s3.put_object(Bucket=b, Key=key, Body=body, ContentType=kind)
        s.s3.put_bucket_policy(Bucket=b, Policy=json.dumps({"Statement": [{"Effect": "Allow", "Principal": "*", "Action": "s3:GetObject", "Resource": f"arn:aws:s3:::{b}/*"}]}))
    s.s3.put_bucket_website(Bucket="site", WebsiteConfiguration={"IndexDocument": {"Suffix": "index.html"}})
    base = f"http://127.0.0.1:{s.s3_port}"
    r = subprocess.run(["node", "-e", SCRIPT, base], capture_output=True, text=True, timeout=60)
    assert r.returncode == 0, r.stderr
    if r.stdout.strip() == "none":
        skip("no playwright")
    got = json.loads(r.stdout)
    assert got == {"site": ["ran", 1, "rgb(1, 2, 3)"], "plain": ["still", 1, "rgb(1, 2, 3)"], "link": f"{base}/site/docs/b.html"}, got
print("ok")
