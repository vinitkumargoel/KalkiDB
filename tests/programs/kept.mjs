#!/usr/bin/env node
// What the dashboard keeps through a restart: the settings changed in it, and the past of its charts.
// usage: node tests/programs/kept.mjs [--binary target/release/kalkidb] [--shots <folder>]
import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { appendFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { fileURLToPath } from "node:url";
const require = createRequire(import.meta.url), { chromium } = require("playwright");
const option = (name, or) => { const i = process.argv.indexOf("--" + name); return i > 0 ? process.argv[i + 1] : or };
const binary = option("binary", fileURLToPath(new URL("../../target/release/kalkidb", import.meta.url))), shots = option("shots");
if (shots) mkdirSync(shots, { recursive: true });
const same = (got, want, what) => { if (JSON.stringify(got) !== JSON.stringify(want)) throw Error(`${what}: ${JSON.stringify(got)}, not ${JSON.stringify(want)}`) };
const wait = ms => new Promise(r => setTimeout(r, ms));
const free = () => new Promise(r => { const s = createServer().listen(0, "127.0.0.1", () => { const { port } = s.address(); s.close(() => r(port)) }) });
const home = mkdtempSync(tmpdir() + "/kept-"), port = await free(), at = await free(), base = `http://localhost:${at}`;
let server;
async function start(...more) {
  server = spawn(binary, ["--dbpath", home, "--port", port, "--dashboard", `127.0.0.1:${at}`, ...more], { stdio: ["ignore", "ignore", "pipe"] });
  server.log = "";
  server.stderr.on("data", d => server.log += d);
  for (let i = 0; i < 500 && !server.log.includes("dashboard on"); i++) await wait(20);
  if (!server.log.includes("dashboard on")) throw Error("the server did not start: " + server.log);
}
const stop = async () => { const gone = new Promise(r => server.once("exit", r)); server.kill(); await gone };

const browser = await chromium.launch(), wrong = [];
async function open(hash, width = 1360, theme = "light") {
  const p = await (await browser.newContext({ viewport: { width, height: 900 }, colorScheme: theme })).newPage();
  p.setDefaultTimeout(8000);
  p.on("pageerror", e => wrong.push(e.message));
  p.on("console", m => { if (["error", "warning"].includes(m.type()) && !/400|ERR_CONNECTION/.test(m.text())) wrong.push(m.text()) });
  p.shot = name => shots && p.screenshot({ path: `${shots}/${name}.png` });
  await p.goto(base + "/#" + hash);
  await p.waitForFunction(() => document.querySelector("main .head h1") && !document.querySelector("main .head p")?.textContent.startsWith("Loading"));
  return p;
}
const settings = async (...a) => { const p = await open("server", ...a); await p.click("[role=tab]:has-text('Settings')"); await p.waitForSelector("[role=switch][name=notablescan]"); return p };
const param = (p, k) => p.evaluate(k => api("command", parse(`{ getParameter: 1, ${k}: 1, $db: "admin" }`)).then(answered).then(r => Number(r[k])), k);
const toast = (p, t) => p.waitForFunction(t => document.querySelector("#toast.on")?.textContent.includes(t), t);

const all = [];
const step = async (name, f) => { try { await f(); all.push("pass " + name) } catch (e) { all.push(`FAIL ${name}: ${e.message}`) } };

await step("settings changed in the dashboard are there after a restart", async () => {
  await start();
  let p = await settings();
  await p.click("[role=switch][name=notablescan]");
  await toast(p, "on");
  await p.click("[data-act=tune][data-arg=ttlMonitorSleepSecs]");
  await p.fill("dialog [name=n]", "90");
  await p.click("dialog button.main");
  await toast(p, "Saved");
  await p.waitForSelector(".a-kept:has-text('Saved')");
  await p.evaluate(() => own("limit", { ms: 250 }));
  await p.shot("settings");
  await stop();
  await start();
  p = await settings();
  same([await param(p, "notablescan"), await param(p, "ttlMonitorSleepSecs")], [1, 90], "parameters");
  same(await p.evaluate(() => own("slow").then(r => Number(r.ms))), 250, "slow limit");
  // reset brings back what the server started with, and stays so
  await p.click("[data-act=unkeep][data-arg=notablescan]");
  await toast(p, "back to");
  same(await param(p, "notablescan"), 0, "after reset");
  await stop();
  await start();
  p = await settings();
  same([await param(p, "notablescan"), await param(p, "ttlMonitorSleepSecs")], [0, 90], "after a restart");
  await stop();
});

await step("the command line wins, and a damaged file does not stop the server", async () => {
  await start("--setParameter", "ttlMonitorSleepSecs=30", "--slowms", "70");
  let p = await settings();
  same(await param(p, "ttlMonitorSleepSecs"), 30, "the parameter");
  same(await p.evaluate(() => own("slow").then(r => Number(r.ms))), 70, "the limit");
  await p.waitForSelector(".a-kept:has-text('command line wins')");
  await p.shot("settings-command-line");
  await stop();
  writeFileSync(home + "/dashboard-settings.bson", "not a document");
  await start();
  p = await settings();
  same(await param(p, "ttlMonitorSleepSecs"), 60, "the usual one");
  await stop();
});

/** A month as an earlier run would have left it, with two days in which the server did not run. */
function past() {
  const now = Math.floor(Date.now() / 1000), o = [Buffer.from("KDBM"), Buffer.from([20])];
  const point = (tier, t) => {
    const b = Buffer.alloc(85), busy = 40 + 30 * Math.sin(t / 30000) + 10 * Math.sin(t / 1700);
    b[0] = tier; b.writeUInt32LE(t, 1);
    [2, busy, 3, 1, 1, 5, 1, 900 * busy, busy, 8000, 5, 4000, 9000, 20000, 3 * busy, 4 * busy, 5, 0, 12, 90000].forEach((x, i) => b.writeFloatLE(x, 5 + 4 * i));
    o.push(b);
  };
  for (let t = now - 29 * 86400; t < now - 600; t += 900) if (t < now - 12 * 86400 || t > now - 10 * 86400) point(2, t);
  for (let t = now - 86000; t < now - 600; t += 60) point(1, t);
  for (let t = now - 3500; t < now - 600; t += 5) point(0, t);
  writeFileSync(home + "/dashboard-metrics", Buffer.concat(o));
}

await step("the past is there after a restart, for up to 30 days", async () => {
  await start();
  let p = await open("metrics");
  await p.evaluate(() => api("command", parse('{ ping: 1, $db: "admin" }')));
  await wait(12000);
  const before = await p.evaluate(() => own("past").then(r => pastOf(r).length));
  if (before < 2) throw Error("only " + before + " points");
  await stop();
  // half a point at the end, as after a power cut
  appendFileSync(home + "/dashboard-metrics", Buffer.from([0, 1, 2]));
  await start();
  p = await open("metrics");
  const after = await p.evaluate(() => own("past").then(r => pastOf(r).length));
  if (after < before) throw Error(`${after} points after the restart, ${before} before`);
  await stop();
  past();
  await start();
  for (const [width, theme, name] of [[1360, "light", "light"], [1360, "dark", "dark"], [390, "light", "phone"]]) {
    p = await open("metrics", width, theme);
    for (const [range, least] of [["week", 600], ["month", 2000], ["day", 1200]]) {
      await p.click(`[data-act=span][data-arg=${range}]`);
      await wait(700);
      const n = await p.evaluate(() => frameOf(CHARTS.ops).seen.length);
      if (n < least) throw Error(`${range}: only ${n} points`);
      same(/NaN|undefined/.test(await p.innerText("main")), false, range + " has holes in its words");
      same(await p.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true, range + " is wider than the window");
      await p.shot(`${name}-${range}`);
    }
    p = await open("overview", width, theme);
    await p.click("[data-act=range][data-arg=month]");
    await wait(1200);
    await p.shot(`${name}-overview-month`);
  }
  await stop();
});

await browser.close();
if (server.exitCode === null) server.kill();
rmSync(home, { recursive: true, force: true });
console.log(all.join("\n"));
if (wrong.length) console.log("in the browser:", [...new Set(wrong)]);
process.exit(wrong.length || all.some(a => a.startsWith("FAIL")) ? 1 : 0);
