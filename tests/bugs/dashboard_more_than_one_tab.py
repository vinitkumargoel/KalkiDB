"""The dashboard beside others: a panel acts on the key that it shows when the list has changed, a tab asks for nobody but the user it shows, and
what is saved again after a lost answer is there once. Needs node with playwright."""
from lab import *

dash, http = port(), port()
SCRIPT = r"""
let chromium;
try { ({ chromium } = require("playwright")); } catch { console.log("none"); process.exit(0); }
const base = process.argv[1], wait = ms => new Promise(yes => setTimeout(yes, ms));
(async () => {
  const b = await chromium.launch(), bad = [];
  const tab = async (x, user) => {
    const p = await x.newPage();
    p.setDefaultTimeout(8000);
    await p.goto(base + "/");
    if (user) { await p.evaluate(user => api("signin", { user, pwd: "pw" }), user); await p.reload(); }
    await p.waitForFunction(() => ME.user);
    return p;
  };
  const show = async (p, where) => { await p.goto(`${base}/#${where}`); await p.waitForFunction(() => document.querySelector("main h1")); await wait(500) };

  // a panel, and a list that changes under it
  const p = await tab(await b.newContext(), "boss"), q = await tab(await b.newContext(), "boss");
  const list = () => q.evaluate(async () => (await api("keys", { do: "list" })).keys.map(k => [k.label, k.id, !!k.stopped]));
  for (const label of ["first", "second", "third"]) await q.evaluate(label => api("keys", { do: "new", label, access: [{ db: "d", level: "read" }], limits: { seconds: 30, minute: 6000, once: 32 }, from: [] }), label);
  await show(p, "api-keys");
  await p.click("#keys tbody tr >> nth=1");
  const title = (await p.textContent("#side h2")).trim(), all = await list();
  await q.evaluate(id => api("keys", { do: "delete", id }), all.find(k => k[0] !== title)[1]);
  await wait(7000); // (the page asks for the list again)
  await p.click("#side [data-act=stopkey]");
  await wait(1000);
  const stopped = (await list()).filter(k => k[2]).map(k => k[0]);
  console.log("panel of", title, "stopped", stopped.join());
  if (stopped.join() !== title) bad.push(`the panel of ${title} stops ${stopped}`);

  // an answer that gets lost
  await show(p, "collections/d/c");
  await p.click("[data-act=insert] >> nth=0");
  await p.fill("#doc", "{ order: 1 }");
  let cut = true;
  await p.route("**/api/command*", async r => { if (cut && r.request().postDataBuffer()?.includes("insert")) { cut = false; await r.fetch(); return r.abort() } return r.continue() });
  await p.click("#xsave [data-act=save]");
  await wait(700);
  await p.click("#xsave [data-act=save]");
  await wait(1000);
  const n = await q.evaluate(async () => Number((await cmd("d", { count: "c", query: { order: 1 } })).n));
  console.log("saved twice:", n);
  if (cut || n !== 1) bad.push(cut ? "no answer was lost" : `${n} documents`);

  // another user signs in in another tab
  const x = await b.newContext(), old = await tab(x, "dev");
  await old.evaluate(() => { globalThis.asked = ask => cmd("secret", { find: "c" }).then(r => "answered", e => "refused") });
  const two = await tab(x);
  const ask = (path, doc) => two.evaluate(([path, doc]) => fetch("/api/" + path, { method: "POST", headers: { "Content-Type": "application/bson" }, body: encode(doc) }).then(r => r.status), [path, doc]);
  await ask("signout", {});
  console.log("the other signs in:", await ask("signin", { user: "boss", pwd: "pw" }));
  let said;
  try { said = await old.evaluate(() => asked()) } catch { said = "begun anew" }
  const who = await old.evaluate(() => ME.user).catch(() => "?");
  console.log("the old tab:", said, who);
  if (said === "answered" && who !== "boss") bad.push("a tab of one user gets what another may see");
  console.log("bad: " + bad.join("; "));
  await b.close();
})().catch(e => { console.log("failed: " + e.message); process.exit(1) });
"""
if not shutil.which("node"):
    skip("needs node")
s = Server("--auth", "--dashboard", f"127.0.0.1:{dash}", "--http", f"127.0.0.1:{http}")
s.c.admin.command("createUser", "boss", pwd="pw", roles=["root"])
c = pymongo.MongoClient("127.0.0.1", s.port, username="boss", password="pw", directConnection=True)
c.admin.command("createUser", "dev", pwd="pw", roles=[{"role": "readWrite", "db": "own"}])
c.d.create_collection("c")
c.secret.c.insert_one({"a": 1})
r = subprocess.run(["node", "-e", SCRIPT, f"http://localhost:{dash}"], capture_output=True, text=True, timeout=120)
print(r.stdout[-1500:], r.stderr[-500:])
if r.stdout.strip() == "none":
    skip("needs playwright")
if "bad: " not in r.stdout:
    setup("the pages did not do as they were told")
text = r.stdout.split("bad: ")[1].strip()
verdict(bool(text), text or "each tab does what it shows")
