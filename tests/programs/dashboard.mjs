#!/usr/bin/env node
// Uses the dashboard in a real browser as a person would, on servers of its own: every screen, both themes, down to a phone's width.
// Needs Playwright (`npm install playwright && npx playwright install chromium`).
// usage: node tests/programs/dashboard.mjs [--binary target/release/kalkidb] [--shots <folder>] [--only <word>]
import { spawn } from "node:child_process";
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
const stored = (p, n) => p.waitForSelector(`.ups:has-text('${n} of ${n} file')`);
const names = p => p.locator("main .col tbody tr td.cut:nth-child(2)").allTextContents();
/** Has the page hear of file storage what `change` makes of the server's answers: states that take days, or a broken disk. It gets the
 *  numbers of the look, the document of filesStatus and that of the health, and changes them. */
const pretend = (p, change) => p.evaluate(change => {
  const real = window.realFetch ??= window.fetch, f = eval(change);
  let looks = 0;
  window.fetch = async (url, o) => {
    const asked = o?.body && /look|storage/.test(url) ? decode(o.body) : {}, status = "filesStatus" in asked, health = asked.do === "health", r = await real(url, o);
    if (!status && !health) return r;
    const d = { ...decode(new Uint8Array(await r.arrayBuffer())), ok: 1 };
    f(status ? looks++ : looks, status ? d : null, health ? d : null);
    return new Response(encode(d));
  };
}, `(${change})`);
/** Traffic and requests of some programs, with one refusal of each kind that people meet. */
const BUSY = (n, d) => {
  if (!d) return;
  const now = Date.now(), at = i => new Date(Math.floor(now / 1000) * 1000 - i * 1700), web = { key: "Website <b>of</b> the shop", id: "KALKIWEBSITE00000001", from: "10.0.0.7" }, app = { key: "Phone app", id: "KALKIPHONEAPP0000002", from: "10.0.0.9" };
  const one = (i, who, what, bucket, file, status, code, bytesIn, bytesOut) => ({ at: at(i), ...who, what, bucket, file, status, ...code && { code }, millis: 1 + i % 7, bytesIn, bytesOut });
  const wave = 40 + 25 * Math.sin(n / 5);
  window.sum = { r: (window.sum?.r || 5000) + Math.round(wave), w: (window.sum?.w || 900) + Math.round(wave / 4), o: (window.sum?.o || 4e8) + wave * 4e5, i: (window.sum?.i || 1e8) + wave * 9e4 };
  d.traffic = { since: new Date(now - now % 864e5), requests: sum.r + sum.w, reads: sum.r, writes: sum.w, lists: 40, deletes: 12, refused: 4, failed: 1, bytesIn: Math.round(sum.i), bytesOut: Math.round(sum.o), running: 2 };
  d.recent = [one(0, web, "GET", "photos", "2026/heron.png", 200, "", 0, 48211), one(1, app, "PUT", "photos", "2026/cat.jpg", 403, "AccessDenied", 0, 280), one(2, { from: "10.0.0.31" }, "PUT", "invoices", "a.pdf", 403, "InvalidAccessKeyId", 0, 251), one(3, app, "PUT", "invoices", "2026/12/report.pdf", 200, "", 1843200, 0),
    one(4, web, "PUT", "invoices", "<img src=x onerror=alert(1)>", 507, "InsufficientStorage", 0, 230), one(5, web, "HEAD", "photos", "none.png", 404, "", 0, 0), ...Array.from({ length: 60 }, (_, i) => one(6 + i, i % 3 ? web : app, "GET", "photos", `2026/${i}.png`, 200, "", 0, 9000 + 100 * i))];
};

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
    await p.fill("[name=find]", "he");
    await p.click("button:text('Find')");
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
    await p.toast("7 files deleted");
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
        return [(await fetch(at + "a.txt")).status, (await fetch(at + "b.txt", { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: "b" })).status, await ask(["remove", { bucket: "photos", keys: ["b.txt"] }]), await ask(["make", { bucket: "someones" }])] })];
      await p.context().close();
    }
    same(may, { looks: [1, 0, 200, 403, "no", "no"], other: [0, 0, 403, 403, "no", "no"], writes: [1, 1, 200, 200, "yes", "yes"], own: [1, 0, 200, 403, "no", "no"] });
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

  async "how file storage is doing, and why a request was refused"() {
    const server = await serve("--auth", "--s3", `127.0.0.1:${await freePort()}`), p = await begin(server, "files"), files = await samples();
    const tab = t => p.click(`[role=tab]:text-is('${t}')`), wrong = () => p.locator("#storehealth .bad, #storehealth .warn").allTextContents();
    await tab("Overview");
    await p.waitForSelector("text=There are no buckets yet");
    await p.evaluate(async () => { for (const b of ["invoices", "photos", "empty"]) await askFiles("make", { bucket: b }); F.bucket = "photos" });
    const put = (bucket, name, as = name) => p.evaluate(async ([bucket, key, b]) => { const r = await fetch(`/file?bucket=${bucket}&key=${encodeURIComponent(key)}`, { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: Uint8Array.from(atob(b), c => c.charCodeAt(0)) }); if (!r.ok) throw Error(await r.text()) }, [bucket, as, Buffer.from(files.all[name]).toString("base64")]);
    await put("photos", "large.bin", "2026/film.bin"); await put("photos", "heron.png", "2026/heron.png"); await put("invoices", "invoice.pdf", "2026/12/invoice.pdf");
    // what the server says itself
    await tab("Overview");
    await p.waitForFunction(() => document.querySelector("#storetiles .tile b").textContent === "3");
    same(await p.locator("#storebuckets tbody tr td:first-child").allTextContents().then(l => l.slice(0, 2)), ["photos", "invoices"]);
    same([await p.textContent("#storestate"), await wrong()], ["All is well", []]);
    // a program that gets a file with a link, and one that has no key
    const link = await p.evaluate(async () => { const k = await askS3Keys("create", { label: "Shop", access: [{ bucket: "photos", level: "read" }] }); return s3Url() + (await askFiles("link", { bucket: "photos", key: "2026/heron.png", id: k.id, seconds: 600, host: new URL(s3Url()).host })).link });
    const got = await fetch(link); await got.arrayBuffer();
    same([got.status, (await fetch(link.split("?")[0])).status], [200, 403]);
    await p.waitForFunction(() => document.querySelectorAll("#requests tr[data-act=request]").length === 2);
    const rows = await p.locator("#requests tbody tr").allTextContents();
    same([/None.*photos\/2026\/heron\.png403 AccessDenied/.test(rows[0]), /Shop.*photos\/2026\/heron\.png200/.test(rows[1])], [true, true]);
    await p.click("#requests tr[data-act=request] >> nth=0");
    await p.waitForSelector("#side:has-text('no signature')");
    await p.shot("storage-real");
    await p.click("[data-act=close]");
    // traffic: the charts move, and hostile names stay names
    await pretend(p, BUSY.toString());
    await p.waitForFunction(() => O.live.length > 8 && document.querySelectorAll("#requests tbody tr").length === 66, null, { timeout: 20000 });
    same(await p.locator("[data-chart=requests] path[stroke-width='2']").evaluateAll(l => l.map(x => x.getAttribute("d").length > 40)), [true, true]);
    same([await p.locator("main img[src=x]").count(), /NaN|undefined|null/.test(await p.innerText("main"))], [0, false]);
    await p.shot("storage-traffic");
    // only what was refused, of one key, of one bucket
    const shown = () => p.locator("#requests tbody tr").count();
    await p.click("[data-act=reqbad]"); same(await shown(), 4);
    await p.selectOption("[data-change=reqkey]", "KALKIPHONEAPP0000002"); same(await shown(), 1);
    await p.selectOption("[data-change=reqbucket]", "invoices"); same(await p.textContent("#requests tbody"), "None of the last requests is like that.");
    await p.selectOption("[data-change=reqbucket]", "photos");
    await wait(2500);
    same([await shown(), await p.locator("[data-act=reqbad]").isChecked(), await p.locator("[data-change=reqkey]").inputValue()], [1, true, "KALKIPHONEAPP0000002"]);
    await p.click("#requests tr[data-act=request]");
    await p.waitForSelector("#side:has-text('which buckets it may use')");
    await p.shot("storage-refused");
    await p.click("[data-act=close]");
    // all that can go wrong, each with what to do
    await pretend(p, `(n, d, h) => { (${BUSY})(n, d); if (d) { Object.assign(d, { damaged: 2, hurt: [{ bucket: "photos", key: "2026/heron.png" }], uploads: { count: 3, bytes: 73400320 }, deadBytes: 52428800 }); d.buckets = d.buckets.map(b => b.name === "photos" ? { ...b, most: { bytes: Math.round(Number(b.bytes) / 0.98) } } : b.name === "invoices" ? { ...b, most: { files: 1 } } : b) }
      if (h) Object.assign(h, { left: 0, backup: { state: "failing", message: "The disk of the backup is full", savedUpTo: new Date(Date.now() - 7200000), secondsBehind: 7200 }, oldest: { bucket: "photos", key: "film.mov", at: new Date(Date.now() - 3 * 86400000) }, members: [{ name: "a:1", self: true, missing: 0, looking: false }, { name: "b:1", self: false, missing: 12, looking: false }, { name: "c:1", self: false }] }) }`);
    await p.waitForSelector("#storestate:has-text('7 things to look at')", { timeout: 15000 });
    same((await wrong()).sort(), ["2 damaged pieces of files", "Can't be reached", "No room, uploads are refused", "Lacks the content of 12 pieces", "Reached, uploads are refused", await p.locator("#storehealth .bad:has-text('Lacks files')").textContent(), "98% used"].sort());
    await p.shot("storage-wrong");
    // the other pages say so too, and lead here
    await p.evaluate(() => { location.hash = "overview" });
    await p.waitForSelector("#storedalert:has-text('Disk: no room, uploads are refused')", { timeout: 15000 });
    same(/3 files in 3 buckets/.test(await p.textContent("#stored")), true);
    await p.shot("storage-main-overview");
    await p.click("nav a[href='#server']");
    await p.click("dd:has-text('3 files in 3 buckets') [data-act=storage]");
    await p.waitForSelector("#storetiles");
    await p.click("[data-act=hurtfile]");
    await p.waitForFunction(() => document.querySelector("[name=find]")?.value === "heron.png");
    same(await names(p), ["heron.png"]);
    await tab("Overview");
    await p.click("tr[data-arg=invoices]");
    await p.waitForSelector("nav.path:has-text('invoices')");
    // it asks once a second at most, and not when nobody looks
    await tab("Overview");
    const asked = [];
    p.on("request", r => r.url().includes("/api/") && asked.push(r.url()));
    await wait(5000);
    if (asked.length < 3 || asked.length > 8) throw Error(`${asked.length} requests in 5 seconds`);
    await p.evaluate(() => Object.defineProperty(document, "hidden", { get: () => true }));
    await wait(500); asked.length = 0; await wait(2500);
    same(asked, []);
    await ended(p);
  },

  async "file storage without a door, without rights, and in a replica set"() {
    const [plain, own, one, two] = await Promise.all([serve(), serve("--auth"), serve("--replSet", "r"), serve("--replSet", "r")]), show = p => p.click("[role=tab]:text-is('Overview')");
    const p = await open(plain, { hash: "#files" });
    await show(p);
    await p.waitForSelector("text=This server doesn't ask for a sign-in");
    same([await p.locator("#storetiles .tile").count(), await p.locator("#requests").count()], [4, 0]);
    await ended(p);
    const boss = await begin(own, "files");
    await show(boss);
    await boss.waitForSelector("text=No program can connect yet");
    // who may only read the cards sees all but where the backup is; who may not, nothing
    await boss.run(`{ createUser: "looks", pwd: "a long password", roles: [{ role: "read", db: "kalkidb_files" }] }`);
    await boss.run(`{ createUser: "other", pwd: "a long password", roles: [{ role: "readWrite", db: "shop" }] }`);
    await ended(boss);
    for (const [user, sees] of [["looks", true], ["other", false]]) {
      const q = await open(own);
      await q.fill("[name=user]", user); await q.fill("[name=pwd]", "a long password"); await q.click("form button.main");
      await q.waitForSelector("main .head h1");
      await q.screen("files");
      if (sees) { await show(q); await q.waitForSelector("#storestate:has-text('All is well')") } else await q.waitForSelector("text=Your user may not do this with files");
      same(await q.evaluate(() => own("storage", { do: "health" }).then(() => true, () => false)), sees);
      await ended(q);
    }
    // each member has all, and one that is away says nothing
    const a = await open(one);
    await a.run(`{ replSetInitiate: { _id: "r", members: [{ _id: 0, host: "127.0.0.1:${one.port}", priority: 5 }, { _id: 1, host: "127.0.0.1:${two.port}" }] } }`);
    await a.waitForFunction(async () => (await look("admin", { hello: 1 })).isWritablePrimary && (await look("admin", { replSetGetStatus: 1 })).members.every(m => /PRIMARY|SECONDARY/.test(m.stateStr)), null, { timeout: 40000, polling: 500 });
    // (on a busy machine the first primary may lose its place again)
    await a.waitForFunction(async () => { F.bucket = "photos"; if (!(await askFiles("buckets")).buckets.length) await askFiles("make", { bucket: "photos" }).catch(() => {}); return (await fetch(fileUrl("a.txt"), { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: "a" })).ok }, null, { timeout: 40000, polling: 1000 });
    await a.screen("files");
    await show(a);
    await a.waitForFunction(() => (document.querySelector("#storehealth")?.textContent.match(/Has all files/g) || []).length === 2, null, { timeout: 20000 });
    await a.shot("storage-members");
    const b = await open(two, { hash: "#files" });
    await show(b);
    await b.waitForSelector("text=This server is not the primary");
    same(await b.textContent("#storetiles .tile b"), "1");
    await ended(b);
    const end = new Promise(r => two.process.on("exit", r));
    two.process.kill(); await end; servers.splice(servers.indexOf(two), 1); rmSync(two.home, { recursive: true });
    await a.waitForSelector("#storehealth:has-text(\"Can't be reached\")", { timeout: 30000 });
    await ended(a);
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
      await p.screen("files");
      await p.click("[role=tab]:text-is('Overview')");
      await p.waitForSelector("#storetiles");
      await pretend(p, `(n, d, h) => { (${BUSY})(n, d); if (d) Object.assign(d, { damaged: 1, hurt: [{ bucket: "a-bucket-with-quite-a-long-name-for-one", key: "${"a long name ".repeat(12)}.txt" }] }) }`);
      await p.evaluate(() => { Object.assign(ME, { auth: true, user: "somebody", s3Port: 1 }); draw() });
      await p.waitForSelector("#requests tr[data-act=request]");
      same(["storage", theme, width, "too wide by", await p.evaluate(() => Math.max(0, document.documentElement.scrollWidth - innerWidth))], ["storage", theme, width, "too wide by", 0]);
      same(["storage", theme, width, await p.evaluate(contrast)], ["storage", theme, width, []]);
      await p.shot(`storage-${theme}-${width}`);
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
