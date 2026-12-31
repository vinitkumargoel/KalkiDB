#!/usr/bin/env node
// Uses the dashboard in a real browser as a person would, on servers of its own: every screen, both themes, down to a phone's width.
// Needs Playwright (`npm install playwright && npx playwright install chromium`).
// usage: node tests/dashboard.mjs [--binary target/release/kalkidb] [--shots <folder>] [--only <word>]
import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { fileURLToPath } from "node:url";
const require = createRequire(import.meta.url), { chromium } = require("playwright");
const here = p => fileURLToPath(new URL(p, import.meta.url));
const option = (name, or) => { const i = process.argv.indexOf("--" + name); return i > 0 ? process.argv[i + 1] : or };
const binary = option("binary", here("../target/release/kalkidb")), shots = option("shots"), only = option("only", "");
if (shots) mkdirSync(shots, { recursive: true });
const same = (got, want) => { if (JSON.stringify(got) !== JSON.stringify(want)) throw Error(`${JSON.stringify(got)}, not ${JSON.stringify(want)}`) };
const wait = ms => new Promise(r => setTimeout(r, ms));
const SCREENS = ["overview", "collections", "slow-queries", "connections", "users", "agents", "api-keys", "replication", "backups", "server"];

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
const ended = p => { same(p.wrong, []); return p.context().close() };

const tests = {
  async "values keep their types and exact bytes"() {
    const { decode, encode, show, parse } = require("../src/web/bson.js");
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
    const { encode } = require("../src/web/bson.js"), refusal = Buffer.from(encode({ ok: 0, code: 13, errmsg: "no" }));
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

  async "a backup from the dashboard"() {
    const server = await serve(), p = await open(server);
    await p.run("{ insert: 'birds', documents: [{ _id: 1 }] }", "shop");
    await p.screen("backups");
    await p.waitForSelector("text=The server's log tells of no backup");
    const name = await p.inputValue("[name=dir]");
    same(/^backup-\d{4}-\d\d-\d\d-\d{6}$/.test(name), true);
    await p.click("text=Back up now");
    await p.toast("Backup made");
    await p.waitForSelector("text=Backup made");
    same(existsSync(`${server.home}/${name}/catalog`), true);
    await p.waitForSelector(`td:text-matches("${name}$")`);
    await p.shot("backups");
    // one that can't be made says why
    await p.fill("[name=dir]", "somewhere");
    await p.click("text=Back up now");
    await p.waitForFunction(() => document.querySelector("#backup-state .say.bad")?.textContent.includes("absolute path"));
    same(await p.inputValue("[name=dir]"), "somewhere");
    await ended(p);
  },

  async "a backup needs the right to make one"() {
    const server = await serve("--auth"), say = "a long password", boss = await open(server);
    await boss.fill("[name=pwd]", say);
    await boss.click("form button.main");
    await boss.waitForSelector(".tiles");
    await boss.run(`{ createUser: "reader", pwd: "${say}", roles: [{ role: "read", db: "shop" }] }`);
    await ended(boss);
    const p = await open(server);
    await p.fill("[name=user]", "reader");
    await p.fill("[name=pwd]", say);
    await p.click("form button.main");
    await p.waitForSelector(".nav");
    await p.screen("backups");
    await p.waitForSelector("text=may not read the server's log");
    await p.click("text=Back up now");
    await p.waitForFunction(() => document.querySelector("#backup-state .say.bad")?.textContent.includes("may not make backups"));
    same(p.wrong.filter(w => !/40[13]/.test(w)), []);
    await p.context().close();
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

  async "every screen in both themes and at every width"() {
    const server = await serve(), first = await open(server);
    await first.waitForSelector(".tiles");
    await first.run(`{ insert: "a_collection_with_quite_a_long_name", documents: [${Array.from({ length: 60 }, (_, i) => `{ _id: ${i}, name: "row ${i}", text: "${"long ".repeat(40)}", list: [1, 2, 3], at: ISODate("2026-01-02T03:04:05Z") }`)}] }`, "a_database_with_a_long_name");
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
