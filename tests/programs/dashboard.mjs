#!/usr/bin/env node
// Uses the dashboard in a real browser as a person would, on servers of its own: every screen, both themes, down to a phone's width.
// Needs Playwright (`npm install playwright && npx playwright install chromium`).
// usage: node tests/programs/dashboard.mjs [--binary target/release/kalkidb] [--shots <folder>] [--only <word>]
import { createContext, runInContext } from "node:vm";
import { execFileSync, spawn } from "node:child_process";
import { createHash, createHmac } from "node:crypto";
import { createRequire } from "node:module";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { createServer as createHttp } from "node:http";
import { createConnection, createServer } from "node:net";
import { tmpdir } from "node:os";
import { fileURLToPath } from "node:url";
const require = createRequire(import.meta.url), { chromium } = require("playwright");
const here = p => fileURLToPath(new URL(p, import.meta.url));
const option = (name, or) => { const i = process.argv.indexOf("--" + name); return i > 0 ? process.argv[i + 1] : or };
const binary = option("binary", here("../../target/release/kalkidb")), shots = option("shots"), only = option("only", "");
if (shots) mkdirSync(shots, { recursive: true });
const same = (got, want) => { if (JSON.stringify(got) !== JSON.stringify(want)) throw Error(`${JSON.stringify(got)}, not ${JSON.stringify(want)}`) };
const wait = ms => new Promise(r => setTimeout(r, ms));
const SCREENS = ["overview", "metrics", "databases", "collections", "console", "buckets", "files", "targets", "slow-queries", "logs", "connections", "users", "reach", "agents", "api-keys", "changes", "replication", "sharding", "backups", "server"];

const servers = [];
async function serve(...options) {
  const free = () => new Promise(r => { const s = createServer().listen(0, "127.0.0.1", () => { const { port } = s.address(); s.close(() => r(port)) }) });
  const home = mkdtempSync(tmpdir() + "/dashboard-"), port = await free(), at = await free();
  const process = spawn(binary, [...options.includes("--configdb") ? [] : ["--dbpath", home], "--port", port, "--dashboard", `127.0.0.1:${at}`, ...options], { stdio: ["ignore", "ignore", "pipe"] });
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
    await p.waitForFunction(() => document.querySelector("main h1") && !document.querySelector("main .head p")?.textContent.startsWith("Loading"));
    await wait(150);
  };
  /** Runs a command, or asks something else, as the page does. */
  p.run = (c, db = "admin") => p.evaluate(([c, db]) => { const m = parse(c); m.set("$db", db); return api("command", m, ["firstBatch"]).then(answered).then(r => show(r)) }, [c, db]);
  await p.goto(server.base + "/" + hash);
  return p;
}
/** Asks in the page, again and again, until the answer is yes. (waitForFunction takes the promise of an async function for a yes.) */
async function until(p, ask, most = 8000) {
  for (const end = Date.now() + most; ; await wait(250)) {
    let wrong = "it never said yes";
    try { if (await p.evaluate(ask)) return } catch (e) { wrong = e.message }
    if (Date.now() > end) throw Error(`${wrong}: ${ask}`.slice(0, 300));
  }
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
/** Goes on in a dialog that asks in steps, or does what it asked at its end. */
const next = async (p, times = 1) => { for (let i = 0; i < times; i++) await p.click("dialog .end button:last-child") };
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
const stored = (p, n) => p.waitForSelector(`.ups:has-text('${n} of ${n} file')`);
const names = p => p.locator("#fblist tbody td.cut").allTextContents();
/** Something in the menu of the panel of a file. */
const more = async (p, t) => {
  // (a menu closes when what is behind it scrolls, as it does when the button had to be brought into view first)
  for (let i = 0; i < 3 && !await p.locator("#pop.menu").isVisible(); i++) { await p.click("#side [data-act=sidemenu]"); await p.waitForTimeout(100) }
  await p.click(`#pop button:has-text('${t}')`);
};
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

/** A request to the S3 door, signed as programs do it. `path` and `query` have nothing in them that needs escaping. */
async function s3(port, [id, secret], method, path, query = "", body) {
  const at = new Date().toISOString().replace(/[-:]|\.\d+/g, ""), day = at.slice(0, 8), host = `127.0.0.1:${port}`, sign = (k, t) => createHmac("sha256", k).update(t).digest(), scope = `${day}/us-east-1/s3/aws4_request`;
  const asked = [method, path, query, `host:${host}`, "x-amz-content-sha256:UNSIGNED-PAYLOAD", `x-amz-date:${at}`, "", "host;x-amz-content-sha256;x-amz-date", "UNSIGNED-PAYLOAD"].join("\n");
  const text = ["AWS4-HMAC-SHA256", at, scope, createHash("sha256").update(asked).digest("hex")].join("\n"), key = [day, "us-east-1", "s3", "aws4_request"].reduce(sign, "AWS4" + secret);
  const r = await fetch(`http://${host}${path}${query ? "?" + query : ""}`, { method, body, headers: { "x-amz-date": at, "x-amz-content-sha256": "UNSIGNED-PAYLOAD", Authorization: `AWS4-HMAC-SHA256 Credential=${id}/${scope}, SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature=${sign(key, text).toString("hex")}` } });
  return { status: r.status, text: await r.text() };
}
/** Begins an upload in parts, and sends some. */
async function begun(port, key, name, parts = []) {
  const id = /<UploadId>(\w+)/.exec((await s3(port, key, "POST", `/photos/${name}`, "uploads=")).text)[1];
  for (const [i, p] of parts.entries()) same((await s3(port, key, "PUT", `/photos/${name}`, `partNumber=${i + 1}&uploadId=${id}`, p)).status, 200);
  return id;
}
/** Runs in the page: answers for the settings of a bucket that this server doesn't know (yet), and keeps them as it would. */
function standIn() {
  const real = window.fetch, kept = {}, tells = [], answer = r => new Response(encode({ ...r, ok: 1 })), names = ["versions", "rules", "tags", "public", "most"], stamp = k => BigInt(k in kept ? show(kept[k]).length : 0);
  window.fetch = async (url, o) => {
    if (url === "/api/command") {
      const q = decode(o.body), t = tells.find(t => t.id === q.id), what = q.manageFileEvents;
      if (!what) return real(url, o);
      const r = await real(url, o), said = decode(new Uint8Array(await r.clone().arrayBuffer()));
      if (said.code !== 59) return r;
      if (what === "list") return answer({ addresses: tells });
      if (what === "create") { tells.push({ bucket: q.bucket, id: "t" + tells.length, url: q.url, events: q.events, ...q.prefix && { prefix: q.prefix }, on: true, waiting: 0 }); return answer({ id: "t0", secret: "s".repeat(40) }) }
      if (what === "test") { t.failing = { since: new Date(), why: "The address answered 500." }; return answer({ told: false, why: "The address answered 500." }) }
      if (what === "update") for (const k of ["url", "events", "on"]) if (k in q) t[k] = q[k];
      if (what === "delete") tells.splice(tells.indexOf(t), 1);
      return answer({ secret: "r".repeat(40) });
    }
    if (url === "/api/look" && decode(o.body).filesStatus) {
      const r = await real(url, o);
      return decode(new Uint8Array(await r.clone().arrayBuffer())).code === 59 ? answer({ buckets: [{ name: "photos", files: 3n, bytes: 1500000n }] }) : r;
    }
    if (url !== "/api/bucket") return real(url, o);
    const q = decode(o.body), r = await real(url, o), said = decode(new Uint8Array(await r.clone().arrayBuffer()));
    if (q.do === "set" && said.errmsg === "This server doesn't know this setting.") {
      if (q.stamp !== stamp(q.setting)) return answer({ ok: 0, errmsg: "Someone else has changed this meanwhile." });
      if (q.to === null) delete kept[q.setting]; else kept[q.setting] = q.to;
      return answer({});
    }
    if (q.do !== "settings" || !said.settings) return r;
    for (const k of names) said.settings[k] ??= { ...k in kept && { is: kept[k] }, stamp: stamp(k) };
    return answer(said);
  };
}
/** A setting as the page has it, whatever the order of its fields and the kind of its numbers. */
const setting = (p, k) => p.evaluate(k => { const even = v => typeof v === "bigint" ? Number(v) : Array.isArray(v) ? v.map(even) : v && typeof v === "object" && !(v instanceof Date) ? Object.fromEntries(Object.entries(v).sort().map(([k, x]) => [k, even(x)])) : v; return even(bsIs(k)) ?? null }, k);
/** The page of all buckets, at one of its tabs. */
const bucketsTab = async (p, t) => { await p.screen("buckets"); await p.click(`[role=tab]:text-is('${t}')`) };
const settingsTab = async p => { await p.screen("files"); await p.click("[role=tab]:text('Settings')"); await p.waitForSelector("h3:text('Incomplete multipart uploads')") };

const ended = p => { same(p.wrong, []); return p.context().close() };

const tests = {
  /** All scripts share one scope: a name that two of them declare stops one of them, and an action, a form or a page that two define is only the last one's. */
  async "no two scripts use the same name"() {
    const server = await serve(), context = await browser.newContext(), p = await context.newPage(), wrong = [];
    p.on("pageerror", e => wrong.push("an exception: " + (e.message || e)));
    p.on("console", m => { if (m.type() === "error") wrong.push(m.text()) });
    const files = [...(await (await fetch(server.base + "/")).text()).matchAll(/<script src="([^"]+)"/g)].map(m => m[1]), declared = {};
    for (const f of files) {
      const text = await (await fetch(`${server.base}/${f}`)).text();   // (strict as in the browser: a function in a block is then its own)
      for (const n of new Set([...text.matchAll(/(?:\b(?:const|let|class|function\*?)|[,{[])\s*([\w$]+)/g)].map(m => m[1]))) {
        const scope = createContext({});
        try { runInContext(`let ${n}`, scope) } catch { continue }   // a word of the language
        try { runInContext((/^\s*"use strict"/.test(text) ? '"use strict"; ' : "") + "throw 0\n" + text, scope) } catch (e) { if (/already been declared/.test(e?.message)) (declared[n] ??= []).push(f) }
      }
    }
    same(Object.keys(declared).length > 100, true);
    same(Object.entries(declared).filter(([, f]) => f.length > 1), []);
    // nor do two sections give one class a look, as the later one would change the pages of the other. These three are shared on purpose
    const styled = {};
    for (const f of [...(await (await fetch(server.base + "/")).text()).matchAll(/href="([^"]+\.css)"/g)].map(m => m[1]).filter(f => f !== "app.css")) {
      const text = (await (await fetch(`${server.base}/${f}`)).text()).replace(/\/\*[^]*?\*\//g, "");
      for (const [, rule] of text.matchAll(/([^{}]+)\{/g)) for (const one of rule.replace(/\([^)]*\)/g, "").split(",")) { const c = /^\s*(?:dialog)?\.([\w-]+)(?![\w.-])/.exec(one)?.[1]; if (c) (styled[c] ??= new Set()).add(f) }
    }
    same(Object.keys(styled).length > 100, true);
    same(Object.entries(styled).filter(([c, f]) => f.size > 1 && !["tip", "stats", "log-bars"].includes(c)).map(([c, f]) => [c, ...f]), []);
    // what each script puts into the shared lists, looked at after each of them
    await p.addInitScript(() => { window.twice = []; const had = {}; window.noted = (f, lists) => { for (const [l, o] of Object.entries(lists)) for (const [k, v] of Object.entries(o)) { const id = `${l}.${k}`; if (had[id] && had[id][1] !== v) twice.push(`${id} of ${had[id][0]} and ${f}`); if (had[id]?.[1] !== v) had[id] = [f, v] } } });
    // one after the other: r.fetch() has a connection for each, and they would be more than the dashboard answers at a time. A browser has six
    let before = Promise.resolve();
    const inTurn = r => before = before.then(() => r.fetch());
    await p.route("**/*.js", async r => {
      const got = await inTurn(r), f = new URL(r.request().url()).pathname.slice(1);
      await r.fulfill({ response: got, body: `${await got.text()}\n;{ const l = {}; try { l.ACT = ACT } catch { } try { l.FORMS = FORMS } catch { } try { l.V = V } catch { } noted(${JSON.stringify(f)}, l) }` });
    });
    await p.goto(server.base + "/");
    await p.waitForSelector("main .head h1");
    same(await p.evaluate(() => twice), []);
    same(wrong, []);
  },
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
    const at = mkdtempSync(tmpdir() + "/saved-"), server = await serve("--replSet", "rs0", "--backupTo", at, "--backupEvery", "1"), p = await open(server, { hash: "#backups" });
    await p.waitForSelector("text=run rs.initiate()");
    same(p.wrong, []);
    await p.shot("backup");
    const off = await serve(), q = await open(off, { hash: "#backups" });
    await q.waitForSelector("h2:text('Continuous backup is off')");
    await q.waitForSelector("pre:text('--backupTo /mnt/other-disk')");
    same(q.wrong, []);
  },
  async "a backup now, to a folder"() {
    const server = await serve(), p = await open(server);
    await p.run("{ insert: 'birds', documents: [{ _id: 1 }] }", "shop");
    await p.screen("backups");
    await p.waitForSelector("text=No copies yet");
    await p.click("button:text('Back up now')");
    const name = await p.inputValue("dialog [name=dir]");
    same(/^backup-\d{4}-\d\d-\d\d-\d{6}$/.test(name), true);
    await p.click("dialog button.main");
    await p.toast("Copy made");
    same(existsSync(`${server.home}/${name}/catalog`), true);
    await p.waitForSelector(`td:text-matches("${name}$")`);
    // one that can't be made says why, and keeps what was typed
    await p.click("button:text('Back up now')");
    await p.fill("dialog [name=dir]", "somewhere");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog .err:has-text('absolute path')");
    same(await p.inputValue("dialog [name=dir]"), "somewhere");
    await p.click("dialog .end [data-act=cancel]");
    await ended(p);
    for (const theme of ["light", "dark"]) for (const width of [1360, 820, 390, 360]) {
      const q = await open(server, { width, theme, hash: "#backups" });
      await q.waitForSelector("#folders td");
      same([theme, width, "too wide by", await q.evaluate(() => Math.max(0, document.documentElement.scrollWidth - innerWidth))], [theme, width, "too wide by", 0]);
      if (width !== 820) same([theme, width, await q.evaluate(contrast)], [theme, width, []]); // (there the sidebar has lines in place of the names of its groups)
      await q.shot(`backup-folder-${theme}-${width}`);
      await ended(q);
    }
  },
  async "a full backup now, where the server saves all the time, and a moment of it restored"() {
    const at = mkdtempSync(tmpdir() + "/saved-"), server = await serve("--replSet", "rs0", "--backupTo", at, "--backupEvery", "1"), p = await open(server, { hash: "#backups" });
    await p.waitForSelector(".head h1");
    await p.run("{ replSetInitiate: {} }");
    await p.run("{ insert: 'birds', documents: [{ _id: 1 }] }", "shop").catch(async () => { await wait(2000); await p.run("{ insert: 'birds', documents: [{ _id: 1 }] }", "shop") });
    await until(p, async () => (await look("admin", { serverStatus: 1, none: true, kalkidb: 1 })).kalkidb.backup.state === "ok", 30000);
    await p.reload();
    await p.waitForSelector("h2:text('Every change is backed up')");
    const before = await p.evaluate(() => +D.saved.lastFullBackup);
    await p.click("button:text('Back up now')");
    await p.toast("Full backup made");
    same(await p.evaluate(() => +D.saved.lastFullBackup) > before, true);
    await p.shot("backup-full");
    // the line of time opens the form with the moment that was chosen
    await p.reload();
    await p.waitForSelector("#rail .some");
    const box = await p.locator("#rail").boundingBox();
    await p.mouse.click(box.x + box.width - 1, box.y + 10);
    same(/^\d{4}-\d\d-\d\dT/.test(await p.inputValue("dialog [name=before]")), true);
    await p.click("dialog [data-act=rstago][data-arg='']");
    same(await p.inputValue("dialog [name=before]"), "");
    await next(p);
    await p.check("dialog [name=what][value=coll]");
    await next(p);
    await p.waitForSelector("dialog .err:has-text('Name the database')");
    await p.fill("dialog [name=database]", "shop");
    await p.fill("dialog [name=collection]", "birds");
    await next(p);
    await p.fill("dialog [name=suffix]", "_then");
    same((await p.textContent("#rst-name")).includes("shop_then"), true);
    await next(p);
    await p.waitForSelector("dialog :text('shop_then.birds')");
    await next(p);
    await p.waitForSelector("#rst-state :text('1 document')", { timeout: 20000 });
    same(await p.evaluate(async () => (await list("shop_then", { find: "birds" })).length), 1);
    await ended(p);
  },
  async "a mistake is undone: just before it, compared with today, and put back"() {
    const home = mkdtempSync(tmpdir() + "/backup-"), server = await serve("--replSet", "r", "--backupTo", home, "--backupEvery", "1"), p = await open(server), at = `127.0.0.1:${server.port}`;
    await p.waitForSelector("main h1");
    p.refused = true;
    await p.run(`{ replSetInitiate: { _id: "r", members: [{ _id: 0, host: "${at}" }] } }`);
    await until(p, async () => (await look("admin", { hello: 1 })).isWritablePrimary);
    await p.reload(); // (the page learns the name of the set from its start)
    const docs = Array.from({ length: 80 }, (_, i) => `{ _id: ${i} }`).join();
    for (const c of ["birds", "trees"]) await p.run(`{ insert: "${c}", documents: [${docs}] }`, "shop");
    await p.run('{ createIndexes: "trees", indexes: [{ key: { a: 1 }, name: "a_1" }] }', "shop");
    await until(p, async () => { const b = (await look("admin", { serverStatus: 1, none: true, kalkidb: 1 })).kalkidb.backup; return b.state === "ok" && b.lastFullBackup }, 30000);
    await p.run("{ delete: 'birds', deletes: [{ q: { _id: { $lt: 60 } }, limit: 0 }] }", "shop");
    await wait(50);
    await p.run("{ drop: 'trees' }", "shop");
    await p.run("{ insert: 'birds', documents: [{ _id: 1000 }] }", "shop");
    await wait(2500);
    await p.screen("backups");
    await p.click("main .head [data-act=restore]");
    await p.waitForSelector("[data-act=rstevent]:has-text('60 documents deleted')");
    await p.waitForSelector("[data-act=rstevent]:has-text('shop.trees deleted')");
    await p.click("[data-act=rstevent]:has-text('60 documents deleted')");
    await p.shot("restore-moment");
    await next(p);
    same(await p.inputValue("dialog [name=collection]"), "birds");
    await p.check("dialog [name=what][value=db]");
    await next(p);
    await p.fill("dialog [name=suffix]", "_then");
    await next(p, 2);
    await p.waitForSelector(".y-compare tr:has-text('shop.trees'):has-text('Not there today')", { timeout: 20000 });
    await p.waitForSelector(".y-compare tr:has-text('shop.birds'):has-text('59 documents fewer today')");
    await p.shot("restore-compare");
    await p.click(".y-compare tr:has-text('shop.birds') [data-act=rstback]");
    await next(p);
    await p.toast("60 documents put back");
    await p.click(".y-compare tr:has-text('shop.trees') [data-act=rstback]");
    await next(p);
    await p.toast("shop.trees is back");
    same(await p.evaluate(async () => [(await look("shop", { count: "birds" })).n, (await look("shop", { count: "trees" })).n, (await list("shop", { listIndexes: "trees" })).length].map(Number)), [81, 80, 2]);
    await p.click("[data-act=rstdrop]");
    await p.fill("dialog [name=name]", "shop_then");
    await p.click("dialog button.danger");
    await p.toast("The copy is deleted");
    await ended(p);
    rmSync(home, { recursive: true, force: true });
  },
  async "a backup is restored from its row, and the change log knows of it and of the console and the alerts"() {
    const server = await serve("--auth"), p = await begin(server);
    await p.run("{ insert: 'birds', documents: [{ _id: 1 }, { _id: 2 }] }", "shop");
    await p.screen("backups");
    await p.click("button:text('Back up now')");
    await p.click("dialog button.main");
    await p.toast("Copy made");
    await p.run("{ delete: 'birds', deletes: [{ q: {}, limit: 0 }] }", "shop");
    await p.click("[data-act=restorecopy]");
    await next(p, 2);
    await p.fill("dialog [name=suffix]", "_back");
    await p.shot("restore");
    await next(p, 2);
    await p.waitForSelector("#rst-state :text('2 documents')");
    same(await p.evaluate(async () => (await list("shop_back", { find: "birds" })).length), 2);
    await p.shot("restored");
    await p.run('{ manageAlerts: "setRules", rules: { disk: { on: true, value: 80 } } }');
    await p.run('{ manageAlerts: "get" }');
    await p.screen("console");
    const line = p.locator("main textarea").first();
    await line.fill("db.getSiblingDB('shop').notes.insertOne({ _id: 7 })");
    await line.press("Enter");
    await until(p, async () => (await list("shop", { find: "notes" })).length === 1);
    await p.screen("changes");
    const rows = (await p.locator("#changes tbody tr").allTextContents()).join("\n");
    for (const t of ["Restored a backup", "Changed the alerts", "KalkiDB console", "shop.notes"]) same([t, rows.includes(t)], [t, true]);
    same(rows.split("Changed the alerts").length, 2);   // looking at them is no change
    await p.shot("changes");
    await ended(p);
  },
  async "drives with stored files: off, on, two lost, one replaced, too many lost"() {
    const none = await serve(), a = await open(none);
    await a.screen("server"); await a.click("[role=tab]:text('Drives')");
    await a.waitForSelector("h2:text('Files are on one disk')");
    same(await a.locator(".a-steps .copy").textContent().then(t => t.includes("--filesOn /mnt/disk1/files,")), true);
    await a.shot("drives-off");
    await ended(a);
    const home = mkdtempSync(tmpdir() + "/drives-"), at = [1, 2, 3, 4, 5, 6].map(i => `${home}/disk${i}`), gone = n => renameSync(at[n - 1], at[n - 1] + "-away"), back = n => renameSync(at[n - 1] + "-away", at[n - 1]);
    at.forEach(d => mkdirSync(d));
    const server = await serve("--filesOn", at.join(",")), p = await open(server), said = t => p.waitForFunction(t => document.querySelector("#drives .say")?.textContent.includes(t), t, { timeout: 20000 });
    await p.screen("server"); await p.click("[role=tab]:text('Drives')");
    await said("All files are safe.");
    same(await p.locator("#drives h2").textContent(), "6 drives, 2 may fail");
    same(await p.locator(".dr-how .ok").count(), 6);
    same((await p.locator("#drives .a-strip").textContent()).includes("150 GB"), true);
    await p.shot("drives-well");
    gone(2); gone(5);
    await said("2 drives failed. Every file is still readable, but if one more fails, files are lost.");
    same(await p.locator(".dr-one.ill").count(), 2);
    await p.shot("drives-two-lost");
    // an empty disk where the old one was
    mkdirSync(at[1]);
    await p.waitForFunction(() => [...document.querySelectorAll(".dr-one")][1].textContent.includes("Is empty"), null, { timeout: 20000 });
    await p.click(".dr-one:nth-child(2) button:text('Replace')");
    same(await p.locator("dialog [name=place]").inputValue(), at[1]);
    await p.shot("drives-replace");
    await p.click("dialog button:text-is('Replace')");
    await p.toast("Replaced");
    await said("1 drive failed. Every file is still readable, and one more may fail.");
    // and the other one comes back by itself
    back(5);
    await said("All files are safe.");
    [1, 3, 4].forEach(gone);
    await said("Some files can't be read until enough drives come back.");
    await p.setViewportSize({ width: 390, height: 860 });
    same(await p.evaluate(() => document.documentElement.scrollWidth), 390);
    await wait(500);
    await p.shot("drives-phone");
    [1, 3, 4].forEach(back);
    await said("All files are safe.");
    await ended(p);
    const dark = await open(server, { theme: "dark" });
    await dark.screen("buckets"); await dark.click("[role=tab]:text('Monitoring')");
    await dark.click("button:text('Show drives')");
    await dark.waitForSelector("#drives .dr-one");
    await dark.shot("drives-dark");
    await ended(dark);
    rmSync(home, { recursive: true, force: true });
  },
  async "a backup needs the right to make one"() {
    const server = await serve("--auth"), boss = await begin(server), say = "a long password";
    await boss.run(`{ createUser: "reader", pwd: "${say}", roles: [{ role: "read", db: "shop" }] }`);
    await ended(boss);
    const p = await open(server);
    await p.fill("[name=user]", "reader");
    await p.fill("[name=pwd]", say);
    await p.click("form button.main");
    await p.waitForSelector("main .head h1");
    await p.screen("backups");
    await p.waitForSelector("text=may not read the server's log");
    await p.click("[data-act=foldercopy]");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog .err:has-text('may not make backups')");
    same(p.wrong.filter(w => !/40[13]/.test(w)), []);
    await p.context().close();
  },
  async "the log of a time frame"() {
    const server = await serve(), p = await open(server, { hash: "#logs" });
    await p.click("[data-act=logs]");
    await p.waitForSelector("dialog [name=from]");
    await p.shot("logs");
    const [file] = await Promise.all([p.waitForEvent("download"), p.click("dialog button:has-text('Download')")]);
    const lines = readFileSync(await file.path(), "utf8").trim().split("\n").map(JSON.parse);
    same([/^kalkidb-logs-.*Z\.log$/.test(file.suggestedFilename()), lines.some(l => l.id === 70001), lines.some(l => /ready in/.test(l.msg))], [true, true, true]);
    await ended(p);
  },
  async "databases, and the collections and indexes in them"() {
    const server = await serve(), p = await open(server), row = t => p.locator(`main tbody tr:has-text("${t}")`);
    const pick = async (t, what, menu = p.locator(`main tbody [aria-label="Actions for ${t}"]`)) => { await menu.click(); await p.click(`#pop [role=menuitem]:has-text("${what}")`) };
    const make = async (kind, name, fill) => { await p.click("main .head [data-act=newcoll]"); await p.fill("dialog [name=coll]", name); await p.check(`dialog [value=${kind}]`, { force: true }); await fill?.(); await p.click("dialog button.main"); await p.toast(`${name} created`); await row(name).waitFor() };
    // the first database, with a wrong name before the right one
    await p.screen("databases");
    await p.click("main [data-act=newdb]");
    await p.fill("dialog [name=db]", "my shop");
    await p.fill("dialog [name=coll]", "first");
    await p.click("dialog button.main");
    await p.waitForSelector("label:has([name=db]) .db-wrong:has-text('spaces')");
    await p.fill("dialog [name=db]", "shop");
    await p.click("dialog button.main");
    await p.toast("shop created");
    await p.waitForSelector("h1:has-text('shop')");
    // each kind of collection
    await make("series", "heat", async () => { await p.fill("[name=meta]", "sensor"); await p.fill("[name=keep]", "3") });
    await p.waitForSelector(".db-type:has-text('Time series by at, kept for 3 days')");
    await make("capped", "last", () => p.fill("[name=max]", "10"));
    await make("clustered", "ordered");
    await make("view", "seen", () => p.fill("[name=on]", "first"));
    same(await p.evaluate(async () => (await list("shop", { listCollections: 1, cursor: {} })).filter(c => !c.name.startsWith("system.")).map(c => [c.name, c.type, !!c.options.capped, !!c.options.clusteredIndex]).sort()), [["first", "collection", false, false], ["heat", "timeseries", false, false], ["last", "collection", true, false], ["ordered", "collection", false, true], ["seen", "view", false, false]]);
    await p.shot("database");
    // a name that is taken
    await p.click("main .head [data-act=newcoll]");
    await p.fill("dialog [name=coll]", "first");
    await p.click("dialog button.main");
    await p.waitForSelector(".db-wrong:has-text('already a collection named first')");
    await p.keyboard.press("Escape");
    await pick("first", "Rename");
    await p.fill("dialog [name=to]", "birds");
    await p.click("dialog button.main");
    await p.toast("Renamed to birds");
    // an index of two fields, in the order they are put in, and one that lets documents expire
    await p.run(`{ insert: "birds", documents: [{ _id: 1, a: { b: 1 }, c: new Date(0) }] }`.replace("new Date(0)", 'ISODate("2090-01-01T00:00:00Z")'), "shop");
    await pick("birds", "New index");
    await p.fill("dialog [name=field]", "a.b");
    await p.click("[data-act=fieldadd]");
    await p.locator("dialog [name=field]").nth(1).fill("c");
    await p.locator("[data-act=fieldup]").nth(1).click();
    await p.check("dialog [name=unique]");
    await p.waitForSelector(`#db-shell:has-text('createIndex({ c: 1, "a.b": 1 }, { unique: true })')`);
    await p.click("dialog button.main");
    await p.toast("is ready");
    await p.waitForSelector("tr:has-text('c_1_a.b_1'):has-text('Unique')");
    same(await p.evaluate(() => location.hash), "#databases/shop/indexes");
    await p.click("main [data-act=newindex]");
    await p.selectOption("dialog [name=at]", "shop.birds");
    await p.fill("dialog [name=field]", "c");
    await p.waitForSelector("#db-index-tells:has-text('Finds by c'):has-text('c_1_a.b_1 begins with these fields')");
    await p.click("dialog summary");
    await p.fill("dialog [name=ttl]", "2");
    await p.click("dialog button.main");
    await p.toast("c_1 is ready");
    await p.waitForSelector("tr:has-text('Expires after 2 days')");
    await pick("Expires after", "Hide from queries", row("Expires after").locator("[data-menu]"));
    await p.waitForSelector("tr:has-text('Expires after 2 days'):has-text('Hidden')");
    await pick("Expires after", "Delete index", row("Expires after").locator("[data-menu]"));
    await p.click("dialog button.danger");
    await p.toast("Index deleted");
    await p.shot("database-indexes");
    // the menu by keyboard, and back to its button
    await row("c_1_a.b_1").locator("[data-menu]").focus();
    await p.keyboard.press("Enter");
    await p.keyboard.press("ArrowDown");
    same(await p.evaluate(() => document.activeElement.textContent), "Copy name");
    await p.keyboard.press("Escape");
    same(await p.evaluate(() => document.activeElement.matches("[data-menu]")), true);
    // sorting, finding, and the tab in the address
    await p.click("[data-act=dbtab][data-arg=collections]");
    await p.click("[data-act=dbsort][data-arg='colls name']");
    same(await p.locator("main tbody tr .db-name button").allTextContents(), ["birds", "heat", "last", "ordered", "seen"]);
    await p.fill("#db-find-colls", "zzz");
    await p.waitForSelector("text=No collection matches");
    await p.click("[data-act=dbclear]");
    same(await row("").count(), 5);
    // a file into a collection and out of it, from its menu
    const [picker] = await Promise.all([p.waitForEvent("filechooser"), pick("birds", "Import a file")]);
    await picker.setFiles({ name: "b.csv", mimeType: "text/csv", buffer: Buffer.from("name,c\nheron,2\nstork,3\n") });
    await p.click("dialog button.main:text('Import')");
    await p.toast("2 documents imported");
    await p.waitForSelector("tr:has-text('birds') td[data-name=Documents] span:text-is('3')");
    const [file] = await Promise.all([p.waitForEvent("download"), pick("birds", "Export as JSON")]);
    same([file.suggestedFilename(), JSON.parse(readFileSync(await file.path(), "utf8")).map(d => d.name)], ["shop.birds.json", [null, "heron", "stork"].map(n => n ?? undefined)]);
    // the collections of a database, in the list of all
    await p.screen("databases");
    await p.click("[data-act=dbpeek][data-arg=shop]");
    await p.waitForSelector(".db-inside:has-text('heat')");
    same(await p.locator(".db-inside").count(), 5);
    await p.click("[data-act=dbpeek][data-arg=shop]");
    await p.waitForSelector(".db-inside", { state: "detached" });
    await p.screen("databases/shop");
    // nothing goes without its name
    await pick("last", "Delete collection");
    same(await p.isDisabled("dialog button.danger"), true);
    await p.fill("dialog [name=name]", "last");
    await p.click("dialog button.danger");
    await p.toast("last deleted");
    await p.click("main .head [data-menu]");
    await p.click("#pop [role=menuitem]:has-text('Delete database')");
    await p.fill("dialog [name=name]", "shop");
    await p.click("dialog button.danger");
    await p.toast("Database shop deleted");
    same(await p.evaluate(async () => (await look("admin", { listDatabases: 1 })).databases.some(d => d.name === "shop")), false);
    await ended(p);
  },
  async "the page of the log"() {
    const server = await serve(), p = await open(server);
    await p.waitForSelector(".tiles");
    await p.run(`{ insert: "birds", documents: [{ _id: 1 }] }`, "shop");
    const twice = () => p.run(`{ insert: "birds", documents: [{ _id: 1 }] }`, "shop");
    await twice(); await twice();
    await p.screen("logs");
    await p.click("[data-act=lkind]:has-text('Errors')");
    // alike ones are one line, until somebody wants each
    const line = "#lrows [data-act=lopen]:has-text('E11000')";
    await p.waitForSelector(`${line}:has-text('× 2')`);
    await p.click(line);
    await p.waitForSelector("#log-one:has-text('DuplicateKey')");
    await p.shot("log-line");
    // any value in it narrows the lines, or leaves them out, and stands in the address
    await p.click(".log-fields div:has(dt:text-is('Error')) [aria-label='Only lines with this']");
    await p.waitForSelector("#lset .p-chip:has-text('DuplicateKey')");
    await p.waitForFunction(() => decodeURIComponent(location.hash).includes('["errName","is","DuplicateKey"]'));
    await p.click("#lset .p-chip button:first-child");
    await p.waitForSelector("#lset .p-chip:has-text('not DuplicateKey')");
    same(await p.locator(line).count(), 0);
    await p.click("#lset .p-chip [aria-label^=Remove]");
    await p.waitForSelector(line);
    // the minute around it has the lines of every kind, and leads to the other pages
    await p.click("#log-one [data-act=laround]");
    await p.waitForSelector("#lpart button:has-text('Same time in')");
    same(await p.locator("[data-act=lkind][data-arg=''][aria-pressed=true]").count(), 1);
    await p.click("#side [data-act=close]");
    // the same time in the metrics has the errors that came then, and the way back
    await p.click("#lpart [aria-haspopup=menu]");
    await p.click("#pop [data-act=sametime]:has-text('Metrics')");
    await p.waitForSelector("#m-near li:has-text('E11000')");
    await p.shot("metrics-moment");
    await p.click("#m-near a:has-text('Open in Logs')");
    await p.click("#lpart [data-act=ltime]");
    await p.click("[data-act=lkind]:has-text('Errors')");
    await p.click(line);
    // what comes in while a line is being read waits for a button, and a click still opens the line that it is on
    await twice();
    await p.click("[data-act=lnew]");
    await p.waitForSelector(`${line}:has-text('× 3')`);
    await p.click(line, { position: { x: 40, y: 12 } });   // (the panel covers the middle of it)
    await p.click("#log-one [data-act=lsame]");
    await p.click("#side [data-act=close]");
    same(await p.locator(line).count(), 3);
    // the lines of one part of the server, which stands in the address too
    await p.click("[data-act=larea]:has-text('Commands')");
    await p.waitForFunction(() => location.hash.includes("area=Commands"));
    same(await p.locator(line).count(), 3);
    await p.click("[data-act=larea]:has-text('Commands')");
    await p.fill("#ltext", "no such words");
    await p.waitForSelector("text=No line fits this.");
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
    await p.fill("#doc", '{ _id: 1, name: "heron", legs: 2, big: Long("9007199254740993"), d: 5.0, dec: Decimal128("1.10"), at: ISODate("2026-01-02T03:04:05Z") }');
    await click("#xsave button.main");
    await p.toast("added");
    await click("tr[data-row] [data-act=doc]");
    await click("[data-act=xform][data-arg=json]");
    await p.shot("document");
    await p.fill("#doc", (await p.inputValue("#doc")).replace("legs: 2", "legs: 3"));
    await click("text=Save changes");
    await p.toast("saved");
    const kept = await p.run("{ find: 'birds' }", "shop");
    same([/legs: 3\b/, /9007199254740993/, /d: 5\.0/, /1\.10/, /ISODate\("2026-01-02T03:04:05/].map(r => r.test(kept)), [true, true, true, true, true]);
    // finding, with mistakes
    await click("[data-act=xraw]");
    const find = async f => { await p.fill("[name=filter]", f); await click("button.main:text('Find')") };
    await find("{ legs: 3 }");
    await p.waitForSelector("text=Reads all 1 document");
    await find("{ legs: ");
    await p.waitForSelector(".say.bad");
    await find("{ $foo: 1 }");
    await p.waitForFunction(() => document.querySelector(".say.bad")?.textContent.includes("unknown"));
    await click("[data-act=clear]");
    await click("[role=tab]:text('Pipeline')");
    await click("[data-act=plway][data-arg=text]");
    await p.fill("[name=pipe]", "[{ $group: { _id: null, n: { $sum: '$legs' } } }]");
    await click("button.main:text('Run')");
    await p.waitForFunction(() => /n: 3/.test(document.querySelector("#piped td:nth-child(3)") && [...document.querySelectorAll("#piped tbody tr")].map(r => "n: " + r.cells[2].textContent).join()));
    // indexes
    await click("[role=tab]:text('Indexes')");
    await click("text=New index");
    await p.fill("dialog [name=field]", "legs");
    await p.check("dialog [name=unique]");
    await click("dialog button.main");
    await p.toast("is ready");
    await p.waitForSelector("text=legs_1");
    await p.shot("indexes");
    await click("tr:has-text('legs_1') [data-menu]");
    await click("#pop [role=menuitem]:has-text('Delete index')");
    await click("dialog button.danger");
    await p.toast("Index deleted");
    // nothing goes without its name
    await click("[role=tab]:text('Details')");
    await click("text=Delete collection");
    await p.fill("dialog input", "nope");
    same(await p.isDisabled("dialog button.danger"), true);
    await p.fill("dialog input", "birds");
    await click("dialog button.danger");
    await p.toast("birds deleted");
    // users
    await p.screen("users");
    await click("text=Add user");
    await p.fill("dialog [name=user]", "reader");
    await p.fill("dialog [name=pwd]", "another password");
    await click("dialog button.main");   // nothing was chosen
    await p.waitForSelector("dialog .err:text('Choose a database')");
    await p.fill("dialog [name=grantdb]", "shop");
    await click("dialog button.main");
    await p.toast("added");
    await p.shot("users-list");
    // what one may do is changed in one form, and the server says what comes of it
    await click("tr:has-text('reader')");
    await p.waitForSelector("#side .a-matrix");
    same((await p.innerText("#side .a-matrix tbody")).split(/\s+/).filter(Boolean), ["shop", "Yes", "–", "–", "–"]);
    await click("#side >> text=Edit access");
    await p.selectOption("dialog [name=grantrole]", "readWrite");
    await click("dialog >> text=Add database");
    await p.fill("dialog [name=grantdb] >> nth=1", "All databases");
    await p.selectOption("dialog [name=grantrole] >> nth=1", "dbOwner");
    await click("dialog button.main");
    await p.waitForSelector("dialog .err:text('needs Full access')");
    await p.selectOption("dialog [name=grantrole] >> nth=1", "read");
    await p.check("dialog .a-seg label:has-text('View and edit') input");
    await click("dialog button.main");
    await p.toast("Saved");
    same(await p.evaluate(async () => (await look("admin", { usersInfo: "reader" })).users[0].roles.map(r => `${r.role} ${r.db}`).sort()), ["readAnyDatabase admin", "readWrite kalkidb_files", "readWrite shop"]);
    await click("tr:has-text('reader')");
    await click("#side >> text=Edit access");
    await click("dialog .a-grant >> nth=1 >> button");
    await p.check("dialog .a-seg label:has-text('None') input");
    await p.selectOption("dialog [name=grantrole]", "read");
    await click("dialog button.main");
    await p.toast("Saved");
    same(await p.evaluate(async () => (await look("admin", { usersInfo: "reader" })).users[0].roles.map(r => `${r.role} ${r.db}`)), ["read shop"]);
    // nobody shuts themselves out
    await click("tr:has-text('You')");
    await click("#side >> text=Edit access");
    await click("dialog .choice:has-text('Specific')");
    await click("dialog button.main");
    await p.waitForSelector("dialog .err:text('full access from yourself')");
    await click("dialog [data-act=cancel]");
    await click("tr:has-text('You')");
    await click("#side >> text=Change password");
    await p.fill("dialog [name=pwd]", "a newer password");
    await click("dialog button.main");
    await p.toast("changed");
    same(await p.evaluate(() => document.documentElement.innerHTML.includes("a newer password")), false);
    await p.screen("server");
    await p.waitForSelector("text=Data folder");   // one who changes their own password stays signed in
    await click("[role=tab]:text('Settings')");
    await click("[role=switch][name=notablescan]");
    await p.fill("main [name=cursorTimeoutMillis]", "90");
    await p.waitForSelector(".p-keep:has-text('2 changes not saved')");
    await click(".p-keep button.main");
    await p.waitForSelector("dialog ins:has-text('cursorTimeoutMillis: 90 seconds')");
    await click("dialog button.main");
    await p.toast("2 changes saved");
    same(await p.evaluate(async () => { const r = await look("admin", { getParameter: 1, notablescan: 1, cursorTimeoutMillis: 1 }); return [r.notablescan, Number(r.cursorTimeoutMillis)] }), [true, 90000]);
    await click("[data-act=unkeep][data-arg=notablescan]");
    await p.toast("back to what the server started with");
    // another start command: nothing changes, and the one to copy has all that was there
    await click("main [data-act=srvplan]");
    await p.check("dialog [name=reach][value=all]");
    await next(p);
    await p.check("dialog [name=tls][value=requireTLS]");
    await next(p);
    await p.waitForSelector("dialog .err:has-text('Give the file with the certificate')");
    await p.fill("dialog [name=cert]", "/etc/my keys/server.pem");
    await next(p, 3);
    const command = await p.innerText("dialog .code pre");
    for (const t of ["--dbpath ", "--auth", "--bind_ip 0.0.0.0", "--tlsMode requireTLS", "--tlsCertificateKeyFile '/etc/my keys/server.pem'"]) same([t, command.includes(t)], [t, true]);
    await p.shot("server-command");
    await next(p);
    for (const t of ["Security", "Network", "General"]) { await click(`[role=tab]:text('${t}')`); same([t, /undefined|NaN|\[object/.test(await p.innerText("main"))], [t, false]) }
    same(p.wrong, []);
    p.refused = true;   // from here on some answers are refusals, which browsers note in the console
    await click(".who"); await click("#pop >> text=Sign out");
    await p.waitForSelector("form");
    await p.fill("[name=user]", "reader");
    await p.fill("[name=pwd]", "wrong");
    await click("form button.main");
    await p.waitForSelector(".err:not([hidden])");
    await p.shot("wrong-password");
    await p.fill("[name=pwd]", "another password");
    await click("form button.main");
    await p.waitForSelector(".who[aria-label*=reader]");
    await p.goto(server.base + "/");
    await p.waitForFunction(() => location.hash.startsWith("#collections"));   // the rest isn't for them
    for (const s of SCREENS) { await p.screen(s); same([s, /undefined|NaN|\[object/.test(await p.innerText("main"))], [s, false]) }
    await ended(p);
  },

  async "one's own account: the password, two-step sign-in and the theme"() {
    const server = await serve("--auth"), p = await open(server), click = t => p.click(t), say = "a long password", later = "a longer password";
    /** The six digits that an authenticator app shows for a key. */
    const digits = key => {
      const bits = [...key.replace(/\s/g, "")].map(c => "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567".indexOf(c).toString(2).padStart(5, "0")).join("");
      const time = Buffer.alloc(8); time.writeBigUInt64BE(BigInt(Math.floor(Date.now() / 30000)));
      const h = createHmac("sha1", Buffer.from(bits.match(/.{8}/g).map(b => parseInt(b, 2)))).update(time).digest();
      return String((h.readUInt32BE(h[19] & 15) & 0x7fffffff) % 1e6).padStart(6, "0");
    };
    const signIn = async pwd => { await p.waitForSelector("form"); await p.fill("[name=user]", "admin"); await p.fill("[name=pwd]", pwd); await click("form button.main") };
    await p.waitForSelector("form");
    await p.fill("[name=pwd]", say);
    await click("form button.main");
    await p.waitForSelector(".who");
    p.refused = true;
    await p.screen("account");
    await p.waitForSelector("main h2:text-is('admin')");
    await click("main [data-act=theme][data-arg=dark]");
    same(await p.evaluate(() => document.documentElement.dataset.theme), "dark");
    await click("main [data-act=mypassword]");
    await p.fill("dialog [name=pwd]", later);
    await click("dialog button.main");
    await p.toast("changed");
    // a wrong password turns nothing on
    await click("main [data-act=twostep]");
    await p.fill("dialog [name=pwd]", say);
    await click("dialog button.main");
    await p.waitForSelector("dialog .err:not([hidden])");
    await p.fill("dialog [name=pwd]", later);
    await click("dialog button.main");
    await p.waitForSelector("dialog .t-qr");
    await click("dialog summary");
    await p.fill("dialog [name=code]", digits(await p.innerText("dialog details code")));
    await click("dialog button.main");
    await p.waitForSelector("dialog .t-codes");
    const spare = (await p.innerText("dialog .t-codes")).split("\n").filter(Boolean);
    same(spare.length, 10);
    await click("dialog button.main");
    await p.waitForSelector("main >> text=10 spare codes left");
    // the sign-in asks for the code as its second step, and can go back
    await click("main [data-act=signout]");
    await signIn(later);
    await p.waitForSelector("[name=code]:visible");
    same(await p.isVisible("[name=pwd]"), false);
    await click("[data-act=codeback]");
    same([await p.isVisible("[name=pwd]"), await p.isVisible("[name=code]")], [true, false]);
    await click("form button.main");
    await p.waitForSelector("[name=code]:visible");
    await p.fill("[name=code]", "abcdef");
    await click("form button.main");
    await p.waitForSelector(".err:not([hidden])");
    await click("[data-act=codekind]");
    await p.waitForSelector("label:has-text('Spare code') [name=code]");
    await p.fill("[name=code]", spare[0]);
    await click("form button.main");
    await p.waitForSelector(".who");
    await p.screen("account");
    await p.waitForSelector("main >> text=9 spare codes left");
    await click("main [data-act=twostepstop]");
    await p.fill("dialog [name=pwd]", later);
    await p.fill("dialog [name=code]", spare[1]);
    await click("dialog .end button.danger");
    await p.toast("off");
    await p.waitForSelector("main [data-act=twostep]");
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
    await boss.route(/\/api\/past\?/, async r => { await wait(400); await r.continue() });
    await boss.screen("overview");
    const history = await boss.evaluate(() => D.live.length);
    if (history < 2) throw Error(`only ${history} points of history: the past was lost`);   // the past, and what happened since Connections
    await boss.unrouteAll();
    // the names are remembered, and read anew once a database has been made
    await boss.screen("users");
    await boss.screen("databases");
    await boss.click("main [data-act=newdb]");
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
    // (who is signed in stands behind the address, as ?as=…)
    for (const [path, holds] of [["past", ""], ["now", ""], ["look", "currentOp"], ["look", "top"]]) {
      await boss.route(u => u.pathname === "/api/" + path, r => !r.request().postDataBuffer().includes(holds) ? r.continue() : path === "look" ? r.fulfill({ body: refusal }) : r.fulfill({ status: 403, body: "no" }));
      await boss.screen("connections");
      await boss.screen("overview");
      same([path, holds, await boss.locator("main .say.bad").count(), await boss.locator(".tiles").count()], [path, holds, 1, 0]);
      await boss.unrouteAll();
    }
    await ended(boss);
    // one who may see little sees the same refusals as ever, and Collections loads after Users has read the names
    const p = await open(server);
    p.refused = true;
    await signIn(p, "low");
    for (const s of ["overview", "users"]) { await p.screen(s); same([s, /Your user may not see this/.test(await p.innerText("main"))], [s, true]) }
    await p.screen("server");
    const shown = await p.innerText("main");
    same([/Your user may not see more of this server/.test(shown), /free/.test(shown)], [true, true]);
    await p.screen("collections");
    await p.waitForSelector("tr[data-row]");
    await p.click("[role=tab]:text('Indexes')");
    await p.waitForSelector("td:has-text('_id_')");
    await ended(p);
  },

  async "large documents can all be reached, page by page"() {
    const server = await serve(), p = await open(server);
    await p.waitForSelector(".tiles");
    await p.evaluate(async () => { for (let i = 0; i < 40; i++) await cmd("shop", { insert: "big", documents: [{ _id: i, pad: "x".repeat(1e6) }] }) });
    await p.screen("collections");
    const range = () => p.evaluate(() => [...document.querySelectorAll(".x-range")].map(e => e.textContent)[0]);
    const ids = () => p.evaluate(() => D.rows.map(d => Number(d.get("_id"))));
    const press = async which => {
      const was = await range();
      await p.click(`button:text('${which}')`);
      await p.waitForFunction(was => [...document.querySelectorAll(".x-range")].some(e => e.textContent !== was), was);
    };
    await p.waitForSelector("tr[data-row]");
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
    await p.run(`{ insert: "c", documents: [${Array.from({ length: 120 }, (_, i) => `{ _id: ${i} }`)}] }`, "shop");
    await p.screen("collections");
    await p.waitForSelector("text=Documents 1 to 50");
    await p.route("**/api/command", async r => { await wait(300); await r.continue() });   // both clicks come before the answer
    await p.dblclick("button:text('Next')");
    await wait(1000);
    await p.waitForSelector("text=Documents 51 to 100");
    await p.click("button:text('Next')");
    await p.waitForSelector("text=Documents 101 to 120");
    same(await p.isEnabled("button:text('Next')"), false);
    await p.click("button:text('Previous')");
    await p.waitForSelector("text=Documents 51 to 100");
    await p.click("button:text('Previous')");
    await p.waitForSelector("text=Documents 1 to 50");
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
    await p.click("tr[data-row] [data-act=doc]");
    same(await p.inputValue("#xdoc [data-value='[\"of\"]']"), "c_last");
    // the same for an error: a filter that is wrong for one collection says nothing on the next
    await p.unroute("**/api/command");
    await p.click("[data-act=xclosedoc]");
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

  async "a filter is the same as text and as conditions"() {
    const server = await serve(), p = await open(server);
    await p.waitForSelector(".tiles");
    const round = t => p.evaluate(t => { const { conditions, filterOf } = V.collections, all = conditions(parseDoc(t)); return all && show(filterOf(all)) }, t);
    for (const t of ['{ }', '{ status: "paid", total: { $gte: 100, $lt: 200 } }', '{ "a.b": { $in: [1, "x", null] } }', '{ a: { $exists: false }, b: { $exists: true } }', '{ a: RegExp("a\\\\.b", "i") }', '{ at: { $gte: ISODate("2026-01-02T00:00:00.000Z") }, n: Long("5"), d: 5.0 }', '{ $and: [{ a: { $ne: 1 } }, { a: { $ne: 2 } }] }', '{ a: { b: 1 } }'])
      same(await round(t), t === "{ }" ? "{}" : t);
    // what the list of conditions can't show stays text
    for (const t of ['{ $or: [{ a: 1 }, { b: 2 }] }', '{ a: { $elemMatch: { b: 1 } } }', '{ a: RegExp("^a", "") }', '{ a: RegExp("a.b", "i") }', '{ $expr: { $eq: ["$a", 1] } }', '{ a: { $not: { $gt: 1 } } }']) same([t, await round(t)], [t, null]);
    // a document goes out as extended JSON with each of its types
    same(JSON.parse(await p.evaluate(() => V.collections.strict(parse('{ a: ObjectId("0123456789abcdef01234567"), b: 5, c: 5.0, d: Long("9007199254740993"), e: Decimal128("1.10"), f: ISODate("2026-01-02T03:04:05Z"), g: [null, true, { h: NaN }], i: /x/i }')))),
      { a: { $oid: "0123456789abcdef01234567" }, b: 5, c: { $numberDouble: "5.0" }, d: { $numberLong: "9007199254740993" }, e: { $numberDecimal: "1.10" }, f: { $date: "2026-01-02T03:04:05.000Z" }, g: [null, true, { h: { $numberDouble: "NaN" } }], i: { $regularExpression: { pattern: "x", options: "i" } } });
    await ended(p);
  },

  async "saved filters and pipelines are still there after a reload"() {
    const server = await serve(), p = await open(server);
    await p.waitForSelector(".tiles");
    await p.run(`{ insert: "orders", documents: [${Array.from({ length: 9 }, (_, i) => `{ _id: ${i}, status: "${["paid", "open", "sent"][i % 3]}" }`)}] }`, "shop");
    await p.run(`{ insert: "people", documents: [{ _id: 1 }] }`, "shop");
    await p.screen("collections/shop/orders");
    await p.waitForSelector("tr[data-row]");
    const saved = "[data-act=xsaved][data-arg=filter]", named = async (name, button = "Save") => { await p.fill("dialog [name=name]", name); await p.click(`dialog .end button:text-is('${button}')`); await p.toast(`Saved ${name}.`) };
    // with no filter there is nothing to save yet
    await p.click(saved);
    same(await p.locator("#pop [data-act=xsavednew]").count(), 0);
    await p.keyboard.press("Escape");
    // the filter as typed, also before Find
    await p.click("[data-act=xraw]");
    await p.fill("#xbar [name=filter]", '{ status: "paid" }');
    await p.fill("#xbar [name=sort]", "{ _id: -1 }");
    await p.click(saved);
    await p.click("#pop [data-act=xsavednew]");
    await named("Paid <b>orders</b>");
    await p.reload();
    await p.waitForSelector("tr[data-row]");
    same(await p.evaluate(() => S.filter), "");
    await p.click(saved);
    await p.shot("saved-filters");
    await p.click("#pop .sv-use");
    await p.waitForSelector("#xfoot :text('of 3')");
    same(await p.evaluate(() => [S.filter, S.sort]), ['{ status: "paid" }', "{ _id: -1 }"]);
    // what was found lately is kept too
    await p.reload();
    await p.waitForSelector("[data-act=xrecent]");
    // another collection has its own
    await p.screen("collections/shop/people");
    await p.waitForSelector("tr[data-row]");
    await p.click(saved);
    same(await p.locator("#pop .sv-use").count(), 0);
    await p.keyboard.press("Escape");
    // a pipeline: loading it doesn't run it, and there is a way back
    await p.screen("collections/shop/orders/pipeline");
    await p.click("[data-act=plway][data-arg=text]");
    await p.fill("[name=pipe]", '[\n  { $group: { _id: "$status" } }\n]');
    await p.click("[data-arg=pipe][data-act=xsaved]");
    await p.click("#pop [data-act=xsavednew]");
    await named("By status");
    await p.reload();
    await p.waitForSelector("[name=pipe]");
    const before = await p.inputValue("[name=pipe]");
    await p.click("[data-arg=pipe][data-act=xsaved]");
    await p.shot("saved-pipelines");
    await p.click("#pop .sv-use");
    same(await p.inputValue("[name=pipe]"), '[\n  { $group: { _id: "$status" } }\n]');
    same(await p.evaluate(() => D.piped), null);
    await p.click("#toast [data-act=xundo]");
    same(await p.inputValue("[name=pipe]"), before);
    // deleted only after asking
    await p.click("[data-arg=pipe][data-act=xsaved]");
    await p.click("#pop [data-act=xsaveddrop]");
    await p.click("dialog .end button:text-is('Delete')");
    await p.click("[data-arg=pipe][data-act=xsaved]");
    same(await p.locator("#pop .sv-use").count(), 0);
    await ended(p);
  },

  async "all that a filter finds is updated or deleted"() {
    const server = await serve(), p = await open(server);
    await p.run(`{ insert: "orders", documents: [${Array.from({ length: 300 }, (_, i) => `{ _id: ${i}, status: "${i % 3 ? "paid" : "open"}", total: ${i} }`)}] }`, "shop");
    await p.goto(server.base + "/#collections/shop/orders");
    await p.waitForSelector("#xgrid");
    const count = f => p.evaluate(async f => Number((await cmd("shop", { count: "orders", query: parse(f) })).n), f), menu = async t => { await p.click(".bulk-open"); await p.click(`#pop button:has-text('${t}')`) };
    same(await p.locator(".bulk-open").count(), 0); // nothing is offered without a filter
    await p.click("[data-act=xraw]");
    await p.fill("#xbar [name=filter]", '{ status: "open" }');
    await p.click("#xbar form button.main");
    await p.waitForSelector(".bulk-open");
    // an update names the number, refuses a whole document, and changes every page
    await p.shot("bulk-button");
    await menu("Update all");
    await p.waitForSelector("dialog h2:text('Update 100 documents')");
    await p.shot("bulk-update");
    // the form shows what it makes of some of them
    await p.fill(".bulk-row [name=field]", "total");
    await p.selectOption(".bulk-row [name=does]", "$inc");
    await p.fill(".bulk-row [name=value]", "5");
    await p.waitForSelector("#bulkseen li:has-text('total'):has-text('5')");
    await p.fill(".bulk-row [name=value]", "many");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog .err:has-text('This has to be a number')");
    await p.fill(".bulk-row [name=value]", "5");
    await p.click("[data-act=bulkway][data-arg=text]");
    same((await p.inputValue("dialog [name=change]")).replace(/\s+/g, " "), "{ $inc: { total: 5 } }");
    await p.fill("dialog [name=change]", '{ status: "shipped" }');
    await p.click("dialog button.main");
    await p.waitForSelector("dialog .err:has-text('operators')");
    same(await count('{ status: "open" }'), 100);
    await p.fill("dialog [name=change]", '{ $set: { checked: true } }');
    await p.click("dialog button.main");
    await p.toast("100 documents changed");
    same([await count("{ checked: true }"), await count("{}")], [100, 300]);
    // a delete asks for the name, and asks again when the number has changed
    await menu("Delete all");
    await p.waitForSelector("dialog h2:text('Delete 100 documents')");
    await p.fill("dialog [name=name]", "wrong");
    await p.click("dialog button.danger");
    await p.waitForSelector("dialog .err:has-text('That is not orders')");
    await p.run(`{ insert: "orders", documents: [{ _id: 900, status: "open" }] }`, "shop");
    await p.fill("dialog [name=name]", "orders");
    await p.click("dialog button.danger");
    await p.waitForSelector("dialog .err:has-text('101 documents match now')");
    same(await count("{}"), 301);
    await p.shot("bulk-delete");
    await p.click("dialog button.danger");
    await p.toast("101 documents deleted");
    same([await count("{}"), await count('{ status: "open" }')], [200, 0]);
    await p.waitForSelector("text=No document matches");
    await menu("Delete all");
    await p.toast("No document matches this filter");
    // on a phone the toolbar fits, also with a filter, a long name in the order, and a hidden column
    for (const width of [360, 390, 540]) {
      const q = await open(server, { width, hash: "#collections/shop/orders" });
      await q.waitForSelector("#xgrid");
      await q.evaluate(() => { localStorage.setItem("explorer.cols", JSON.stringify({ "shop.orders": { hide: ['["total"]'], split: [], wide: {}, first: [] } })) });
      await q.reload();
      await q.waitForSelector("#xgrid");
      await q.click("[data-act=xraw]");
      await q.fill("#xbar [name=filter]", '{ status: "paid" }');
      await q.fill("#xbar [name=sort]", "{ a_rather_long_name_of_a_field: -1, total: 1 }");
      await q.click("#xbar form button.main");
      await q.waitForSelector(".bulk-open");
      await q.click("#xbar [data-act=xraw]");
      await q.waitForSelector("[data-act=xsorts]");
      await q.waitForSelector(".bulk-open");
      await q.shot("bulk-" + width);
      same([width, await q.evaluate(() => [...document.querySelectorAll(".x-tools button")].filter(b => b.checkVisibility() && (b.scrollWidth > b.clientWidth + 1 || b.getBoundingClientRect().right > innerWidth)).map(b => b.textContent.trim()))], [width, []]);
      same(await q.getByRole("button", { name: "Change all" }).count(), 1);
      await ended(q);
    }
    await ended(p);
  },
  async "documents are found, changed, chosen and deleted in the grid"() {
    const server = await serve(), p = await open(server);
    await p.waitForSelector(".tiles");
    await p.run(`{ insert: "orders", documents: [${Array.from({ length: 80 }, (_, i) => `{ _id: ${i}, status: "${["paid", "open", "sent"][i % 3]}", total: ${i}.5, to: { city: "${i % 2 ? "Oslo" : "Pune"}" }, items: [{ n: 1 }] }`)}] }`, "shop");
    await p.screen("collections");
    await p.waitForSelector("tr[data-row]");
    const one = async id => p.run(`{ find: "orders", filter: { _id: ${id} } }`, "shop"), row = i => `tr[data-row="${i}"]`, value = path => `#xdoc [data-value='${JSON.stringify(path)}']`;
    // a condition, made by hand
    await p.click(".x-add");
    await p.fill("[data-fieldq]", "stat");
    await p.keyboard.press("Enter");
    await p.fill("#pop [name=value]", "paid");
    await p.keyboard.press("Enter");
    await p.waitForSelector("#xfoot :text('of 27')");
    same(await p.evaluate(() => S.filter), '{ status: "paid" }');
    // a cell: a wrong value says so, a right one is saved, and there is a way back
    await p.dblclick(`${row(1)} td[data-c="2"]`);
    await p.fill("td.edits input", "many");
    await p.keyboard.press("Enter");
    await p.waitForSelector("td.edits .err:text('This has to be a number')");
    await p.fill("td.edits input", "7");
    await p.keyboard.press("Enter");
    await p.toast("total saved");
    same(/total: 7\.0/.test(await one(3)), true); // still a double
    await p.click("#toast [data-act=xundo]");
    await p.toast("Undone");
    same(/total: 3\.5/.test(await one(3)), true);
    // the panel keeps to its document when other rows come
    await p.click(`${row(1)} [data-act=doc]`);
    await p.click("th:has-text('total') button");
    await p.click("#pop [role=menuitem]:has-text('Sort descending')");
    await p.waitForFunction(() => D.rows?.[0].get("_id") === 78 && document.querySelector("tr.now")?.dataset.row === "25");
    await p.click("[data-act=xclear]");
    await p.waitForSelector("#xdoc :text('Not in these results')");
    // nothing is saved while a value can't be read, and it isn't dropped without a question
    await p.fill(value(["total"]), "abc");
    await p.fill(value(["to", "city"]), "Bergen");
    await p.click("#xsave [data-act=save]");
    await p.waitForSelector("#xsave :text('Correct total first')");
    await p.click("[data-act=xclosedoc]");
    await p.waitForSelector("dialog h2:text('Leave without saving?')");
    await p.click("dialog [data-act=cancel]");
    await p.fill(value(["total"]), "4");
    await p.click("#xsave [data-act=save]");
    await p.toast("Document saved");
    const saved = await one(3);
    same([/total: 4\.0/.test(saved), /city: "Bergen"/.test(saved)], [true, true]);
    await p.click("[data-act=xdocmenu]");
    await p.click("#pop [data-act=deldoc]");
    await p.click("dialog button.danger");
    await p.toast("Document deleted");
    same(await p.evaluate(async () => (await cmd("shop", { find: "orders", filter: { _id: { $in: [3, 79] } } })).cursor.firstBatch.map(d => d.get("_id"))), [79]);
    // a range of rows
    await p.hover(row(0));
    await p.click(`${row(0)} [data-mark]`);
    await p.click(`${row(4)} [data-mark]`, { modifiers: ["Shift"] });
    await p.click("[data-act=xdelmarked]");
    await p.click("dialog button.danger");
    await p.toast("5 documents deleted");
    same(await p.evaluate(async () => Number((await look("shop", { count: "orders" })).n)), 74);
    // a filter with a mistake leaves what was there in sight, and marks the place
    await p.click("[data-act=xraw]");
    await p.fill("[name=filter]", "{ status: }");
    await p.click("button.main:text('Find')");
    await p.waitForSelector("#xbar .say.bad:has-text('at character 11')");
    same(await p.evaluate(() => [document.activeElement.name, document.activeElement.selectionStart, document.querySelectorAll(".x-dim tbody tr").length > 0]), ["filter", 10, true]);
    await p.click("[data-act=clear]");
    await p.waitForSelector("tr[data-row]");
    // the keys
    await p.click(`${row(0)} td[data-c="0"]`);
    for (const k of ["ArrowDown", "ArrowRight", "Enter"]) await p.keyboard.press(k);
    await p.waitForSelector("#xdoc .x-fields");
    await p.keyboard.press("Escape");
    same(await p.evaluate(() => [document.activeElement.parentNode.dataset.row, document.activeElement.dataset.c]), ["1", "1"]);
    // from a bar of the fields to its documents
    await p.click("[role=tab]:text('Fields')");
    await p.click(".x-ft tr[data-arg=total]");
    await p.click(".x-hist g >> nth=0");
    await p.waitForSelector(".x-chip:has-text('total')");
    // an address for each collection and tab; what was changed waits there
    await p.click(`${row(0)} [data-act=doc]`, { force: true });
    await p.fill(value(["total"]), "999");
    await p.goBack();
    await p.waitForSelector(".x-ft");
    same(await p.evaluate(() => location.hash), "#collections/shop/orders/fields");
    await p.run(`{ insert: "other", documents: [{ _id: 1 }] }`, "shop");
    await p.evaluate(() => location.hash = "#collections/shop/other");
    await p.waitForSelector("h1:has-text('other')"); await p.waitForSelector(row(0));
    same(await p.isVisible("#xdoc"), false);
    await p.evaluate(() => location.hash = "#collections/shop/orders");
    await p.waitForSelector("#xdoc:visible");
    same(await p.inputValue(value(["total"])), "999");
    await p.evaluate(() => location.hash = "#collections/shop/none");
    await p.waitForSelector("text=There is no collection shop.none");
    await ended(p);
  },

  async "a pipeline is built of stages, and a collection is searched"() {
    const server = await serve(), p = await open(server);
    await p.waitForSelector(".tiles");
    await p.run(`{ insert: "orders", documents: [${Array.from({ length: 90 }, (_, i) => `{ _id: ${i}, status: "${["paid", "open", "sent"][i % 3]}", total: ${i} }`)}] }`, "shop");
    await p.screen("collections/shop/orders/pipeline");
    const stage = i => `.pl-stage[data-at="${i}"]`, run = () => p.click("button.main:text('Run')"), rows = async n => p.waitForFunction(n => document.querySelectorAll("#piped tbody tr").length === n, n);
    await p.click(`${stage(0)} .pl-raw`);
    await p.fill(`${stage(0)} textarea`, '{ status: "paid" }');
    // another kind of stage for the second one, and one after it
    await p.click(`${stage(1)} .pl-op`);
    await p.click("#pop [data-arg='$group']");
    await p.click(`${stage(1)} .pl-raw`);
    await p.fill(`${stage(1)} textarea`, '{ _id: "$status", n: { $sum: 1 } }');
    await p.click("[data-act=pladd]");
    await p.click("#pop [data-arg='$addFields']");
    await p.fill(`${stage(2)} textarea`, "{ twice: { $multiply: ['$n', 2] } }");
    await run(); await rows(1);
    await p.waitForSelector("#piped td:text-is('60')");
    await p.click("[data-act=plcount]");
    await p.waitForSelector(".pl-n:text('30 documents')");
    await p.shot("pipeline-stages");
    // one that is off is left out, and the eye shows what an earlier one hands on
    await p.click(`${stage(0)} [role=switch]`);
    await run(); await rows(3);
    same(await p.evaluate(() => S.pipe.includes("$match")), false);
    await p.click(`${stage(0)} [role=switch]`);
    await p.click(`${stage(0)} .pl-eye`); await rows(20);
    await p.waitForSelector("h2:text('After stage 1, $match')");
    // a mistake is told at its stage, and nothing runs
    await p.fill(`${stage(1)} textarea`, "{ _id: }");
    await run();
    await p.waitForSelector(`${stage(1)}.wrong .err:visible`);
    await p.waitForSelector("#piped .say.bad:has-text('Stage 2')");
    await p.click(`${stage(1)} [data-act=plmore]`);
    await p.click("#pop [data-act=pldrop]");
    same(await p.locator(".pl-stage").count(), 2);
    await p.click("#toast [data-act=xundo]");
    same(await p.locator(".pl-stage").count(), 3);
    // a text with a comment stays text
    await p.evaluate(() => ACT.xpipeline('[\n  // only these\n  { $match: { total: { $lt: 5 } } }\n]'));
    await p.waitForSelector("[name=pipe]");
    await run(); await rows(5);
    // what writes asks first
    await p.fill("[name=pipe]", '[{ $match: { total: 1 } }, { $out: "copy" }]');
    await run();
    await p.waitForSelector("dialog:has-text('copy')");
    await p.click("dialog [data-act=cancel]");
    same(await p.evaluate(async () => Number((await cmd("shop", { count: "copy" })).n)), 0);
    await run(); await p.click("dialog .end button.danger");
    await p.waitForSelector("dialog", { state: "hidden" });
    same(await p.evaluate(async () => Number((await cmd("shop", { count: "copy" })).n)), 1);

    // the search: no index, then one made from there
    await p.run(`{ insert: "products", documents: [{ _id: "a", name: "Rain jacket", text: "Keeps <b>rain</b> out", v: [1.0, 0.0, 0.1] }, { _id: "b", name: "Wool coat", text: "For cold days", v: [0.9, 0.1, 0.1] }, { _id: "c", name: "Desk lamp", text: "Warm light", v: [0.0, 1.0, 0.9] }] }`, "shop");
    await p.screen("collections/shop/products/search");
    await p.click(".x-empty [data-act=sinew]");
    await p.click("dialog .end button.main");
    await p.fill(".ds-bar [name=q]", "rian");
    await p.keyboard.press("Enter");
    await p.waitForSelector(".x-empty:has-text('Nothing found'), .ds-hit");
    await p.fill(".ds-bar [name=q]", "rain");
    await p.keyboard.press("Enter");
    await p.waitForSelector(".ds-hit mark:text('rain')");
    same([await p.locator(".ds-hit").count(), await p.locator(".ds-hit b:not(.ds-score b)").count()], [1, 0]);
    await p.fill(".ds-bar [name=q]", "keeps light"); await p.keyboard.press("Enter");
    await p.waitForSelector(".ds-hit >> nth=1");
    await p.selectOption(".ds-bar [name=how]", "all"); await p.waitForSelector(".x-empty:has-text('Nothing found')");
    await p.fill(".ds-bar [name=q]", "cold days"); await p.selectOption(".ds-bar [name=how]", "phrase"); await p.waitForSelector(".ds-hit:has-text('Wool coat')");
    await p.click("[data-act=dsonly]"); await p.fill("dialog .cb-field", "name"); await p.fill("dialog .cb-value", "Desk lamp"); await p.click("dialog .end button.main");
    await p.waitForSelector(".x-empty:has-text('remove the filter')");
    await p.click("[data-act=dsall]"); await p.waitForSelector(".ds-hit:has-text('Wool coat')");
    await p.run(`{ createSearchIndexes: "products", indexes: [{ name: "near", type: "vectorSearch", definition: { fields: [{ type: "vector", path: "v", numDimensions: 3, similarity: "cosine" }] } }] }`, "shop");
    await p.reload();
    await p.waitForSelector(".ds-bar");
    await p.click("[data-act=dskind][data-arg=vectorSearch]");
    await p.fill(".ds-bar [name=q]", "a");
    await p.keyboard.press("Enter");
    await p.waitForSelector(".ds-hit >> nth=1");
    same(await p.evaluate(() => D.rows.map(d => d.get("_id"))), ["b", "c"]);
    await p.fill(".ds-bar [name=q]", "nobody");
    await p.keyboard.press("Enter");
    await p.waitForSelector(".say.bad:has-text('no document with the _id nobody')");
    await p.fill(".ds-bar [name=q]", "[0, 1, 1]");
    await p.keyboard.press("Enter");
    await p.waitForSelector(".ds-hit >> nth=2");
    // a found document is changed in the panel
    await p.click(".ds-hit >> nth=0");
    await p.fill(`#xdoc [data-value='["name"]']`, "Lamp for a desk");
    await p.click("#xsave [data-act=save]");
    await p.waitForSelector(".ds-hit h3:has-text('Lamp for a desk')");
    await p.click("[data-act=dspipe]");
    await p.waitForSelector(".pl-op:has-text('$vectorSearch')");
    await ended(p);

    // a phone begins with a list, and finds another collection
    const q = await open(server, { width: 390, hash: "#collections/shop/orders" });
    await q.waitForSelector(".x-item[data-row]");
    await q.click(".x-item >> nth=0");
    await q.waitForSelector("#xdoc:visible");
    await q.click("[data-act=xclosedoc]");
    await q.click("[data-act=xpick1]");
    await q.fill("[data-sift]", "prod");
    await q.click("#pop [data-act=xopen]:visible");
    await q.waitForSelector(".x-other:has-text('products')");
    await q.waitForSelector(".x-item:has-text('Rain jacket')");
    await ended(q);
  },

  async "a filter with groups is built, and stages are filled in as forms"() {
    const server = await serve(), p = await open(server), flat = t => t.replace(/\s+/g, " ");
    await p.waitForSelector(".tiles");
    await p.run(`{ insert: "orders", documents: [${Array.from({ length: 60 }, (_, i) => `{ _id: ${i}, status: "${["paid", "open", "sent"][i % 3]}", total: ${i}, at: ISODate("2026-0${1 + i % 3}-05T00:00:00Z"), buyer: ${i % 5}, items: [{ sku: "s${i % 4}", n: ${i % 7} }, { sku: "s9", n: 1 }] }`)}] }`, "shop");
    await p.run(`{ insert: "buyers", documents: [{ _id: 0, name: "Ada" }, { _id: 1, name: "Bo" }, { _id: 2, name: "Cy" }, { _id: 3, name: "Di" }, { _id: 4, name: "Ed" }] }`, "shop");
    await p.screen("collections/shop/orders");
    await p.waitForSelector("tr[data-row]");
    // a filter goes through the tree unchanged, and what it can't show is not guessed
    const round = t => p.evaluate(t => { const { treeOfFilter, filterOfTree } = V.collections.parts.filters, a = treeOfFilter(parseDoc(t)); return a && show(filterOfTree(a)) }, t);
    for (const t of ['{ status: "paid", $or: [{ total: { $gt: 5 } }, { gift: true, n: 1 }] }', '{ $nor: [{ a: 1 }] }', '{ items: { $elemMatch: { sku: "s1", n: { $gte: 2 } } } }', '{ $and: [{ $or: [{ a: 1 }, { b: 2 }] }, { $or: [{ c: 3 }, { d: 4 }] }] }', '{ a: RegExp("^ab", "i") }', '{ tags: { $all: ["x", "y"] }, list: { $size: 2 } }'])
      same(flat(await p.evaluate(t => show(parseDoc(t)), await round(t))).replace(/^\{ \$or: (.*), \$and: \[\{ \$or: (.*) \}\] \}$/, "{ $and: [{ $or: $1 }, { $or: $2 }] }"), t);
    for (const t of ['{ $expr: { $eq: ["$a", 1] } }', '{ a: { $not: { $gt: 1 } } }', '{ $or: [{ $where: "1" }] }', '{ a: { $elemMatch: { $gt: 1 } } }']) same([t, await round(t)], [t, null]);
    // built by hand: paid, and either over 50 or with an item of which there are at least 6
    await p.click("#xbar [data-act=cbopen]");
    const row = at => `dialog .cb-row[data-cbpath="${at}"]`, put = async (at, field, op, value) => { await p.fill(`${row(at)} .cb-field`, field); if (op) await p.selectOption(`${row(at)} .cb-op`, op); await p.fill(`${row(at)} .cb-value`, value) };
    await put("0", "status", "", "paid");
    await p.click("dialog [data-act=cbgroup][data-arg='sheet ']");
    await put("1.0", "total", "gt", "50");
    await p.click(`${row("1.1")} .cb-x`);
    await p.click("dialog [data-act=cbitem][data-arg='sheet 1']");
    await put("1.1.0", "n", "gte", "6");
    await p.waitForSelector("#cbcount:has-text('6 of 60 documents match')");
    await p.shot("filter-builder");
    await p.fill(`${row("1.0")} .cb-value`, "many");
    await p.click("dialog .end button.main");
    await p.waitForSelector(`${row("1.0")} .err:has-text('whole number')`);
    await p.fill(`${row("1.0")} .cb-value`, "50");
    await p.click("dialog .end button.main");
    await p.waitForSelector(".cb-chip");
    same(await p.evaluate(() => S.filter), '{ status: "paid", $or: [{ total: { $gt: 50 } }, { items: { $elemMatch: { n: { $gte: 6 } } } }] }');
    await p.waitForFunction(() => D.rows?.length === 6);
    await p.click(".cb-chip [data-act=xunchip]");
    await p.waitForFunction(() => D.rows?.length === 20);
    // the values of a field are offered
    await p.click(".x-chip >> nth=0"); await p.waitForSelector("#xoften :text('open')"); await p.keyboard.press("Escape");

    // a pipeline without a line of text
    await p.screen("collections/shop/orders/pipeline");
    const stage = i => `.pl-stage[data-at="${i}"]`, field = (i, k) => `${stage(i)} [data-sf="${k}"]`, rows = async n => p.waitForFunction(n => document.querySelectorAll("#piped tbody tr").length === n, n), text = i => p.evaluate(i => parse(S.pipe)[i] && show(parse(S.pipe)[i]), i).then(flat);
    await p.fill(`${stage(0)} .cb-field`, "total"); await p.selectOption(`${stage(0)} .cb-op`, "gte"); await p.fill(`${stage(0)} .cb-value`, "30");
    same(await text(0), "{ $match: { total: { $gte: 30 } } }");
    await p.click(`${stage(1)} .pl-op`); await p.click("#pop [data-arg='$group']");
    await p.fill(field(1, "by 0 field"), "at"); await p.selectOption(field(1, "by 0 unit"), "month");
    await p.click(`${stage(1)} [data-act=sfadd][data-arg="1 out"]`);
    await p.fill(field(1, "out 1 field"), "total");
    same(await p.inputValue(field(1, "out 1 name")), "sum_total");
    await p.fill(field(1, "out 1 name"), "revenue");
    same(await text(1), '{ $group: { _id: { $dateTrunc: { date: "$at", unit: "month" } }, count: { $sum: 1 }, revenue: { $sum: "$total" } } }');
    await p.click("[data-act=pladd]"); await p.click("#pop [data-arg='$sort']");
    same(await p.evaluate(() => [...document.querySelectorAll('.pl-stage[data-at="2"] datalist option')].map(o => o.value)), ["_id", "count", "revenue"]);
    await p.fill(field(2, "rows 0 field"), "revenue");
    await p.click("button.main:text('Run')"); await rows(3);
    await p.shot("pipeline-forms");
    // one that is not complete says so, and nothing runs
    await p.fill(field(1, "out 1 name"), "");
    await p.click("button.main:text('Run')");
    await p.waitForSelector(`${stage(1)}.wrong .err:has-text('Name the result')`);
    await p.fill(field(1, "out 1 name"), "revenue");
    await p.waitForSelector(`${stage(1)}.wrong`, { state: "detached" });
    // dragged by its number, from the third place to the first
    const from = await p.locator(`${stage(2)} .pl-grip`).boundingBox(), to = await p.locator(stage(0)).boundingBox();
    await p.mouse.move(from.x + 8, from.y + 8); await p.mouse.down(); await p.mouse.move(from.x + 8, to.y + 60, { steps: 4 }); await p.mouse.move(from.x + 8, to.y + 4, { steps: 4 }); await p.mouse.up();
    same(await p.evaluate(() => parse(S.pipe).map(s => [...s.keys()][0])), ["$sort", "$match", "$group"]);
    // joined with another collection, whose fields are offered
    await p.evaluate(() => ACT.xpipeline("[{ $lookup: { from: 'orders', localField: 'buyer', foreignField: '_id', as: 'who' } }, { $unwind: '$who' }]"));
    await p.selectOption(field(0, "from"), "buyers");
    await p.waitForSelector("#sfo-0 option[value=name]", { state: "attached" });
    await p.click("button.main:text('Run')"); await rows(20);
    await p.waitForSelector("#piped :text('Ada')");
    // what a form can't say stays text
    await p.evaluate(() => ACT.xpipeline("[{ $group: { _id: null, n: { $sum: { $multiply: ['$total', 2] } } } }]"));
    await p.waitForSelector(`${stage(0)} textarea`);
    await p.click(`${stage(0)} .pl-raw`); await p.toast("more than the form can show");
    await ended(p);
  },

  async "two people change one document, and changes to many are undone"() {
    const server = await serve(), p = await open(server);
    await p.waitForSelector(".tiles");
    await p.run(`{ insert: "orders", documents: [${Array.from({ length: 20 }, (_, i) => `{ _id: ${i}, status: "open", total: ${i}, tags: ["a"], who: { name: "Ada", city: "Oslo", tel: "1", mail: "m", a: 1, b: 2, c: 3, d: 4, e: 5, f: 6 } }`)}] }`, "shop");
    await p.screen("collections/shop/orders");
    const one = (id, coll = "orders") => p.evaluate(async ([id, coll]) => { const d = (await cmd("shop", { find: coll, filter: { _id: id } })).cursor.firstBatch[0]; return d ? show(d) : null }, [id, coll]), value = k => `#xdoc [data-value='${k}']`;
    await p.waitForSelector("tr[data-row]");
    await p.evaluate(() => act("doc", "1"));
    // a field is found, and one is added in its place
    await p.fill("#xdocq", "oslo");
    same(await p.locator("#xdocfields [data-value]").count(), 1);
    await p.fill("#xdocq", "");
    await p.click("#xdocfields [data-act=xaddfield] >> nth=-1");
    await p.fill(".x-new [name=name]", "total"); await p.keyboard.press("Enter");
    await p.waitForSelector(".x-new .err:has-text('already')");
    await p.fill(".x-new [name=name]", "note"); await p.keyboard.press("Enter");
    await p.fill(value('["note"]'), "mine");
    await p.fill(value('["status"]'), "paid");
    await p.click("[data-act=xreview]");
    await p.waitForSelector("dialog .p-diff ins:has-text('note')");
    await p.click("dialog .end [data-act=cancel]");
    // meanwhile someone else has changed it: both are kept, and where both changed the same the person chooses
    await p.run(`{ update: "orders", updates: [{ q: { _id: 1 }, u: { $set: { status: "sent", total: 99 } } }] }`, "shop");
    await p.click("#xsave [data-act=save]");
    await p.waitForSelector("dialog .x-merge fieldset:has-text('sent')");
    await p.shot("document-merge");
    await p.check("dialog [value=theirs]");
    await p.click("dialog .end button.main");
    await p.toast("with the changes of both");
    const now = await one(1);
    same([/status: "sent"/.test(now), /total: 99/.test(now), /note: "mine"/.test(now)], [true, true, true]);
    await p.click("[data-act=xclosedoc]");
    // chosen documents are changed together, and it is undone; one that was changed since stays
    for (const i of [2, 3, 4]) await p.evaluate(i => document.querySelector(`[data-mark="${i}"]`).click(), i);
    await p.click("[data-act=bulkmarked]");
    await p.selectOption(".bulk-row [name=does]", "$push"); await p.fill(".bulk-row [name=field]", "tags"); await p.fill(".bulk-row [name=value]", "vip");
    await p.waitForSelector("#bulkseen ins:has-text('vip')");
    await p.click("dialog .end button.main"); await p.toast("3 documents changed");
    same(/tags: \["a", "vip"\]/.test(await one(3)), true);
    await p.click("#toast [data-act=xundo]"); await p.toast("Undone");
    same(/tags: \["a"\]/.test(await one(3)), true);
    // a pipeline is tried by the server before it is run
    await p.evaluate(() => ACT.xquery("{ total: { $gte: 18 } }", "")); await p.waitForFunction(() => D.rows?.length === 3);
    await p.click(".bulk-open"); await p.click("#pop [data-act=bulkupdate]");
    await p.click("[data-act=bulkway][data-arg=text]"); await p.fill("[name=change]", "[{ $set: { twice: { $multiply: ['$total', 2] } } }]");
    await p.waitForSelector("#bulkseen ins:has-text('198')");
    await p.click("dialog [data-act=cancel] >> nth=0");
    // what was deleted comes back
    await p.click(".bulk-open"); await p.click("#pop [data-act=bulkdelete]");
    await p.fill("dialog [name=name]", "orders"); await p.click("dialog .end button.danger"); await p.toast("3 documents deleted");
    same(await one(18), null);
    await p.click("#toast [data-act=xundo]"); await p.toast("Undone");
    same((await one(18)) != null, true);
    await ended(p);
  },

  async "documents come in from JSON and CSV files, and all of them go out again"() {
    const server = await serve(), p = await open(server), dir = mkdtempSync(tmpdir() + "/transfer-");
    await p.run('{ insert: "people", documents: [{ _id: 1, name: "Kept" }] }', "shop");
    await p.screen("collections/shop/people");
    const file = (name, text) => { writeFileSync(`${dir}/${name}`, text); return `${dir}/${name}` };
    const choose = async path => {
      const [picker] = await Promise.all([p.waitForEvent("filechooser"), (async () => { await p.click("[data-act=xmore]"); await p.click("[data-act=ximport]") })()]);
      await picker.setFiles(path);
      await p.waitForSelector("dialog[open] h2");
    };
    const count = async filter => Number(await p.evaluate(f => cmd("shop", { count: "people", query: parse(f) }).then(r => r.n), filter));
    const submit = () => p.click("dialog .end button.main");

    // a list in Extended JSON; one _id is taken, and what was there stays
    await choose(file("a.json", '\ufeff[\n {"_id": 1, "name": "New"},\n {"_id": {"$oid": "0123456789abcdef01234567"}, "at": {"$date": "2026-01-02T03:04:05Z"}, "n": {"$numberLong": "9007199254740993"}, "d": 5.0, "i": 5, "s": "a ] } \\" b"}\n]\n'));
    await p.shot("import-json");
    await submit();
    await p.waitForSelector("text=Not every document was added");
    await p.click("dialog .end button.main");
    same(await count("{}"), 2);
    same(await count('{ _id: 1, name: "Kept" }'), 1);
    same(await count('{ _id: ObjectId("0123456789abcdef01234567"), at: ISODate("2026-01-02T03:04:05Z"), n: Long("9007199254740993"), d: { $type: "double" }, i: { $type: "int" } }'), 1);

    // one document on each line; a file that is broken further down changes nothing
    await choose(file("broken.jsonl", '{"x": 1}\n'.repeat(1500) + '{"x": \n'));
    await submit();
    await p.waitForSelector("dialog .err:not([hidden])");
    same(await count("{}"), 2);
    await p.click("dialog [data-act=cancel]");
    await choose(file("cut.json", '[{"x": 1}, {"x": 2}'));
    await p.waitForSelector("dialog:has-text('before the list does')");
    same(await count("{}"), 2);
    await p.click("dialog [data-act=cancel]");

    // CSV: what is not surely a number stays text, and a column can be said to be text
    await choose(file("b.csv", 'name,code,age,joined,address.city,zip\r\n"Ada, the ""first""",007,36,2026-01-02,Pune,411001\r\nGrace,"two\nlines",,,,\r\n'));
    await p.selectOption("dialog [data-column='5']", "string");
    await p.shot("import-csv");
    await submit();
    await p.toast("2 documents imported");
    same(await count('{ name: \'Ada, the "first"\', code: "007", age: 36, joined: ISODate("2026-01-02T00:00:00Z"), "address.city": "Pune", zip: "411001" }'), 1);
    same(await count('{ name: "Grace", code: "two\\nlines", age: { $exists: false }, zip: { $exists: false } }'), 1);

    // more than the 10,000 that export stopped at
    await p.run('{ drop: "people" }', "shop");
    await choose(file("many.jsonl", Array.from({ length: 23000 }, (_, i) => JSON.stringify(i < 22000 ? { _id: i, a: "x" } : { _id: i, a: "x", late: [i] })).join("\n")));
    await submit();
    await p.toast("23,000 documents imported");
    const out = async how => {
      await p.waitForSelector("dialog[open]", { state: "hidden" });
      await p.click("[data-act=xmore]"); await p.click("[data-act=xexportmenu]");
      const [got] = await Promise.all([p.waitForEvent("download", { timeout: 60000 }), p.click(`[data-act=xsaveas][data-arg="${how} all"]`)]);
      return readFileSync(await got.path(), "utf8");
    };
    const json = JSON.parse(await out("json"));
    same([json.length, json[22999]], [23000, { _id: 22999, a: "x", late: [22999] }]);
    const csv = (await out("csv")).trimEnd().split("\n");
    same([csv.length, csv[0], csv[1], csv[23000]], [23001, "_id,a,late", "0,x,", "22999,x,[22999]"]);

    // and what went out comes in again
    await choose(file("back.csv", csv.join("\n")));
    await submit();
    await p.waitForSelector("text=Not every document was added");
    same(await count("{}"), 23000);
    same(p.wrong, []);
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
    await p.waitForSelector("tr[data-row]");
    await p.click("tr[data-row] [data-act=doc]");
    for (const t of ["Fields", "Indexes", "Details", "Pipeline", "Documents"]) { await p.click(`[role=tab]:text('${t}')`); await wait(200); same([t, await p.locator("main img[src=x], dialog img[src=x]").count()], [t, 0]) }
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
    const mayBe = (k, t) => p.click(`[name=may-${k}] + .seg button:text-is('${t}')`);
    same(await p.locator("[name=may-drop] + .seg button").allTextContents(), ["No", "Ask me"]);   // never without asking
    await mayBe("insert", "Yes");
    await mayBe("update", "Ask me");
    await mayBe("delete", "Ask me");
    await p.shot("agents-may");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog:has-text('Copy the key now')");
    const key = (await p.textContent("dialog .copy code")).trim();
    await p.click("dialog .end >> text=Done");
    const call = async (name, args) => { const r = await (await fetch(`http://127.0.0.1:${free}/mcp`, { method: "POST", headers: { "Content-Type": "application/json", Authorization: `Bearer ${key}`, "User-Agent": "helper/1" }, body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name, arguments: { database: "shop", collection: "orders", ...args } } }) })).json(); return r.result ? r.result.content[0].text : r.error.message };
    await call("insert_documents", { documents: [{ _id: 4, status: "open", note: "<img src=x> \u202etxt" }] });
    const text = await call("update_documents", { filter: { status: "open", total: { $gt: 10 } }, update: { $set: { status: "shipped", "ship.city": "Voss" } } });
    same([text.includes("Nothing has been changed yet"), (await call("find", { filter: { status: "shipped" } })).startsWith("0 documents")], [true, true]);
    // the pages look again by themselves
    await p.waitForSelector("#waits >> text=Order helper", { timeout: 15000 });
    same(await p.textContent("#nwaits"), "1");
    await p.screen("overview");
    await p.waitForSelector("#health >> text=waits for your approval");
    await p.shot("agents-alert");
    await p.click("#health a:has-text('Agents')");
    await p.click("#waits [data-act=write]");
    await p.waitForSelector("#side >> text=as they are now");
    const seen = await p.innerText("#side");
    same([/"\$gt": 10/.test(seen), seen.includes('"ship.city": "Voss"'), seen.includes('"city": "Oslo"')], [true, true, true]);
    await p.shot("agents-review");
    await p.click("#side >> text=Approve");
    await p.toast("2 documents changed");
    same(await p.locator("#waits section").count(), 0);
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
    await p.click("#side [data-act=close]");
    await call("delete_documents", { filter: { _id: 3 } });
    await p.waitForSelector("#waits >> text=delete documents", { timeout: 15000 });
    await p.click("#waits [data-act=write]");
    await p.waitForSelector("#side button.danger:text('Approve: delete')");
    await p.click("#side >> text=Refuse");
    await p.fill("[name=why]", "Keep paid orders.");
    await p.click("dialog button.main");
    await p.toast("Nothing was changed");
    await p.waitForSelector("#writes >> text=Refused");
    await p.shot("agents-changes");
    await p.click(".a-card [data-act=agent]");
    await p.waitForSelector("#side:has-text('What it changed')");
    same((await p.innerText("#side")).includes("Read, add · asks to change, delete"), true);
    await p.shot("agents-side-writes");
    await p.click("#side [data-act^=edit]");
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
    await p.click("dialog .a-more summary");
    await p.shot("api-keys-new");
    await p.fill("[name=once]", "0");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog .err:text('from 1 to 128')");
    await p.fill("[name=once]", "4");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog:has-text('Copy the key now')");
    await p.shot("api-keys-key");
    const key = (await p.textContent("dialog .copy code")).trim(), words = await p.innerText("dialog");
    same([/^kalki_api_[0-9a-f]{12}_[0-9a-f]{64}$/.test(key), words.includes(`KALKIDB_KEY=${key}`) && words.includes(`curl http://localhost:${free}/v1/command`)], [true, true]);
    await p.click("dialog .end >> text=Done");
    same([await call(key, { find: "orders" }), await call(key, add), await call(key, { find: "pay" })], [200, 403, 403]);
    await p.waitForFunction(() => document.querySelector("tr[data-act=apikey] td:nth-child(3)")?.textContent === "3", null, { timeout: 15000 });   // the page looks again by itself
    await p.shot("api-keys-list");
    await p.click("tr[data-act=apikey]");
    await p.waitForSelector("#side:has-text('shop.orders')");
    await p.shot("api-keys-side");
    await p.click("#side [data-act^=edit]");
    same([await p.inputValue("[name=place]"), await p.inputValue("[name=level]"), await p.inputValue("[name=once]")], ["shop.orders", "read", "4"]);
    await p.selectOption("[name=level]", "write");
    await p.click("dialog button.main");
    await p.toast("Saved");
    same(await call(key, add), 200);
    await p.click("tr[data-act=apikey]");
    await p.click("#side >> text=Pause");
    await p.toast("Paused");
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
  async "Connect has every way in, makes a key, and sees its first request"() {
    const http = await freePort(), mcp = await freePort(), s3 = await freePort(), sftp = await freePort(), numbers = await freePort();
    const server = await serve("--auth", "--http", `127.0.0.1:${http}`, "--mcp", `127.0.0.1:${mcp}`, "--s3", `127.0.0.1:${s3}`, "--sftp", `127.0.0.1:${sftp}`, "--metrics", `127.0.0.1:${numbers}`), p = await begin(server);
    await p.run(`{ insert: "orders", documents: [{ _id: 1 }] }`, "shop");
    await p.click(".top [data-act=connect]");
    await p.click("dialog [data-act=connway][data-arg=metrics]");   // (nobody counts who reads the numbers, so nothing waits for it)
    await p.waitForSelector(`dialog .connsteps:has-text('targets: ["localhost:${numbers}"]')`);
    await p.click("dialog [data-act=connlang][data-arg=health]");
    await p.waitForSelector(`dialog .connsteps:has-text('http://localhost:${numbers}/health/live')`);
    same(await p.locator("dialog .connwatch").isVisible(), false);
    await p.click("dialog [data-act=connway][data-arg=sftp]");
    await p.waitForSelector(`dialog .connsteps:has-text('sftp -P ${sftp} KEY_ID@localhost')`);
    await p.click("dialog [data-act=connlang][data-arg=apps]");
    await p.waitForSelector("dialog .connsteps:has-text('FileZilla')");
    await p.click("dialog [data-act=connlang][data-arg=rclone]");
    for (const way of ["agents", "files", "sftp", "shell", "db", "http"]) {
      await p.click(`dialog [data-act=connway][data-arg=${way}]`);
      await p.waitForSelector(`dialog [data-arg=${way}][aria-current=true]`);
      await p.waitForSelector("dialog .connsteps .code");
      await p.waitForSelector(".connwatch:has-text('Waiting')");
    }
    await p.click("dialog [data-act=connkey]");
    await p.fill("dialog [name=label]", "Worker");
    await p.selectOption("dialog [name=place]", "shop.");
    await p.click("dialog button.main");
    const key = (await p.textContent("dialog .copy code")).trim();
    await p.click("dialog button:text('Done')");   // back to the steps, which need the key
    await p.waitForSelector("dialog.connect .connwatch:has-text('Waiting')");
    const r = await fetch(`http://127.0.0.1:${http}/v1/command`, { method: "POST", headers: { "Content-Type": "application/json", Authorization: `Bearer ${key}` }, body: '{"find":"orders","$db":"shop"}' });
    same(r.status, 200);
    await p.waitForSelector(".connwatch:has-text('Worker')");
    same(p.wrong, []);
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
    await p.click("dialog .a-more summary");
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
    await p.click("dialog .end >> text=Done");
    const got = (await call(key, "find", orders)).content[0].text;
    same([got.includes('{"_id":1,"total":5}'), got.includes("secret")], [true, false]);
    same((await call(key, "find", { database: "shop", collection: "pay" })).isError, true);
    await p.click("[data-act=agenttab][data-arg=calls]");
    await p.waitForSelector("#done >> text=Refused", { timeout: 15000 });   // the page looks again by itself
    await p.shot("agents-list");
    await p.click(".a-card [data-act=agent]");
    await p.waitForSelector("#side:has-text('mail hidden')");
    await p.shot("agents-side");
    // what it may do changes with its next call
    await p.click("#side [data-act^=edit]");
    await p.check("[name=perf]");
    same([await p.inputValue("[name=place]"), await p.inputValue("[name=hide]"), await p.inputValue("[name=docs]")], ["shop.orders", "mail", "50"]);
    await p.click("dialog button.main");
    await p.toast("Saved");
    same((await call(key, "slow_queries")).isError, false);
    await p.click("text=Pause all agents");
    await p.click("dialog button.main");
    await p.toast("All agents are paused");
    same(await call(key, "find", orders), 403);
    await p.click(".a-card [data-act=agent]");
    await p.click("#side >> text=Resume");
    await p.toast("can call again");
    same((await call(key, "find", orders)).isError, false);
    await p.click(".a-card [data-act=agent]");
    await p.click("#side >> text=Replace key");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog:has-text('Copy the key now')");
    const next = (await p.textContent("dialog .copy code")).trim();
    same([await call(key, "find", orders), (await call(next, "find", orders)).isError], [401, false]);
    await p.click("dialog .end >> text=Done");
    await p.screen("users");   // they are no users that sign in here
    same(await p.locator("main tbody tr").count(), 1);
    await p.screen("agents");
    await p.click(".a-card [data-act=agent]");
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
    await p.waitForSelector("dialog .err:text('3 to 63 lowercase letters')");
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
    await p.waitForSelector(".f-path b:text('may')");
    await p.evaluate(() => { const d = new DataTransfer(); d.items.add(new File(["one"], "one.txt", { type: "text/plain" })); d.items.add(new File(["two"], "two.txt")); for (const t of ["dragover", "drop"]) document.querySelector("main").dispatchEvent(new DragEvent(t, { dataTransfer: d, bubbles: true, cancelable: true })) });
    await stored(p, 2);
    await p.waitForSelector("tr:has-text('two.txt')");
    same([await names(p), await p.locator("main.drop").count()], [["one.txt", "two.txt"], 0]);
    await p.click(".f-path a:text('photos')");
    await p.waitForSelector("tr[data-act=folder]:has-text('2026/')");
    await p.fill("[name=text]", "HERO"); // (it looks by itself, a moment after the last letter)
    await p.waitForFunction(() => document.querySelectorAll("#fblist tbody tr").length === 1);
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
    await more(p, "Delete");
    await p.click("dialog button.danger");
    await p.toast("File deleted");
    await p.click("[role=tab]:text('Settings')");
    // a bucket that has files can't be deleted, and the list of buckets says so too
    await p.waitForSelector(".bs-danger:has-text('It still holds 8 files')");
    same(await p.locator(".bs-danger [data-act=dropbucket]").isDisabled(), true);
    same(await p.evaluate(() => askFiles("drop", { bucket: "photos" }).then(() => "", e => e.message)).then(t => /There are files in this bucket/.test(t)), true);
    await p.screen("buckets");
    await p.click("tr:has-text('photos') [data-menu]");
    await p.click("#pop >> text=Delete");
    await p.waitForSelector("dialog:has-text(\"photos isn't empty\")");
    await p.click("dialog button.main");
    await p.waitForSelector("[data-act=pickfile]");
    for (const b of await p.locator("[data-act=pickfile]").all()) await b.check();
    await p.waitForSelector("text=6 selected"); // (the folder that was made has a file for itself, which only the server counts)
    await p.shot("files-selected");
    await p.click("[data-act=delfiles]");
    await p.fill("dialog input", "photos");
    await p.click("dialog button.danger");
    await p.waitForSelector("#work >> text=8 files deleted");
    await p.click("[role=tab]:text('Settings')");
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
    await p.click(".f-path a");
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
      for (const [k, v] of Object.entries({ text: "", kind: "", least: "", most: "", since: "", until: "", ...fields })) await p.evaluate(([k, v]) => { if (k === "kind") $(`.fbfind [name=kind][value="${v}"]`).checked = true; else $(".fbfind").elements[k].value = v }, [k, v]);
      await p.press(".fbfind [name=text]", "Enter");
      const is = JSON.stringify(want);
      await p.waitForFunction(is => JSON.stringify([...document.querySelectorAll("#fblist tbody td.cut")].map(e => e.textContent)) === is, is).catch(async () => same(await names(p), want));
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
    await p.click("summary:has-text('Size')");
    await p.fill(".find [name=least]", "many");
    await p.click(".chip[open] button:text-is('Apply')");
    await p.waitForSelector(".find .err:text('A size is a number')");
    await p.click("[data-act=allfiles]");
    // all of the bucket by size, over two pages, each file once: many have the same size
    // a folder keeps its folders in any order, and the address says which one it is
    await p.click("th button:text('Size')");
    await p.waitForFunction(() => document.querySelector("#fblist [data-act=file] td.cut")?.textContent === "film.webm");
    same(await names(p), ["a/", "c/", "n/", "film.webm", "odd.jpg", "zz\\.*"]);
    await p.goto(server.base + "/#files/box/a/b/"); await p.reload();
    await p.waitForSelector("tr:has-text('invoice.txt')");
    same(await p.locator(".f-path b").textContent(), "b");
    await p.goBack();
    await p.waitForSelector("tr:has-text('film.webm')");
    // a bucket that is not there: no other one is opened in its place
    await p.goto(server.base + "/#files/gone/a/"); await p.reload();
    await p.waitForSelector("text=There is no such bucket");
    same([new URL(p.url()).hash, await p.locator("[data-act=upload]").count()], ["#files/gone/a/", 0]);
    await p.goto(server.base + "/#files/box/n/");
    await p.waitForSelector("tr:has-text('000.dat')");
    // the keyboard stays in the list while a file is open, or on the arrow that leads to the next, and comes back to its row
    const held = () => p.evaluate(() => document.activeElement.dataset.key || document.activeElement.getAttribute("aria-label"));
    await p.focus("tr[data-key='n/000.dat']"); await p.keyboard.press("Enter");
    await p.waitForSelector("#side h2:text('000.dat')");
    same(await held(), "n/000.dat");
    await p.click("#side [aria-label='The next file']");
    await p.waitForSelector("#side h2:text('001.dat')");
    await p.waitForFunction(() => document.activeElement.getAttribute("aria-label") === "The next file");
    await p.keyboard.press("Escape");
    await p.waitForFunction(() => document.activeElement.dataset.key === "n/001.dat");
    // so it does after a menu whose dialog is cancelled
    await p.click("tr[data-key='n/001.dat'] [data-act=filemenu]");
    await p.click("#pop button:has-text('Rename')");
    await p.click("dialog .end [data-act=cancel]");
    await p.waitForFunction(() => document.activeElement.dataset.key === "n/001.dat");
    await p.goto(server.base + "/#files/box/");
    await p.waitForSelector("tr:has-text('film.webm')");
    await p.click("[data-act=deep]");
    await p.click("th button:text('Size')");
    await p.waitForSelector("text=on page 1");
    const first = await names(p);
    same(first.slice(0, 3), ["c/photo.JPG", "a/b/invoice.txt", "n/004.dat"]);
    await p.click("button:text-is('Next')");
    await p.waitForSelector("text=on page 2");
    const all = [...first, ...await names(p)];
    same([all.length, new Set(all).size, all.at(-1)], [236, 236, "zz\\.*"]);
    await p.click("th button:text('Size')");
    await p.waitForFunction(() => document.querySelector("#fblist tbody td.cut")?.textContent === "zz\\.*");
    await p.click("th button:text('Stored')");
    await p.waitForSelector("th button:text('Stored ↓')");
    await p.click("th button:text('Name')");
    await p.waitForSelector("th button:text('Name ↑')");
    await p.click("th button:text('Name')");
    await p.waitForFunction(() => document.querySelector("#fblist tbody td.cut")?.textContent === "zz\\.*");
    // in a folder: from there on down
    await p.click("[data-act=deep]");
    await p.click("tr[data-act=folder]:has-text('a/')");
    await p.waitForSelector(".f-path b:text('a')");
    await p.click("[data-act=deep]");
    await p.click("th button:text('Size')");
    await p.waitForSelector("text=All files in this folder and those in it, in this order");
    same(await names(p), ["b/invoice.txt", "Invoice (1).pdf"]);
    // in this folder only, or in all of the bucket
    await p.goto(server.base + "/#files/box/a/b/"); await p.reload();
    await p.waitForSelector("tr:has-text('invoice.txt')");
    await find({ text: "invoice" }, ["a/Invoice (1).pdf", "a/b/invoice.txt"]);
    await p.click(".seg button:text-is('This folder')");
    await p.waitForFunction(() => document.querySelectorAll("#fblist tbody td.cut").length === 1 && document.querySelector('[data-act=lookhere][data-arg="1"]').ariaPressed === "true");
    await p.click(".seg button:text-is('Whole bucket')");
    await p.waitForFunction(() => document.querySelectorAll("#fblist tbody td.cut").length === 2);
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
    await more(p, "Rename");
    await go({ name: "b.txt" });
    await p.waitForSelector("dialog .err:text('There is a file with this name already')");
    await p.click("dialog [data-act=cancel]");
    await more(p, "Copy");
    await go({ called: "b.txt" });
    await work("This one stayed");
    same((await all(await p.evaluate(() => F.bucket)))["b.txt"], "in b.txt");
    await p.click("tr[data-act=file]:has-text('a.txt')");
    await more(p, "Rename");
    await go({ name: "a.txt" });
    await p.waitForSelector("dialog .err:text('its name already')");
    await go({ name: "c.txt" });
    await work("1 file moved");
    await p.click("tr[data-act=file]:has-text('c.txt')");
    await more(p, "Move");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog .err:text('where it is already')");
    await p.fill("dialog [name=name]", "/new");
    await p.waitForSelector("#becomes:has-text('s3://one/new/c.txt')");
    await p.click("dialog button.main");
    await p.waitForSelector("tr:has-text('new/')");
    await work("1 file moved");
    // a folder: into itself it can't go
    await p.check("tr:has-text('d/') input");
    await p.click("[data-act=movefiles]");
    await go({ name: "d" });
    await work("can't go into itself");
    await p.check("tr:has-text('d/') input");
    await p.click("[data-act=movefiles]");
    await p.waitForSelector("#places button:has-text('new/')");
    await p.shot("files-move");
    await p.click("dialog [data-act=cancel]");
    await p.click("[data-act=renamepick]");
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
    await more(p, "Change details");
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
    await p.waitForSelector("#side .pairs tr:has-text('for: whom'):has-text('a=b')");
    const said = (await p.innerText("#side .pane")).replaceAll("\t", ": ");
    same([said.includes("text/csv"), said.includes("cache-control: no-store"), said.includes(`by: ${evil}`), await p.locator("main img, #side img").count(), (await all("one"))["b.txt"]], [true, true, true, 0, "in b.txt"]);
    // one that was replaced meanwhile isn't changed
    await more(p, "Change details");
    await p.fill("dialog [name=type]", "text/html");
    await p.evaluate(() => fetch(fileUrl("b.txt"), { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: "newer" }));
    await p.click("dialog button.main");
    await p.waitForSelector("dialog .err:has-text('changed meanwhile')");
    await ended(p);
  },
  async "what is moved can go back, and what is there already is seen before"() {
    const server = await serve(), p = await open(server);
    await p.waitForSelector(".tiles");
    await p.evaluate(async () => {
      await askFiles("make", { bucket: "one" });
      F.bucket = "one";
      for (const k of ["a.txt", "b.txt", "c.txt", "in/a.txt", "in/deep/x.txt", "other/y.txt"]) await fetch(fileUrl(k, "&type=text/plain"), { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: "in " + k });
    });
    const all = () => p.evaluate(async () => { const o = {}; for (const f of (await askFiles("list", { bucket: "one", flat: true })).files) o[f.key] = await (await fetch(fileUrl(f.key))).text(); return o }), first = await all(), pick = async (...names) => { for (const n of names) await p.check(`#fblist tr[data-key='${n}'] input`) };
    await p.screen("files");
    await p.waitForSelector("#fblist tr[data-key='a.txt']");
    // the place is found folder by folder, and each file that is there is named before anything moves
    await pick("a.txt", "b.txt"); await p.click("[data-act=movefiles]");
    await p.waitForSelector("#becomes:has-text('It is here now')");
    await p.click("#places button:has-text('in/')");
    await p.waitForSelector("#placepath b:text('in')"); await p.waitForSelector("#places button:has-text('deep/')");
    same(await p.inputValue("dialog [name=name]"), "in/");
    await p.waitForSelector("#placeclash:has-text('1 of 2 files is there already'):has-text('It is skipped')");
    await p.check("dialog [name=over]"); await p.waitForSelector("#placeclash:has-text('It is replaced')"); await p.uncheck("dialog [name=over]");
    await p.click("#placepath button:text('one')"); same(await p.inputValue("dialog [name=name]"), "");
    await p.fill("dialog [name=name]", "in/de"); await p.waitForFunction(() => document.querySelectorAll("#places button").length === 1);
    await p.fill("dialog [name=name]", "in/"); await p.click("dialog button.main");
    await p.waitForSelector("#work:has-text('1 file moved'):has-text('This one stayed')");
    same([await p.locator("#work [data-act=undowork]").count(), (await all())["in/b.txt"]], [1, "in b.txt"]);
    await p.click("[data-act=undowork]"); await p.waitForSelector("#work:has-text('1 file moved back')");
    same(await all(), first);
    // the one that stayed can be replaced after all, and then there is no way back
    await pick("a.txt"); await p.click("[data-act=movefiles]"); await p.fill("dialog [name=name]", "in/"); await p.waitForSelector("#placeclash:has-text('Nothing would be moved')"); await p.click("dialog button.main");
    await p.click("[data-act=overwork]"); await p.waitForSelector("#work:has-text('1 file moved,')");
    same([(await all())["in/a.txt"], await p.locator("[data-act=undowork]").count()], ["in a.txt", 0]);
    await p.click("[data-act=openwork]"); await p.waitForSelector(".f-path b:text('in')");
    // a folder goes back as a whole where nothing was before, and is not offered itself as a place
    await p.click(".f-path a:text('one')"); await p.waitForSelector("#fblist tr[data-key='in/']"); const before = await all();
    await pick("in/"); await p.click("[data-act=movefiles]"); await p.waitForSelector("#places button:has-text('other/')"); same(await p.locator("#places button").count(), 1);
    await p.fill("dialog [name=name]", "other/"); await p.waitForSelector("#becomes:has-text('s3://one/other/in')"); await wait(500); await p.click("dialog button.main");
    await p.waitForSelector("#work:has-text('2 files moved')"); await p.click("[data-act=undowork]"); await p.waitForSelector("#work:has-text('2 files moved back')");
    same(await all(), before);
    await ended(p);
  },
  async "the folders at the side lead the way, and files that are there can be kept"() {
    const server = await serve(), p = await open(server), evil = "<img src=x>", dir = mkdtempSync(tmpdir() + "/clash-");
    await p.waitForSelector(".tiles");
    await p.evaluate(async evil => {
      await askFiles("make", { bucket: "one" });
      F.bucket = "one";
      for (const k of ["a.txt", "b.txt", "a (2).txt", `in/${evil}/x.txt`, "in/deep/x.txt", "other/y.txt"]) await fetch(fileUrl(k), { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: "old" });
    }, evil);
    await p.screen("files");
    const tree = () => p.evaluate(() => [...document.querySelectorAll("#fbtree [role=treeitem]")].map(a => a.textContent.trim() + (a.getAttribute("aria-current") ? "*" : ""))), at = t => `#fbtree [role=treeitem]:has-text('${t}')`;
    await p.waitForSelector(at("other"));
    same(await tree(), ["one*", "in", "other"]);
    await p.click(`${at("in")} .twist`); await p.waitForSelector(at("deep"));
    same([await tree(), await p.locator("#fbtree img").count(), await p.evaluate(() => F.folder)], [["one*", "in", evil, "deep", "other"], 0, ""]);
    await p.click(at("deep")); await p.waitForSelector("#fblist tr[data-key='in/deep/x.txt']");
    same(await tree(), ["one", "in", evil, "deep*", "other"]);
    // with the keyboard: to the left up, and folded
    await p.focus(at("deep")); await p.keyboard.press("ArrowLeft"); same(await p.evaluate(() => document.activeElement.dataset.arg), "in/");
    await p.keyboard.press("ArrowLeft"); await p.waitForFunction(() => document.querySelectorAll("#fbtree [role=treeitem]").length === 3); await p.keyboard.press("ArrowDown"); await p.keyboard.press("Enter");
    await p.waitForSelector("#fblist tr[data-key='other/y.txt']");
    // a file is dropped on a folder there
    await p.dragAndDrop("#fblist tr[data-key='other/y.txt'] .nm", at("in")); await p.click("dialog button.main"); await p.waitForSelector("#work:has-text('1 file moved')");
    same(await p.evaluate(async () => (await askFiles("there", { bucket: "one", keys: ["in/y.txt"] })).keys), ["in/y.txt"]);
    await p.click("[data-act=clearwork]");
    await p.click("[data-act=treeshow]"); same([await p.isVisible("#fbtree"), await p.evaluate(() => localStorage.getItem("files-tree-shut"))], [false, "1"]); await p.click("[data-act=treeshow]"); same(await p.isVisible("#fbtree"), true);
    // files of names that are there: both stay, or only the new one comes, or they are replaced
    await p.click(at("one")); await p.waitForSelector("#fblist tr[data-key='a.txt']");
    const files = ["a.txt", "b.txt", "c.txt"].map(n => { writeFileSync(`${dir}/${n}`, "new " + n); return `${dir}/${n}` }), all = () => p.evaluate(async () => { const o = {}; for (const k of (await askFiles("list", { bucket: "one", prefix: "" })).files.map(f => f.key)) o[k] = await (await fetch(fileUrl(k))).text(); return o });
    const old = { "a (2).txt": "old", "a.txt": "old", "b.txt": "old" };
    await choose(p, files); await p.waitForSelector("dialog:has-text('2 of 3 files are there already')"); await p.shot("files-clash");
    await p.check("dialog [name=way][value=skip]"); await p.click("dialog button.main"); await p.waitForSelector("#ups:has-text('Uploads finished')");
    same(await all(), { ...old, "c.txt": "new c.txt" });
    await choose(p, files.slice(0, 2)); await p.check("dialog [name=way][value=both]"); await p.click("dialog button.main"); await p.waitForSelector("#ups:has-text('2 of 2 files stored')");
    same(await all(), { "a (2).txt": "old", "a (3).txt": "new a.txt", "a.txt": "old", "b (2).txt": "new b.txt", "b.txt": "old", "c.txt": "new c.txt" });
    await choose(p, files.slice(0, 1)); await p.click("dialog [data-act=upboth]"); await p.waitForSelector(".up:has-text('a (4).txt')"); await p.waitForSelector("#ups:has-text('1 of 1 file stored')");
    // those that failed go again together
    await p.route("**/file?*", r => r.abort());
    await choose(p, files.slice(0, 2)); await p.check("dialog [name=way][value=new]"); await p.click("dialog button.main"); await p.waitForSelector("#ups:has-text('2 uploads failed')");
    await p.unroute("**/file?*"); await p.click("[data-act=retryups]"); await p.waitForSelector("#ups:has-text('2 of 2 files stored')");
    same([(await all())["a.txt"], (await all())["b.txt"]], ["new a.txt", "new b.txt"]);
    p.wrong = p.wrong.filter(w => !/ERR_/.test(w));
    await ended(p);
  },
  async "a rule says which files it is for now"() {
    const server = await serve(), p = await open(server);
    await p.waitForSelector(".tiles");
    await p.evaluate(async () => {
      await askFiles("make", { bucket: "photos" });
      F.bucket = "photos";
      for (const k of ["logs/a.txt", "logs/b.txt", "keep/c.txt"]) await fetch(fileUrl(k), { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: "x".repeat(2000) });
    });
    await settingsTab(p);
    await p.click("[data-act=bsrule][data-arg='']");
    await p.waitForSelector("#rlnow:has-text('leaves files alone')");
    await p.click("dialog [data-act=rlready]:has-text('Delete files after 30 days')");
    same([await p.inputValue("dialog [name=id]"), await p.inputValue("dialog [name=days]")], ["Delete old files", "30"]);
    await p.waitForSelector("#rlnow:has-text('3 files'):has-text('None yet'):has-text('The first is deleted on')");
    await p.waitForSelector("#rlwarn:has-text(\"can't be brought back\")");
    await p.click("dialog [data-act=rlfolder]:has-text('logs/')");
    same(await p.inputValue("dialog [name=prefix]"), "logs/");
    await p.waitForSelector("#rlnow:has-text('2 files')"); same(await p.innerText("#rlwarn"), "");
    // one day that is over: all go in the next run, and are named
    await p.fill("dialog [name=days]", ""); await p.fill("dialog [name=date]", "2020-01-01");
    await p.waitForSelector("#rlnow .much:has-text('2 files')"); await p.waitForSelector("#rlnow:has-text('logs/a.txt')"); await p.shot("settings-rule-now");
    await p.fill("dialog [name=over]", "1"); await p.waitForSelector("#rlnow:has-text('0 files')");
    await p.fill("dialog [name=over]", ""); await p.fill("dialog [name=date]", ""); await p.fill("dialog [name=days]", "30");
    await p.click("dialog button.main"); await p.toast("Rule saved");
    await p.waitForSelector(".rl-rule:has-text('logs/') .rl-line:has-text('After 30 days')");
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
    await until(p, async () => (await api("look", { count: "uploads", $db: "kalkidb_files" })).n === 0);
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
    same((await s3(free, [key.id, key.secret], "PUT", "/box", "versioning=", '<VersioningConfiguration xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Status>Enabled</Status></VersioningConfiguration>')).status, 200);
    await put("a/note.txt", "the first");
    await put("a/note.txt", html, "text/html");
    await put("a/note.txt", "the third one");
    await put("a/note.txt.old", "another file");
    for (let i = 0; i < 5; i++) await put(`many/${i}`, "x");
    await p.evaluate(() => newFolder());
    await p.click("tr[data-act=folder]:has-text('a/')");
    const open = async () => { await p.evaluate(() => closeSide()); await p.click(`tr:has(td.cut[title="a/note.txt"])`); await p.waitForSelector("#olds .f-did") }, rows = () => p.locator("#olds .f-did").count(), nth = n => p.locator("#olds .f-did").nth(n);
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
    await p.waitForFunction(() => document.querySelectorAll("#olds .f-did").length === 4);
    same(await now("a/note.txt"), "the first");
    await nth(1).locator("text=Delete").click();
    await p.click("dialog button.danger");
    await p.waitForSelector("dialog", { state: "hidden" });
    await open();
    same([await rows(), await now("a/note.txt")], [3, "the first"]);
    // deleted: gone from the list, there among the deleted, and back with one press
    await more(p, "Delete");
    await p.waitForSelector("dialog:has-text('it can be brought back')");
    await p.click("dialog button.danger");
    await p.waitForFunction(() => document.querySelectorAll("tr[data-act=file]").length === 1);
    p.refused = true;
    same(await now("a/note.txt"), 404);
    await p.click("[data-act=goners]");
    await p.waitForSelector("tr[data-act=gonefile]");
    same(await names(p), ["note.txt"]);
    await p.click("tr[data-act=gonefile]");
    await p.waitForSelector("#side:has-text('This file was deleted') #olds .f-did:nth-of-type(4)");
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
  async "roles of one's own, for one collection"() {
    const server = await serve("--auth"), p = await begin(server), click = t => p.click(t);
    for (const c of ['{ insert: "orders", documents: [{ n: 1 }] }', '{ insert: "secrets", documents: [{ n: 2 }] }']) await p.run(c, "shop");
    await p.screen("users");
    await click("[role=tab]:text-is('Roles')");
    await p.waitForSelector("h2:text('No roles of your own yet')");
    await click("main .empty button");
    await p.fill("dialog [name=role]", "ordersReader");
    await click("dialog button.main");   // the line was left empty
    await p.waitForSelector("dialog .err:text('Add a permission')");
    await p.fill("dialog [name=pdb]", "shop");
    await p.fill("dialog [name=pcoll]", "orders");
    await p.shot("roles-new");
    await click("dialog button.main");
    await p.toast("created");
    const stored = () => p.evaluate(async () => (await look("admin", { rolesInfo: "ordersReader", showPrivileges: true })).roles[0].privileges.map(x => [x.resource.db, x.resource.collection, [...x.actions].sort().join()]));
    same(await stored(), [["shop", "orders", "changeStream,collStats,find,killCursors,listIndexes"]]);
    // given to a new user, who then sees that collection and no other
    await p.screen("users");
    await click("text=Add user");
    await p.fill("dialog [name=user]", "clerk");
    await p.fill("dialog [name=pwd]", "another password");
    await p.check("dialog [name=custom]");
    await click("dialog button.main");
    await p.toast("added");
    const clerk = await openAs(server, "clerk", "another password");
    await clerk.screen("collections");
    await clerk.waitForSelector("main >> text=orders");
    same(await clerk.locator("text=secrets").count(), 0);
    same(await clerk.evaluate(() => look("shop", { find: "secrets" }).then(() => "read", e => e.code)), 13);
    await clerk.shot("roles-clerk");
    // more is allowed: what mongosh added is kept, and a second place is added
    await p.run('{ grantPrivilegesToRole: "ordersReader", privileges: [{ resource: { db: "shop", collection: "orders" }, actions: ["compact"] }, { resource: { cluster: true }, actions: ["serverStatus"] }] }');
    await p.screen("roles");
    await click("tr:has-text('ordersReader')");
    await p.waitForSelector("#side >> text=clerk");
    await p.shot("roles-side");
    await click("#side >> text=Edit");
    await p.check("dialog [name=can-insert]");
    await click("dialog >> text=Add permission");
    await p.fill("dialog [name=pdb] >> nth=1", "All databases");
    await p.shot("roles-edit");
    await click("dialog button.main");
    await p.toast("Saved");
    same((await stored()).sort(), [[undefined, undefined, "serverStatus"], ["", "", "changeStream,collStats,dbStats,find,killCursors,listCollections,listIndexes"], ["shop", "orders", "changeStream,collStats,compact,find,insert,killCursors,listIndexes"]].sort());
    // the form of the user keeps it, and taking it away works
    await p.screen("users");
    await click("tr:has-text('clerk')");
    await click("#side >> text=Edit access");
    same(await p.isChecked("dialog [name=custom]"), true);
    same(await p.locator("dialog [name=other]").count(), 0);
    await p.shot("roles-user");
    await click("dialog button.main");
    await p.toast("Saved");
    same(await p.evaluate(async () => (await look("admin", { usersInfo: "clerk" })).users[0].roles.map(r => r.role)), ["ordersReader"]);
    await p.screen("roles");
    await p.shot("roles-list");
    await click("tr:has-text('ordersReader')");
    await click("#side >> text=Delete");
    await p.fill("dialog input", "ordersReader");
    await click("dialog button.danger");
    await p.toast("deleted");
    same(await p.evaluate(async () => (await look("admin", { usersInfo: "clerk" })).users[0].roles), []);
    await ended(p);
  },
  async "who can reach what, and what comes of rights before they are saved"() {
    const server = await serve("--auth"), p = await begin(server, "users"), click = t => p.click(t), pwd = "another password";
    await p.run('{ insert: "orders", documents: [{ _id: 1 }] }', "shop"); await p.run('{ insert: "notes", documents: [{ _id: 1 }] }', "shop"); await p.run('{ insert: "events", documents: [{ _id: 1 }] }', "analytics");
    await p.run('{ createRole: "ordersReader", privileges: [{ resource: { db: "shop", collection: "orders" }, actions: ["find"] }], roles: [] }');
    await p.run('{ createRole: "nested", privileges: [], roles: ["ordersReader"] }');
    await p.run(`{ createUser: "clerk", pwd: "${pwd}", roles: ["nested"] }`);
    await p.run(`{ createUser: "writer", pwd: "${pwd}", roles: [{ role: "readWrite", db: "shop" }, { role: "read", db: "analytics" }] }`);
    await p.evaluate(() => own("keys", { do: "new", label: "Exporter", access: [{ db: "shop", coll: "orders", level: "write" }], limits: { seconds: 30, minute: 6000, once: 32 }, from: [] }));
    await p.evaluate(() => own("agents", { do: "new", label: "Helper", access: [{ db: "shop", coll: "orders", hide: [], may: { insert: "ask", update: "off", delete: "off", create: "off", drop: "off" } }], limits: { seconds: 10, docs: 100, kb: 256, minute: 60, once: 2, writes: 100 }, from: [], perf: false, values: false, log: false, scans: false }));
    // the page says what the server itself would answer
    await p.screen("reach");
    await p.selectOption("#reachdb", "shop");
    const line = async who => (await p.locator(`#reach tr:has(b:text-is('${who}')) td:not(:first-child)`).allInnerTexts()).map(t => t.replace(/\s+/g, " ").trim());
    await p.waitForSelector("#reach tr:has-text('Exporter')");
    same(await line("admin"), ["Yes", "Yes", "Yes", "Yes", "root"]);
    same(await line("writer"), ["Yes", "Yes", "Yes", "–", "readWrite"]);
    same(await line("clerk"), ["Some", "–", "–", "–", "nested Only in orders"]);
    same(await line("Exporter"), ["Some", "Some", "–", "–", "Its own access Only in orders"]);
    same(await line("Helper"), ["Some", "Asks", "–", "–", "Its own access Only in orders"]);
    await p.shot("reach");
    await p.selectOption("#reachcoll", "orders");
    await p.waitForFunction(() => document.querySelectorAll("#reach thead th").length === 5);
    same(await line("clerk"), ["Yes", "–", "–", "nested"]);
    await p.selectOption("#reachcoll", "notes");
    await p.waitForFunction(() => !document.querySelector("#reach").innerText.includes("Exporter"));
    same([(await line("clerk")).length, (await line("writer"))[1]], [0, "Yes"]);
    await p.selectOption("#reachcoll", "");
    await click("[data-act=reachcan][data-arg='2']");
    same(await p.locator("#reach tbody .a-who b").allInnerTexts(), ["admin", "writer"]);
    // the form of a user says what is added and what is taken away
    const sum = async () => (await p.locator("dialog .c-sum li").allInnerTexts()).map(t => t.replace(/\s+/g, " ").trim());
    await p.screen("users");
    await click("tr:has-text('writer')"); await click("#side >> text=Edit access");
    await p.waitForSelector("dialog .c-sum >> text=Nothing yet");
    await p.selectOption("dialog [name=grantrole]", "read");
    same(await sum(), ["− Taken away: shop read and write", "+ Added: shop read"]);
    await click("dialog [data-act=dropgrant] >> nth=1");
    await p.waitForFunction(() => document.querySelectorAll("dialog .c-sum li").length === 3);
    await p.shot("reach-user");
    await click("dialog button.main"); await p.toast("Saved");
    same(await p.evaluate(async () => (await look("admin", { usersInfo: "writer" })).users[0].roles.map(r => `${r.role} ${r.db}`)), ["read shop"]);
    // a new user starts from what another may do
    await click("text=Add user");
    await p.fill("dialog [name=user]", "second"); await p.fill("dialog [name=pwd]", pwd);
    await p.selectOption("dialog [name=like]", { label: "What writer can do" });
    await p.waitForFunction(() => document.querySelector("dialog .c-sum li")?.innerText.includes("shop"));
    await p.selectOption("dialog [name=grantrole]", "dbOwner");
    await p.waitForSelector("dialog .c-note:has-text('give others access')");
    await p.selectOption("dialog [name=grantrole]", "read");
    await click("dialog button.main"); await p.toast("added");
    same(await p.evaluate(async () => (await look("admin", { usersInfo: "second" })).users[0].roles.map(r => `${r.role} ${r.db}`)), ["read shop"]);
    // a copy of a role, with a set of boxes at once
    await p.screen("roles");
    await click("tr[data-act=role]:has(td:first-child b:text-is('ordersReader'))"); await click("#side >> text=Make a copy");
    await p.fill("dialog [name=role]", "ordersWriter");
    await click("dialog [data-act=permset]:text-is('Read and write')");
    await p.waitForSelector("dialog .c-sum li:has-text('insert, update, delete')");
    same(await sum(), ["shop › orders read, insert, update, delete"]);
    await click("dialog button.main"); await p.toast("created");
    same(await p.evaluate(async () => (await look("admin", { rolesInfo: "ordersWriter", showPrivileges: true })).roles[0].privileges.map(x => [x.resource.db, x.resource.collection, x.actions.filter(a => ["find", "insert", "update", "remove", "dropCollection"].includes(a)).sort().join()])), [["shop", "orders", "find,insert,remove,update"]]);
    await ended(p);
  },
  async "the change log is narrowed, opened and downloaded"() {
    const server = await serve("--auth"), p = await begin(server, "users"), click = t => p.click(t);
    for (let i = 0; i < 3; i++) await p.run(`{ create: "c${i}" }`, "shop");
    await p.run('{ createUser: "clerk", pwd: "another password", roles: [] }');
    await p.screen("changes");
    await p.waitForSelector("#changes tr:has-text('Added a user')");
    await p.selectOption("#ckind", "build");
    await p.waitForFunction(() => !document.querySelector("#changes").innerText.includes("Added a user"));
    await p.waitForSelector("#changes tr:has-text('Created a collection')");
    await click("#changes tr:has-text('Created a collection')");
    await p.waitForSelector("#side h2:text-is('Created a collection')");
    await p.shot("changes-one");
    await click("#side [data-act=conly]");
    await p.waitForSelector("#cchips >> text=admin");
    await p.selectOption("#ckind", "access");
    await p.waitForSelector("#changes tr:has-text('Added a user')");
    const [file] = await Promise.all([p.waitForEvent("download"), click("[data-act=csave]")]), text = readFileSync(await file.path(), "utf8").trim().split("\r\n");
    same([text[0], text.length > 1, text.slice(1).every(l => !l.includes("Created a collection"))], ["time,change,command,on,what,documents,by,program,address", true, true]);
    await p.fill("#cfind", "nobody at all");
    await p.waitForSelector("#changes >> text=No change matches");
    await ended(p);
  },
  async "rights for files are given on the page Users"() {
    const free = await freePort(), server = await serve("--auth", "--s3", `127.0.0.1:${free}`), boss = await begin(server, "users"), pwd = "a long password";
    await boss.click("[data-act=adduser]");
    await boss.fill("dialog [name=user]", "clerk");
    await boss.fill("dialog [name=pwd]", pwd);
    await boss.check('dialog [name=files][value="read"]', { force: true });
    await boss.click("dialog button.main");
    await boss.toast("User clerk added");
    await boss.waitForSelector("tr:has-text('clerk'):has-text('View')");
    await boss.evaluate(async () => { await askFiles("make", { bucket: "box" }); F.bucket = "box"; await fetch(fileUrl("a.txt"), { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: "a" }) });
    const p = await open(server), rights = async t => { await boss.click("tr:has-text('clerk')"); await boss.click("#side >> text=Edit access"); await boss.check(`dialog [name=files][value="${t}"]`, { force: true }); await boss.click("dialog button.main"); await boss.toast("Saved"); await p.screen("overview").catch(() => {}); await p.screen("files") };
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
    await boss.click("[data-act=upmenu]");
    await boss.click("#pop button:has-text('Link for uploading')");
    await boss.waitForSelector("dialog:has-text('A link needs a key')");
    await boss.click("dialog button:text('Cancel')");
    await boss.run('{ manageS3Keys: "create", label: "writes", access: [{ bucket: "box", level: "write" }] }');
    await boss.click("[data-act=upmenu]");
    await boss.click("#pop button:has-text('Link for uploading')");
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
    await bucketsTab(p, "Keys");
    await p.waitForSelector("text=No program has a key yet");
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
    await bucketsTab(p, "Connect");
    await p.waitForSelector(`text=http://localhost:${free}`);
    await p.shot("files-use");
    // a link works for whoever has it, for this file alone, until its key is stopped
    await p.screen("files");
    await p.click("tr[data-act=folder]");
    await p.click("tr[data-act=file]");
    await p.click("#side >> text=Share");
    await p.selectOption("dialog [name=seconds]", "900");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog h2:text('The link')");
    await p.shot("files-link");
    const link = (await p.textContent("dialog .copy code")).trim(), get = async l => { const r = await fetch(l); return [r.status, r.ok ? await r.text() : ""] };
    same([await get(link), (await get(link.replace("a%20b", "a%20c")))[0], (await get(link.replace("Expires=900", "Expires=901")))[0]], [[200, "hello"], 403, 403]);
    await p.click("dialog [aria-label=Close]");
    await bucketsTab(p, "Keys");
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
  async "finer rights for files: folders, policies, groups, people and the policy of a bucket"() {
    const free = await freePort(), server = await serve("--auth", "--s3", `127.0.0.1:${free}`), p = await begin(server, "files"), pwd = "a long password";
    await p.evaluate(async () => { for (const b of ["product-photos", "invoices"]) await askFiles("make", { bucket: b }); F.bucket = "product-photos"; for (const k of ["uploads/a.txt", "uploads/deep/b.txt", "private/c.txt", "top.txt"]) await fetch(fileUrl(k), { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: k }) });
    await p.run(`{ createUser: "ann", pwd: "${pwd}", roles: [] }`);
    // a key for one folder, with two of three things
    await bucketsTab(p, "Keys");
    await p.click("[data-act=news3key]");
    await p.fill("dialog [name=label]", "Photo upload app");
    await p.selectOption("dialog [name=place]", "product-photos");
    await p.selectOption("dialog [name=where]", "folder");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog .err:has-text('Name the folder')");
    await p.fill("dialog [name=folder]", "uploads");
    await p.selectOption("dialog [name=level]", "own");
    await p.shot("grants-key");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog:has-text('Copy the secret now')");
    const id = (await p.locator("dialog .copy code").first().textContent()).trim();
    await p.click("text=I have the secret");
    await p.waitForSelector("tr[data-act=s3key]:has-text('product-photos/uploads/')");
    const kept = async () => JSON.parse(await p.evaluate(async () => JSON.stringify((await askS3Keys("list")).keys.map(k => ({ access: k.access, policies: k.policies, groups: k.groups })))));
    same(await kept(), [{ access: [{ bucket: "product-photos", folder: "uploads/", can: ["read", "upload"] }] }]);
    // a policy: what is no JSON, or says something unknown, is not saved
    await bucketsTab(p, "Access");
    await p.waitForSelector("text=No policies yet");
    await p.click("[data-act=grnewpol]");
    await p.fill("dialog [name=name]", "never-delete");
    await p.click("dialog button:text('Never delete')");
    const text = await p.inputValue("dialog textarea");
    same(JSON.parse(text).Statement[0].Effect, "Deny");
    await p.fill("dialog textarea", text.slice(1)); await p.click("dialog button.main");
    await p.waitForSelector("dialog .err:has-text('This is no JSON')");
    await p.fill("dialog textarea", text.replace("s3:DeleteObject\"", "s3:Fly\"")); await p.click("dialog button.main");
    await p.waitForSelector("dialog .err:has-text('no action s3:Fly')");
    await p.fill("dialog textarea", text); await p.shot("grants-policy-new"); await p.click("dialog button.main");
    await p.toast("Policy created");
    // a group with it, and the group for the key
    await p.click("[data-act=grnewgroup]");
    await p.fill("dialog [name=name]", "photo-team"); await p.fill("dialog [name=about]", "Those who make the pictures <img src=x>");
    await p.selectOption("dialog [name=place]", "product-photos"); await p.selectOption("dialog [name=level]", "write");
    await p.check("dialog [name=policy][value=never-delete]");
    await p.click("dialog button.main");
    await p.toast("Group created");
    await bucketsTab(p, "Keys");
    await p.click("tr[data-act=s3key]"); await p.click("#side >> text=Change");
    same([await p.inputValue("dialog [name=place]"), await p.inputValue("dialog [name=folder]"), await p.inputValue("dialog [name=level]"), await p.isChecked("dialog [name=can-upload]"), await p.isChecked("dialog [name=can-delete]")], ["product-photos", "uploads/", "own", true, false]);
    await p.check("dialog [name=group][value=photo-team]"); await p.click("dialog button.main");
    await p.toast("Saved");
    same((await kept())[0].groups, ["photo-team"]);
    // one for a person
    await bucketsTab(p, "Access");
    await p.click("[data-act=grgive]");
    await p.selectOption("dialog [name=who]", { label: "ann" });
    await p.selectOption("dialog [name=place]", "product-photos"); await p.selectOption("dialog [name=where]", "folder"); await p.fill("dialog [name=folder]", "uploads/"); await p.selectOption("dialog [name=level]", "read");
    await p.click("dialog button.main");
    await p.toast("Saved");
    await p.shot("grants");
    // what the server would say
    await p.click("[data-act=grcheck]");
    await p.fill("dialog [name=bucket]", "product-photos");
    const ask = async (who, action, file, says) => { await p.selectOption("dialog [name=who]", { label: who }); await p.selectOption("dialog [name=action]", action); await p.fill("dialog [name=file]", file); await p.evaluate(() => put("grsays", "")); await p.click("dialog button.main"); await p.waitForSelector(`#grsays:has-text('${says}')`) };
    await ask("Photo upload app", "s3:PutObject", "top.txt", "Allowed"); await ask("Photo upload app", "s3:DeleteObject", "uploads/a.txt", "Refused"); await ask("ann", "s3:GetObject", "uploads/a.txt", "Allowed"); await ask("ann", "s3:ListBucket", "", "Refused");
    await p.shot("grants-check");
    await p.click("dialog [aria-label=Close]");
    // what is in use stays
    await p.click("tr[data-act=grpol]"); await p.shot("grants-policy"); await p.click("#side [data-act=grdelpol]");
    await p.waitForSelector("dialog:has-text('still in use')"); await p.click("dialog button.main");
    same(await p.locator("main img[src=x], #side img[src=x]").count(), 0);
    // the policy of the bucket names the key
    await settingsTab(p);
    await p.evaluate(() => { openBucket("product-photos"); return toBucket("settings") });
    await p.waitForSelector("text=This bucket has no policy");
    await p.click("[data-act=grofbucket]");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog .err:has-text('KEY_ID')");
    await p.fill("dialog textarea", (await p.inputValue("dialog textarea")).replace("KEY_ID", id)); await p.click("dialog button.main");
    await p.toast("Saved");
    await p.waitForSelector(`.gr-says:has-text('${id}')`);
    await p.shot("grants-bucket");
    await p.click("[data-act=grnobucket]"); await p.fill("dialog [name=name]", "product-photos"); await p.click("dialog button.danger");
    await p.toast("Policy deleted");
    // ann sees the way to her folder, and nothing else
    const q = await open(server);
    q.refused = true;
    await q.evaluate(pwd => api("signin", { user: "ann", db: "admin", pwd }), pwd);
    await q.reload(); await q.waitForSelector(".who");
    await q.screen("files");
    await q.waitForSelector("tr[data-act=folder]");
    const names = () => q.locator("tr[data-key]").evaluateAll(all => all.map(r => r.dataset.key));
    same([await names(), await q.locator("[data-act=upload]").count()], [["uploads/"], 0]);
    await q.shot("grants-ann");
    await q.click("tr[data-act=folder]"); await q.waitForSelector("tr[data-act=file]");
    same(await names(), ["uploads/deep/", "uploads/a.txt"]);
    same(await q.evaluate(async () => { const no = (...d) => askFiles(...d).then(() => "yes", e => e.message.split(".")[0]); return [await no("remove", { bucket: "product-photos", keys: ["uploads/a.txt"] }), (await fetch(fileUrl("private/c.txt"))).status, (await fetch(fileUrl("uploads/a.txt"))).status] }), ["Your user may not change files here: it needs s3:DeleteObject", 403, 200]);
    await q.context().close();
    // in both themes, down to a phone's width, nothing runs over the edge
    for (const [width, theme] of [[1360, "dark"], [390, "light"], [360, "dark"]]) {
      const r = await open(server, { width, theme });
      await r.evaluate(pwd => api("signin", { user: "root", db: "admin", pwd }).catch(() => {}), pwd);
      await r.context().addCookies(await p.context().cookies()); await r.reload(); await r.waitForSelector(".who, .shell");
      await r.goto(server.base + "/#buckets/access"); await r.waitForSelector("text=never-delete");
      const fits = async at => same([at, width, await r.evaluate(() => document.documentElement.scrollWidth <= innerWidth && [...document.querySelectorAll("dialog[open] .ask-body")].every(e => e.scrollWidth <= e.clientWidth + 1))], [at, width, true]);
      await fits("page"); await r.shot(`grants-${width}-${theme}`);
      await r.evaluate(() => ACT.greditgroup(0)); await r.waitForSelector("dialog [name=place]"); await fits("group"); await r.waitForTimeout(400); await r.shot(`grants-group-${width}-${theme}`);
      await r.click("dialog [aria-label=Close]"); await r.evaluate(() => ACT.greditpol(0)); await r.waitForSelector("dialog textarea"); await fits("policy"); await r.waitForTimeout(400); await r.shot(`grants-pol-${width}-${theme}`);
      await r.context().close();
    }
    // and the change log says who did it
    await p.screen("changes");
    await p.waitForSelector("text=Changed access to files");
    await ended(p);
  },

  async "questions in SQL about a file"() {
    const server = await serve("--auth"), p = await begin(server, "files");
    await p.evaluate(async () => {
      await askFiles("make", { bucket: "data" }); F.bucket = "data";
      const put = (k, body) => fetch(fileUrl(k), { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body });
      const pack = t => new Response(new Blob([t]).stream().pipeThrough(new CompressionStream("gzip"))).blob();
      await put("people.csv", "name;age;note\nAnn;31;<img src=x>\nBob;9;\"two\nlines\"\nCem;45;12345678901234567890\n");
      await put("list.json", '[{"id":12345678901234567890,"who":{"n":"a"}},{"id":2,"who":null}]');
      await put("log.jsonl.gz", await pack(Array.from({ length: 5000 }, (_, i) => `{"i":${i},"even":${i % 2 === 0}}\n`).join("")));
      await put("cat.png", "no picture");
    });
    await p.reload(); await p.screen("files/data");
    const cells = () => p.evaluate(() => [...document.querySelectorAll("#fq-got tr")].map(r => [...r.children].map(c => c.textContent)));
    const run = async sql => { await p.fill("#fq-sql", sql); await p.press("#fq-sql", "Control+Enter"); await wait(400); return cells() };
    const ask = async name => { await p.click(`tr[data-act=file]:has-text('${name}')`); await p.waitForSelector(`#side h2:text('${name}')`); if (!name.endsWith("gz")) await p.waitForSelector("#look pre", { state: "attached" }); await p.click("#side [data-act=fqopen]"); await p.waitForSelector("#fq-got .csv") };
    await ask("people.csv");
    same([await p.inputValue("#fq-by"), await cells()], [";", [["name", "age", "note"], ["Ann", "31", "<img src=x>"], ["Bob", "9", "two\nlines"], ["Cem", "45", "12345678901234567890"]]]);
    same(await run("SELECT s.name FROM S3Object s WHERE s.age > 10"), [["name"], ["Ann"], ["Cem"]]);
    same(await run("SELECT COUNT(*) AS n, SUM(CAST(s.age AS INT)) AS years FROM S3Object s"), [["n", "years"], ["3", "85"]]);
    await run("SELECT nonsense");
    await p.waitForSelector("#fq-got .say.bad");
    await run("SELECT * FROM S3Object s");
    await p.shot("files-query");
    await p.uncheck("#fq-head"); await p.click("[data-act=fqrun]"); await wait(400);
    same((await cells())[1], ["name", "age", "note"]);
    await p.click(".fq-dlg [data-act=cancel]");
    await ask("list.json");
    same(await cells(), [["id", "who"], ["12345678901234567890", '{"n":"a"}'], ["2", "null"]]);
    await p.click(".fq-dlg [data-act=cancel]");
    await ask("log.jsonl.gz");
    same((await run("SELECT s.i FROM S3Object s WHERE s.even = true")).length, 201);
    await p.waitForSelector("#fq-got >> text=The first 200 rows");
    await p.click(".fq-dlg [data-act=cancel]");
    await p.click("tr[data-act=file]:has-text('cat.png')");
    await p.waitForSelector("#side h2:text('cat.png')");
    same(await p.locator("#side [data-act=fqopen]").count(), 0);
    for (const theme of ["light", "dark"]) for (const width of [1360, 390, 360]) {
      await p.setViewportSize({ width, height: 800 }); await p.emulateMedia({ colorScheme: theme }); await wait(350);
      await p.evaluate(() => { closeSide(); return fqOpen("people.csv", "") });
      const e = await p.evaluate(() => { const d = document.querySelector("dialog"); return Math.max(0, d.scrollWidth - d.clientWidth) });
      same([theme, width, e, await p.evaluate(contrast)], [theme, width, 0, []]);
      await p.shot(`files-query-${theme}-${width}`);
      await p.click(".fq-dlg [data-act=cancel]");
    }
    // whoever may not see files may not ask about them
    await p.run('{ createUser: "guest", pwd: "a long password", roles: ["read"] }', "admin");
    const guest = await openAs(server, "guest", "a long password");
    same(await guest.evaluate(() => askFiles("query", { bucket: "data", key: "people.csv", sql: "SELECT * FROM S3Object", format: "csv" }).then(() => "answered", e => e.message.slice(0, 27))), "Your user may not see files");
    guest.wrong = [];
    await ended(guest); await ended(p);
  },
  async "functions that change files as they are read"() {
    const asked = [], web = createHttp((q, a) => { let b = ""; q.on("data", d => b += d); q.on("end", async () => { const c = JSON.parse(b).getObjectContext; asked.push(b); const t = await (await fetch(c.inputS3Url)).text(); a.writeHead(200, { "x-amz-request-route": c.outputRoute, "x-amz-request-token": c.outputToken }); a.end(t.toUpperCase()) }) });
    await new Promise(r => web.listen(0, "127.0.0.1", r));
    const url = `http://127.0.0.1:${web.address().port}/upper`, free = await freePort(), server = await serve("--auth", "--s3", `127.0.0.1:${free}`, "--fileEventsTo", "127.0.0.1"), p = await begin(server, "files");
    try {
      await p.evaluate(async () => { await askFiles("make", { bucket: "photos" }); F.bucket = "photos"; await fetch(fileUrl("a.txt", "&type=text/plain"), { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: "hello" }); await askS3Keys("create", { label: "Shop", access: [{ bucket: null, level: "read" }] }) });
      await bucketsTab(p, "Functions");
      await p.waitForSelector("text=No functions yet");
      await p.shot("functions-none");
      await p.click("main [data-act=fnnew]");
      await p.fill("dialog [name=name]", "upper");
      await p.fill("dialog [name=url]", "http://10.0.0.1/");
      await p.click("dialog button.main");
      await p.waitForSelector("dialog .err:text('--fileEventsTo')");
      await p.fill("dialog [name=url]", url);
      await p.shot("functions-new");
      await p.click("dialog button.main");
      await p.waitForSelector("dialog:has-text('Copy the secret now')");
      const secret = (await p.textContent("dialog .copy code")).trim();
      await p.click("text=I have the secret");
      await p.waitForSelector("tr[data-act=fnshow]:has-text('upper')");
      await p.waitForFunction(s => !document.documentElement.innerHTML.includes(s), secret);
      await p.click("tr[data-act=fnshow]");
      await p.waitForSelector("#side >> text=arn:minio:s3-object-lambda::upper:webhook");
      await p.shot("functions");
      await p.click("#side [data-act=fntest]");
      await p.toast("It can be reached");
      // a link through it
      await p.screen("files");
      await p.click("tr[data-act=file]");
      await p.click("#side >> text=Share");
      await p.selectOption("dialog [name=function]", "upper");
      await p.shot("functions-link");
      await p.click("dialog button.main");
      await p.waitForSelector("dialog h2:text('The link')");
      const link = (await p.textContent("dialog .copy code")).trim(), get = async l => { const r = await fetch(l); return [r.status, r.ok ? await r.text() : ""] };
      same([await get(link), (await get(link.replace("lambdaArn", "x")))[0], asked.length], [[200, "HELLO"], 403, 1]);
      await p.click("dialog [aria-label=Close]");
      await bucketsTab(p, "Functions");
      for (const theme of ["light", "dark"]) for (const width of [1360, 390, 360]) {
        await p.setViewportSize({ width, height: 800 }); await p.emulateMedia({ colorScheme: theme }); await wait(350);
        await p.evaluate(() => fnShow(FN.all[0]));
        same([theme, width, await p.evaluate(() => Math.max(0, document.documentElement.scrollWidth - innerWidth)), await p.evaluate(contrast)], [theme, width, 0, []]);
        await p.shot(`functions-${theme}-${width}`);
        await p.evaluate(() => closeSide());
        await p.shot(`functions-list-${theme}-${width}`);
      }
      await p.setViewportSize({ width: 1360, height: 860 });
      await p.click("tr[data-act=fnshow]");
      await p.click("#side >> text=Switch off");
      await p.toast("Off");
      same((await get(link))[0], 404);
      await p.click("tr[data-act=fnshow]");
      await p.click("#side [data-act=fndelete]");
      await p.click("dialog button.danger");
      await p.toast("Function deleted");
      await p.waitForSelector("text=No functions yet");
      // who may do all with files, but does not run the server, sees none
      await p.run('{ createUser: "clerk", pwd: "a long password", roles: ["readWriteAnyDatabase"] }', "admin");
      const clerk = await openAs(server, "clerk", "a long password");
      await bucketsTab(clerk, "Functions");
      await clerk.waitForSelector("text=Your user may not see functions");
      clerk.wrong = [];
      await ended(clerk); await ended(p);
    } finally { web.close() }
  },
  async "how file storage is doing, and why a request was refused"() {
    const server = await serve("--auth", "--s3", `127.0.0.1:${await freePort()}`), p = await begin(server, "files"), files = await samples();
    const tab = t => bucketsTab(p, t), wrong = () => p.locator("#storehealth .bad, #storehealth .warn").allTextContents();
    await p.waitForSelector("text=There are no buckets yet");
    await tab("Monitoring"); await p.waitForSelector("#storetiles");
    await p.evaluate(async () => { for (const b of ["invoices", "photos", "empty"]) await askFiles("make", { bucket: b }); F.bucket = "photos" });
    const put = (bucket, name, as = name) => p.evaluate(async ([bucket, key, b]) => { const r = await fetch(`/file?bucket=${bucket}&key=${encodeURIComponent(key)}`, { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: Uint8Array.from(atob(b), c => c.charCodeAt(0)) }); if (!r.ok) throw Error(await r.text()) }, [bucket, as, Buffer.from(files.all[name]).toString("base64")]);
    await put("photos", "large.bin", "2026/film.bin"); await put("photos", "heron.png", "2026/heron.png"); await put("invoices", "invoice.pdf", "2026/12/invoice.pdf");
    // what the server says itself
    await tab("Monitoring");
    await p.waitForFunction(() => document.querySelector("#storetiles .tile b")?.textContent === "3");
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
    same(await p.locator("[data-chart=requests] path[stroke-width='2']").evaluateAll(l => l.map(x => x.getAttribute("d").length > 40)), [true, true, true]);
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
    await p.waitForSelector("#health:has-text('Disk: no room, uploads are refused')", { timeout: 15000 });
    same([/3 buckets, /.test(await p.textContent("#stored")), await p.locator("#stored tbody tr").count()], [true, 3]);
    await p.shot("storage-main-overview");
    await p.click("nav a[href='#server']");
    await p.click("dd:has-text('3 files in 3 buckets') [data-act=storage]");
    await p.waitForSelector("#storetiles");
    await p.click("[data-act=hurtfile]");
    await p.waitForFunction(() => document.querySelector(".find [name=text]")?.value === "heron.png");
    same(await names(p), ["heron.png"]);
    await tab("Monitoring");
    await p.click("[role=tab]:text-is('Buckets')");
    await p.click("tr[data-arg=invoices]");
    await p.waitForSelector("h1:has-text('invoices')");
    // it asks once a second at most, and not when nobody looks
    await tab("Monitoring");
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
    const [plain, own, one, two] = await Promise.all([serve(), serve("--auth"), serve("--replSet", "r"), serve("--replSet", "r")]), show = p => bucketsTab(p, "Monitoring");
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
      if (sees) { await show(q); await q.waitForSelector("#storestate:has-text('All is well')") } else await q.waitForSelector("text=Your user may not see files");
      same(await q.evaluate(() => own("storage", { do: "health" }).then(() => true, () => false)), sees);
      await ended(q);
    }
    // each member has all, and one that is away says nothing
    const a = await open(one);
    await a.run(`{ replSetInitiate: { _id: "r", members: [{ _id: 0, host: "127.0.0.1:${one.port}", priority: 5 }, { _id: 1, host: "127.0.0.1:${two.port}" }] } }`);
    await until(a, async () => (await look("admin", { hello: 1 })).isWritablePrimary && (await look("admin", { replSetGetStatus: 1 })).members.every(m => /PRIMARY|SECONDARY/.test(m.stateStr)), 40000);
    // (on a busy machine the first primary may lose its place again)
    await until(a, async () => { F.bucket = "photos"; if (!(await askFiles("buckets")).buckets.length) await askFiles("make", { bucket: "photos" }).catch(() => {}); return (await fetch(fileUrl("a.txt"), { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: "a" })).ok }, 40000);
    await a.screen("files");
    await show(a);
    await a.waitForFunction(() => (document.querySelector("#storehealth")?.textContent.match(/Has all files/g) || []).length === 2, null, { timeout: 20000 });
    await a.shot("storage-members");
    const b = await open(two, { hash: "#files" });
    await show(b);
    await b.waitForSelector("text=This server is not the primary");
    await b.waitForFunction(() => document.querySelector("#storetiles .tile b")?.textContent === "1", null, { timeout: 20000 }); // (the copy arrives a moment later)
    await ended(b);
    const end = new Promise(r => two.process.on("exit", r));
    two.process.kill(); await end; servers.splice(servers.indexOf(two), 1); rmSync(two.home, { recursive: true });
    await a.waitForSelector("#storehealth:has-text(\"Can't be reached\")", { timeout: 30000 });
    await ended(a);
  },
  async "the sidebar, menus by keyboard, and the tabs of a phone"() {
    const server = await serve(), p = await open(server);
    await p.waitForSelector(".tiles");
    const side = () => p.evaluate(() => document.querySelector(".nav").offsetWidth);
    const wideOne = await side();
    await p.keyboard.press("Control+b");
    await p.waitForFunction(() => document.querySelector(".nav").offsetWidth < 80);
    await p.reload(); await p.waitForSelector(".tiles");
    same([wideOne > 200, await side() < 80], [true, true]); // it stays folded
    await p.click("[data-act=fold]");
    await p.waitForFunction(() => document.querySelector(".nav").offsetWidth > 200);
    // a menu: arrows and letters move in it, Escape brings back to its button, a choice closes it
    const now = () => p.evaluate(() => document.activeElement.textContent.trim() || document.activeElement.className);
    await p.focus(".who"); await p.keyboard.press("Enter"); await p.waitForSelector("#pop:popover-open");
    const seen = [await now()];
    await p.keyboard.press("ArrowDown"); seen.push(await now()); await p.keyboard.press("s"); seen.push(await now()); await p.keyboard.press("ArrowDown"); seen.push(await now());
    same(seen, ["Light", "Dark", "System", "Settings"]);
    await p.keyboard.press("Escape");
    same([await p.locator("#pop:popover-open").count(), await p.evaluate(() => document.activeElement.className)], [0, "who"]);
    await p.click(".who"); await p.click("#pop >> text=Dark");
    same([await p.evaluate(() => document.documentElement.dataset.theme), await p.locator("#pop:popover-open").count()], ["dark", 0]);
    // a second click on its button closes it
    await p.click(".brand"); await p.waitForSelector("#pop:popover-open"); await p.click(".brand");
    same(await p.locator("#pop:popover-open").count(), 0);
    same(p.wrong, []);
    const q = await open(server, { width: 390 });
    await q.waitForSelector(".tiles");
    await q.click(".thumb >> text=Data"); await q.waitForFunction(() => location.hash === "#collections");
    await q.click("#menu"); await q.click(".links >> text=Server"); await q.waitForFunction(() => document.querySelector("h1").textContent === "Server");
    same([await q.locator(".shell.open").count(), await q.locator(".thumb .now").count()], [0, 1]);
    same(q.wrong, []);
  },
  async "a panel with something unsaved asks before it closes"() {
    const server = await serve(), p = await open(server);
    await p.waitForSelector(".tiles");
    await p.waitForFunction(() => D.shown === where()); await p.evaluate(() => { openSide("Test", '<label>Text<textarea id="unsaved">old</textarea></label>') });
    const now = () => p.evaluate(() => [document.querySelector("#dlg").open, document.querySelector("#side").hidden, document.activeElement.id]);
    const asked = async what => { same([what, ...await now()].slice(0, 3), [what, true, false]); await p.click("#dlg .end [data-act=cancel]"); same([what, ...await now()], [what, false, false, "unsaved"]) };
    await p.fill("#unsaved", "new");
    await p.keyboard.press("Escape"); await asked("Escape");
    await p.click("#side [data-act=close]"); await asked("the button");
    await p.click(".links >> text=Databases"); await asked("a link");
    same(await p.evaluate(() => location.hash), "");
    await p.click(".links >> text=Databases"); await p.click("#dlg .end .danger");
    await p.waitForFunction(() => location.hash === "#databases" && D.shown === "databases" && document.querySelector("#side").hidden);
    // the browser's own way back asks too
    await p.waitForFunction(() => D.shown === where()); await p.evaluate(() => { openSide("Test", '<label>Text<textarea id="unsaved">old</textarea></label>') });
    await p.fill("#unsaved", "new"); await p.goBack(); await p.waitForSelector("#dlg[open]"); await asked("Back");
    same(await p.evaluate(() => location.hash), "#databases");
    await p.goBack(); await p.click("#dlg .end .danger"); await p.waitForFunction(() => location.hash !== "#databases" && document.querySelector("#side").hidden);
    // with nothing changed it just closes
    await p.waitForFunction(() => D.shown === where()); await p.evaluate(() => { openSide("Test", '<label>Text<textarea id="unsaved">old</textarea></label>') });
    await p.keyboard.press("Escape"); same((await now()).slice(0, 2), [false, true]);
    same(p.wrong, []);
  },
  async "metrics, databases, the search, the theme, and the way into a bucket"() {
    const server = await serve(), p = await open(server);
    await p.waitForSelector(".tiles");
    await p.run(`{ insert: "orders", documents: [{ _id: 1, status: "paid", total: 5 }, { _id: 2, status: "paid", total: 9 }, { _id: 3, status: "open" }] }`, "shop");
    await p.evaluate(() => askFiles("make", { bucket: "photos" }));
    // the numbers of the metrics, and the file with them
    await p.screen("metrics");
    await p.waitForFunction(() => D.live.length > 3, null, { timeout: 15000 });
    const [d] = await Promise.all([p.waitForEvent("download"), p.click("main button:text('Download CSV')")]), lines = readFileSync(await d.path(), "utf8").trim().split("\n");
    same([lines.length > 3, new Set(lines.map(l => l.replace(/"[^"]*"/g, "").split(",").length)).size], [true, 1]);
    // one of the numbers on top is drawn large, a name in a legend shows its line alone, and a chart opens larger with all its values
    await p.click("#v-net");
    same(await p.locator(".stage h2").textContent(), "Network");
    await p.click(".m-grid [data-act=solo][data-arg='kinds:1']");
    await p.waitForFunction(() => document.querySelectorAll(".m-grid [data-chart=kinds] .draw path[stroke-linejoin]").length === 1);
    await p.click("[data-act=grow][data-arg=ops]");
    await p.click("dialog summary");
    await p.waitForSelector("dialog td[data-name=Reads]");
    await p.click("dialog [aria-label=Close]");
    // a time that is dragged over a chart is shown in all of them, and the way back
    const past = (n, step) => p.evaluate(([n, step]) => { const now = Date.now(); D.past.hour = D.past.hour15 = Array.from({ length: n }, (_, i) => ({ t: now - (n - 1 - i) * step, v: Array.from({ length: POINT }, (_, k) => 10 + k + i % 7) })); pollKept = async () => { }; pollPast = async () => { } }, [n, step]);
    await past(720, 5000);
    await p.click("[data-act=span][data-arg=hour15]");
    await p.evaluate(() => scrollTo(0, 0));
    const box = await p.locator(".stage .draw").boundingBox(), y = box.y + 100;
    await p.mouse.move(box.x + 300, y); await p.mouse.down(); await p.mouse.move(box.x + 420, y, { steps: 3 }); await p.mouse.up();
    await p.waitForSelector("#unzoom:visible");
    same(await p.evaluate(() => [S.zoom[1] - S.zoom[0] < 300000, [...document.querySelectorAll(".chart")].every(b => b.plot.start === S.zoom[0])]), [true, true]);
    await p.keyboard.press("Escape");
    await p.waitForSelector("#unzoom", { state: "hidden" });
    // the time before is there to compare with, the keyboard reads a chart out, and moves the time on the strip
    await p.check("[data-change=compare]");
    await p.waitForSelector(".stage .legend:has-text('The 15 minutes before')");
    await p.focus(".stage .draw svg");
    await p.keyboard.press("ArrowLeft");
    await p.waitForFunction(() => /^\d\d:\d\d.*: Out .*, In /.test(document.querySelector(".told").textContent));
    await p.focus("#strip svg");
    await p.keyboard.press("ArrowLeft");
    await p.waitForSelector("#unzoom:visible");
    // a database, and from it a collection with its fields
    await p.screen("databases");
    await p.click("tr:has-text('shop')");
    await p.waitForSelector("h1:has-text('shop')");
    await p.click("tr:has-text('orders')");
    await p.waitForSelector("h1:has-text('orders')");
    await p.waitForSelector("tr[data-row]");
    await p.click("[data-act=xshape][data-arg=json]");
    await p.waitForSelector(".x-card[data-row]");
    await p.click("[role=tab]:text('Fields')");
    await p.waitForSelector("tr:has-text('status'):has-text('paid'):has-text('67%')");
    await p.waitForSelector("tr:has-text('total'):has-text('5 to 9')");
    // a bucket opens from the list of them
    await p.screen("buckets");
    await p.click("tr:has-text('photos')");
    await p.waitForSelector("h1:has-text('photos')");
    // the search finds a collection by a part of its name
    await p.keyboard.press("Control+k");
    await p.fill("#q", "orde");
    await p.waitForSelector(".hit:has-text('orders')");
    await p.keyboard.press("Enter");
    await p.waitForSelector("h1:has-text('orders')");
    // with a typing error, to a tab, and to a document by its _id
    for (const [q, want] of [["ordres", "orders"], ["orders indexes", "Indexes"], ["photos", "photos"], ["connect", "Connect a program"]]) {
      await p.keyboard.press("Control+k");
      await p.fill("#q", q);
      await p.waitForSelector(`.hit[aria-selected=true]:has-text('${want}')`);
      await p.keyboard.press("Escape");
      await p.waitForSelector("dialog", { state: "hidden" });
    }
    await p.run(`{ insert: "skus", documents: [{ _id: "TEA-1", price: 4 }] }`, "shop");
    await p.keyboard.press("Control+k");
    await p.waitForFunction(() => D.colls.shop?.some(c => c.name === "skus"));
    await p.fill("#q", "TEA-1");
    await p.waitForSelector(".hit:has-text('shop.skus')");
    await p.keyboard.press("Enter");
    await p.waitForSelector("h1:has-text('skus')");
    // how a program connects: the names of this server are in the code, and a program that comes is seen
    await p.click(".top [data-act=connect]");
    await p.waitForSelector(".connwatch:has-text('Waiting')");
    await p.click("dialog [role=tab]:text('Python')");
    await p.waitForSelector("dialog .code:has-text('[\"shop\"][\"skus\"]')");
    same((await p.textContent("dialog .connsteps li code")).trim(), `mongodb://localhost:${server.port}/shop`);
    const program = createConnection(server.port, "127.0.0.1");
    await p.waitForSelector(".connwatch:has-text('connect')");
    await p.waitForSelector(".connwatch .c-dot.on");
    program.destroy();
    await p.keyboard.press("Escape");
    // the theme that was chosen stays
    const dark = () => p.evaluate(() => getComputedStyle(document.body).backgroundColor), was = await dark();
    await p.click("[data-act=theme]");
    const is = await dark();
    await p.reload();
    await p.waitForSelector("main h1");
    same([is !== was, await dark() === is], [true, true]);
    await ended(p);
  },
  async "settings of a bucket: websites, keys, and uploads that have not ended"() {
    const free = await freePort(), server = await serve("--auth", "--s3", `127.0.0.1:${free}`), p = await begin(server, "overview");
    await p.evaluate(async () => { for (const bucket of ["other", "photos"]) await askFiles("make", { bucket }) });
    await settingsTab(p);
    await p.evaluate(() => { openBucket("photos"); return toBucket(F.tab) });
    await p.waitForSelector("text=No key may use this bucket");
    // a key for this bucket, made here
    await p.click("[data-act=bskey]");
    await p.fill("dialog [name=label]", "Shop <img src=x>");
    same(await p.inputValue("dialog [name=place]"), "photos");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog:has-text('Copy the secret now')");
    const key = (await p.locator("dialog .copy code").allTextContents()).slice(0, 2).map(s => s.trim());
    await p.click("text=I have the secret");
    await p.waitForSelector("tr[data-act=s3key]:has-text('This bucket')");
    // a website: the browser's question is answered with yes from now on, and only for it
    const asks = async (origin, method = "PUT") => (await fetch(`http://127.0.0.1:${free}/photos/a.jpg`, { method: "OPTIONS", headers: { Origin: origin, "Access-Control-Request-Method": method, "Access-Control-Request-Headers": "content-type" } })).status;
    same(await asks("https://shop.example"), 403);
    await p.click("[data-act=bssite]");
    await p.fill("dialog [name=origins]", "shop.example");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog .err:has-text('is no address of a website')");
    await p.fill("dialog [name=origins]", "https://Shop.example/basket?a=1, http://localhost:3000");
    await p.shot("settings-website");
    await p.click("dialog button.main");
    await p.toast("Saved");
    same([await asks("https://shop.example"), await asks("http://localhost:3000"), await asks("https://evil.example"), await asks("https://shop.example", "DELETE")], [200, 200, 403, 403]);
    await p.click("[data-act=bscors][data-arg='0']");
    same(await p.locator("dialog [name=methods]:checked").count(), 4);
    await p.check("dialog [value=DELETE]");
    await p.fill("dialog [name=headers]", "x-*-*");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog .err:has-text('more than one star')");
    await p.fill("dialog [name=headers]", "content-type");
    await p.shot("settings-cors");
    await p.click("dialog button.main");
    await p.waitForSelector("main dd:text('GET, HEAD, PUT, POST, DELETE')");
    same(await asks("https://shop.example", "DELETE"), 200);
    same(await setting(p, "cors"), [{ age: 3600, headers: ["content-type"], methods: ["GET", "HEAD", "PUT", "POST", "DELETE"], origins: ["https://shop.example", "http://localhost:3000"], shown: ["ETag"] }]);
    // what another program has set meanwhile is not lost
    await p.click("[data-act=bsnocors]");
    same((await s3(free, key, "PUT", "/photos", "cors=", "<CORSConfiguration/>")).status, 403);
    await p.evaluate(async () => { const r = await askBucket("settings"); await askBucket("set", { setting: "cors", to: [{ origins: ["*"], methods: ["GET"], headers: [], shown: [] }], stamp: r.settings.cors.stamp }) });
    await p.click("dialog button.danger");
    await p.waitForSelector("dialog .err:has-text('Someone else has changed this')");
    await p.click("dialog >> text=Cancel");
    await p.click("[data-act=reload]");
    await p.waitForSelector("text=Any website");
    await p.click("[data-act=bsnocors]");
    await p.click("dialog button.danger");
    await p.waitForSelector("text=No website may use this bucket");
    same([await asks("https://shop.example", "GET"), await setting(p, "cors")], [403, null]);
    // uploads: one is given up, and then all that had begun when the person looked
    const live = async () => Number(await p.evaluate(async () => (await askFiles("buckets")).live));
    const one = await begun(free, key, "film.mp4", ["x".repeat(5000), "y".repeat(3000)]);
    await begun(free, key, "none.bin");
    await p.click("[data-act=reload]");
    await p.waitForSelector("tr:has-text('film.mp4'):has-text('8 KB'):has-text('Shop')");
    same(await p.locator("tr:has-text('film.mp4') td.n").allTextContents().then(t => t[0]), "2");
    same(await p.locator("main img[src=x]").count(), 0);
    await p.shot("settings-real");
    same(await live(), 8000);
    await p.click("tr:has-text('film.mp4') >> text=Abort");
    await p.click("dialog button.danger");
    await p.toast("Upload aborted");
    same([await live(), (await s3(free, key, "PUT", "/photos/film.mp4", `partNumber=3&uploadId=${one}`, "z")).status], [0, 404]);
    await Promise.all(Array.from({ length: 119 }, (_, i) => begun(free, key, `many/${String(i).padStart(3, "0")}`, i % 40 ? [] : ["part"])));
    await p.click("[data-act=reload]");
    await p.waitForSelector("tr:has-text('many/049')");
    for (const last of ["many/099", "none.bin"]) { await p.click("[data-act=bspage][data-arg='1']"); await p.waitForSelector(`tr:has-text('${last}')`) }
    same(await p.locator("[data-act=bspage][data-arg='1']").isDisabled(), true);
    await wait(5);
    await begun(free, key, "later.bin", ["later"]);
    await p.click("[data-act=bsgiveupall]");
    await p.click("dialog button.danger");
    await p.toast("120 uploads aborted");
    await p.waitForSelector("tr:has-text('later.bin')");
    same([await p.locator("[data-act=bsgiveup]").count(), await live()], [1, 5]);
    // rights: who may only look sees no buttons, and the server refuses too
    for (const [user, role, db] of [["looks", "read", "kalkidb_files"], ["other", "readWrite", "shop"]]) await p.run(`{ createUser: "${user}", pwd: "a long password", roles: [{ role: "${role}", db: "${db}" }] }`);
    await ended(p);
    const may = {};
    for (const user of ["looks", "other"]) {
      const q = await open(server);
      q.refused = true;
      await q.evaluate(user => api("signin", { user, db: "admin", pwd: "a long password" }), user);
      await q.reload();
      await q.waitForSelector(".who");
      if (user === "looks") { await settingsTab(q); await q.evaluate(() => { openBucket("photos"); return toBucket(F.tab) }); await q.waitForSelector("tr:has-text('later.bin')"); same(await q.locator("main .settings button:not([data-act=reload], [data-act=copy], .bk-opener)").count(), 0) }
      may[user] = await q.evaluate(async () => { F.bucket = "photos"; const o = []; for (const a of [["settings"], ["uploads"], ["set", { setting: "cors", to: null, stamp: 0 }], ["giveupall", { until: new Date() }], ["giveup", { key: "later.bin" }], ["what"]]) o.push(await askBucket(...a).then(() => "yes", () => "no")); return o });
      await q.context().close();
    }
    same(may, { looks: ["yes", "yes", "no", "no", "no", "no"], other: ["no", "no", "no", "no", "no", "no"] });
  },
  async "cheaper storage and jobs: added, tried, used by a rule, and files copied and deleted at once"() {
    process.env.KALKIDB_FILES_HURRY = "1"; // (a debug build then has short days)
    const far = await freePort(), near = await freePort(), [there, server] = await Promise.all([serve("--auth", "--s3", `127.0.0.1:${far}`), serve("--auth", "--s3", `127.0.0.1:${near}`, "--fileEventsTo", "127.0.0.1")]);
    delete process.env.KALKIDB_FILES_HURRY;
    const keyOf = p => p.evaluate(async () => { const r = await askS3Keys("create", { label: "all", access: [{ bucket: null, level: "manage" }] }); return [r.id, r.secret] });
    const q = await begin(there), farKey = await keyOf(q);
    await q.evaluate(() => askFiles("make", { bucket: "cold-box" }));
    await q.context().close();
    const p = await begin(server), key = await keyOf(p), put = (path, body) => s3(near, key, "PUT", path, "", body);
    await p.evaluate(async () => { for (const bucket of ["photos", "archive"]) await askFiles("make", { bucket }) });
    for (let i = 0; i < 12; i++) same((await put(`/photos/2025/${i}.txt`, "x".repeat(i * 100))).status, 200);
    same((await put("/photos/large.bin", Buffer.alloc(300_000, "kalki"))).status, 200);
    const wrong = async t => { await p.click("dialog form .end button:last-child"); await p.waitForSelector(`dialog .err:has-text("${t}")`) }, go = () => p.click("dialog form .end button:last-child");
    // a tier is tried before it is kept, and its secret never comes back
    await bucketsTab(p, "Cheaper storage");
    await p.waitForSelector("text=No cheaper storage yet");
    await p.click("main [data-act=btnew]");
    await p.fill("dialog [name=name]", "COLD");
    await p.check("dialog [name=kind][value=azure]");
    await p.waitForSelector("dialog label:has-text('Storage account')");
    await p.check("dialog [name=kind][value=s3]");
    await p.fill("dialog [name=endpoint]", `http://127.0.0.1:${far}`);
    await p.fill("dialog [name=bucket]", "cold-box");
    await p.fill("dialog [name=id]", farKey[0]);
    await p.fill("dialog [name=secret]", "wrong");
    await p.shot("tiers-new");
    await wrong("can't be used");
    await p.fill("dialog [name=secret]", farKey[1]);
    await go(); await p.toast("Added.");
    await p.click("tr[data-act=bttier]");
    await p.waitForSelector("#side:has-text('Not used yet')");
    same((await p.content()).includes(farKey[1]), false);
    await p.click("#side [data-act=bttest]"); await p.toast("COLD works");
    await p.click("#side [data-act=btedit]"); same(await p.inputValue("dialog [name=secret]"), ""); await p.fill("dialog [name=keepDays]", "7"); await go(); await p.toast("Saved.");
    // a rule that moves files says so
    await p.screen("buckets/photos/settings"); await p.waitForSelector(".bs-page");
    await p.click("[data-act=bsrule][data-arg='']");
    await p.fill("dialog [name=id]", "Old files");
    await p.fill("dialog [name=movesDays]", "1");
    await p.waitForFunction(() => document.querySelector("#bssays").textContent === "Moves all files in this bucket to COLD, each 1 day after it was stored. Files smaller than 128 KB stay here, because moving them saves nothing.");
    await wait(250); await p.shot("tiers-rule");
    await go(); await p.toast("Rule saved.");
    same(await setting(p, "rules"), [{ id: "Old files", moves: [{ days: 1, to: "COLD" }], on: true }]);
    if (binary.includes("debug")) {
      await until(p, async () => Number((await askTiers("list")).tiers[0].files) === 1, 40000);
      await p.screen("files/photos/");
      await p.waitForSelector("tr[data-key='large.bin'] .bt-tag:has-text('COLD')");
      await p.click("tr[data-key='large.bin'] .entry");
      await p.waitForSelector("#side:has-text('Kept in')");
      await wait(250); await p.shot("tiers-file");
      same((await s3(near, key, "GET", "/photos/large.bin")).text.length, 300_000);
      await p.screen("buckets"); await bucketsTab(p, "Cheaper storage");
      await p.waitForSelector("tr[data-act=bttier]:has-text('In use')");
      await p.shot("tiers");
      await p.click("tr[data-act=bttier]"); await p.click("#side [data-act=btdrop]"); await wrong("There are files in the tier COLD"); await p.click("dialog >> text=Cancel");
    }
    // a job says how many files it is for before it begins
    await p.screen("buckets"); await bucketsTab(p, "Jobs");
    await p.waitForSelector("text=No jobs yet");
    await p.click("main [data-act=bjnew]");
    await p.selectOption("dialog [name=bucket]", "photos");
    await p.fill("dialog [name=prefix]", "none/");
    await p.selectOption("dialog [name=toBucket]", "archive");
    await wrong("No file fits this");
    await p.fill("dialog [name=prefix]", "2025/");
    await p.fill("dialog [name=toPrefix]", "old/");
    await p.shot("jobs-new");
    await go();
    await p.waitForSelector("dialog h2:text('Copy 12 files?')");
    await go(); await p.toast("The job has started");
    await p.waitForSelector("#bjlist tr:has-text('Done'):has-text('12 of 12 files')");
    same(await p.evaluate(async () => (await askFiles("list", { bucket: "archive", prefix: "old/" })).files.length), 12);
    await p.click("tr[data-act=bjjob]"); await p.waitForSelector("#side:has-text('Files that are there')"); await wait(250); await p.shot("jobs");
    await p.click("#side [data-act=close]");
    await p.click("main [data-act=bjnew]");
    await p.check("dialog [name=kind][value=expire]");
    same(await p.isVisible("dialog [name=toBucket]"), false);
    await p.selectOption("dialog [name=bucket]", "photos");
    await p.fill("dialog [name=prefix]", "2025/1");
    await go();
    await p.waitForSelector("dialog h2:text('Delete 3 files?')");
    await wrong("That is not photos");
    await p.fill("dialog [name=name]", "photos");
    await go(); await p.toast("The job has started");
    await p.waitForSelector("#bjlist tr:has-text('Delete files'):has-text('3 of 3 files')");
    same(await p.evaluate(async () => (await askFiles("list", { bucket: "photos", prefix: "2025/" })).files.length), 9);
    // both fit on a phone, in both themes
    await p.setViewportSize({ width: 360, height: 780 });
    for (const [t, name] of [["Jobs", "jobs"], ["Cheaper storage", "tiers"]]) for (const theme of ["light", "dark"]) {
      await p.emulateMedia({ colorScheme: theme });
      await bucketsTab(p, t); await wait(250);
      await p.shot(`${name}-phone-${theme}`);
      same([name, theme, await p.evaluate(() => document.documentElement.scrollWidth), await p.evaluate(contrast)], [name, theme, 360, []]);
    }
    await ended(p);
  },
  async "settings of a bucket: versions, rules, public reading, limit, tags and told addresses"() {
    const free = await freePort(), server = await serve("--auth", "--s3", `127.0.0.1:${free}`), p = await begin(server);
    await p.context().addInitScript(standIn);
    await p.reload();
    await p.waitForSelector(".tiles");
    await p.evaluate(() => askFiles("make", { bucket: "photos" }));
    await settingsTab(p);
    const yes = async (toast, danger) => { await p.click(`dialog button.${danger ? "danger" : "main"}`); await p.toast(toast) }, wrong = async t => { await p.click("dialog form .end button:last-child"); await p.waitForSelector(`dialog .err:has-text("${t}")`) };
    await p.click("[data-act=bsversions]"); await yes("Versioning is on");
    same(await setting(p, "versions"), "on");
    // a rule says what it will do while it is written
    await p.click("[data-act=bsrule]");
    await p.fill("dialog [name=id]", "Old <b>logs</b>");
    await wrong("Say what the rule does");
    await p.fill("dialog [name=prefix]", "logs/<img src=x>");
    await p.fill("dialog [name=days]", "30");
    await p.fill("dialog [name=oldDays]", "7");
    await p.fill("dialog [name=oldKept]", "2");
    await p.fill("dialog [name=over]", "0.5");
    await p.click("dialog [data-act=bstagrow]");
    await p.fill("dialog [name=tag]", "kind");
    await p.fill("dialog [name=value]", "debug");
    await p.waitForFunction(() => document.querySelector("#bssays").textContent === "Deletes files whose names begin with logs/<img src=x> that have the tag kind=debug that are larger than 500 KB, each 30 days after it was stored. Each stays as an older version. Deletes older versions of these files 7 days after they were replaced, but keeps the newest 2 of each file.");
    await p.shot("settings-rule");
    await p.fill("dialog [name=date]", "2030-01-02");
    await wrong("not both");
    await p.fill("dialog [name=date]", "");
    await p.click("dialog [data-act=dropplace]");
    await p.waitForFunction(() => !document.querySelector("#bssays").textContent.includes("kind=debug"));
    await yes("Rule saved");
    same(await setting(p, "rules"), [{ days: 30, id: "Old <b>logs</b>", oldDays: 7, oldKept: 2, on: true, over: 500000, prefix: "logs/<img src=x>" }]);
    same(await p.locator("main img[src=x]").count(), 0);
    await p.click("[data-act=bsruleon]"); await p.toast("The rule is off");
    await p.click("[data-act=bsruleon]"); await p.waitForSelector("dialog:has-text('each 30 days after')"); await yes("The rule is on");
    await p.click("[data-act=bsrule][data-arg='']"); await p.fill("dialog [name=id]", "Old <b>logs</b>"); await p.fill("dialog [name=partsDays]", "1"); await wrong("Another rule has this name");
    await p.click("dialog >> text=Cancel");
    // public: only with the name of the bucket, and with the address
    await p.click("[data-act=bspublic]");
    await wrong("That is not photos");
    await p.fill("dialog [name=read]", "images/\nüber uns/");
    await p.fill("dialog [name=sure]", "photos");
    await p.shot("settings-public");
    await yes("Saved");
    same([await setting(p, "public"), (await p.locator("main .bs-face ~ dl .bk-copy code").allTextContents())], [{ list: false, read: ["images/", "über uns/"] }, [`http://localhost:${free}/photos/images/`, `http://localhost:${free}/photos/%C3%BCber%20uns/`]]);
    await p.click("[data-act=bspublic]"); await p.fill("dialog [name=read]", ""); await p.fill("dialog [name=sure]", "photos"); await yes("Saved");
    await p.waitForSelector("text=Anyone can read every file in this bucket");
    await p.click("[data-act=bsmost]"); await p.fill("dialog [name=bytes]", "1.5"); await p.fill("dialog [name=files]", "x"); await wrong("whole number"); await p.fill("dialog [name=files]", "1000"); await yes("Limit saved");
    same(await setting(p, "most"), { bytes: 1500000000, files: 1000 });
    await p.click("[data-act=bsmost]"); same([await p.inputValue("dialog [name=bytes]"), await p.inputValue("dialog [name=unit]")], ["1.5", "GB"]); await p.click("dialog >> text=Cancel");
    await p.click("[data-act=bstags]"); await p.fill("dialog [name=value]", "web"); await wrong("needs a name"); await p.fill("dialog [name=tag]", "team"); await yes("Tags saved");
    same(await setting(p, "tags"), [["team", "web"]]);
    // an address that is told: its secret is shown once
    await p.click("[data-act=bsnewtell]");
    await p.fill("dialog [name=url]", "https://shop.example/changed");
    await p.fill("dialog [name=prefix]", "images/");
    await p.uncheck("dialog [value=deleted]");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog:has-text('Copy the secret now')");
    const secret = (await p.textContent("dialog .copy code")).trim();
    await p.click("text=I have the secret");
    await p.waitForFunction(s => !document.documentElement.innerHTML.includes(s), secret);
    await p.click("[data-act=bstell]");
    await p.click("#side >> text=Send a test"); await p.toast("The test message was not taken");
    await p.click("#side >> text=Switch off"); await p.toast("Webhook switched off");
    await p.click("[data-act=bstell]"); await p.shot("settings-tell");
    await p.click("#side >> text=Delete"); await yes("Webhook deleted", true);
    // everything can be taken back
    await p.click("[data-act=bsprivate]"); await yes("Private again");
    // a program has barred it (S3's public access block): the page says so, and lifts that only with the name
    await p.evaluate(async () => { const r = await askBucket("settings"); await askBucket("set", { setting: "public", to: { read: [], list: false, bars: { opening: true, reading: true } }, stamp: r.settings.public.stamp, sure: "photos" }) });
    await p.click("[data-act=reload]");
    await p.waitForSelector("text=A public access block is on");
    same(await p.locator("[data-act=bspublic]").count(), 0);
    await p.click("[data-act=bsunbar]"); await wrong("That is not photos"); await p.fill("dialog [name=sure]", "photos"); await yes("The block is removed");
    same(await p.evaluate(() => "bars" in (bsIs("public") || {})), false);
    await p.click("[data-act=bspublic]"); await p.click("dialog summary"); await p.fill("dialog [name=error]", "404.html"); await p.fill("dialog [name=sure]", "photos"); await wrong("needs a first page too"); await p.click("dialog >> text=Cancel");
    await p.click("[data-act=bsnorule]"); await yes("Rule deleted", true);
    await p.click("[data-act=bsversions]"); await yes("Versioning is suspended");
    await p.click("[data-act=bsmost]"); await p.fill("dialog [name=bytes]", ""); await p.fill("dialog [name=files]", ""); await yes("Limit saved");
    await p.click("[data-act=bstags]"); await p.click("dialog [data-act=dropplace]"); await yes("Tags saved");
    same([await p.evaluate(() => { const b = bsIs("public"); return b?.read.length || b?.list || null }), await setting(p, "rules"), await setting(p, "versions"), await setting(p, "most"), await setting(p, "tags")], [null, null, "paused", null, null]);
    await ended(p);
  },
  async "event targets: a queue is added, tested, used by a bucket, paused and deleted"() {
    // (as much of Redis as it takes to be a target: what it is told is noted)
    const got = [], redis = createServer(c => {
      let text = "", many = 0;
      c.on("error", () => {});
      c.on("data", d => {
        text += d.toString("latin1");
        for (let m; m = /^\*(\d+)\r\n/.exec(text);) {
          let at = m[0].length; const words = [];
          while (words.length < +m[1]) { const n = /^\$(\d+)\r\n/.exec(text.slice(at)); if (!n || text.length < at + n[0].length + +n[1] + 2) return; at += n[0].length; words.push(text.slice(at, at + +n[1])); at += +n[1] + 2 }
          text = text.slice(at);
          if (words[0] === "MULTI") many = 0;
          if (words[0] === "RPUSH") got.push(...words.slice(2));
          c.write(words[0] === "TYPE" ? "+list\r\n" : words[0] === "EXEC" ? `*${many}\r\n${":1\r\n".repeat(many)}` : words[0] === "RPUSH" && many++ >= 0 ? "+QUEUED\r\n" : "+OK\r\n");
        }
      });
    });
    const at = await new Promise(r => redis.listen(0, "127.0.0.1", () => r(redis.address().port)));
    const server = await serve("--auth", "--fileEventsTo", "127.0.0.1"), p = await begin(server, "targets");
    const yes = async (toast, danger) => { await p.click(`dialog button.${danger ? "danger" : "main"}`); await p.toast(toast) }, wrong = async t => { await p.click("dialog form .end button:last-child"); await p.waitForSelector(`dialog .err:has-text("${t}")`) };
    const add = async kind => { await p.click("main >> text=Add target"); await p.click(`#pop [data-act=tgadd][data-arg=${kind}]`) }, more = async (name, act) => { await p.click(`#tg-list tr:has-text("${name}") [aria-haspopup]`); await p.click(`#pop [data-act=${act}]`) };
    await p.waitForSelector("text=No targets yet");
    // a bucket has nowhere to send yet, and says where to make one
    await p.evaluate(() => askFiles("make", { bucket: "photos" }));
    await settingsTab(p);
    await p.click("[data-act=bsnewgoal]"); await p.click("dialog >> text=Go to Event targets");
    await p.waitForSelector("main h1:text('Event targets')");
    await add("redis");
    await p.fill("dialog [name=name]", "queue"); await p.fill("dialog [name=host]", "10.0.0.1:6379"); await p.fill("dialog [name=key]", "changes"); await wrong("--fileEventsTo");
    await p.fill("dialog [name=host]", `127.0.0.1:${at}`); await p.fill("dialog [name=password]", "not to be seen"); await yes("Target added");
    await p.click("#tg-list tr[data-act=tgshow] .bk-opener"); await p.waitForSelector("#side:has-text('None sends to it yet')"); await p.click("#side >> text=Send test"); await p.toast("The test message was taken"); await p.click("#side [data-act=close]");
    same([got.length, JSON.parse(got[0]).Event], [1, "s3:TestEvent"]);
    // its form knows that there is a password, but not which
    await more("queue", "tgedit");
    same([await p.inputValue("dialog [name=key]"), await p.inputValue("dialog [name=password]"), await p.getAttribute("dialog [name=password]", "placeholder")], ["changes", "", "Unchanged"]);
    await p.shot("targets-edit"); await yes("Target saved");
    same(await p.evaluate(async () => (await look("admin", { manageFileTargets: "list" })).targets.map(t => [t.name, t.hasPassword, "password" in t])), [["queue", true, false]]);
    // one of each other kind can be made from its form
    for (const [kind, name, fields] of [["kafka", "stream", { host: "kafka.example.com", topic: "files" }], ["postgresql", "table", { host: "db.example.com", database: "shop", table: "file_events", user: "shop" }], ["amqp", "rabbit", { host: "rabbit.example.com", routingKey: "files" }]]) {
      await add(kind); await p.fill("dialog [name=name]", name);
      for (const [k, v] of Object.entries(fields)) await p.fill(`dialog [name=${k}]`, v);
      await yes("Target added"); await p.waitForSelector(`#tg-list tr:has-text("${fields.host}")`);
    }
    await add("webhook"); await p.fill("dialog [name=name]", "hook"); await p.fill("dialog [name=url]", "https://shop.example/<b>x"); await p.click("dialog button.main");
    await p.waitForSelector("dialog:has-text('Copy the secret now')"); same(/^[0-9a-f]{64}$/.test((await p.textContent("dialog .copy code")).trim()), true);
    await p.click("text=I have the secret");
    same(await p.locator("#tg-list tbody tr").count(), 5);
    // a rule of the bucket: only copies and what is deleted
    await settingsTab(p);
    await p.click("[data-act=bsnewgoal]"); await p.selectOption("dialog [name=target]", "queue");
    for (const w of ["Post", "CompleteMultipartUpload", "Copy"]) await p.uncheck(`dialog [value="s3:ObjectCreated:${w}"]`);
    await p.fill("dialog [name=prefix]", "images/"); await yes("Rule saved");
    const rules = () => p.evaluate(async () => (await askTells("list")).addresses.map(a => [a.target, a.events, a.prefix || ""]));
    same(await rules(), [["queue", ["s3:ObjectCreated:Put", "s3:ObjectRemoved:*"], "images/"]]);
    await p.waitForSelector(".bs-tell:has-text('Uploaded or deleted')");
    await p.evaluate(() => fetch(fileUrl("images/a.png", "&type=image/png"), { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: "x" }));
    for (let i = 0; i < 100 && got.length < 2; i++) await wait(50);
    same([got.length, JSON.parse(got[1]).Key], [2, "photos/images/a.png"]);
    await p.click("[data-act=bsgoal]"); await p.shot("targets-rule"); await p.click("#side >> text=Change"); await p.check('dialog [value="s3:ObjectCreated:Copy"]'); await p.check('dialog [value="s3:ObjectCreated:Post"]'); await p.check('dialog [value="s3:ObjectCreated:CompleteMultipartUpload"]'); await yes("Rule saved");
    same((await rules())[0][1].sort(), ["s3:ObjectCreated:*", "s3:ObjectRemoved:*"]);
    // paused: what comes waits, and is sent afterwards
    await p.screen("targets");
    await more("queue", "tgon"); await p.toast("Paused");
    await p.evaluate(() => { F.bucket = "photos"; return fetch(fileUrl("images/b.png", "&type=image/png"), { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: "x" }) });
    await p.waitForSelector("#tg-list tr:has-text('queue') td.n b:text-is('1')"); same(got.length, 2);
    await p.shot("targets");
    await more("queue", "tgon"); await p.toast("Resumed");
    for (let i = 0; i < 100 && got.length < 3; i++) await wait(50);
    same(JSON.parse(got[2]).Key, "photos/images/b.png");
    // one that is used stays
    await more("queue", "tgdelete"); await wrong("still used by the bucket photos"); await p.click("dialog >> text=Cancel");
    await settingsTab(p); await p.click("[data-act=bsgoal]"); await p.click("#side >> text=Delete"); await yes("Rule deleted", true);
    await p.screen("targets"); await more("queue", "tgdelete"); await yes("Target deleted", true);
    same(await p.locator("#tg-list tbody tr").count(), 4);
    // and all of it fits, in both themes
    await p.evaluate(() => askTells("create", { bucket: "photos", target: "hook" }));
    const cookies = await p.context().cookies();
    await ended(p);
    await Promise.all(["light", "dark"].flatMap(theme => [1360, 768, 390].map(async width => {
      const p = await open(server, { width, theme });
      await p.context().addCookies(cookies); await p.reload(); await p.waitForSelector(".tiles");
      const fits = async what => { same([what, theme, width, await p.evaluate(() => Math.max(0, document.documentElement.scrollWidth - innerWidth)), await p.evaluate(contrast)], [what, theme, width, 0, []]); await p.shot(`${what}-${theme}-${width}`) };
      await p.screen("targets"); await fits("targets");
      await p.click("main >> text=Add target"); await p.click("#pop [data-arg=postgresql]"); await wait(300); await fits("targets-form"); await p.click("dialog .end [data-act=cancel]");
      await settingsTab(p); await p.locator("[data-group=Events]").scrollIntoViewIfNeeded(); await fits("targets-events");
      await ended(p);
    })));
    redis.close();
  },

  async "locked files: a bucket that locks, dates, holds, and versions that can't be deleted"() {
    const free = await freePort(), server = await serve("--auth", "--s3", `127.0.0.1:${free}`), p = await begin(server, "buckets");
    const yes = async (toast, danger) => { await p.click(`dialog button.${danger ? "danger" : "main"}`); await p.toast(toast) }, wrong = async t => { await p.click("dialog form .end button:last-child"); await p.waitForSelector(`dialog .err:has-text("${t}")`) }, off = () => p.click("dialog >> text=Cancel");
    const date = days => p.evaluate(days => lkDay(new Date(Date.now() + days * DAY)), days), lockOf = version => p.evaluate(version => askFiles("card", { bucket: F.bucket, key: "a.txt", ...version && { version } }).then(r => { const l = r.file.lock; return l ? [l.mode || "", l.until ? lkDay(l.until) : "", l.held] : null }), version);
    const put = () => p.evaluate(async () => { const r = await fetch(fileUrl("a.txt"), { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: "hello" }); if (!r.ok) throw Error(await r.text()); await newFolder() });
    // one that is made with it, and one that gets it later, with versioning
    await p.click("[data-act=newbucket]"); await p.fill("dialog [name=bucket]", "records"); await p.check("dialog [name=locks]"); await p.shot("locks-new-bucket"); await yes("Bucket created");
    await p.click("[role=tab]:text('Settings')"); await p.waitForSelector(".bs-page");
    same([await setting(p, "versions"), await setting(p, "locks"), await p.locator("[data-act=bsversions]").count()], ["on", {}, 0]);
    await p.evaluate(() => askFiles("make", { bucket: "later" }));
    await settingsTab(p); await p.evaluate(async () => { await loadBuckets(); openBucket("later"); return toBucket("settings") });
    await p.waitForSelector("text=Files in this bucket can't be locked"); await p.click("[data-act=lkon]");
    await p.fill("dialog [name=span]", "0"); await wrong("whole number"); await p.fill("dialog [name=span]", "101"); await p.selectOption("dialog [name=unit]", "years"); await wrong("too long");
    await p.fill("dialog [name=span]", "7"); await p.check("dialog [value=compliance]", { force: true }); await p.shot("locks-turn-on"); await yes("Object lock is on");
    same([await setting(p, "versions"), await setting(p, "locks"), await p.locator("[data-act=bsversions]").count()], ["on", { mode: "compliance", years: 7 }, 0]);
    await p.waitForSelector("text=Locked for 7 years, compliance mode"); await p.shot("locks-settings");
    await p.click("[data-act=lkusual]"); same([await p.inputValue("dialog [name=span]"), await p.inputValue("dialog [name=unit]"), await p.isChecked("dialog [value=compliance]")], ["7", "years", true]);
    await p.selectOption("dialog [name=unit]", "days"); await p.check("dialog [value=governance]", { force: true }); await yes("Saved");
    same(await setting(p, "locks"), { days: 7, mode: "governance" });
    // a version that its bucket has locked: shorter and longer, and held
    await p.evaluate(() => toBucket("files")); await put();
    await p.click("#fblist tr:has-text('a.txt')"); await p.waitForSelector("#side:has-text('Governance')");
    same(await lockOf(), ["governance", await date(7), false]);
    await p.waitForSelector("#olds:has-text('Locked until')"); await p.shot("locks-panel");
    await p.click("#side [data-act=lkuntil]"); await p.fill("dialog [name=until]", await date(3)); await yes("Locked until"); same(await lockOf(), ["governance", await date(3), false]);
    await p.click("#side [data-act=lkhold]"); await yes("on legal hold"); same(await lockOf(), ["governance", await date(3), true]);
    await put(); await p.evaluate(() => openFile("a.txt"));
    const old = await p.evaluate(() => askFiles("versions", { bucket: F.bucket, key: "a.txt" }).then(r => r.files[1].version)), oldRow = "#olds .f-did:not(.here)";
    await p.click(`${oldRow} [data-act=endversion]`); await p.waitForSelector("dialog:has-text('On legal hold')"); await p.click("dialog button.main");
    await p.click(`${oldRow} [data-act=oldfile]`); await p.waitForSelector("#side:has-text('An older version')");
    await p.click("#side [data-act=lkhold]"); await yes("The hold is taken off"); same(await lockOf(old), ["governance", await date(3), false]);
    await p.waitForSelector("#side:has-text('An older version')");
    // the soft lock can be passed by, but only by saying so
    await p.click("#side .doing [data-act=endversion]"); await wrong("This version is locked"); await p.shot("locks-delete"); await p.check("dialog [name=past]"); await yes("Version deleted", true);
    // the firm one only grows
    await p.evaluate(() => openFile("a.txt")); await p.click("#side [data-act=lkuntil]"); await p.fill("dialog [name=until]", await date(20)); await p.check("dialog [value=compliance]", { force: true }); await yes("Locked until");
    await p.click("#side [data-act=lkuntil]"); same(await p.locator("dialog [name=mode]:visible").count(), 0); await p.shot("locks-firm"); await p.fill("dialog [name=until]", await date(5)); await wrong("Nobody can end that before"); await off();
    same([await lockOf(), await p.evaluate(() => askFiles("versions", { bucket: F.bucket, key: "a.txt" }).then(r => askFiles("endVersion", { bucket: F.bucket, key: "a.txt", version: r.files[0].version, past: true })).then(() => "gone", e => /nobody can end that/.test(e.message)))], [["compliance", await date(20), false], true]);
    // deleting the file only hides it, and so its version is still there
    await p.evaluate(() => askFiles("remove", { bucket: F.bucket, keys: ["a.txt"] })); same(await p.evaluate(() => askFiles("versions", { bucket: F.bucket, key: "a.txt" }).then(r => r.files.map(v => v.gone))), [true, false]);
    // whoever may only change files locks them, and ends no lock
    await p.evaluate(() => fetch(fileUrl("b.txt"), { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: "x" }).then(r => r.text()));
    await p.run('{ createRole: "files", privileges: [{ resource: { db: "kalkidb_files", collection: "" }, actions: ["find", "insert", "update", "remove"] }], roles: [] }');
    await p.run('{ createUser: "writes", pwd: "a long password", roles: ["files"] }');
    const q = await openAs(server, "writes", "a long password"); q.refused = true;
    same(await q.evaluate(async () => {
      const bucket = "later", key = "b.txt", o = [], v = (await askFiles("versions", { bucket, key })).files[0].version, at = d => new Date(Date.now() + d * DAY), all = { bucket, key, version: v };
      for (const [what, m] of [["lock", { until: at(30), mode: "governance" }], ["lock", { until: at(2), mode: "governance" }], ["lock", { until: at(2), mode: "governance", past: true }], ["hold", { held: true }], ["hold", { held: false }], ["endVersion", {}], ["endVersion", { past: true }], ["make", { bucket: "mine", locks: true }]]) o.push(await askFiles(what, { ...all, ...m }).then(() => "yes", () => "no"));
      F.bucket = bucket; o.push(await askBucket("set", { setting: "locks", to: {}, stamp: (await askBucket("settings")).settings.locks.stamp }).then(() => "yes", () => "no")); return o;
    }), ["yes", "no", "no", "no", "no", "no", "no", "no", "no"]);
    // and on a phone
    await p.setViewportSize({ width: 390, height: 860 }); await p.evaluate(() => toBucket("settings")); await p.waitForSelector("[data-act=lkusual]"); await p.locator("[data-act=lkusual]").scrollIntoViewIfNeeded(); await p.shot("locks-phone");
    await ended(p);
  },
  async "a bucket is made with its settings, found, and deleted"() {
    const free = await freePort(), server = await serve("--auth", "--s3", `127.0.0.1:${free}`), p = await begin(server, "buckets");
    await p.click("[data-act=newbucket]");
    const hint = t => p.waitForSelector(`#bkhint:has-text("${t}")`);
    await p.fill("dialog [name=bucket]", "Photos"); await hint("lowercase letters");
    await p.fill("dialog [name=bucket]", "photos-"); await hint("begins and ends with");
    await p.fill("dialog [name=bucket]", "photos"); await hint(`http://localhost:${free}/photos`);
    // public only once that is confirmed, and nothing is made before
    await p.check("dialog [value=public]", { force: true });
    await p.check("dialog [name=versions]");
    await p.fill("dialog [name=bytes]", "1.5");
    await p.click("dialog button.main");
    await p.waitForSelector("#bksure:visible");
    same([await p.evaluate(() => document.activeElement.name), await p.evaluate(async () => (await askFiles("buckets")).buckets.length)], ["sure", 0]);
    await p.check("dialog [name=sure]");
    await p.click("dialog button.main");
    await p.toast("Bucket created");
    await p.waitForSelector("h1:has-text('photos')");
    await p.waitForSelector(".bk-head:has-text('Public'):has-text('Versioning')");
    await p.evaluate(async () => { const r = await fetch(fileUrl("a.txt"), { method: "POST", headers: { "Content-Type": "application/octet-stream" }, body: "hello" }); if (!r.ok) throw Error(await r.text()) });
    same(await (await fetch(`http://127.0.0.1:${free}/photos/a.txt`)).text(), "hello");
    await p.click("[role=tab]:text('Settings')"); await p.waitForSelector(".bs-page");
    same([await setting(p, "versions"), await setting(p, "most"), (await setting(p, "public")).read], ["on", { bytes: 1500000000 }, [""]]);
    // the list: found by a part of the name and by access, and sorted
    await p.evaluate(async () => { for (const bucket of ["invoices", "zebra"]) await askFiles("make", { bucket }) });
    await p.screen("buckets");
    const shown = () => p.locator("#bklist tbody tr[data-act]").evaluateAll(l => l.map(r => r.dataset.arg));
    same(await shown(), ["invoices", "photos", "zebra"]);
    await p.click("[data-act=bksort][data-arg=size]"); same([(await shown())[0], await p.getAttribute("#bklist th:has([data-arg=size])", "aria-sort")], ["photos", "descending"]);
    await p.click("[data-act=bksee][data-arg=public]"); same(await shown(), ["photos"]);
    await p.click("[data-act=bksee][data-arg=all]");
    await p.fill("#bkq", "zeb"); same(await shown(), ["zebra"]);
    await p.fill("#bkq", "nothing"); await p.waitForSelector("text=No bucket matches");
    await p.fill("#bkq", "zeb");
    // with the keyboard alone: the menu of a row, and in it to the last entry
    await p.focus("#bklist [data-menu]");
    await p.keyboard.press("Enter"); await p.waitForSelector("#pop:popover-open");
    await p.keyboard.press("Escape"); same(await p.evaluate(() => document.activeElement.ariaLabel), "More for zebra");
    await wait(250);
    await p.keyboard.press("Enter"); await p.keyboard.press("End"); await p.keyboard.press("Enter");
    await p.fill("dialog input", "zebra"); await p.click("dialog button.danger"); await p.toast("Bucket deleted");
    await p.fill("#bkq", ""); same((await shown()).sort(), ["invoices", "photos"]);
    // from one bucket to another in the head
    await p.click("tr[data-arg=photos] .bk-opener"); await p.click(".bk-pick"); await p.click("#pop [data-arg=invoices]");
    await p.waitForSelector("h1:has-text('invoices')");
    // the address says where one is: for a reload, for "Back", and for a link that someone has sent
    const at = () => p.evaluate(() => location.hash);
    same(await at(), "#files/invoices/");
    await p.click("[role=tab]:text('Settings')"); await p.waitForSelector(".bs-page"); same(await at(), "#buckets/invoices/settings");
    await p.reload(); await p.waitForSelector(".bs-page"); await p.waitForSelector("h1:has-text('invoices')");
    await p.goBack(); await p.waitForSelector("[role=tab][aria-selected=true]:text('Files')"); await p.waitForSelector("h1:has-text('invoices')");
    await p.evaluate(() => { location.hash = "#buckets/gone/settings" }); await p.waitForSelector("text=There is no such bucket");
    await p.evaluate(() => { location.hash = "#buckets/monitoring" }); await p.waitForSelector("#storetiles");
    await p.click("[role=tab]:text('Buckets')"); same(await at(), "#buckets"); same(await p.getAttribute("tr[data-arg=photos] a", "href"), "#files/photos/");
    await ended(p);
  },
  async "settings of a bucket in both themes and at every width"() {
    const free = await freePort(), server = await serve("--auth", "--s3", `127.0.0.1:${free}`), first = await begin(server);
    const key = await first.evaluate(async () => { for (const bucket of ["photos", "a-bucket-with-quite-a-long-name-for-one"]) await askFiles("make", { bucket }); const r = await askS3Keys("create", { label: "Website of the shop", access: [{ bucket: null, level: "write" }] }); return [r.id, r.secret] });
    await begun(free, key, "films/a-film-with-quite-a-long-name-of-the-summer-in-the-mountains.mp4", ["x".repeat(900000), "y".repeat(400000)]);
    await begun(free, key, "backup.tar");
    const cookies = await first.context().cookies();
    await ended(first);
    for (const theme of ["light", "dark"]) for (const width of [1360, 768, 390, 360]) {
      const p = await open(server, { width, theme });
      await p.context().addCookies(cookies);
      await p.context().addInitScript(standIn);
      await p.reload();
      await p.waitForSelector(".tiles");
      await p.screen("files");
      await p.evaluate(async () => {
        openBucket("photos"); await toBucket("settings");
        const all = { cors: [{ origins: ["https://shop.example", "http://localhost:3000"], methods: ["GET", "HEAD", "PUT", "POST"], headers: ["*"], shown: ["ETag"], age: 3600 }], versions: "on", public: { read: ["images/"], list: true, index: "index.html" }, most: { bytes: 1600000n, files: 1000n }, tags: [["team", "web"], ["costs", "marketing"]],
          rules: [{ id: "Old logs", on: true, prefix: "logs/", days: 30, oldDays: 7, oldKept: 3 }, { id: "Unfinished uploads", on: false, partsDays: 2 }] };
        for (const [k, to] of Object.entries(all)) await askBucket("set", { setting: k, to, stamp: BS.settings[k].stamp, sure: "photos" });
        await askTells("create", { url: "https://shop.example/files-changed", events: ["stored", "deleted"], prefix: "images/" });
        await again();
      });
      const fits = async what => { same([what, theme, width, "too wide by", await p.evaluate(() => Math.max(0, document.documentElement.scrollWidth - innerWidth))], [what, theme, width, "too wide by", 0]); const faint = await p.evaluate(contrast); same([what, theme, width, faint], [what, theme, width, []]) };
      await fits("settings");
      if (shots) await p.screenshot({ path: `${shots}/settings-${theme}-${width}.png`, fullPage: true });
      for (const [act, name] of [["bscors", "websites"], ["bsrule", "rule"], ["bspublic", "public"], ["bsmost", "limit"], ["bstags", "tags"], ["bsnewtell", "address"]]) {
        await p.click(`main [data-act=${act}] >> nth=0`);
        await p.waitForSelector("dialog[open]");
        await fits("the form for " + name);
        await p.click("dialog .end [data-act=cancel]");
      }
      await ended(p);
    }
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
        if (s === "collections") await p.waitForSelector(width > 620 ? "tr[data-row]" : ".x-item[data-row]");
        same([s, theme, width, "too wide by", await p.evaluate(() => Math.max(0, document.documentElement.scrollWidth - innerWidth))], [s, theme, width, "too wide by", 0]);
        const faint = await p.evaluate(contrast);
        same([s, theme, width, faint], [s, theme, width, []]);
        await p.shot(`${s}-${theme}-${width}`);
        if (s === "collections") for (const t of ["search", "pipeline", "fields", "details"]) {
          await p.evaluate(t => ACT.xtab(t), t);
          await wait(150);
          same([t, theme, width, await p.evaluate(() => Math.max(0, document.documentElement.scrollWidth - innerWidth)), await p.evaluate(contrast)], [t, theme, width, 0, []]);
        }
      }
      await bucketsTab(p, "Monitoring");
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

  async "live copies of a bucket on another server"() {
    const ports = [await freePort(), await freePort()], here = await serve("--auth", "--s3", `127.0.0.1:${ports[0]}`, "--bucketCopiesTo", "127.0.0.1"), there = await serve("--auth", "--s3", `127.0.0.1:${ports[1]}`);
    const keyOf = async (p, access) => p.evaluate(async access => { const r = await askS3Keys("create", { label: "Copies", access }); return [r.id, r.secret] }, access);
    const q = await begin(there, "overview");
    await q.evaluate(() => askFiles("make", { bucket: "photos-copy" }));
    const far = await keyOf(q, [{ bucket: "photos-copy", level: "write" }]), looks = await keyOf(q, [{ bucket: "photos-copy", level: "read" }]);
    const p = await begin(here, "overview");
    await p.evaluate(() => askFiles("make", { bucket: "photos" }));
    const near = await keyOf(p, [{ bucket: null, level: "manage" }]);
    const store = async (name, text = "x") => same((await s3(ports[0], near, "PUT", `/photos/${name}`, "", text)).status, 200);
    const gets = async name => (await s3(ports[1], far, "GET", `/photos-copy/${name}`)).status;
    const row = text => p.waitForSelector(`#bcrows .st-row:has-text("${text}")`), wrong = t => p.waitForSelector(`dialog .err:has-text(${JSON.stringify(t)})`), press = () => p.click("dialog .end button:last-child");
    for (let i = 0; i < 12; i++) await store(`2026/${i}.jpg`);
    await settingsTab(p);
    await p.waitForSelector("text=No copies on other servers");
    p.refused = true;
    await p.click("[data-act=bcnew]");
    await p.fill("dialog [name=url]", `http://127.0.0.1:${ports[1]}`); await p.fill("dialog [name=to]", "nowhere"); await p.fill("dialog [name=accessKey]", far[0]); await p.fill("dialog [name=secretKey]", far[1]);
    await press(); await p.waitForSelector("dialog .err:not([hidden])");
    await p.fill("dialog [name=to]", "photos-copy"); await p.fill("dialog [name=secretKey]", "wrong"); await press(); await wrong("secret");
    await p.fill("dialog [name=url]", "http://10.1.2.3"); await press(); await wrong("--bucketCopiesTo");
    await p.fill("dialog [name=url]", `http://127.0.0.1:${ports[1]}`); await p.fill("dialog [name=secretKey]", far[1]);
    await p.shot("copies-new"); await press(); await p.toast("Copying has started");
    await row("Up to date");
    same([await gets("2026/3.jpg"), await gets("2026/11.jpg")], [200, 200]);
    same((await p.content()).includes(far[1]), false);
    // what is deleted stays there, unless that is wanted
    await p.click("#bcrows [data-act=bccopy]"); await p.waitForSelector("#bcside [name=on]:checked");
    same(await s3(ports[0], near, "DELETE", "/photos/2026/1.jpg").then(r => r.status), 204);
    await p.click("#bcside [name=deletes]"); await p.toast("deleted there too");
    same(await s3(ports[0], near, "DELETE", "/photos/2026/2.jpg").then(r => r.status), 204);
    await until(p, () => BC.all[0].waiting == 0 && BC.all[0].deleted == 1);
    same([await gets("2026/1.jpg"), await gets("2026/2.jpg")], [200, 404]);
    await p.click("#side >> text=Test"); await p.toast("The other server is reached");
    await p.click("#side >> text=Compare now"); await p.toast("Comparing all files");
    // a pause, and all that came meanwhile
    await p.click("#bcside [name=on]"); await p.toast("Copying is paused"); await row("Paused");
    await store("late.jpg"); await row("1 file waiting"); same(await gets("late.jpg"), 404);
    await p.click("#bcside [name=on]"); await p.toast("Copying goes on"); await row("Up to date"); same(await gets("late.jpg"), 200);
    await p.shot("copies-side");
    // a key that may only read: the file and the reason are named, and the page says so on top
    await p.click("#side >> text=Change"); await p.fill("dialog [name=accessKey]", looks[0]); await press(); await wrong("needs its secret"); await p.fill("dialog [name=secretKey]", looks[1]); await press(); await p.toast("Saved");
    await store("<img src=x>.jpg".replace(/[<> =]/g, c => encodeURIComponent(c))); await row("1 file refused");
    await p.waitForSelector("#bcside .bc-files:has-text('AccessDenied')"); same(await p.locator("main img[src=x], #side img[src=x]").count(), 0);
    await p.click("#side >> text=Change"); await p.fill("dialog [name=accessKey]", far[0]); await p.fill("dialog [name=secretKey]", far[1]); await press(); await p.toast("Saved"); await row("Up to date");
    // the other side is gone
    await new Promise(r => { there.process.once("exit", r); there.process.kill("SIGKILL") }); there.ended = true; await store("while-away.jpg"); await row("Not reached"); await p.waitForSelector("#bcside .say:has-text('tried again by itself')");
    await p.shot("copies-away");
    await p.click("#side [data-act=close]"); await p.waitForSelector(".bs-nav [data-arg='Live copies'] .bad"); await p.evaluate(() => ACT.jump("Live copies")); await p.shot("copies-list");
    await p.setViewportSize({ width: 390, height: 860 }); await p.emulateMedia({ colorScheme: "dark" }); await wait(200); await p.evaluate(() => ACT.jump("Live copies")); same(await p.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true); await p.shot("copies-phone");
    await p.click("#bcrows [data-act=bccopy]"); await p.waitForSelector("#bcside"); await wait(300); await p.shot("copies-phone-side");
    await p.setViewportSize({ width: 1360, height: 860 }); await p.emulateMedia({ colorScheme: "light" });
    // rules that a program has set are shown, and not changed here
    const xml = (id, n, prefix, more) => `<Rule><ID>${id}</ID><Priority>${n}</Priority><Status>Enabled</Status><Filter><Prefix>${prefix}</Prefix></Filter><DeleteMarkerReplication><Status>${more}</Status></DeleteMarkerReplication><Destination><Bucket>arn:aws:s3:::photos-copy</Bucket></Destination></Rule>`;
    same((await s3(ports[0], near, "PUT", "/photos", "replication=", `<ReplicationConfiguration><Role>x</Role>${xml("one", 1, "a/", "Enabled")}${xml("two", 2, "b/", "Disabled")}</ReplicationConfiguration>`)).status, 200);
    await row("By 2 rules"); await p.click("#bcrows [data-act=bccopy]"); await p.waitForSelector("#bcside tr:has-text('two'):has-text('Not copied')"); same(await p.locator("#bcside [name=deletes]").count(), 0);
    await p.click("#side [data-act=bcdrop]"); await press(); await p.toast("The copy is deleted here"); await p.waitForSelector("text=No copies on other servers");
    await p.screen("changes"); await p.waitForSelector("text=Changed the copies of a bucket");
    q.wrong = []; await ended(q); await ended(p);
  },
  async "temporary keys for files"() {
    const at = await freePort(), server = await serve("--auth", "--s3", String(at)), p = await begin(server, "buckets/keys");
    await p.evaluate(() => askFiles("make", { bucket: "photos" }));
    await p.run('{ createUser: "looks", pwd: "looks", roles: [{ role: "read", db: "kalkidb_files" }] }');
    await p.evaluate(() => again());
    same(await p.textContent(".tk-none"), "None now. This list has those that this server made or was shown since it started.");
    // one is made, and its three parts are shown once
    await p.click("[data-act=tempnew]");
    await p.fill("#dlg [name=label]", "Phone <7>");
    await p.fill("#dlg [name=folder]", "/uploads/");
    await p.click("#dlg .end button.main");
    await p.waitForSelector("#dlg .err:has-text('Choose the bucket')");
    await p.selectOption("#dlg [name=bucket]", "photos");
    await p.check("#dlg [name=may][value=put]");
    await p.selectOption("#dlg [name=seconds]", "900");
    await p.shot("temporary-new");
    await p.click("#dlg .end button.main");
    await p.waitForSelector("#dlg:has-text('Session token')");
    await p.shot("temporary-made");
    const [id, secret, token] = await p.$$eval("#dlg .copy code", all => all.map(e => e.textContent));
    same([/^KALKT\w{15}$/.test(id), secret.length, token.length > 200], [true, 40, true]);
    await p.click("#dlg .end button.main");
    const row = `#tempkeys tr:has-text("${id}")`;
    same((await p.$$eval(`${row} td`, all => all.map(e => e.textContent))).slice(0, 4), [`Phone <7>${id}`, "adminUser", "14 minutes", "0"]);
    same(await p.evaluate(async s => { await again(); return document.body.innerHTML.includes(s) }, secret), false);
    // a request signed with it, as a program would: it stores in its folder and nowhere else
    const send = async (key, method = "PUT") => {
      const sha = x => createHash("sha256").update(x).digest("hex"), mac = (k, x) => createHmac("sha256", k).update(x).digest(), body = method === "PUT" ? "x" : "", time = new Date().toISOString().replace(/[-:]|\.\d+/g, ""), scope = `${time.slice(0, 8)}/us-east-1/s3/aws4_request`;
      const h = { host: `127.0.0.1:${at}`, "x-amz-content-sha256": sha(body), "x-amz-date": time, "x-amz-security-token": token }, names = Object.keys(h).join(";");
      const text = `AWS4-HMAC-SHA256\n${time}\n${scope}\n${sha(`${method}\n/photos/${key}\n\n${Object.entries(h).map(([k, v]) => `${k}:${v}\n`).join("")}\n${names}\n${sha(body)}`)}`;
      const signature = mac(scope.split("/").reduce(mac, "AWS4" + secret), text).toString("hex");
      return (await fetch(`http://127.0.0.1:${at}/photos/${key}`, { method, headers: { ...h, authorization: `AWS4-HMAC-SHA256 Credential=${id}/${scope}, SignedHeaders=${names}, Signature=${signature}` }, ...body && { body } })).status;
    };
    same([await send("uploads/a"), await send("uploads/a", "GET"), await send("b")], [200, 403, 403]);
    await until(p, `$('#tempkeys tr td.n')?.textContent === "3"`);
    await p.shot("temporary-list");
    await p.click("[data-act=temphow]");
    await p.waitForSelector("#dlg:has-text('assume-role-with-web-identity')");
    await p.shot("temporary-programs");
    await p.click("#dlg .end button.main");
    // ended early
    await p.click(`${row} [data-act=tempend]`);
    await p.click("#dlg .end button.danger");
    await p.toast("Ended.");
    await p.waitForSelector(".tk-none");
    same(await send("uploads/a"), 400);
    // a lasting key ends all that came from it
    await p.run('{ manageS3Keys: "create", label: "shop", access: [{ bucket: "photos", level: "read" }] }');
    await p.evaluate(() => again());
    await p.click("[data-act=s3key]");
    await p.click("[data-act=tempendall]");
    await p.click("#dlg .end button.danger");
    await p.toast("Ended.");
    same(p.wrong, []);
    // who may see no keys makes some for themselves, and none that writes
    const q = await openAs(server, "looks", "looks");
    await q.screen("buckets/keys");
    await q.click("[data-act=tempnew]");
    same(await q.$$eval("#dlg [name=may]", all => all.map(e => e.value)), ["read", "get"]);
    await q.fill("#dlg [name=label]", "mine");
    await q.click("#dlg .end button.main");
    await q.click("#dlg:has-text('Session token') .end button.main");
    await q.waitForSelector("#tempkeys tr:has-text('mine')");
    same(q.wrong, []);
    for (const [name, width, theme] of [["phone", 360, "light"], ["dark", 1360, "dark"]]) {
      const r = await p.context().browser().newContext({ viewport: { width, height: 860 }, colorScheme: theme, storageState: await p.context().storageState() }), t = await r.newPage();
      await t.goto(server.base + "/#buckets/keys");
      await t.waitForSelector("#tempkeys tr:has-text('mine')");
      same(await t.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
      if (shots) await t.screenshot({ path: `${shots}/temporary-${name}.png`, fullPage: true });
      await t.click("[data-act=tempnew]");
      if (shots) await t.waitForTimeout(400), await t.screenshot({ path: `${shots}/temporary-${name}-new.png` });
    }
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

  async "the overview: numbers that open charts, health, and what is stored"() {
    const server = await serve(), p = await open(server);
    // with nothing stored yet, it says how to begin
    await p.waitForSelector(".ov-start h2:text('Your server is ready')");
    same(await p.locator(".ov-start button").allInnerTexts(), ["Show the code", "New collection", "New bucket"]);
    same(await p.locator("#health .ov-check:has-text('Sign-in is off') .warn").count(), 1);
    await p.shot("overview-empty");
    await p.run(`{ insert: "birds", documents: [${Array.from({ length: 50 }, (_, i) => `{ _id: ${i} }`)}] }`, "<b>zoo");
    await p.evaluate(() => askFiles("make", { bucket: "photos" }));
    await p.screen("users"); await p.screen("overview");
    same(await p.locator(".ov-start").count(), 0);
    same([await p.locator("tr[data-act=ovdb] b").innerText(), await p.locator("#stored tr[data-act=storebucket] b").innerText()], ["<b>zoo", "photos"]);
    // each number opens its chart
    for (const [k, line] of [["time", "Reads"], ["net", "Out"], ["memory", "Own memory"]]) {
      await p.click(`.ov-numbers [data-arg=${k}]`);
      await p.waitForSelector(`#ovchart [data-chart=${k}] .legend:has-text('${line}')`);
      same(await p.locator(".ov-numbers [aria-pressed=true]").getAttribute("data-arg"), k);
    }
    // a row keeps the focus while the table is written anew
    for (let i = 0; i < 40 && !await p.locator("#hot tr[data-act=open]").count(); i++) { await p.run(`{ find: "birds" }`, "<b>zoo"); await wait(300) }
    await p.focus("#hot tr[data-act=open]");
    for (let i = 0; i < 7; i++) { await p.run(`{ find: "birds" }`, "<b>zoo"); await wait(900) }
    same(await p.evaluate(() => document.activeElement.dataset.arg), "<b>zoo.birds");
    await p.click("button:text('Pause')");
    await p.waitForSelector("#ovnote:has-text('Paused at')");
    await p.click("button:has-text('24 hours')");
    await p.waitForSelector("#ovnote:has-text('Recording since')");
    // no number is cut off, however long it is
    for (const w of [1440, 1280, 1180, 1100, 768, 390]) {
      await p.setViewportSize({ width: w, height: 900 });
      same([w, ...await p.evaluate(() => {
        for (const b of $$(".ov-numbers button")) { b.children[1].textContent = "38,618/s"; b.children[2].textContent = "Peak 38,618/s" }
        return [$$(".ov-numbers span, .ov-numbers b").filter(e => e.scrollWidth > e.clientWidth).map(e => e.textContent), document.documentElement.scrollWidth > innerWidth];
      })], [w, [], false]);
    }
    await p.setViewportSize({ width: 1360, height: 860 });
    await p.screen("overview");
    await p.click("tr[data-act=ovdb]");
    await p.waitForSelector("h1:has-text('<b>zoo')");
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
    // which part of them is shown stands in the address, and is there again after going back
    await p.click("[data-act=qkind]:text('Reads')");
    await p.waitForFunction(() => location.hash === "#slow-queries/?kind=reads");
    await p.click("tr[data-act=slow]:has-text('Full scan')");
    await p.waitForSelector("text=This index would help");
    await p.waitForSelector(".q-step:has-text('COLLSCAN')");
    await p.click("[data-act=qmeasure]");
    await p.waitForSelector("text=/Measured now: .* 160,000 documents read, [0-9]+ found/");
    await p.shot("slow-query");
    await p.goBack();
    await p.waitForSelector("[data-act=qkind][aria-pressed=true]:text('Reads')");
    // an operation of the chart, by keyboard
    await p.focus("[data-dots] svg");
    await p.keyboard.press("ArrowLeft");
    await p.waitForSelector("[data-dots] .tip:has-text('shop.orders')");
    await p.keyboard.press("Enter");
    await p.waitForSelector("h2:has-text('The run at')");
    await p.screen("slow-queries");
    // why something took long: it had to wait for a transaction, a lock or the disk
    await p.click("[data-act=qtab][data-arg=waits]");
    same(/The server's own work[^]*Flushing to disk/.test(await p.innerText("main")), true);
    await p.click("button:text('Create index')");
    await until(p, async () => (await list("shop", { listIndexes: "orders" })).some(i => i.name === "city_1"));
    // one that would never end
    const other = await open(server), endless = other.run(`{ find: "orders", filter: { $where: "while (true) {}" } }`, "shop").catch(e => e.message);
    await p.screen("connections");
    // all about it, and about the program that it comes from
    await p.click("tr:has-text('while (true)') [data-act=cxop]");
    await p.waitForSelector("#cx-op:has-text('Waits for a lock')");
    await p.click("#side [data-act=close]");
    await p.click("[data-act=cxpick]:not([data-arg=all])");
    await p.waitForSelector(".p-picks:has-text('1 operation')");
    await p.click("[data-act=cxnone]");
    await p.click("tr:has-text('while (true)') [data-act=stop]");
    await p.shot("stop");
    await p.click("dialog button.danger, dialog button.main");
    await p.toast("Operation stopped");
    same(/interrupted/.test(await endless), true);
    await ended(other);
    await p.screen("overview");
    await wait(5500);
    for (const r of ["1 hour", "24 hours", "Live"]) { await p.click(`button:has-text('${r}')`); await p.waitForSelector(`button[aria-pressed=true]:has-text('${r}')`); await wait(400); await p.shot("past-" + r[0]); same(/NaN|undefined/.test(await p.innerText("main")), false) }
    await ended(p);
  },

  async "alerts: what is looked at, and who is told"() {
    const server = await serve("--auth"), p = await begin(server, "alerts");
    await p.waitForSelector(".empty:has-text('Nobody is told yet')");
    await p.fill("[name=value_disk]", "1");
    await p.uncheck("[name=on_backup]");
    // what a limit would do shows before it is saved
    await p.waitForSelector("#al-see-disk:has-text('Over the limit')");
    await p.waitForSelector(".p-keep:has-text('2 changes not saved')");
    await p.click("[data-form=alrules] button.main");
    await p.toast("Saved");
    await p.waitForSelector("[data-almark=backup]:has-text('Off')");
    same(await p.locator(".p-keep:visible").count(), 0);
    await p.click(".head [aria-haspopup=menu], .empty [aria-haspopup=menu]");
    await p.click("#pop [data-act=aladd][data-arg=webhook]");
    await p.fill("dialog [name=name]", "Desk");
    await p.fill("dialog [name=url]", "http://127.0.0.1:9/alerts");
    await p.uncheck("dialog [name=test]");
    await p.click("dialog button.main");
    await p.click("dialog:has-text('Signing secret') button.main");
    // nobody listens there: the channel says so, and its menu changes it
    await p.click("[data-act=altest]");
    await p.waitForSelector(".al-went:has-text('Not delivered')");
    await p.shot("alerts");
    await p.click(".al-list [aria-haspopup=menu]");
    await p.click("#pop [data-act=aldelete]");
    await p.click("dialog button.danger");
    await p.waitForSelector(".empty:has-text('Nobody is told yet')");
    // one for email asks in steps, and shows all of it before it is saved
    await p.click(".head [aria-haspopup=menu], .empty [aria-haspopup=menu]");
    await p.click("#pop [data-act=aladd][data-arg=email]");
    await p.fill("dialog [name=host]", "127.0.0.1");
    await p.fill("dialog [name=port]", "9");
    await p.click("dialog .end button.main");
    await p.fill("dialog [name=to]", "nobody");
    await p.fill("dialog [name=from]", "kalkidb@example.com");
    await p.click("dialog .end button.main");
    await p.waitForSelector("dialog .err:has-text('nobody is not an email address')");
    await p.fill("dialog [name=to]", "ops@example.com, me@example.com");
    await p.click("dialog .end button.main");
    await p.waitForSelector("dialog dd:has-text('ops@example.com, me@example.com')");
    await p.shot("alerts-email");
    await p.click("dialog .end button.main");
    await p.waitForSelector(".al-went:has-text('Not delivered')");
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
    await p.click("[data-act=qtab][data-arg=waits]");
    await p.waitForSelector("td:has-text('The lock of fsync')");
    await p.shot("waits");
    await p.click("[data-act=qtab][data-arg=queries]");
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
    await p.waitForSelector("text=The set has not begun");
    await p.shot("replica-set-new");
    await p.run(`{ replSetInitiate: { _id: "r", members: [{ _id: 0, host: "127.0.0.1:${server.port}" }] } }`);
    await wait(1500);
    await p.click("text=Refresh");
    await p.waitForSelector(`text=127.0.0.1:${server.port}`);
    await p.waitForSelector("text=/primary/i");
    await p.shot("replica-set");
    await ended(p);
  },
  async "replica set members from the page"() {
    const first = await serve("--replSet", "r"), second = await serve("--replSet", "r"), p = await open(first), at = s => `127.0.0.1:${s.port}`;
    await p.waitForSelector("main .head h1");
    p.refused = true;   // the set has no members yet
    await p.screen("replication");
    await p.click("[data-act=rsbegin]");
    await p.fill("dialog [name=host]", at(first));
    await p.click("dialog button.main");
    await p.click("[data-act=rsadd]", { timeout: 20000 });
    await p.fill("dialog [name=host]", at(first));
    await next(p);
    await p.waitForSelector("dialog .err:has-text('is in the set already')");
    await p.fill("dialog [name=host]", at(second));
    await next(p, 2);
    await p.waitForSelector("dialog :text('2 votes are no safer than 1')");
    await next(p);
    await p.waitForSelector(`.y-node:has-text("${at(second)}"):has-text("Secondary")`, { timeout: 30000 });
    await p.shot("replica-set-two");
    // a failure is only tried out, and the settings say what they would do
    await p.click(`[data-act=rsfail][data-arg="${at(second)}"]`);
    await p.waitForSelector(".y-outcome:has-text('Writes stop')");
    await p.click("[data-act=rsfailnone]");
    await p.click(`[aria-label="Actions for ${at(second)}"]`);
    await p.click("#pop >> text=Settings");
    await p.click("dialog [name=votes]");
    await p.waitForSelector("#rs-effects:has-text('needs priority 0')");
    await p.fill("dialog [name=priority]", "0");
    await p.fill("dialog [name=tags]", "region: eu");
    await p.waitForSelector("#rs-effects ins:has-text('tags.region: eu')");
    await p.click("dialog button.main");
    await p.toast("Saved.");
    same(await p.evaluate(async () => { const m = (await look("admin", { replSetGetConfig: 1 })).config.members[1]; return [Number(m.votes), Number(m.priority), m.tags.region] }), [0, 0, "eu"]);
    await p.click(`[data-act=rsmember][data-arg="${at(second)}"]`);
    await p.waitForSelector("#side h3:text('Role in the set')");
    await p.click("#side [aria-label=Close]");
    await p.click(`[aria-label="Actions for ${at(second)}"]`);
    await p.click("#pop >> text=Remove from set");
    await p.fill("dialog [name=name]", at(second));
    await p.click("dialog button.danger");
    await p.toast("removed");
    same(await p.locator(".y-node").count(), 1);
    await ended(p);
  },

  async "a secondary shows its documents and offers no changes"() {
    const first = await serve("--replSet", "r"), second = await serve("--replSet", "r"), p = await open(first), at = s => `127.0.0.1:${s.port}`;
    await p.waitForSelector("main .head h1");
    p.refused = true;   // the set has no members yet
    await p.run(`{ replSetInitiate: { _id: "r", members: [{ _id: 0, host: "${at(first)}" }] } }`);
    await p.waitForFunction(async () => (await look("admin", { hello: 1 })).isWritablePrimary, null, { timeout: 20000 });
    await p.run(`{ replSetReconfig: { _id: "r", version: 2, members: [{ _id: 0, host: "${at(first)}" }, { _id: 1, host: "${at(second)}", priority: 0 }] } }`);
    await p.run('{ insert: "orders", documents: [{ _id: 1, status: "paid" }, { _id: 2, status: "open" }], writeConcern: { w: 2, wtimeout: 30000 } }', "shop");
    const q = await open(second);
    await q.waitForSelector("main .head h1");
    for (const tab of ["", "/search", "/pipeline", "/fields", "/indexes", "/details"]) {
      await q.screen("collections/shop/orders" + tab);
      await q.waitForSelector(".x-head :text('Read only')");
      same([tab, await q.locator("main .say.bad:visible").count(), await q.locator("main button:visible").evaluateAll(all => all.map(b => b.innerText.trim()).filter(t => /^(Add document|New index|New search index|Add rules|Delete)/.test(t)))], [tab, 0, []]);
    }
    await q.screen("collections/shop/orders");
    same(await q.locator("tr[data-row]").count(), 2);
    await ended(q); await ended(p);
  },

  async "a sharded cluster from its router"() {
    const config = await serve("--configsvr", "--replSet", "config"), shard = await serve("--shardsvr", "--replSet", "a");
    const router = await serve("--configdb", `config/127.0.0.1:${config.port}`);
    for (const [server, set, more] of [[config, "config", "configsvr: true, "], [shard, "a", ""]]) {
      const p = await open(server);
      await p.waitForSelector("main .head h1");
      await p.run(`{ replSetInitiate: { _id: "${set}", ${more}members: [{ _id: 0, host: "127.0.0.1:${server.port}" }] } }`);
      await p.context().close();
    }
    await wait(3000);
    const p = await open(router);
    await p.waitForSelector("main .head h1");
    await p.screen("sharding");
    await p.click("[data-act=shadd]");
    await p.fill("dialog [name=at]", `a/127.0.0.1:${shard.port}`);
    await p.click("dialog button.main");
    await p.toast("Shard a added");
    await p.run(`{ insert: "orders", documents: [${Array.from({ length: 60 }, (_, i) => `{ _id: ${i}, customer: ${i}, status: "${i % 3}" }`).join()}] }`, "shop");
    await p.click("[data-act=shshard]");
    await p.click("[data-act=shpickns][data-arg='shop.orders']");
    await next(p);
    await p.fill("dialog [name=key]", "{ status: 1 }");
    await p.waitForSelector("#sh-rate:has-text('Only 3 different values')");
    await p.click("dialog [data-act=shkey][data-arg='{ customer: 1 }']");
    await p.shot("sharding-key");
    await next(p);
    await p.waitForSelector("dialog :text('An index on the key is made first')");
    await next(p);
    await p.toast("shop.orders is sharded");
    await p.click("tr[data-act=shcoll]");
    await p.click("[aria-label='Actions for this chunk']");
    await p.click("#pop >> text=Split");
    await p.fill("dialog [name=at]", "{ customer: 10 }");
    await p.click("dialog button.main");
    await p.waitForSelector("h2:text('2 chunks')");
    await p.locator("[data-chunk='0']").dispatchEvent("click");
    await p.waitForSelector("#sh-on:has-text('From the beginning to 10')");
    await p.shot("sharding-chunks");
    await p.click("#sh-on [data-act=shmerge]");
    await p.click("dialog button.main");
    await p.waitForSelector("h2:text('1 chunk')");
    await p.screen("sharding/shop.none");
    await p.waitForSelector("text=shop.none isn't sharded");
    await p.screen("sharding");
    await p.click("[role=switch][name=balancer]");
    await p.toast("Balancer off");
    await p.shot("sharding");
    await ended(p);
  },

  async "validation rules of a collection: add, check, save and remove"() {
    const server = await serve(), p = await open(server);
    await p.run(`{ insert: "people", documents: [{ _id: 1, name: "Ada", born: 1815.0 }, { _id: 2 }] }`, "shop");
    const options = () => p.run(`{ listCollections: 1, filter: { name: "people" }, cursor: {} }`, "shop").then(r => r.replace(/\s+/g, " "));
    await p.screen("collections/shop/people/details");
    await p.click("[data-act=vredit]");
    await p.click("dialog [data-act=vrschema]");
    await p.click("dialog [data-act=vrcheck]");
    await p.waitForSelector("#vr-found:has-text(\"1 document doesn't follow\")");
    // Enter makes a new line, and doesn't save; a mistake is told, and nothing is saved
    await p.fill("dialog [name=rules]", "{ born: ");
    await p.press("dialog [name=rules]", "Enter");
    await p.click("dialog button.main");
    await p.waitForSelector("dialog .err:has-text('at character')");
    same((await options()).includes("validator"), false);
    await p.fill("dialog [name=rules]", "{ born: { $ne: 1.0 } }");
    await p.selectOption("dialog [name=action]", "warn");
    await p.press("dialog [name=rules]", "Control+Enter");
    await p.toast("Rules saved.");
    await p.waitForSelector("main section:has-text('accepted, and the log gets a warning') pre");
    // what was not touched stays as it is, with its types
    await p.click("[data-act=vredit]");
    same(await p.inputValue("dialog [name=rules]"), await p.evaluate(() => show(parse("{ born: { $ne: 1.0 } }"), true)));
    await p.selectOption("dialog [name=level]", "moderate");
    await p.click("dialog button.main");
    await p.waitForSelector("main section:has-text('followed the rules before')");
    const kept = await options();
    for (const part of ["$ne: 1.0", 'validationLevel: "moderate"', 'validationAction: "warn"']) same([part, kept.includes(part)], [part, true]);
    await p.click("[data-act=vrremove]");
    await p.click("dialog button.main");
    await p.toast("Rules removed.");
    await p.waitForSelector("main section:has-text('Any document is accepted.')");
    same((await options()).includes("validator"), false);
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
    if (![...e.childNodes].some(n => n.nodeType === 3 && n.textContent.trim()) || !e.checkVisibility({ opacityProperty: true, visibilityProperty: true }) || e.closest(":disabled, svg, [aria-hidden=true], .x-code textarea")) continue;   // (an editor's own text is clear, above the same text in colours)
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
  for (const s of servers) if (/panicked/.test(s.log) || gone(s.process) && !s.ended) { failed++; console.error("a server stopped or failed inside: " + s.log) }
} finally {
  await browser.close();
  for (const s of servers) {
    if (!gone(s.process)) { const exit = new Promise(r => s.process.on("exit", r)); s.process.kill(); await exit }   // one that has ended says so no more
    rmSync(s.home, { recursive: true });
  }
}
process.exit(failed ? 1 : 0);
