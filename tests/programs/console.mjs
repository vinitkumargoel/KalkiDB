#!/usr/bin/env node
// The dashboard's page Console in a real browser: what the lines do, that each command has the rights of who has signed in and no more, and
// that nothing of the machine can be reached from it. Needs Playwright, as dashboard.mjs does.
// usage: node tests/programs/console.mjs [--binary target/release/kalkidb] [--shots <folder>]
import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { fileURLToPath } from "node:url";
const { chromium } = createRequire(import.meta.url)("playwright");
const option = (name, or) => { const i = process.argv.indexOf("--" + name); return i > 0 ? process.argv[i + 1] : or };
const binary = option("binary", fileURLToPath(new URL("../../target/release/kalkidb", import.meta.url))), shots = option("shots");
if (shots) mkdirSync(shots, { recursive: true });
const wait = ms => new Promise(r => setTimeout(r, ms));
let failed = 0;
const check = (ok, what) => { if (!ok) { failed++; console.error("FAILED: " + what) } else console.log("ok  " + what) };

const servers = [], browser = await chromium.launch(), wrong = [];
async function serve(...options) {
  const free = () => new Promise(r => { const s = createServer().listen(0, "127.0.0.1", () => { const { port } = s.address(); s.close(() => r(port)) }) });
  const home = mkdtempSync(tmpdir() + "/console-"), port = await free(), at = await free();
  const process = spawn(binary, ["--dbpath", home, "--port", port, "--dashboard", `127.0.0.1:${at}`, ...options], { stdio: ["ignore", "ignore", "pipe"] });
  const server = { home, process, base: `http://localhost:${at}`, log: "" };
  servers.push(server);
  process.stderr.on("data", d => server.log += d);
  for (let i = 0; i < 500 && !server.log.includes("dashboard on"); i++) await wait(20);
  if (!server.log.includes("dashboard on")) throw Error("the server did not start: " + server.log);
  return server;
}
async function open(server, { width = 1360, theme = "light", user, pwd = "a long password", first = false } = {}) {
  const context = await browser.newContext({ viewport: { width, height: 860 }, colorScheme: theme });
  const p = await context.newPage();
  p.setDefaultTimeout(8000);
  p.on("pageerror", e => wrong.push(e.message));
  p.on("request", r => { if (!r.url().startsWith(server.base)) wrong.push("a request to elsewhere: " + r.url()) });
  await p.goto(server.base);
  if (first) { await p.fill("[name=pwd]", pwd); await p.click("form button.main"); await p.waitForSelector(".who", { state: "attached" }) }
  else if (user) { await p.evaluate(([user, pwd]) => api("signin", { user, db: "admin", pwd }), [user, pwd]); await p.reload(); await p.waitForSelector(".who", { state: "attached" }) }
  await p.goto(server.base + "/#console");
  await p.waitForSelector("#con-in");
  return p;
}
/** Types a line, and gives what it says once it is done. */
async function line(p, code) {
  const before = await p.locator(".con-entry").count();
  await p.fill("#con-in", code);
  await p.press("#con-in", "Enter");
  await p.waitForFunction(n => document.querySelectorAll(".con-entry").length > n && document.querySelector("#con-run button").dataset.act === "conrun", before, { timeout: 90000 });
  return (await p.locator(".con-entry").last().innerText()).replace(/^\S*>\n?/, "");
}

try {
  const server = await serve("--auth"), root = await open(server, { first: true });

  // what a shell does
  await line(root, "use shop");
  check((await root.textContent("#con-db")) === "shop>", "use changes the database of the prompt");
  check((await line(root, 'db.birds.insertMany(Array.from({ length: 45 }, (_, i) => ({ n: i, name: "heron " + i })))')).includes("insertedIds"), "insertMany");
  let out = await line(root, "db.birds.find({}, { _id: 0 }).sort({ n: 1 })");
  check(out.includes("heron 19") && !out.includes("heron 20'") && out.includes('Type "it" for more'), "find gives the first 20");
  check((await line(root, "it")).includes("heron 39"), "it gives the next ones");
  await line(root, "const two = db.birds.countDocuments({ n: { $lt: 2 } })");
  check((await line(root, "two + 1")).trim().endsWith("3"), "variables last from line to line");
  check((await line(root, 'for (let i = 0; i < 3; i++) print("line " + i)')).includes("line 2"), "loops and print");
  await root.fill("#con-in", "db.birds.countDocuments({");
  await root.press("#con-in", "Enter");
  await root.waitForFunction(() => document.querySelector("#con-in").value.endsWith("\n"));
  await root.type("#con-in", " n: 1 })");
  await root.press("#con-in", "Enter");
  await root.waitForFunction(() => document.querySelector("#con-in").value === "");
  check((await root.locator(".con-entry").last().innerText()).trim().endsWith("1"), "a line that isn't finished goes on in the next");
  await root.press("#con-in", "ArrowUp");
  check((await root.inputValue("#con-in")).includes("countDocuments"), "the arrow brings back the line before");
  await root.fill("#con-in", "db.bir");
  await root.press("#con-in", "Tab");
  await root.waitForFunction(() => document.querySelector("#con-in").value === "db.birds");
  check(true, "Tab completes the name of a collection");
  check((await line(root, "db.birds.updateOne({}, { n: 1 })")).includes("atomic operators"), "an error is told");
  check((await line(root, "}}")).includes("SyntaxError"), "a syntax error is told");
  check((await line(root, "show dbs")).includes("shop"), "show dbs");
  check((await line(root, "help")).includes("show collections"), "help");
  if (shots) await root.screenshot({ path: `${shots}/console.png` });

  // nothing of the machine
  check((await line(root, 'load("/etc/hostname")')).includes("reads no files"), "load reads nothing");
  check((await line(root, "JSON.stringify(process.env)")).includes("{}"), "the environment is empty");
  check((await line(root, 'connect("mongodb://localhost:1/x")')).includes("this server only"), "connect reaches nothing");
  check((await line(root, 'db.auth("admin", "x")')).includes("signed in to the dashboard"), "auth is refused");
  check((await line(root, "quit()")).includes("nothing to leave"), "quit does not end the server");
  check((await line(root, "typeof require + typeof fetch + typeof __load")).includes("undefinedundefinedfunction"), "no require, no fetch");

  // Stop ends a loop, and the session goes on
  await root.fill("#con-in", "while (true) {}");
  await root.press("#con-in", "Enter");
  await wait(700);
  await root.click("[data-act=constop]");
  await wait(500);
  check((await root.locator(".con-entry").last().innerText()).includes("Stopped"), "Stop");
  check((await line(root, "two")).trim().endsWith("2"), "the session is still there after Stop");
  await root.fill("#con-in", "while (true) { db.birds.findOne() }");
  await root.press("#con-in", "Enter");
  await wait(700);
  await root.click("[data-act=constop]");
  await wait(500);
  check((await line(root, "two")).trim().endsWith("2"), "Stop ends a loop of commands too");
  check((await line(root, 'let a = []; for (;;) a.push("x".repeat(1e6) + a.length)')).includes("memory"), "a line can't take all memory");
  check((await line(root, "typeof two")).includes("undefined"), "and the next line has a new session");

  // the rights of who has signed in, and no more
  await line(root, 'use admin');
  await line(root, 'db.createUser({ user: "reader", pwd: "another long password", roles: [{ role: "read", db: "shop" }] })');
  const reader = await open(server, { user: "reader", pwd: "another long password" });
  await line(reader, "use shop");
  check((await line(reader, "db.birds.countDocuments()")).trim().endsWith("45"), "a reader reads");
  check((await line(reader, "db.birds.insertOne({ n: -1 })")).includes("not authorized"), "a reader writes nothing");
  check((await line(reader, "db.birds.drop()")).includes("not authorized"), "a reader drops nothing");
  check((await line(reader, 'db.getSiblingDB("admin").system.users.find()')).includes("not authorized"), "a reader sees no users");
  check((await line(reader, 'db.adminCommand({ shutdown: 1 })')).includes("not authorized"), "a reader can't shut down");
  check((await line(reader, 'db.birds.aggregate([{ $out: "copy" }])')).includes("not authorized"), "nor write through a pipeline");
  // another one's page, with the same number, is another console
  await line(root, "var mine = 'of root'");
  const id = await root.evaluate(() => new Promise(r => { const real = fetch; window.fetch = (u, o) => { if (u === "/api/console") { r(decode(o.body).id); window.fetch = real } return real(u, o) }; ACT.conexample("1") }));
  const theirs = await reader.evaluate(async id => decode(new Uint8Array(await (await fetch("/api/console", { method: "POST", headers: { "Content-Type": "application/bson" }, body: encode({ id, code: "typeof mine" }) })).arrayBuffer())).out, id);
  check(theirs === "undefined", "a console belongs to its user: " + theirs);
  // a role that is taken away is gone with the next line
  await line(root, 'db.revokeRolesFromUser("reader", [{ role: "read", db: "shop" }])');
  check((await line(reader, "db.birds.countDocuments()")).includes("not authorized"), "a revoked role is gone at once");
  // who is signed out gets nothing
  const out_ = await reader.evaluate(async () => { await api("signout"); return (await fetch("/api/console", { method: "POST", headers: { "Content-Type": "application/bson" }, body: encode({ id: "x", code: "1" }) })).status });
  check(out_ === 401, "signed out: " + out_);

  for (const [name, o] of [["dark", { theme: "dark" }], ["phone", { width: 390 }]]) {
    const p = await open(server, { ...o, user: "admin" });
    await line(p, "use shop");
    await line(p, "db.birds.find({ n: { $lt: 3 } })");
    await line(p, "db.nothing.nothing(1)");
    await line(p, "db.birds.insert()");
    check(await p.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${name}: nothing sticks out`);
    if (shots) await p.screenshot({ path: `${shots}/console-${name}.png` });
  }

  const off = await serve("--noscripting"), p = await open(off);
  check((await line(p, "1 + 1")).includes("switched off"), "--noscripting switches the console off");
  check(!wrong.length, "nothing went wrong in the pages: " + wrong.join("; "));
  for (const s of servers) check(!/panicked/.test(s.log) && s.process.exitCode === null, "the server is well");
} catch (e) {
  failed++; console.error(e);
  for (const c of browser.contexts()) for (const p of c.pages()) if (shots) await p.screenshot({ path: `${shots}/failed.png` });
} finally {
  await browser.close();
  for (const s of servers) { if (s.process.exitCode === null && !s.process.signalCode) { const end = new Promise(r => s.process.on("exit", r)); s.process.kill(); await end } rmSync(s.home, { recursive: true }) }
}
process.exit(failed ? 1 : 0);
