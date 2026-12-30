#!/usr/bin/env node
// Uses the dashboard in a real browser as a person would, on servers of its own: every screen, both themes, down to a phone's width.
// Needs Playwright (`npm install playwright && npx playwright install chromium`).
// usage: node tests/programs/dashboard.mjs [--binary target/release/kalkidb] [--shots <folder>] [--only <word>]
import { execFileSync, spawn } from "node:child_process";
import { createHash, createHmac } from "node:crypto";
import { createRequire } from "node:module";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { fileURLToPath } from "node:url";
const require = createRequire(import.meta.url), { chromium } = require("playwright");
const here = p => fileURLToPath(new URL(p, import.meta.url));
const option = (name, or) => { const i = process.argv.indexOf("--" + name); return i > 0 ? process.argv[i + 1] : or };
const binary = option("binary", here("../../target/release/kalkidb")), shots = option("shots"), only = option("only", "");
if (shots) mkdirSync(shots, { recursive: true });
const same = (got, want) => { if (JSON.stringify(got) !== JSON.stringify(want)) throw Error(`${JSON.stringify(got)}, not ${JSON.stringify(want)}`) };
const wait = ms => new Promise(r => setTimeout(r, ms));
const SCREENS = ["overview", "collections", "files", "slow-queries", "connections", "users", "agents", "api-keys", "replication", "server"];

const servers = [];
async function serve(...options) {
  const free = () => new Promise(r => { const s = createServer().listen(0, "127.0.0.1", () => { const { port } = s.address(); s.close(() => r(port)) }) });
  const home = mkdtempSync(tmpdir() + "/dashboard-"), port = await free(), at = await free();
  const process = spawn(binary, ["--dbpath", home, "--port", port, "--dashboard", `127.0.0.1:${at}`, ...options], { stdio: ["ignore", "ignore", "pipe"] });
  const server = { home, port, process, base: `http://localhost:${at}`, log: "" };
  servers.push(server);
  process.stderr.on("data", d => server.log += d);
  for (let i = 0; i < 500 && !server.log.includes("dashboard on"); i++) await wait(20);
  if (!server.log.includes("dashboard on")) throw Error("the server did not start: " + server.log);
  return server;
}

const browser = await chromium.launch();
/** A window on the server, which notes everything that goes wrong in it. */
async function open(server, { width = 1360, theme = "light", hash = "" } = {}) {
  const context = await browser.newContext({ viewport: { width, height: 860 }, colorScheme: theme });
  const p = await context.newPage();
  p.wrong = [];
  p.setDefaultTimeout(8000);
  p.on("pageerror", e => p.wrong.push("an exception: " + e.message));
  p.on("console", m => { if (["error", "warning"].includes(m.type()) && !(p.refused && /40[139]|429/.test(m.text()))) p.wrong.push("in the console: " + m.text()) });
  p.on("request", r => { if (!r.url().startsWith(server.base)) p.wrong.push("a request to elsewhere: " + r.url()) });
  p.on("dialog", d => { p.wrong.push("a script of the data ran"); d.dismiss() });
  p.shot = name => shots && p.screenshot({ path: `${shots}/${name}.png` });
  p.toast = t => p.waitForFunction(t => document.querySelector("#toast.on")?.textContent.includes(t), t);
  p.screen = async s => {
    await p.goto(server.base + "/#" + s);
    await p.waitForFunction(() => document.querySelector("main .head h1") && !document.querySelector("main .head p")?.textContent.startsWith("Loading"));
    await wait(150);
  };
  /** Runs a command, or asks something else, as the page does. */
  p.run = (c, db = "admin") => p.evaluate(([c, db]) => { const m = parse(c); m.set("$db", db); return api("command", m, ["firstBatch"]).then(answered).then(r => show(r)) }, [c, db]);
  await p.goto(server.base + "/" + hash);
  return p;
}
/** The first user of a server with --auth, and the page after that. */
async function begin(server, screen) {
  const p = await open(server);
  await p.waitForSelector("form");
  await p.fill("[name=pwd]", "a long password");
  await p.click("form button.main");
  await p.waitForSelector(".tiles");
  if (screen) await p.screen(screen);
  return p;
}
/** The page for another user, who is signed in. */
async function openAs(server, user, pwd) {
  const p = await open(server);
  p.refused = true;
  await p.evaluate(([user, pwd]) => api("signin", { user, db: "admin", pwd }), [user, pwd]);
  await p.reload();
  await p.waitForSelector(".who");
  return p;
}
const freePort = () => new Promise(r => { const s = createServer().listen(0, "127.0.0.1", () => { const { port } = s.address(); s.close(() => r(port)) }) });
/** Files as a person would have them: a real image and a real PDF, and pages that would run a script. */
async function samples() {
  const dir = mkdtempSync(tmpdir() + "/samples-"), c = await browser.newContext({ viewport: { width: 640, height: 400 } }), q = await c.newPage();
  await q.setContent('<body style="margin:0;height:100vh;background:linear-gradient(135deg,#2f7f86,#e0a63a)"><h1 style="font:600 60px sans-serif;color:#fff;padding:60px;margin:0">Heron</h1>');
  const all = { "heron.png": await q.screenshot(), "invoice.pdf": await q.pdf(), "page.html": "<script>alert(1)</script>", "drawing.svg": '<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>', "large.bin": Buffer.alloc(9_000_000, "kalki"), "empty.txt": "" };
  await c.close();
  for (const [k, v] of Object.entries(all)) writeFileSync(`${dir}/${k}`, v);
  return { dir, all, path: k => `${dir}/${k}` };
}
/** Chooses files for the button "Upload files". */
async function choose(p, paths) { const [c] = await Promise.all([p.waitForEvent("filechooser"), p.click("[data-act=upload]")]); await c.setFiles(paths) }
/** Asks the door for programs something that the dashboard has no button for, signed as programs sign it. */
async function s3(port, key, method, path, query, body = "") {
  const sha = d => createHash("sha256").update(d).digest("hex"), mac = (k, d) => createHmac("sha256", k).update(d).digest(), time = new Date().toISOString().replace(/[-:]|\.\d+/g, ""), scope = `${time.slice(0, 8)}/us-east-1/s3/aws4_request`;
  const asked = `${method}\n${path}\n${query}\nhost:localhost:${port}\nx-amz-content-sha256:${sha(body)}\nx-amz-date:${time}\n\nhost;x-amz-content-sha256;x-amz-date\n${sha(body)}`;
  const sign = createHmac("sha256", scope.split("/").reduce(mac, "AWS4" + key.secret)).update(`AWS4-HMAC-SHA256\n${time}\n${scope}\n${sha(asked)}`).digest("hex");
  const r = await fetch(`http://localhost:${port}${path}?${query}`, { method, body: body || undefined, headers: { "x-amz-content-sha256": sha(body), "x-amz-date": time, Authorization: `AWS4-HMAC-SHA256 Credential=${key.id}/${scope}, SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature=${sign}` } });
  if (!r.ok) throw Error(await r.text());
}
const stored = (p, n) => p.waitForSelector(`.ups:has-text('${n} of ${n} file')`);
const names = p => p.locator("main .col tbody tr td.cut:nth-child(2)").allTextContents();

const ended = p => { same(p.wrong, []); return p.context().close() };

const tests = {
  async "values keep their types and exact bytes"() {
    const { decode, encode, show, parse } = require("../../src/doors/web/bson.js");
    let seed = 7;
    const r = n => { seed = Math.imul(seed ^ seed >>> 15, 0x2c1b3c6d) + 0x9e3779b9 | 0; return ((seed ^ seed >>> 13) >>> 0) % n };
    const pick = l => l[r(l.length)], bytes = n => Buffer.from(Array.from({ length: n }, () => r(256)));
    const i32 = n => { const b = Buffer.alloc(4); b.writeInt32LE(n | 0); return b }, f64 = x => { const b = Buffer.alloc(8); b.writeDoubleLE(x); return b };
    const c = s => Buffer.concat([Buffer.from(s), Buffer.of(0)]), text = s => Buffer.concat([i32(Buffer.byteLength(s) + 1), c(s)]);
    const words = ["", "a", "it's \"quoted\" \\ and\nmore", "é😀\u2028", "{ a: 1 }", "/* no */", "$x", "a.b", "__proto__", "constructor", "0", "12"];
    const date = () => { const b = Buffer.alloc(8); b.writeBigInt64LE(BigInt(r(2 ** 31)) * BigInt(pick([1, -1, 1000, 4_000_000]))); return b };
    const value = depth => pick([
      () => [16, i32(r(2 ** 32))], () => [18, bytes(8)], () => [1, f64(r(100) - 50)], () => [1, f64(pick([0, -0, NaN, Infinity, -Infinity, 1e21, 5e-324, .1]))], () => [2, text(pick(words))], () => [10, Buffer.alloc(0)],
      () => [8, Buffer.of(r(2))], () => [7, bytes(12)], () => [9, date()], () => { const n = r(20); return [5, Buffer.concat([i32(n), Buffer.of(pick([0, 3, 5, 128])), bytes(n)])] }, () => [5, Buffer.concat([i32(16), Buffer.of(4), bytes(16)])],
      () => [11, Buffer.concat([c(pick(["^a/b\\d", "x\ny", ""])), c(pick(["", "i", "imsx"]))])], () => [17, bytes(8)], () => [255, Buffer.alloc(0)], () => [127, Buffer.alloc(0)], () => [13, text("function() {}")],
      () => [19, Buffer.concat([bytes(8), Buffer.of(0, 0, 0, 0, 0, 0, 0x30 + r(12), 0x30 | r(2) << 7)])],
      ...depth > 3 ? [] : [() => [3, doc(depth + 1)], () => [3, doc(depth + 1)], () => [4, doc(depth + 1, true)]]])();
    function doc(depth, list) {
      const used = new Set(), parts = [];
      for (let i = 0, n = r(7); i < n; i++) { const name = list ? String(i) : pick(words); if (used.has(name)) continue; used.add(name); const [t, b] = value(depth); parts.push(Buffer.of(t), c(name), b) }
      const all = Buffer.concat(parts);
      return Buffer.concat([i32(all.length + 5), all, Buffer.of(0)]);
    }
    for (let i = 0; i < 10000; i++) {
      const d = doc(0), outer = Buffer.concat([i32(d.length + 10), Buffer.of(3), c("doc"), d, Buffer.of(0)]);
      const read = decode(new Uint8Array(outer), ["doc"]).doc;
      for (const lines of [false, true]) { const t = show(read, lines); if (!d.equals(Buffer.from(encode(parse(t))))) throw Error("changed by showing and reading it: " + t) }
    }
  },

  async "the backup"() {
    const at = mkdtempSync(tmpdir() + "/saved-"), server = await serve("--replSet", "rs0", "--backupTo", at, "--backupEvery", "1"), p = await open(server, { hash: "#server" });
    await p.waitForSelector("text=run rs.initiate()");
    same(p.wrong, []);
    await p.shot("backup");
    const off = await serve(), q = await open(off, { hash: "#server" });
    await q.waitForSelector("text=start with --backupTo");
    same(q.wrong, []);
  },
  async "the log of a time frame"() {
    const server = await serve(), p = await open(server, { hash: "#server" });
    await p.click("[data-act=logs]");
    await p.waitForSelector("dialog [name=from]");
    await p.shot("logs");
    const [file] = await Promise.all([p.waitForEvent("download"), p.click("dialog button:has-text('Download')")]);
    const lines = readFileSync(await file.path(), "utf8").trim().split("\n").map(JSON.parse);
    same([/^kalkidb-logs-.*Z\.log$/.test(file.suggestedFilename()), lines.some(l => l.id === 70001), lines.some(l => /ready in/.test(l.msg))], [true, true, true]);
    await ended(p);
  },
  async "the whole way on a server with users"() {
    const server = await serve("--auth"), p = await open(server), say = "a long password";
    const text = s => p.textContent(s), click = s => p.click(s);
    await p.waitForSelector("form");
    await p.shot("first-user");
    await p.fill("[name=pwd]", say);
    await click("form button.main");
    await p.waitForSelector(".tiles");
    // a collection, and a document with values that JSON has no words for
    await p.screen("collections");
    await click("text=New collection");
    await p.fill("dialog [name=db]", "shop");
    await p.fill("dialog [name=coll]", "birds");
    await click("dialog button.main");
    await p.toast("created");
    await click("text=Add document");
    await p.fill("dialog textarea", '{ _id: 1, name: "heron", legs: 2, big: Long("9007199254740993"), d: 5.0, dec: Decimal128("1.10"), at: ISODate("2026-01-02T03:04:05Z") }');
    await click("dialog button.main");
    await p.toast("added");
    await click("tr[data-act=doc]");
    await p.shot("document");
    await p.fill("#doc", (await p.inputValue("#doc")).replace("legs: 2", "legs: 3"));
    await click("text=Save changes");
    await p.toast("saved");
    const kept = await p.run("{ find: 'birds' }", "shop");
    same([/legs: 3\b/, /9007199254740993/, /d: 5\.0/, /1\.10/, /ISODate\("2026-01-02T03:04:05/].map(r => r.test(kept)), [true, true, true, true, true]);
    // finding, with mistakes
    const find = async f => { await p.fill("[name=filter]", f); await click("button.main:text('Find')") };
    await find("{ legs: 3 }");
    await p.waitForSelector("text=Reads all 1 document");
    await find("{ legs: ");
    await p.waitForSelector(".say.bad");
    await find("{ $foo: 1 }");
    await p.waitForFunction(() => document.querySelector(".say.bad")?.textContent.includes("unknown"));
    await click("[data-act=clear]");
    await click("[role=tab]:text('Pipeline')");
    await p.fill("[name=pipe]", "[{ $group: { _id: null, n: { $sum: '$legs' } } }]");
    await click("button.main:text('Run')");
    await p.waitForFunction(() => /n: 3/.test(document.querySelector("#piped pre")?.textContent));
    // indexes
    await click("[role=tab]:text('Indexes')");
    await click("text=New index");
    await p.fill("dialog [name=key]", "{ legs: 1 }");
    await p.check("dialog [name=unique]");
    await click("dialog button.main");
    await p.toast("is ready");
    await p.waitForSelector("text=legs_1");
    await p.shot("indexes");
    await click("text=Delete >> nth=0");
    await click("dialog button.danger");
    await p.toast("Index deleted");
    // nothing goes without its name
    await click("[role=tab]:text('Details')");
    await click("text=Delete collection");
    await p.fill("dialog input", "nope");
    await click("dialog button.danger");
    await p.waitForSelector("dialog .err:not([hidden])");
    await p.fill("dialog input", "birds");
    await click("dialog button.danger");
    await p.toast("Deleted");
    // users
    await p.screen("users");
    await click("text=Add user");
    await p.fill("dialog [name=user]", "reader");
    await p.fill("dialog [name=pwd]", "another password");
    await p.selectOption("dialog select", "read");
    await p.fill("dialog [name=db]", "shop");
    await click("dialog button.main");
    await p.toast("added");
    await p.shot("users-list");
    await click("text=Change password >> nth=0");
    await p.fill("dialog [name=pwd]", "a newer password");
    await click("dialog button.main");
    await p.toast("changed");
    same(await p.evaluate(() => document.documentElement.innerHTML.includes("a newer password")), false);
    await p.screen("server");
    await p.waitForSelector("text=Data folder");   // one who changes their own password stays signed in
    same(p.wrong, []);
    p.refused = true;   // from here on some answers are refusals, which browsers note in the console
    await click("text=Sign out");
    await p.waitForSelector("form");
    await p.fill("[name=user]", "reader");
    await p.fill("[name=pwd]", "wrong");
    await click("form button.main");
    await p.waitForSelector(".err:not([hidden])");
    await p.shot("wrong-password");
    await p.fill("[name=pwd]", "another password");
    await click("form button.main");
    await p.waitForSelector(".who:has-text('reader')");
    await p.goto(server.base + "/");
    await p.waitForFunction(() => location.hash.startsWith("#collections"));   // the rest isn't for them
    for (const s of SCREENS) { await p.screen(s); same([s, /undefined|NaN|\[object/.test(await p.innerText("main"))], [s, false]) }
    await ended(p);
  },

  async "screens that ask their questions together"() {
    const server = await serve("--auth"), say = "a long password", boss = await open(server);
    const signIn = async (p, user) => { await p.evaluate(([user, pwd]) => api("signin", { user, db: "admin", pwd }), [user, say]); await p.reload(); await p.waitForSelector(".who") };
    await boss.waitForSelector("form");
    await boss.fill("[name=pwd]", say);
    await boss.click("form button.main");
    await boss.waitForSelector(".tiles");
    await boss.run(`{ insert: "c", documents: [{ _id: 1 }] }`, "shop");
    await boss.run(`{ createUser: "low", pwd: "${say}", roles: [{ role: "read", db: "shop" }] }`);
    await wait(6000);   // the server keeps a point of the past every 5 seconds
    // the history is there after an Overview load, even when it comes after the numbers of now, which the page has had before
    await boss.screen("connections");
    await boss.reload();   // a page that has no history yet
    await boss.screen("connections");
    await boss.route("**/api/past", async r => { await wait(400); await r.continue() });
    await boss.screen("overview");
    const history = await boss.evaluate(() => D.live.length);
    if (history < 2) throw Error(`only ${history} points of history: the past was lost`);   // the past, and what happened since Connections
    await boss.unroute("**/api/past");
    // the names are remembered, and read anew once a database has been made
    await boss.screen("users");
    await boss.screen("collections");
    await boss.click("text=New collection");
    await boss.fill("dialog [name=db]", "zoo");
    await boss.fill("dialog [name=coll]", "owls");
    await boss.click("dialog button.main");
    await boss.toast("created");
    await boss.screen("users");
    same(await boss.evaluate(() => D.dbs), ["shop", "zoo", "admin", "config", "local"]);
    await boss.screen("server");
    await boss.waitForSelector("text=used by the database");
    same(await boss.evaluate(async () => D.used === (await look("admin", { listDatabases: 1 })).totalSize), true);
    // any one of the four that is refused is the screen's error
    const { encode } = require("../../src/doors/web/bson.js"), refusal = Buffer.from(encode({ ok: 0, code: 13, errmsg: "no" }));
    boss.refused = true;
    for (const [path, holds] of [["past", ""], ["now", ""], ["look", "currentOp"], ["look", "top"]]) {
      await boss.route("**/api/" + path, r => !r.request().postDataBuffer().includes(holds) ? r.continue() : path === "look" ? r.fulfill({ body: refusal }) : r.fulfill({ status: 403, body: "no" }));
      await boss.screen("connections");
      await boss.screen("overview");
      same([path, holds, await boss.locator("main .say.bad").count(), await boss.locator(".tiles").count()], [path, holds, 1, 0]);
      await boss.unroute("**/api/" + path);
    }
    await ended(boss);
    // one who may see little sees the same refusals as ever, and Collections loads after Users has read the names
    const p = await open(server);
    p.refused = true;
    await signIn(p, "low");
    for (const s of ["overview", "users"]) { await p.screen(s); same([s, /Your user may not see this/.test(await p.innerText("main"))], [s, true]) }
    await p.screen("server");
    const shown = await p.innerText("main");
    same([/Your user may see no more than this/.test(shown), /free of/.test(shown)], [true, true]);
    await p.screen("collections");
    await p.waitForSelector("tr[data-act=doc]");
    await p.click("[role=tab]:text('Indexes')");
    await p.waitForSelector("td:has-text('_id_')");
    await ended(p);
  },

  async "large documents can all be reached, page by page"() {
    const server = await serve(), p = await open(server);
    await p.waitForSelector(".tiles");
    await p.evaluate(async () => { for (let i = 0; i < 40; i++) await cmd("shop", { insert: "big", documents: [{ _id: i, pad: "x".repeat(1e6) }] }) });
    await p.screen("collections");
    const range = () => p.evaluate(() => [...document.querySelectorAll("main .help")].map(e => e.textContent).find(t => /^Documents \d/.test(t)));
    const ids = () => p.evaluate(() => D.rows.slice(0, 20).map(d => Number(d.get("_id"))));
    const press = async which => {
      const was = await range();
      await p.click(`button:text('${which}')`);
      await p.waitForFunction(was => [...document.querySelectorAll("main .help")].some(e => /^Documents \d/.test(e.textContent) && e.textContent !== was), was);
    };
    await p.waitForSelector("tr[data-act=doc]");
    const pages = [await ids()], ranges = [await range()];
    while (await p.isEnabled("button:text('Next')")) { await press("Next"); pages.push(await ids()); ranges.push(await range()) }
    same(pages.flat(), Array.from({ length: 40 }, (_, i) => i));
    same(ranges, ["Documents 1 to 16", "Documents 17 to 32", "Documents 33 to 40"]);
    for (let i = pages.length - 2; i >= 0; i--) { await press("Previous"); same([await range(), await ids()], [ranges[i], pages[i]]) }
    same(await p.isEnabled("button:text('Previous')"), false);
    // no cursor is left open on the server
    same(await p.evaluate(async () => Number((await look("admin", { serverStatus: 1 })).metrics.cursor.open.total)), 0);
    await ended(p);
  },

  async "a double click on Next goes one page on"() {
    const server = await serve(), p = await open(server);
    await p.waitForSelector(".tiles");
    await p.run(`{ insert: "c", documents: [${Array.from({ length: 50 }, (_, i) => `{ _id: ${i} }`)}] }`, "shop");
    await p.screen("collections");
    await p.waitForSelector("text=Documents 1 to 20");
    await p.route("**/api/command", async r => { await wait(300); await r.continue() });   // both clicks come before the answer
    await p.dblclick("button:text('Next')");
    await wait(1000);
    await p.waitForSelector("text=Documents 21 to 40");
    await p.click("button:text('Next')");
    await p.waitForSelector("text=Documents 41 to 50");
    same(await p.isEnabled("button:text('Next')"), false);
    await p.click("button:text('Previous')");
    await p.waitForSelector("text=Documents 21 to 40");
    await p.click("button:text('Previous')");
    await p.waitForSelector("text=Documents 1 to 20");
    await ended(p);
  },

  async "an answer that comes late changes nothing"() {
    const server = await serve(), p = await open(server);
    await p.waitForSelector(".tiles");
    for (const c of ["a_first", "b_slow", "c_last"]) await p.run(`{ insert: "${c}", documents: [{ _id: 1, of: "${c}" }] }`, "shop");
    await p.screen("collections");
    await p.waitForSelector("td:has-text('a_first')");
    // the find of b_slow is answered after the person has gone on to c_last
    await p.route("**/api/command", async r => { const body = r.request().postDataBuffer(); if (body.includes("find") && body.includes("b_slow")) await wait(1000); await r.continue() });
    const slow = r => { const body = r.postDataBuffer(); return !!body && body.includes("find") && body.includes("b_slow") };
    const asked = p.waitForRequest(slow), answered = p.waitForResponse(r => slow(r.request()));
    await p.click(".tree [title=b_slow]");
    await asked;
    await p.click(".tree [title=c_last]");
    await p.waitForSelector("td:has-text('c_last')");
    await (await answered).finished();
    await wait(200);
    await p.click("tr[data-act=doc]");
    same(/of: "(\w+)"/.exec(await p.inputValue("#doc"))[1], "c_last");
    // the same for an error: a filter that is wrong for one collection says nothing on the next
    await p.unroute("**/api/command");
    await p.click("[data-act=close]");
    await p.route("**/api/command", async r => { if (!slow(r.request())) return r.continue(); await wait(1000); await r.fulfill({ status: 403, body: "late refusal" }) });
    p.refused = true;
    const refused = p.waitForResponse(r => slow(r.request())), sent = p.waitForRequest(slow);
    await p.click(".tree [title=b_slow]");
    await sent;
    await p.click(".tree [title=c_last]");
    await p.waitForSelector("td:has-text('c_last')");
    await (await refused).finished();
    await wait(200);
    same(await p.evaluate(() => [D.wrong, D.rows.map(d => d.get("of"))]), ["", ["c_last"]]);
    await ended(p);
  },

  async "names and values can't become part of the page"() {
    const server = await serve(), p = await open(server), evil = `<img src=x onerror=alert(1)>"'&`;
    const doc = JSON.stringify({ [evil]: evil, a: { [evil]: [evil] } });
    await p.waitForSelector(".tiles");
    for (const c of [`{ insert: ${JSON.stringify(evil)}, documents: [${doc}] }`, `{ createIndexes: ${JSON.stringify(evil)}, indexes: [{ key: { a: 1 }, name: ${JSON.stringify(evil)} }] }`, `{ createUser: ${JSON.stringify(evil)}, pwd: "x", roles: ["read"] }`])
      await p.run(c, "shop");
    await p.evaluate(() => own("limit", { ms: 1 }));
    await p.run(`{ find: ${JSON.stringify(evil)}, filter: { ${JSON.stringify(evil)}: 1, $expr: { $function: { body: "function() { for (const t = Date.now(); Date.now() - t < 20;); return true }", args: [], lang: "js" } } }, comment: ${JSON.stringify(evil)} }`, "shop");
    for (const s of SCREENS) await p.screen(s);
    await p.screen("collections");
    await p.selectOption(".pick select", { index: 0 }).catch(() => {});
    await p.waitForSelector("tr[data-act=doc]");
    await p.click("tr[data-act=doc]");
    for (const t of ["Indexes", "Details", "Pipeline", "Documents"]) { await p.click(`[role=tab]:text('${t}')`); await wait(200); same([t, await p.locator("main img[src=x], dialog img[src=x]").count()], [t, 0]) }
    await ended(p);
  },

  async "agents ask before they change anything"() {
    const free = await new Promise(r => { const s = createServer().listen(0, "127.0.0.1", () => { const { port } = s.address(); s.close(() => r(port)) }) });
    const server = await serve("--auth", "--mcp", `127.0.0.1:${free}`), p = await open(server);
    await p.waitForSelector("form");
    await p.fill("[name=pwd]", "a long password");
    await p.click("form button.main");
    await p.waitForSelector(".tiles");
    await p.run(`{ insert: "orders", documents: [{ _id: 1, status: "open", total: 40, ship: { city: "Oslo", zip: "0150" } }, { _id: 2, status: "open", total: 12, ship: { city: "Bergen", zip: "5003" } }, { _id: 3, status: "paid", total: 7 }] }`, "shop");
    await p.screen("agents");
    await p.click("text=New agent");
    await p.fill("[name=label]", "Order helper");
    await p.selectOption("[name=place]", "shop.orders");
    same(await p.isVisible(".acts"), false);
    await p.selectOption("[name=write]", "own");
    same(await p.locator("[name=may-drop] option").allTextContents(), ["No", "After approval"]);   // never without asking
    await p.selectOption("[name=may-insert]", "allow");
    await p.selectOption("[name=may-update]", "ask");
    await p.selectOption("[name=may-delete]", "ask");
    await p.shot("agents-may");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog:has-text('Copy the key now')");
    const key = (await p.textContent("dialog .copy code")).trim();
    await p.click("text=I have the key");
    const call = async (name, args) => { const r = await (await fetch(`http://127.0.0.1:${free}/mcp`, { method: "POST", headers: { "Content-Type": "application/json", Authorization: `Bearer ${key}`, "User-Agent": "helper/1" }, body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name, arguments: { database: "shop", collection: "orders", ...args } } }) })).json(); return r.result ? r.result.content[0].text : r.error.message };
    await call("insert_documents", { documents: [{ _id: 4, status: "open", note: "<img src=x> \u202etxt" }] });
    const text = await call("update_documents", { filter: { status: "open", total: { $gt: 10 } }, update: { $set: { status: "shipped", "ship.city": "Voss" } } });
    same([text.includes("Nothing has been changed yet"), (await call("find", { filter: { status: "shipped" } })).startsWith("0 documents")], [true, true]);
    // the pages look again by themselves
    await p.waitForSelector("#waits >> text=Order helper", { timeout: 15000 });
    same(await p.textContent("#nwaits"), "1");
    await p.screen("overview");
    await p.waitForSelector("#asks >> text=waits for your approval");
    await p.shot("agents-alert");
    await p.click("#asks a");
    await p.click("#waits tr[data-act=write]");
    await p.waitForSelector("#side >> text=as they are now");
    const seen = await p.innerText("#side");
    same([/"\$gt": 10/.test(seen), seen.includes('"ship.city": "Voss"'), seen.includes('"city": "Oslo"')], [true, true, true]);
    await p.shot("agents-review");
    await p.click("#side >> text=Approve");
    await p.toast("2 documents changed");
    same(await p.locator("#waits table").count(), 0);
    await p.click("#writes tr:has-text('Change documents')");
    await p.waitForSelector("#side .diff");
    same(await p.locator("#side .diff").count(), 2);
    same((await p.innerText("#side .diff >> nth=0")).replace(/\s+/g, " ").trim(), '_id 1 status − "open" + "shipped" ship.city − "Oslo" + "Voss"');
    await p.shot("agents-diff");
    const [file] = await Promise.all([p.waitForEvent("download"), p.click("#side >> text=Download")]);
    const kept = JSON.parse(readFileSync(await file.path(), "utf8"));
    same([kept.change.by, kept.documents.length, kept.documents[0].before.status], ["admin", 2, "open"]);
    // letters that turn the text around are shown as what they are
    await p.click("#writes tr:has-text('Add documents')");
    await p.waitForSelector("#side:has(h2:text('Add documents')) .diff");
    same((await p.innerText("#side .diff")).includes("\\u{202e}txt"), true);
    // no, and why
    await call("delete_documents", { filter: { _id: 3 } });
    await p.waitForSelector("#waits >> text=Delete documents", { timeout: 15000 });
    await p.click("#waits tr[data-act=write]");
    await p.waitForSelector("#side button.danger:text('Approve: delete')");
    await p.click("#side >> text=Refuse");
    await p.fill("[name=why]", "Keep paid orders.");
    await p.click("dialog button.main");
    await p.toast("Nothing was changed");
    await p.waitForSelector("#writes >> text=Refused");
    await p.shot("agents-changes");
    await p.click("tr[data-act=agent]");
    await p.waitForSelector("#side:has-text('What it changed')");
    same((await p.innerText("#side")).includes("May add documents; asks before it may change documents, delete documents"), true);
    await p.shot("agents-side-writes");
    await p.click("#side >> text=Change");
    same(await p.inputValue("[name=may-insert]"), "allow");
    await p.selectOption("[name=write]", "off");
    await p.click("dialog button.main");
    await p.toast("Saved");
    same((await call("insert_documents", { documents: [{}] })), "Unknown tool: insert_documents");
  },
  async "programs get a key and use it over HTTP"() {
    const free = await new Promise(r => { const s = createServer().listen(0, "127.0.0.1", () => { const { port } = s.address(); s.close(() => r(port)) }) });
    const server = await serve("--auth", "--http", `127.0.0.1:${free}`), p = await open(server);
    await p.waitForSelector("form");
    await p.fill("[name=pwd]", "a long password");
    await p.click("form button.main");
    await p.waitForSelector(".tiles");
    await p.run(`{ insert: "orders", documents: [{ _id: 1, total: 5 }] }`, "shop");
    const call = async (key, command) => (await fetch(`http://127.0.0.1:${free}/v1/command`, { method: "POST", headers: { "Content-Type": "application/json", Authorization: `Bearer ${key}` }, body: JSON.stringify({ ...command, $db: "shop" }) })).status;
    const add = { insert: "orders", documents: [{}] };
    await p.screen("api-keys");
    await p.shot("api-keys-none");
    await p.click("text=New key");
    await p.fill("[name=label]", "Worker <img src=x>");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog .err:text('Choose a database')");
    await p.selectOption("[name=place]", "shop.orders");
    await p.click("text=Add another");
    same(await p.locator("dialog .place").count(), 2);
    await p.click("dialog .place:nth-of-type(2) button");
    await p.click("dialog summary");
    await p.shot("api-keys-new");
    await p.fill("[name=once]", "0");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog .err:text('from 1 to 128')");
    await p.fill("[name=once]", "4");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog:has-text('Copy the key now')");
    await p.shot("api-keys-key");
    const key = (await p.textContent("dialog .copy code")).trim(), words = await p.innerText("dialog");
    same([/^kalki_api_[0-9a-f]{12}_[0-9a-f]{64}$/.test(key), words.includes(`curl http://localhost:${free}/v1/command -H "Authorization: Bearer ${key}"`)], [true, true]);
    await p.click("text=I have the key");
    same([await call(key, { find: "orders" }), await call(key, add), await call(key, { find: "pay" })], [200, 403, 403]);
    await p.waitForFunction(() => document.querySelector("tr[data-act=apikey] td:nth-child(4)")?.textContent === "3", null, { timeout: 15000 });   // the page looks again by itself
    await p.shot("api-keys-list");
    await p.click("tr[data-act=apikey]");
    await p.waitForSelector("#side:has-text('shop.orders')");
    await p.shot("api-keys-side");
    await p.click("#side >> text=Change");
    same([await p.inputValue("[name=place]"), await p.inputValue("[name=level]"), await p.inputValue("[name=once]")], ["shop.orders", "read", "4"]);
    await p.selectOption("[name=level]", "write");
    await p.click("dialog button.main");
    await p.toast("Saved");
    same(await call(key, add), 200);
    await p.click("tr[data-act=apikey]");
    await p.click("#side >> text=Stop");
    await p.toast("Stopped");
    same(await call(key, add), 403);
    await p.click("tr[data-act=apikey]");
    await p.click("#side >> text=Delete");
    await p.fill("dialog [name=name]", "Worker <img src=x>");
    await p.click("dialog button.danger");
    await p.toast("Key deleted");
    same(await call(key, add), 401);
    // its user is none that a person could sign in as
    await p.screen("users");
    same(await p.locator("tbody tr").count(), 1);
    await ended(p);
  },
  async "agents get a key and what they were given"() {
    const free = await new Promise(r => { const s = createServer().listen(0, "127.0.0.1", () => { const { port } = s.address(); s.close(() => r(port)) }) });
    const server = await serve("--auth", "--mcp", `127.0.0.1:${free}`), p = await open(server);
    await p.waitForSelector("form");
    await p.fill("[name=pwd]", "a long password");
    await p.click("form button.main");
    await p.waitForSelector(".tiles");
    await p.run(`{ insert: "orders", documents: [{ _id: 1, total: 5, mail: "secret" }] }`, "shop");
    await p.run(`{ insert: "pay", documents: [{ _id: 1 }] }`, "shop");
    const call = async (key, name, args = {}) => {
      const r = await fetch(`http://127.0.0.1:${free}/mcp`, { method: "POST", headers: { "Content-Type": "application/json", Authorization: `Bearer ${key}` }, body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name, arguments: args } }) });
      return r.ok ? (await r.json()).result : r.status;
    };
    const orders = { database: "shop", collection: "orders" };
    await p.screen("agents");
    await p.shot("agents-none");
    await p.click("text=New agent");
    await p.fill("[name=label]", "Claude <img src=x>");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog .err:not([hidden])");   // nothing was chosen
    await p.selectOption("[name=place]", "shop.orders");
    await p.fill("[name=hide]", "mail");
    await p.click("text=Add another");
    same(await p.locator("dialog .place").count(), 2);
    await p.click("dialog .place:nth-of-type(2) button");
    await p.click("dialog summary");
    await p.shot("agents-new");
    await p.fill("[name=docs]", "0");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog .err:text('from 1 to 1000')");
    await p.fill("[name=docs]", "50");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog:has-text('Copy the key now')");
    await p.shot("agents-key");
    const key = (await p.textContent("dialog .copy code")).trim(), words = await p.innerText("dialog");
    same([/^kalki_[0-9a-f]{12}_[0-9a-f]{64}$/.test(key), words.includes(`claude mcp add --transport http kalkidb http://localhost:${free}/mcp --header "Authorization: Bearer ${key}"`)], [true, true]);
    await p.click("text=I have the key");
    const got = (await call(key, "find", orders)).content[0].text;
    same([got.includes('{"_id":1,"total":5}'), got.includes("secret")], [true, false]);
    same((await call(key, "find", { database: "shop", collection: "pay" })).isError, true);
    await p.waitForSelector("#done >> text=Refused", { timeout: 15000 });   // the page looks again by itself
    await p.shot("agents-list");
    await p.click("tr[data-act=agent]");
    await p.waitForSelector("#side:has-text('shop.orders without mail')");
    await p.shot("agents-side");
    // what it may do changes with its next call
    await p.click("#side >> text=Change");
    await p.check("[name=perf]");
    same([await p.inputValue("[name=place]"), await p.inputValue("[name=hide]"), await p.inputValue("[name=docs]")], ["shop.orders", "mail", "50"]);
    await p.click("dialog button.main");
    await p.toast("Saved");
    same((await call(key, "slow_queries")).isError, false);
    await p.click("text=Stop all");
    await p.click("dialog button.main");
    await p.toast("All agents are stopped");
    same(await call(key, "find", orders), 403);
    await p.click("tr[data-act=agent]");
    await p.click("#side >> text=Start again");
    await p.toast("can call again");
    same((await call(key, "find", orders)).isError, false);
    await p.click("tr[data-act=agent]");
    await p.click("#side >> text=New key");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog:has-text('Copy the key now')");
    const next = (await p.textContent("dialog .copy code")).trim();
    same([await call(key, "find", orders), (await call(next, "find", orders)).isError], [401, false]);
    await p.click("text=I have the key");
    await p.screen("users");   // they are no users that sign in here
    same(await p.locator("main tbody tr").count(), 1);
    await p.screen("agents");
    await p.click("tr[data-act=agent]");
    await p.click("#side >> text=Delete");
    await p.fill("dialog [name=name]", "Claude <img src=x>");
    await p.click("dialog button.danger");
    await p.toast("Agent deleted");
    same(await call(next, "find", orders), 401);
    await ended(p);
  },

  async "files are uploaded, looked at and deleted"() {
    const server = await serve("--auth"), p = await begin(server, "files"), files = await samples();
    await p.waitForSelector("text=There are no buckets yet");
    await p.shot("files-none");
    await p.click("[data-act=newbucket]");
    await p.fill("dialog [name=bucket]", "No Good");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog .err:text('3 to 63 small letters')");
    await p.fill("dialog [name=bucket]", "photos");
    await p.click("dialog button.main");
    await p.toast("Bucket created");
    await p.waitForSelector("text=Nothing here yet");
    await choose(p, Object.keys(files.all).map(files.path));
    await stored(p, 6);
    await p.waitForSelector("tr:has-text('page.html')");
    same(await names(p), Object.keys(files.all).sort());
    await p.shot("files-list");
    // what comes back is what went in, and every page is only ever a file to keep
    for (const [name, want] of Object.entries(files.all)) {
      await p.click(`tr[data-act=file]:has-text('${name}')`);
      await p.waitForSelector(`#side h2:text('${name}')`);
      const [d] = await Promise.all([p.waitForEvent("download"), p.click("#side a:text('Download')")]);
      same([d.suggestedFilename(), readFileSync(await d.path()).equals(Buffer.from(want))], [name, true]);
      same([name, await p.locator("#side img.preview").count(), await p.locator("#side a:text('Open')").count()], [name, +(name === "heron.png"), +(name === "invoice.pdf")]);
      if (name === "heron.png") { await p.waitForFunction(() => document.querySelector("#side .preview").naturalWidth === 640); await p.shot("files-preview") }
      await p.click("[data-act=close]");
    }
    const asked = await p.evaluate(async () => { const o = {}; for (const k of ["page.html", "drawing.svg", "heron.png", "invoice.pdf"]) for (const v of ["", "&view=1"]) { const r = await fetch(fileUrl(k, v)); o[k + v] = [r.status, r.headers.get("content-type"), r.headers.get("content-disposition")?.split(";")[0], /sandbox/.test(r.headers.get("content-security-policy")), r.headers.get("x-content-type-options")] } return o });
    const keep = [200, "application/octet-stream", "attachment", true, "nosniff"], no = [403, "text/plain; charset=utf-8", null, false, "nosniff"];
    same(asked, { "page.html": keep, "page.html&view=1": no, "drawing.svg": keep, "drawing.svg&view=1": no, "heron.png": keep, "heron.png&view=1": [200, "image/png", "inline", true, "nosniff"], "invoice.pdf": keep, "invoice.pdf&view=1": [200, "application/pdf", "inline", false, "nosniff"] });
    p.wrong = p.wrong.filter(w => !/403/.test(w));
    // folders, by dropping
    await p.click("[data-act=newfolder]");
    await p.fill("dialog [name=folder]", "2026/may");
    await p.click("dialog button.main");
    await p.waitForSelector(".path b:text('may')");
    await p.evaluate(() => { const d = new DataTransfer(); d.items.add(new File(["one"], "one.txt", { type: "text/plain" })); d.items.add(new File(["two"], "two.txt")); for (const t of ["dragover", "drop"]) document.querySelector("main").dispatchEvent(new DragEvent(t, { dataTransfer: d, bubbles: true, cancelable: true })) });
    await stored(p, 2);
    await p.waitForSelector("tr:has-text('two.txt')");
    same([await names(p), await p.locator("main.drop").count()], [["one.txt", "two.txt"], 0]);
    await p.click(".path button:text('photos')");
    await p.waitForSelector("tr[data-act=folder]:has-text('2026/')");
    await p.fill("[name=text]", "HERO");
    await p.click("form button:text('Find')");
    await p.waitForFunction(() => document.querySelectorAll("main .col tbody tr").length === 1);
    same(await names(p), ["heron.png"]);
    await p.click("[data-act=allfiles]");
    // nothing is replaced without a question
    await p.waitForSelector("tr:has-text('empty.txt')");
    await choose(p, [files.path("empty.txt")]);
    await p.waitForSelector("dialog:has-text('Replace this file?')");
    await p.click("dialog button:text('Cancel')");
    await choose(p, [files.path("empty.txt")]);
    await p.click("dialog button:text('Replace')");
    await stored(p, 1);
    // deleting: one, some with a folder, and the bucket only when it is empty
    await p.click("tr[data-act=file]:has-text('page.html')");
    await p.click("#side >> text=Delete");
    await p.click("dialog button.danger");
    await p.toast("File deleted");
    await p.click("[data-act=dropbucket]");
    await p.fill("dialog input", "photos");
    await p.click("dialog button.danger");
    await p.waitForSelector("dialog .err:text('There are files in this bucket')");
    await p.click("dialog button:text('Cancel')");
    for (const b of await p.locator("[data-act=pickfile]").all()) await b.check();
    await p.waitForSelector("text=6 selected");
    await p.shot("files-selected");
    await p.click("[data-act=delfiles]");
    await p.fill("dialog input", "photos");
    await p.click("dialog button.danger");
    await p.waitForSelector("#work >> text=7 files deleted");
    await p.click("[data-act=dropbucket]");
    await p.fill("dialog input", "photos");
    await p.click("dialog button.danger");
    await p.toast("Bucket deleted");
    await p.waitForSelector("text=There are no buckets yet");
    await ended(p);
  },
  async "uploads show how far they are, and can be stopped or fail"() {
    const server = await serve(), p = await open(server), files = await samples();
    await p.waitForSelector(".tiles");
    await p.evaluate(() => askFiles("make", { bucket: "photos" }));
    await p.screen("files");
    const line = await p.context().newCDPSession(p);
    await line.send("Network.enable");
    await line.send("Network.emulateNetworkConditions", { offline: false, latency: 0, downloadThroughput: -1, uploadThroughput: 1_500_000 });
    await choose(p, [files.path("large.bin")]);
    const far = n => p.waitForFunction(n => parseInt(document.querySelector(".up .how")?.textContent) > n, n);
    await far(10);
    await p.shot("files-upload");
    // it goes on while another page is open
    await p.screen("users");
    await p.screen("files");
    await far(30);
    await p.click("[data-act=stopup]");
    await p.waitForSelector(".up:has-text('Stopped')");
    same([await names(p), await p.evaluate(async () => (await askFiles("there", { bucket: "photos", keys: ["large.bin"] })).keys)], [[], []]);
    await p.route("**/file?*", r => r.abort());
    await choose(p, [files.path("large.bin")]);
    await p.waitForSelector(".up .bad:has-text('The connection ended')");
    same(p.wrong.filter(w => !/ERR_/.test(w)), []);
  },
  async "files page by page, with names of every kind"() {
    const server = await serve(), p = await open(server);
    await p.waitForSelector(".tiles");
    const evil = `<img src=x onerror=alert(1)>"'&%2F+ü \u202etxt`;
    await p.evaluate(async evil => {
      await askFiles("make", { bucket: "many" });
      F.bucket = "many";
      const all = [...Array.from({ length: 430 }, (_, i) => `n/${String(i).padStart(3, "0")}`), `${evil}/${evil}`];
      for (let i = 0; i < all.length; i += 6) await Promise.all(all.slice(i, i + 6).map(async k => { const r = await fetch(fileUrl(k), { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: k }); if (!r.ok) throw Error(await r.text()) }));
    }, evil);
    await p.screen("files");
    same(await names(p), [`${evil.replace("\u202e", "\\u{202e}")}/`, "n/"]);
    await p.click("tr[data-act=folder] >> nth=0");
    await p.click("tr[data-act=file]");
    await p.waitForSelector("#side dl");
    const [d] = await Promise.all([p.waitForEvent("download"), p.click("#side a:text('Download')")]);
    same([readFileSync(await d.path(), "utf8"), await p.locator("main img[src=x], #side img[src=x]").count()], [`${evil}/${evil}`, 0]);
    await p.click("[data-act=close]");
    await p.click(".path button");
    await p.click("tr[data-act=folder]:has-text('n/')");
    const seen = [], page = n => p.waitForSelector(`text=on page ${n}`);
    for (const n of [1, 2, 3]) { await page(n); seen.push(...await names(p)); if (n < 3) await p.dblclick("button:text('Next')") }
    same([seen.length, new Set(seen).size, seen.at(-1), await p.isEnabled("button:text('Next')")], [430, 430, "429", false]);
    await p.click("button:text('Previous')");
    await page(2);
    await ended(p);
  },
  async "files are found by name, kind, size and time, and sorted"() {
    const server = await serve(), p = await open(server);
    await p.waitForSelector(".tiles");
    await p.evaluate(async () => {
      await askFiles("make", { bucket: "box" }); F.bucket = "box";
      const all = [["a/Invoice (1).pdf", 10], ["a/b/invoice.txt", 3000], ["c/photo.JPG", 2_500_000], ["film.webm", 500, "video/webm"], ["odd.jpg", 7, "text/plain"], ["zz\\.*", 1], ...Array.from({ length: 230 }, (_, i) => [`n/${String(i).padStart(3, "0")}.dat`, 1000 + i % 5])];
      for (let i = 0; i < all.length; i += 6) await Promise.all(all.slice(i, i + 6).map(([k, n, t = ""]) => fetch(fileUrl(k, "&type=" + t), { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: new Uint8Array(n) })));
    });
    await p.screen("files");
    const find = async (fields, want) => {
      for (const [k, v] of Object.entries({ text: "", kind: "", least: "", most: "", since: "", until: "", ...fields })) { const e = p.locator(`.find [name=${k}]`); if (["least", "since"].includes(k) && !await e.isVisible()) await p.click("summary"); k === "kind" ? await e.selectOption(v) : await e.fill(v) }
      await p.click("form button:text-is('Find')");
      const is = JSON.stringify(want);
      await p.waitForFunction(is => JSON.stringify([...document.querySelectorAll("main .col tbody tr td.cut:nth-child(2)")].map(e => e.textContent)) === is, is).catch(async () => same(await names(p), want));
    };
    await find({ text: "INVOICE" }, ["a/Invoice (1).pdf", "a/b/invoice.txt"]);
    await find({ text: "(1)" }, ["a/Invoice (1).pdf"]);
    await find({ text: "\\.*" }, ["zz\\.*"]);
    await find({ kind: "image" }, ["c/photo.JPG"]);
    await find({ kind: "film" }, ["film.webm"]);
    await find({ kind: "text" }, ["a/b/invoice.txt", "odd.jpg"]);
    await find({ least: "0.002" }, ["a/b/invoice.txt", "c/photo.JPG"]);
    await find({ least: "0,002", most: "0.1" }, ["a/b/invoice.txt"]);
    await p.shot("files-found");
    const day = n => { const d = new Date(Date.now() + n * 86400000); return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}` };
    await find({ kind: "pdf", since: day(-1), until: day(0) }, ["a/Invoice (1).pdf"]);
    await find({ kind: "pdf", since: day(1) }, []);
    await p.fill(".find [name=least]", "many");
    await p.click("form button:text-is('Find')");
    await p.waitForSelector(".find .err:text('A size is a number')");
    await p.click("[data-act=allfiles]");
    // all of the bucket by size, over two pages, each file once: many have the same size
    await p.click("th button:text('Size')");
    await p.waitForSelector("text=on page 1");
    const first = await names(p);
    same(first.slice(0, 3), ["c/photo.JPG", "a/b/invoice.txt", "n/004.dat"]);
    await p.click("button:text-is('Next')");
    await p.waitForSelector("text=on page 2");
    const all = [...first, ...await names(p)];
    same([all.length, new Set(all).size, all.at(-1)], [236, 236, "zz\\.*"]);
    await p.click("th button:text('Size')");
    await p.waitForFunction(() => document.querySelector("main .col tbody td.cut")?.textContent === "zz\\.*");
    await p.click("th button:text('Stored')");
    await p.waitForSelector("th button:text('Stored ↓')");
    await p.click("th button:text('Name')");
    await p.waitForSelector("th button:text('Name ↑')");
    await p.click("th button:text('Name')");
    await p.waitForFunction(() => document.querySelector("main .col tbody td.cut")?.textContent === "zz\\.*");
    // in a folder: from there on down
    await p.click("[data-act=allfiles]");
    await p.click("tr[data-act=folder]:has-text('a/')");
    await p.waitForSelector(".path b:text('a')");
    await p.click("th button:text('Size')");
    await p.waitForSelector("text=All files in this folder and those in it, in this order");
    same(await names(p), ["b/invoice.txt", "Invoice (1).pdf"]);
    await ended(p);
  },
  async "files are renamed, moved, copied and described"() {
    const server = await serve(), p = await open(server), evil = "<img src=x onerror=alert(1)>";
    await p.waitForSelector(".tiles");
    await p.evaluate(async evil => {
      for (const bucket of ["one", "two"]) await askFiles("make", { bucket });
      F.bucket = "one";
      for (const k of ["a.txt", "d/x.txt", "d/e/y.txt", `d/${evil}`, "b.txt"]) await fetch(fileUrl(k, "&type=text/plain"), { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: "in " + k });
    }, evil);
    const all = bucket => p.evaluate(async bucket => { const o = {}; for (const f of (await askFiles("list", { bucket, flat: true })).files) o[f.key] = await (await fetch(`/file?bucket=${bucket}&key=${encodeURIComponent(f.key)}`)).text(); return o }, bucket);
    const go = async (fields, over) => { for (const [k, v] of Object.entries(fields)) k === "to" ? await p.selectOption("dialog [name=to]", v) : await p.fill(`dialog [name=${k}]`, v); if (over) await p.check("dialog [name=over]"); await p.click("dialog button.main") };
    const work = t => p.waitForSelector(`#work:has-text("${t}"):has-text("Close")`);
    await p.screen("files");
    // one file: a new name, which is not taken from another file without a question
    await p.click("tr[data-act=file]:has-text('a.txt')");
    await p.click("#side >> text=Move or rename");
    await go({ name: "b.txt" });
    await work("This one stayed");
    await p.click("tr[data-act=file]:has-text('a.txt')");
    await p.click("#side >> text=Move or rename");
    await go({ name: "a.txt" });
    await p.waitForSelector("dialog .err:text('where it is already')");
    await p.fill("dialog [name=name]", "/new/c.txt");
    await p.click("dialog button.main");
    await work("1 file moved");
    // a folder: into itself it can't go
    await p.check("tr:has-text('d/') input");
    await p.click("[data-act=movefiles]");
    await go({ name: "d/inside" });
    await work("can't go into itself");
    await p.check("tr:has-text('d/') input");
    await p.click("[data-act=movefiles]");
    await p.shot("files-move");
    await go({ name: "moved" });
    await work("3 files moved");
    same(await all("one"), { "b.txt": "in b.txt", [`moved/${evil}`]: `in d/${evil}`, "moved/e/y.txt": "in d/e/y.txt", "moved/x.txt": "in d/x.txt", "new/c.txt": "in a.txt" });
    // several to another bucket, twice: the second time all are there
    for (const [over, words] of [[false, "4 files copied"], [false, "4 stayed"], [true, "4 files copied"]]) {
      for (const n of ["b.txt", "moved/"]) await p.check(`tr:has-text('${n}') input`);
      await p.click("[data-act=copyfiles]");
      await go({ to: "two", name: "sub/" }, over);
      await work(words);
      if (words === "4 stayed") await p.shot("files-stayed");
    }
    same(Object.keys(await all("two")), ["sub/b.txt", `sub/moved/${evil}`, "sub/moved/e/y.txt", "sub/moved/x.txt"]);
    same(Object.keys(await all("one")).length, 5);
    // what is said of a file
    await p.click("tr[data-act=file]:has-text('b.txt')");
    await p.click("#side >> text=Change details");
    await p.fill("dialog [name=type]", "text/csv");
    await p.click("dialog [data-act=addpair][data-arg=tag]");
    await p.fill("dialog [name=tag-name]", "for: whom");
    await p.fill("dialog [name=tag-value]", "a=b");
    await p.click("dialog [data-act=addpair][data-arg=meta]");
    await p.fill("dialog [name=meta-name]", "By");
    await p.fill("dialog [name=meta-value]", evil);
    await p.click("dialog summary");
    await p.fill("dialog [name=cache-control]", "no-store");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog .err:has-text('small letters')");
    await p.fill("dialog [name=meta-name]", "by");
    await p.shot("files-details");
    await p.click("dialog button.main");
    await p.toast("Saved");
    await p.waitForSelector("#side dl:has-text('for: whom: a=b')");
    const said = await p.innerText("#side dl");
    same([said.includes("text/csv"), said.includes("cache-control: no-store"), said.includes(`by: ${evil}`), await p.locator("main img, #side img").count(), (await all("one"))["b.txt"]], [true, true, true, 0, "in b.txt"]);
    // one that was replaced meanwhile isn't changed
    await p.click("#side >> text=Change details");
    await p.fill("dialog [name=type]", "text/html");
    await p.evaluate(() => fetch(fileUrl("b.txt"), { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: "newer" }));
    await p.click("dialog button.main");
    await p.waitForSelector("dialog .err:has-text('changed meanwhile')");
    await ended(p);
  },
  async "texts, sound and films are shown, and nothing that is stored runs"() {
    const server = await serve(), p = await open(server), { all } = await samples();
    await p.waitForSelector(".tiles");
    const rate = 8000, wav = Buffer.alloc(44 + 60 * rate, 128); // a minute of silence
    wav.write("RIFF", 0); wav.writeUInt32LE(wav.length - 8, 4); wav.write("WAVEfmt ", 8); wav.writeUInt32LE(16, 16); wav.writeUInt16LE(1, 20); wav.writeUInt16LE(1, 22); wav.writeUInt32LE(rate, 24); wav.writeUInt32LE(rate, 28); wav.writeUInt16LE(1, 32); wav.writeUInt16LE(8, 34); wav.write("data", 36); wav.writeUInt32LE(wav.length - 44, 40);
    const script = "<script>alert(1)</script>", html = `<!DOCTYPE html><html><body onload=alert(1)>${script}<img src=x onerror=alert(1)>`;
    // [name, type, content]: pages under every name and type that a browser could be made to believe
    const files = [["readme.md", "", "# Heron\n\nü " + script], ["table.csv", "text/csv", "a,b\n1,2"], ["long.log", "", "line ü\n".repeat(60_000)], ["silence.wav", "", wav], ["LICENSE", "", "Free"], ["bin", "", Buffer.from([1, 0, 2])],
      ["page.html", "text/html", html], ["page.png", "text/html", html], ["page.txt", "text/plain", html], ["x.xhtml", "application/xhtml+xml", `<html xmlns="http://www.w3.org/1999/xhtml">${script}</html>`], ["d.svg", "image/svg+xml", all["drawing.svg"]], ["image.png", "image/png", html], ["film.mp4", "video/mp4", html], ["song.mp3", "audio/mpeg", html], ["false.pdf", "application/pdf", html], ["s.js", "text/javascript", "alert(1)"], ["m", "multipart/x-mixed-replace; boundary=x", `--x\r\nContent-Type: text/html\r\n\r\n${html}\r\n--x--`], ["r", "text/html\r\nRefresh: 0", html], ["xslt.xml", "text/xml", `<?xml-stylesheet href="/file?bucket=box&key=d.svg&view=text"?><a/>`]];
    await p.evaluate(async files => {
      await askFiles("make", { bucket: "box" }); F.bucket = "box";
      for (const [k, t, b] of files) await fetch(fileUrl(k, "&type=" + encodeURIComponent(t)), { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: typeof b === "string" ? b : Uint8Array.from(atob(b.base64), c => c.charCodeAt(0)) });
      // a film of our own making
      const c = Object.assign(document.createElement("canvas"), { width: 64, height: 48 }), g = c.getContext("2d"), r = new MediaRecorder(c.captureStream(30), { mimeType: "video/webm" }), parts = [];
      r.ondataavailable = e => parts.push(e.data);
      const over = new Promise(ok => r.onstop = ok); r.start();
      for (let i = 0; i < 20; i++) { g.fillStyle = `rgb(${i * 12},90,90)`; g.fillRect(0, 0, 64, 48); await new Promise(ok => setTimeout(ok, 30)) }
      r.stop(); await over;
      await fetch(fileUrl("film.webm"), { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: new Blob(parts) });
    }, files.map(([k, t, b]) => [k, t, typeof b === "string" ? b : { base64: b.toString("base64") }]));
    await p.screen("files");
    const look = async name => { await p.evaluate(() => closeSide()); await p.locator("tr[data-act=file]").filter({ has: p.locator(`td.cut[title="${name}"]`) }).click(); await p.waitForSelector(`#side h2:text-is('${name}')`) };
    await look("readme.md");
    await p.waitForSelector("#look pre");
    same([await p.textContent("#look pre"), await p.locator("#look pre *").count()], ["# Heron\n\nü " + script, 0]);
    await p.shot("files-text");
    await look("long.log");
    await p.waitForSelector("#look:has-text('The first 256 KB of')");
    same([/\ufffd/.test(await p.textContent("#look pre")), (await p.textContent("#look pre")).length > 220_000], [false, true]);
    await look("LICENSE");
    await p.click("#look >> text=Show as text");
    await p.waitForSelector("#look pre:text('Free')");
    p.refused = true;
    await look("bin");
    await p.click("#look >> text=Show as text");
    await p.waitForSelector("#look:has-text('This is no text')");
    // sound and films, and jumping in them
    const parts = [];
    p.on("response", r => { if (/silence/.test(r.url())) parts.push(r.status()) });
    await look("silence.wav");
    await p.waitForFunction(() => document.querySelector("#look audio")?.duration === 60);
    await p.evaluate(() => new Promise(ok => { const a = document.querySelector("#look audio"); a.onseeked = ok; a.currentTime = 55 }));
    same([parts.every(s => s === 206), await p.evaluate(() => document.querySelector("#look audio").currentTime)], [true, 55]);
    await look("film.webm");
    await p.waitForFunction(() => document.querySelector("#look video")?.videoWidth === 64);
    await p.shot("files-film");
    const range = h => p.evaluate(async h => { const r = await fetch(fileUrl("table.csv"), { headers: h }); return [r.status, r.headers.get("content-range"), r.ok ? await r.text() : ""] }, h);
    const tag = await p.evaluate(async () => (await fetch(fileUrl("table.csv"))).headers.get("etag"));
    same([await range({ Range: "bytes=4-5" }), await range({ Range: "bytes=-1", "If-Range": tag }), await range({ Range: "bytes=4-", "If-Range": '"other"' }), await range({ Range: "bytes=99-" })], [[206, "bytes 4-5/7", "1,"], [206, "bytes 6-6/7", "2"], [200, null, "a,b\n1,2"], [416, "bytes */7", ""]]);
    // every way to every file, in the panel and in a tab of its own: no script runs, no page of it is made
    for (const [name] of files) { await look(name); if (await p.locator("#look [data-act=astext]").count()) await p.click("#look [data-act=astext]"); await wait(60) }
    const heads = await p.evaluate(async names => { const o = []; for (const k of names) for (const v of ["", "&view=1", "&view=text", "&view=text/html"]) { const r = await fetch(fileUrl(k, v)); o.push([k + v, r.status, r.headers.get("content-type"), r.headers.get("x-content-type-options"), r.headers.get("content-security-policy") || "", r.headers.get("refresh")]); } return o }, files.map(f => f[0]));
    const safe = /^(application\/octet-stream|text\/plain; charset=utf-8|image\/png|video\/mp4|audio\/(mpeg|wav))$/;
    same(heads.filter(([, status, kind, sniff, policy, more]) => !safe.test(kind) || sniff !== "nosniff" || more !== null || !(status > 299 || /sandbox/.test(policy)) || !/default-src 'none'/.test(policy)), []);
    const tab = await p.context().newPage(), ran = [];
    tab.on("dialog", d => { ran.push(tab.url()); d.dismiss() });
    for (const [k] of files) for (const v of ["&view=1", "&view=text"]) {
      await tab.goto(`${server.base}/file?bucket=box&key=${encodeURIComponent(k)}${v}`).catch(() => {});
      await wait(30);
      if (await tab.evaluate(() => !!document.querySelector("script, svg, [onload], [onerror]")).catch(() => false)) ran.push(k + v);
    }
    same(ran, []);
    await tab.close();
    same(p.wrong.filter(w => !/40[03]|416|ERR_|net::/.test(w)), []);
  },
  async "large files go in parts, and go on where they stopped"() {
    const server = await serve(), p = await open(server), dir = mkdtempSync(tmpdir() + "/parts-"), path = dir + "/large.bin", content = Buffer.alloc(5_300_000);
    for (let i = 0; i < content.length; i += 4) content.writeUInt32LE(i * 2654435761 >>> 0, i);
    writeFileSync(path, content);
    await p.waitForSelector(".tiles");
    const small = () => p.evaluate(() => Object.assign(UP, { whole: 1_000_000, part: 1_048_576, pause: 50 }));
    await p.evaluate(() => askFiles("make", { bucket: "box" }));
    await small();
    await p.screen("files");
    const sent = [], right = () => p.evaluate(async () => { const b = new Uint8Array(await (await fetch(fileUrl("large.bin"))).arrayBuffer()); return [b.length, Array.from(new Uint8Array(await crypto.subtle.digest("SHA-256", b))).map(x => x.toString(16).padStart(2, "0")).join("")] });
    const want = [content.length, (await import("node:crypto")).createHash("sha256").update(content).digest("hex")];
    // the line breaks twice at the third part: it comes again by itself
    let breaks = 2;
    await p.route("**/file?*part=*", r => { const n = +new URL(r.request().url()).searchParams.get("part"); if (n === 3 && breaks-- > 0) return r.abort(); sent.push(n); return r.continue() });
    await choose(p, [path]);
    await stored(p, 1);
    same([[...sent].sort(), await right()], [[1, 2, 3, 4, 5, 6], want]);
    // the tab is closed in the middle: the same file, chosen again, goes on
    await p.evaluate(() => askFiles("remove", { bucket: "box", keys: ["large.bin"] }));
    await p.evaluate(() => { UP.tries = 0; UP.slots = 1 });
    sent.length = 0; breaks = 1;
    await choose(p, [path]);
    await p.waitForSelector(".up .bad:has-text('The connection breaks')");
    await p.shot("files-broken");
    same([sent, await p.evaluate(async () => (await askFiles("there", { bucket: "box", keys: ["large.bin"] })).keys)], [[1, 2], []]);
    await p.reload();
    await small();
    await p.waitForSelector("[data-act=upload]");
    sent.length = 0;
    await choose(p, [path]);
    await p.toast("Going on with large.bin");
    await stored(p, 1);
    same([[...sent].sort(), await right(), await p.evaluate(() => localStorage.length)], [[3, 4, 5, 6], want, 0]);
    // stopped: nothing is left of it
    await p.unroute("**/file?*part=*");
    await p.route("**/file?*part=*", async r => { await wait(300); await r.continue().catch(() => {}) });
    await p.click("[data-act=clearups]");
    await choose(p, [path]);
    await p.click("dialog button:text('Replace')");
    await p.waitForFunction(() => F.ups[0]?.parts?.some(p => p.state === "done"));
    await p.click("[data-act=stopup]");
    await p.waitForSelector(".up:has-text('Stopped')");
    await p.waitForFunction(async () => (await api("look", { count: "uploads", $db: "kalkidb_files" })).n === 0);
    same([await right(), await p.evaluate(() => localStorage.length)], [want, 0]);
    same(p.wrong.filter(w => !/ERR_/.test(w)), []);
  },
  async "several files come as one zip"() {
    const server = await serve(), p = await open(server);
    await p.waitForSelector(".tiles");
    const all = { "a/ü.txt": "one", "a/b/empty": "", "a/b/large.bin": "kalki".repeat(300_000), "a/../../evil.txt": "inside", "z.txt": "alone" };
    await p.evaluate(async all => { await askFiles("make", { bucket: "box" }); F.bucket = "box"; for (const [k, v] of Object.entries(all)) await fetch(fileUrl(k), { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: v }) }, all);
    await p.screen("files");
    const take = async (picks, name) => {
      for (const n of picks) await p.check(`tr:has(td.cut[title="${n}"]) input`);
      const [d] = await Promise.all([p.waitForEvent("download"), p.click("[data-act=zipfiles]")]);
      same(d.suggestedFilename(), name);
      const o = execFileSync("python3", ["-c", "import json, sys, zipfile\nz = zipfile.ZipFile(sys.argv[1])\nassert z.testzip() is None\nprint(json.dumps({n: z.read(n).decode() for n in z.namelist()}))", await d.path()], { maxBuffer: 1 << 26 });
      await p.click("[data-act=unpick]");
      return JSON.parse(o);
    };
    const { "z.txt": z, ...a } = all, clean = o => Object.fromEntries(Object.entries(o).map(([k, v]) => [k.replaceAll("..", "__"), v]).sort());
    same(Object.entries(await take(["a/"], "a.zip")).sort(), Object.entries(clean(a)));
    same(Object.entries(await take(["a/", "z.txt"], "box.zip")).sort(), Object.entries(clean(all)));
    p.refused = true;
    same(await p.evaluate(async () => (await fetch("/file?zip=0123")).status), 404);
    p.wrong = p.wrong.filter(w => !/404/.test(w));
    await ended(p);
  },
  async "older versions and deleted files are seen and brought back"() {
    const free = await freePort(), server = await serve("--auth", "--s3", `127.0.0.1:${free}`), p = await begin(server), html = "<script>alert(1)</script><img src=x onerror=alert(1)>";
    const key = await p.evaluate(async () => { await askFiles("make", { bucket: "box" }); F.bucket = "box"; const k = await askS3Keys("create", { label: "all", access: [{ bucket: null, level: "manage" }] }); return { id: k.id, secret: k.secret } });
    const put = (k, body, type = "text/plain") => p.evaluate(async ([k, body, type]) => { const r = await fetch(fileUrl(k, "&type=" + type), { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body }); if (!r.ok) throw Error(await r.text()) }, [k, body, type]);
    const now = k => p.evaluate(async k => { const r = await fetch(fileUrl(k)); return r.ok ? r.text() : r.status }, k);
    await p.screen("files");
    same(await p.locator("[data-act=goners]").count(), 0);
    await s3(free, key, "PUT", "/box", "versioning=", '<VersioningConfiguration xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Status>Enabled</Status></VersioningConfiguration>');
    await put("a/note.txt", "the first");
    await put("a/note.txt", html, "text/html");
    await put("a/note.txt", "the third one");
    await put("a/note.txt.old", "another file");
    for (let i = 0; i < 5; i++) await put(`many/${i}`, "x");
    await p.evaluate(() => newFolder());
    await p.click("tr[data-act=folder]:has-text('a/')");
    const open = async () => { await p.evaluate(() => closeSide()); await p.click(`tr:has(td.cut[title="a/note.txt"])`); await p.waitForSelector("#olds .did") }, rows = () => p.locator("#olds .did").count(), nth = n => p.locator("#olds .did").nth(n);
    await open();
    same([await rows(), /The file now.*Shown above/s.test(await nth(0).innerText())], [3, true]);
    await p.shot("files-versions");
    // each can be looked at and downloaded, and a page among them is only text
    await nth(1).locator("text=Look").click();
    await p.waitForSelector("#side >> text=An older version");
    if (await p.locator("#look [data-act=astext]").count()) await p.click("#look [data-act=astext]");
    await p.waitForSelector("#look pre:has-text('alert')");
    same([await p.textContent("#look pre"), await p.locator("#look pre *").count()], [html, 0]);
    await p.shot("files-version-old");
    const [d] = await Promise.all([p.waitForEvent("download"), nth(2).locator("text=Download").click()]);
    same(readFileSync(await d.path(), "utf8"), "the first");
    // the first is the file again, and what was there becomes older
    await nth(2).locator("text=Bring back").click();
    await p.toast("It is the file now");
    await p.waitForFunction(() => document.querySelectorAll("#olds .did").length === 4);
    same(await now("a/note.txt"), "the first");
    await nth(1).locator("text=Delete").click();
    await p.click("dialog button.danger");
    await p.waitForSelector("dialog", { state: "hidden" });
    await open();
    same([await rows(), await now("a/note.txt")], [3, "the first"]);
    // deleted: gone from the list, there among the deleted, and back with one press
    await p.click("#side >> [data-act=delfile]");
    await p.waitForSelector("dialog:has-text('it can be brought back')");
    await p.click("dialog button.danger");
    await p.waitForFunction(() => document.querySelectorAll("tr[data-act=file]").length === 1);
    p.refused = true;
    same(await now("a/note.txt"), 404);
    await p.click("[data-act=goners]");
    await p.waitForSelector("tr[data-act=gonefile]");
    same(await names(p), ["note.txt"]);
    await p.click("tr[data-act=gonefile]");
    await p.waitForSelector("#side:has-text('This file was deleted') #olds .did:nth-of-type(4)");
    await p.shot("files-deleted");
    await p.click("#side >> [data-act=undelete]");
    await p.toast("The file is there again");
    same(await now("a/note.txt"), "the first");
    await p.click("[data-act=goners]");
    // a whole folder: deleted, and all of it back
    await p.evaluate(() => { openFolder(""); return newFolder() });
    await p.check('tr:has(td.cut[title="many/"]) input');
    await p.click("[data-act=delfiles]");
    await p.waitForSelector("dialog:has-text('can be brought back')");
    await p.fill("dialog [name=name]", "box");
    await p.click("dialog button.danger");
    await p.waitForFunction(() => document.querySelectorAll("tr[data-act=folder]").length === 1);
    await p.click("[data-act=goners]");
    await p.waitForFunction(() => document.querySelectorAll("tr[data-act=gonefile]").length === 5);
    for (const i of [0, 1, 2, 3, 4]) await p.check(`tr:has(td.cut[title="many/${i}"]) input`);
    await p.click("[data-act=undeletes]");
    await p.waitForSelector("text=No deleted files");
    same([await now("many/0"), await now("many/4")], ["x", "x"]);
    // someone who may only see files looks at versions, and changes none
    await p.run(`{ createUser: "looks", pwd: "a long password", roles: [{ role: "read", db: "kalkidb_files" }] }`);
    const q = await openAs(server, "looks", "a long password");
    const ids = await q.evaluate(async () => (await askFiles("versions", { bucket: "box", key: "a/note.txt" })).files.map(f => f.version));
    same(await q.evaluate(async v => { const no = (...d) => askFiles(...d).then(() => "yes", e => /may not change/.test(e.message) ? "no" : e.message); return [await no("bringBack", { bucket: "box", key: "a/note.txt", version: v }), await no("endVersion", { bucket: "box", key: "a/note.txt", version: v }), await no("undelete", { bucket: "box", keys: ["a/note.txt"] }), (await fetch(`/file?bucket=box&key=a/note.txt&version=${v}`)).status, (await fetch(`/file?bucket=box&key=a/note.txt&version=00`)).status > 399] }, ids[1]), ["no", "no", "no", 200, true]);
    await q.context().close();
    p.wrong = p.wrong.filter(w => !/404/.test(w));
    await ended(p);
  },
  async "rights for files are given on the page Users"() {
    const free = await freePort(), server = await serve("--auth", "--s3", `127.0.0.1:${free}`), boss = await begin(server, "users"), pwd = "a long password";
    await boss.click("[data-act=adduser]");
    await boss.fill("dialog [name=user]", "clerk");
    await boss.fill("dialog [name=pwd]", pwd);
    await boss.selectOption("dialog [name=role]", "files read");
    await boss.click("dialog button.main");
    await boss.toast("User clerk added");
    await boss.waitForSelector("tr:has-text('clerk'):has-text('See stored files')");
    await boss.evaluate(async () => { await askFiles("make", { bucket: "box" }); F.bucket = "box"; await fetch(fileUrl("a.txt"), { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: "a" }) });
    const p = await open(server), rights = async t => { await boss.click("tr:has-text('clerk') [data-act=filesright]"); await boss.selectOption("dialog [name=role]", t); await boss.click("dialog button.main"); await boss.toast("Saved"); await p.screen("overview").catch(() => {}); await p.screen("files") };
    p.refused = true;
    await p.evaluate(pwd => api("signin", { user: "clerk", db: "admin", pwd }), pwd);
    await p.reload();
    await p.waitForSelector(".who");
    await p.screen("files");
    await p.waitForSelector("text=Your user may see files, but not change them");
    await p.shot("files-reader");
    same([await names(p), await p.locator("[data-act=upload]").count()], [["a.txt"], 0]);
    await rights("readWrite");
    await p.waitForSelector("[data-act=upload]");
    same(await p.evaluate(async () => { const r = await askFiles("remove", { bucket: "box", keys: ["a.txt"] }), direct = await api("command", { delete: "objects", deletes: [{ q: {}, limit: 0 }], $db: "kalkidb_files" }); return [r.n, direct.code] }), [1, 13]);
    await rights("");
    await p.waitForSelector(".say.bad:has-text('Your user may not see files')");
    // a link that takes a file, for whoever has it: this name and no other
    await boss.screen("files");
    await boss.run('{ manageS3Keys: "create", label: "reads", access: [{ bucket: "box", level: "read" }] }');
    await boss.click("[data-act=uplink]");
    await boss.waitForSelector("dialog:has-text('A link needs a key')");
    await boss.click("dialog button:text('Cancel')");
    await boss.run('{ manageS3Keys: "create", label: "writes", access: [{ bucket: "box", level: "write" }] }');
    await boss.click("[data-act=uplink]");
    await boss.fill("dialog [name=key]", "in/ü 1.txt");
    await boss.click("dialog button.main");
    await boss.waitForSelector("dialog h2:text('The link')");
    await boss.shot("files-uplink");
    const link = (await boss.locator("dialog .copy code").first().textContent()).trim(), send = async (l, body) => (await fetch(l, { method: "PUT", body })).status;
    same([await send(link, "sent"), await send(link.replace("1.txt", "2.txt"), "no"), (await fetch(link)).status], [200, 403, 403]);
    same(await boss.evaluate(async () => (await fetch(fileUrl("in/ü 1.txt"))).text()), "sent");
    // a file that anyone may read shows its plain address
    await p.context().close();
    await ended(boss);
  },
  async "files need their rights, and a page of ours"() {
    const server = await serve("--auth"), boss = await begin(server, "files"), say = "a long password";
    await boss.evaluate(async () => { await askFiles("make", { bucket: "photos" }); F.bucket = "photos"; await fetch(fileUrl("a.txt"), { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: "a" }) });
    for (const [user, role, db] of [["looks", "read", "kalkidb_files"], ["other", "readWrite", "shop"], ["writes", "readWriteAnyDatabase", "admin"], ["own", "readWrite", "kalkidb_files"]]) await boss.run(`{ createUser: "${user}", pwd: "${say}", roles: [{ role: "${role}", db: "${db}" }] }`);
    const url = `${server.base}/file?bucket=photos&key=a.txt`, may = {};
    for (const user of ["looks", "other", "writes", "own"]) {
      const p = await open(server);
      p.refused = true;
      await p.evaluate(([user, pwd]) => api("signin", { user, db: "admin", pwd }), [user, say]);
      await p.reload();
      await p.waitForSelector(".who");
      await p.screen("files");
      may[user] = [await p.locator("tr[data-act=file]").count(), await p.locator("[data-act=upload]").count(), ...await p.evaluate(async () => { const at = "/file?bucket=photos&key=", ask = d => askFiles(...d).then(() => "yes", () => "no");
        return [(await fetch(at + "a.txt")).status, (await fetch(at + "b.txt", { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: "b" })).status, await ask(["remove", { bucket: "photos", keys: ["b.txt"] }]), await ask(["make", { bucket: "z-of-" + ME.user }])] })];
      await p.context().close();
    }
    same(may, { looks: [1, 0, 200, 403, "no", "no"], other: [0, 0, 403, 403, "no", "no"], writes: [1, 1, 200, 200, "yes", "yes"], own: [1, 1, 200, 200, "yes", "yes"] });
    // without a sign-in, from another website, or as a form would send it
    const cookie = (await boss.context().cookies()).map(c => `${c.name}=${c.value}`).join("; "), post = { method: "POST", body: "x" }, bin = { "Content-Type": "application/octet-stream" };
    const status = async (headers, more = {}) => (await fetch(url, { headers, ...more })).status;
    same([await status({}), await status({ cookie }), await status({ cookie, "Sec-Fetch-Site": "cross-site" }), await status({ cookie, "Sec-Fetch-Site": "same-site" }), await status({ cookie, Origin: "http://evil.example", ...bin }, post), await status({ cookie, "Content-Type": "text/plain" }, post), await status({ ...bin }, post), await status({ cookie, ...bin }, post)], [401, 200, 403, 403, 403, 403, 401, 200]);
    same(boss.wrong, []);
  },
  async "keys for programs that store files, and links"() {
    const free = await freePort(), server = await serve("--auth", "--s3", `127.0.0.1:${free}`), p = await begin(server, "files");
    await p.evaluate(async () => { await askFiles("make", { bucket: "photos" }); F.bucket = "photos"; await fetch(fileUrl("a b/ü+%.txt", "&type=text/plain"), { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: "hello" }) });
    await p.click("[role=tab]:text('Keys')");
    await p.waitForSelector("text=There are no keys yet");
    await p.click("[data-act=news3key]");
    await p.fill("dialog [name=label]", "Shop <img src=x>");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog .err:text('Choose a bucket')");
    await p.selectOption("dialog [name=place]", "photos");
    await p.selectOption("dialog [name=level]", "write");
    await p.shot("files-key-new");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog:has-text('Copy the secret now')");
    const [id, secret] = (await p.locator("dialog .copy code").allTextContents()).map(s => s.trim());
    same([/^[A-Z0-9]{20}$/.test(id), secret.length], [true, 40]);
    await p.shot("files-key");
    await p.click("text=I have the secret");
    await p.waitForSelector("tr[data-act=s3key]:has-text('Active')");
    await p.waitForFunction(s => !document.documentElement.innerHTML.includes(s), secret);
    same(await p.locator("main img[src=x]").count(), 0);
    await p.shot("files-keys");
    await p.click("[role=tab]:text('Use from programs')");
    await p.waitForSelector(`text=http://localhost:${free}`);
    await p.shot("files-use");
    // a link works for whoever has it, for this file alone, until its key is stopped
    await p.click("[role=tab]:text('Files')");
    await p.click("tr[data-act=folder]");
    await p.click("tr[data-act=file]");
    await p.click("#side >> text=Copy link");
    await p.selectOption("dialog [name=seconds]", "900");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog h2:text('The link')");
    await p.shot("files-link");
    const link = (await p.textContent("dialog .copy code")).trim(), get = async l => { const r = await fetch(l); return [r.status, r.ok ? await r.text() : ""] };
    same([await get(link), (await get(link.replace("a%20b", "a%20c")))[0], (await get(link.replace("Expires=900", "Expires=901")))[0]], [[200, "hello"], 403, 403]);
    await p.click("dialog button:text('Close')");
    await p.click("[role=tab]:text('Keys')");
    await p.click("tr[data-act=s3key]");
    await p.click("#side >> text=Stop");
    await p.toast("Stopped");
    same((await get(link))[0], 403);
    await p.click("tr[data-act=s3key]");
    await p.click("#side >> text=Change");
    same([await p.inputValue("dialog [name=place]"), await p.inputValue("dialog [name=level]")], ["photos", "write"]);
    await p.fill("dialog [name=from]", "10.0.0.0/8");
    await p.click("dialog button.main");
    await p.toast("Saved");
    await p.click("tr[data-act=s3key]");
    await p.waitForSelector("#side >> text=10.0.0.0/8");
    await p.click("#side >> text=Delete");
    await p.fill("dialog [name=name]", "Shop <img src=x>");
    await p.click("dialog button.danger");
    await p.toast("Key deleted");
    await ended(p);
  },

  async "every screen in both themes and at every width"() {
    const server = await serve(), first = await open(server);
    await first.waitForSelector(".tiles");
    await first.run(`{ insert: "a_collection_with_quite_a_long_name", documents: [${Array.from({ length: 60 }, (_, i) => `{ _id: ${i}, name: "row ${i}", text: "${"long ".repeat(40)}", list: [1, 2, 3], at: ISODate("2026-01-02T03:04:05Z") }`)}] }`, "a_database_with_a_long_name");
    await first.screen("files");
    await first.evaluate(async () => { await askFiles("make", { bucket: "a-bucket-with-quite-a-long-name-for-one" }); openBucket("a-bucket-with-quite-a-long-name-for-one") });
    await first.evaluate(async () => { for (const k of ["2026/may/report.pdf", "heron.png", `${"a long name ".repeat(12)}.txt`]) await fetch(fileUrl(k), { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: "x".repeat(5000) }) });
    await ended(first);
    for (const theme of ["light", "dark"]) for (const width of [1360, 768, 390, 360]) {
      const p = await open(server, { width, theme });
      for (const s of SCREENS) {
        await p.screen(s);
        if (s === "collections" && await p.locator("tr[data-act=doc]").count() === 0) { await p.click("text=a_collection_with_quite_a_long_name >> nth=0"); await p.waitForSelector("tr[data-act=doc], .docs") }
        same([s, theme, width, "too wide by", await p.evaluate(() => Math.max(0, document.documentElement.scrollWidth - innerWidth))], [s, theme, width, "too wide by", 0]);
        const faint = await p.evaluate(contrast);
        same([s, theme, width, faint], [s, theme, width, []]);
        await p.shot(`${s}-${theme}-${width}`);
      }
      await ended(p);
    }
  },

  async "requests share connections, and none is lost or sent twice"() {
    const server = await serve(), p = await open(server), made = [];
    await p.waitForSelector(".tiles");
    p.on("requestfinished", r => made.push(r.timing().connectStart >= 0));
    await wait(4000);
    if (made.length < 4 || made.filter(x => x).length > 1) throw Error(`${made.filter(x => x).length} connections for ${made.length} requests`);
    // the server hangs up after 5 seconds: requests just then
    await p.screen("users");   // it asks for nothing by itself
    const waits = [4900, 4980, 4995, 5000, 5005, 5020, 5100];
    const found = await p.evaluate(async waits => {
      let n = 0;
      for (const ms of waits) {
        await Promise.all([1, 2, 3, 4].map(() => look("shop", { ping: 1 })));
        await new Promise(r => setTimeout(r, ms));
        await Promise.all([1, 2, 3, 4].map(() => cmd("shop", { insert: "once", documents: [{ n: n++ }] })));
      }
      return Number((await look("shop", { count: "once" })).n);
    }, waits);
    same(found, waits.length * 4);
    await ended(p);
  },

  async "it only asks while someone looks"() {
    const server = await serve(), p = await open(server), asked = [];
    await p.waitForSelector(".tiles");
    p.on("request", r => asked.push(r.url()));
    await wait(5000);
    const seen = asked.length, up = () => p.textContent("#up"), was = await up();
    await p.waitForFunction(was => document.querySelector("#up").textContent !== was, was);
    if (seen < 2 || seen > 15) throw Error(`${seen} requests in 5 seconds`);
    await p.evaluate(() => { Object.defineProperty(document, "hidden", { get: () => true }); Object.defineProperty(document, "visibilityState", { get: () => "hidden" }); document.dispatchEvent(new Event("visibilitychange")) });
    await wait(500);
    asked.length = 0;
    await wait(4000);
    same(asked, []);
    await ended(p);
  },

  async "slow queries, running operations and the past"() {
    const server = await serve(), p = await open(server);
    await p.waitForSelector(".tiles");
    // enough of them that looking at all takes longer than 1 ms
    for (let k = 0; k < 8; k++) await p.run(`{ insert: "orders", documents: [${Array.from({ length: 20000 }, (_, i) => `{ _id: ${k * 20000 + i}, city: "c${i % 500}", pad: "${"x".repeat(60)}" }`)}] }`, "shop");
    await p.evaluate(() => own("limit", { ms: 1 }));
    for (let i = 0; i < 3; i++) await p.run(`{ find: "orders", filter: { city: "c${i}" } }`, "shop");
    await p.screen("slow-queries");
    await p.click("tr[data-act=slow]:has-text('Add an index')");
    await p.waitForSelector("text=This index would help");
    await p.shot("slow-query");
    // why something took long: it had to wait for a transaction, a lock or the disk
    same(/The server's own work[^]*Flushing to disk/.test(await p.innerText("main")), true);
    await p.click("button:text('Create')");
    await p.waitForFunction(async () => (await list("shop", { listIndexes: "orders" })).some(i => i.name === "city_1"));
    // one that would never end
    const other = await open(server), endless = other.run(`{ find: "orders", filter: { $where: "while (true) {}" } }`, "shop").catch(e => e.message);
    await p.screen("connections");
    await p.click("tr:has-text('while (true)') [data-act=stop]");
    await p.shot("stop");
    await p.click("dialog button.danger, dialog button.main");
    await p.toast("Operation stopped");
    same(/interrupted/.test(await endless), true);
    await ended(other);
    await p.screen("overview");
    await wait(5500);
    for (const r of ["1 hour", "24 hours", "Live"]) { await p.click(`button:text('${r}')`); await p.waitForSelector(`button[aria-pressed=true]:text('${r}')`); await wait(400); await p.shot("past-" + r[0]); same(/NaN|undefined/.test(await p.innerText("main")), false) }
    await ended(p);
  },

  async "what slow operations waited for"() {
    const server = await serve(), p = await open(server);
    await p.waitForSelector(".tiles");
    await p.run(`{ insert: "birds", documents: [{ _id: 1 }] }`, "shop");
    await p.run(`{ fsync: 1, lock: true }`);
    const other = await open(server), late = other.run(`{ insert: "birds", documents: [{ _id: 2 }], writeConcern: { w: 1, j: true } }`, "shop");
    await wait(300);
    await p.run(`{ fsyncUnlock: 1 }`);
    await late;
    await p.screen("slow-queries");
    await p.waitForSelector("td:has-text('The lock of fsync')");
    await p.shot("waits");
    await p.click("tr[data-act=slow]:has-text('insert')");
    await p.waitForSelector("text=/The lock of fsync: [0-9]+ ms on average/");
    await p.shot("waits-one");
    await ended(other); await ended(p);
  },

  async "a replica set"() {
    const server = await serve("--replSet", "r"), p = await open(server);
    await p.waitForSelector("main .head h1");
    p.refused = true;   // the set has no members yet
    await p.screen("replication");
    await p.waitForSelector("text=rs.initiate()");
    await p.shot("replica-set-new");
    await p.run(`{ replSetInitiate: { _id: "r", members: [{ _id: 0, host: "127.0.0.1:${server.port}" }] } }`);
    await wait(1500);
    await p.click("text=Refresh");
    await p.waitForSelector(`text=127.0.0.1:${server.port}`);
    await p.waitForSelector("text=/primary/i");
    await p.shot("replica-set");
    await ended(p);
  },
};

/** Texts whose contrast is under WCAG's 4.5 (3 if large). Runs in the page. */
function contrast() {
  const canvas = document.createElement("canvas").getContext("2d", { willReadFrequently: true });
  const rgba = c => { canvas.clearRect(0, 0, 1, 1); canvas.fillStyle = c; canvas.fillRect(0, 0, 1, 1); const [r, g, b, a] = canvas.getImageData(0, 0, 1, 1).data; return [r, g, b, a / 255] };
  const over = (top, under) => under.map((u, i) => i < 3 ? top[i] * top[3] + u * (1 - top[3]) : 1);
  const light = c => c.slice(0, 3).map(v => (v /= 255) <= .04045 ? v / 12.92 : ((v + .055) / 1.055) ** 2.4).reduce((s, v, i) => s + v * [.2126, .7152, .0722][i], 0);
  const found = new Set();
  for (const e of document.querySelectorAll("body *")) {
    if (![...e.childNodes].some(n => n.nodeType === 3 && n.textContent.trim()) || !e.checkVisibility({ opacityProperty: true, visibilityProperty: true }) || e.closest(":disabled, svg, [aria-hidden=true]")) continue;
    const up = []; for (let x = e; x; x = x.parentElement) up.push(x);
    const back = up.reverse().reduce((under, x) => over(rgba(getComputedStyle(x).backgroundColor), under), [255, 255, 255, 1]);
    const s = getComputedStyle(e), [a, b] = [light(over(rgba(s.color), back)), light(back)].sort((x, y) => y - x), ratio = (a + .05) / (b + .05), px = parseFloat(s.fontSize);
    if (ratio < (px >= 24 || px >= 18.66 && s.fontWeight >= 700 ? 3 : 4.5)) found.add(`${ratio.toFixed(2)} "${e.textContent.trim().slice(0, 30)}"`);
  }
  return [...found];
}

/** A process that a signal killed has no exit code. */
function gone(process) { return process.exitCode !== null || process.signalCode !== null }

let failed = 0;
try {
  for (const [name, f] of Object.entries(tests).filter(([n]) => n.includes(only))) {
    let error;
    try { await f() } catch (e) { error = e; failed++; if (shots) for (const x of browser.contexts()) for (const p of x.pages()) await p.screenshot({ path: `${shots}/failed-${failed}.png` }) }
    for (const x of browser.contexts()) await x.close();
    console.log(JSON.stringify({ id: "dashboard / " + name, area: "Users and security", feature: "Dashboard", status: error ? "fail" : "pass", detail: error ? `line ${/dashboard\.mjs:(\d+)/.exec(error.stack)?.[1]}: ${error.message}`.replace(/\x1b\[\d+m/g, "").slice(0, 700) : "" }));
  }
  for (const s of servers) if (/panicked/.test(s.log) || gone(s.process)) { failed++; console.error("a server stopped or failed inside: " + s.log) }
} finally {
  await browser.close();
  for (const s of servers) {
    if (!gone(s.process)) { const exit = new Promise(r => s.process.on("exit", r)); s.process.kill(); await exit }   // one that has ended says so no more
    rmSync(s.home, { recursive: true });
  }
}
process.exit(failed ? 1 : 0);
