"""In the dashboard nothing of one collection is shown for another, and a history answer is filed under the range it was asked for.

Runs parts of src/doors/web/*.js with node and stands in for the page. The argument (the server program) is not used."""
import os, shutil, subprocess, sys

if not shutil.which("node"):
    sys.exit(3)
web = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../src/doors/web")
JS = r"""
const fs = require("fs"), read = f => fs.readFileSync(process.argv[1] + "/" + f, "utf8");
const src = fs.readdirSync(process.argv[1]).filter(f => f.endsWith(".js")).flatMap(f => read(f).split("\n"));
const from = start => src.findIndex(l => l.startsWith(start));
/** The lines of a function or an entry of ACT, up to the line that begins as `end`. */
const part = (start, end) => src.slice(from(start), src.findIndex((l, i) => i > from(start) && l.startsWith(end)) + 1).join("\n");
const select = from("const select = ") < 0 ? "" : part("const select = ", "};");
const pollPast = part("async function pollPast", "}");
// the page for databases as a whole, with stand-ins for the document, the server and the dialogs, which are filled in at once
const run = new Function("S", "D", `
  const element = { addEventListener() {}, setAttribute() {}, focus() {}, querySelectorAll: () => [] }, document = element, dlg = element, location = { hash: "#collections" }, $ = () => element, $$ = () => [];
  const ns = () => S.db + "." + S.coll, esc = String, plain = String, num = String, many = String, btn = () => "", sign = () => "", where = () => "collections", kindOf = () => "collection", again = async () => {}, may = async p => p, loadColls = async db => { D.colls[db] = [] }, say = () => {};
  const refs = a => a.split("."), rest = () => [], HIDDEN = new Set(), show = String;
  const cmd = async () => ({}), sure = (title, text, name, ok, done) => done();
  const ask = (title, html, ok, done) => { const f = new Map([["db", "d"], ["coll", "new"], ["kind", "plain"]]); f.getAll = () => []; return done(f) };
  const SIGNS = {}, V = {}, ACT = {}, hrefTo = String;
  ${select}
  ${read("databases.js").replace('"use strict";', "").replace(/^function dbDrawShell.*$/m, "function dbDrawShell() {}")}
  return ACT;`);
const fresh = () => [{ db: "d", coll: "old", tab: "pipeline", filter: "{a:1}", sort: "{a:1}", from: [20] }, { piped: {}, stats: {}, rows: [], dbs: ["d"], open: new Set(), colls: { d: [] } }];
(async () => {
  const bad = [];
  for (const act of ["newcoll", "dropcoll"]) {
    const [S, D] = fresh();
    await run(S, D)[act]("");
    await new Promise(yes => setTimeout(yes, 10));
    if (S.filter || S.sort || S.from.length || S.tab !== "documents" || D.piped || D.stats || D.rows) bad.push([act, S, D]);
    if (act === "newcoll" && S.coll !== "new") bad.push([act, "not selected", S.coll]);
  }
  const S = { range: "day" }, D = { past: {}, live: [] };
  const poll = new Function("S", "D", `const own = async () => { S.range = "hour"; return {} }, tierOf = () => ({}), pastOf = () => [1];${pollPast}; return pollPast;`)(S, D);
  await poll();
  if (D.past.hour || !D.past.day) bad.push(["pollPast", Object.keys(D.past)]);
  console.log("wrong:", JSON.stringify(bad));
  process.exit(bad.length ? 1 : 0);
})().catch(e => { console.log(e); process.exit(2) });
"""
sys.exit(subprocess.run(["node", "-e", JS, web]).returncode)
