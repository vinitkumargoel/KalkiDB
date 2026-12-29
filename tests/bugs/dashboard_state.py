"""In the dashboard nothing of one collection is shown for another, and a history answer is filed under the range it was asked for.

Runs parts of src/doors/web/app.js with node and stands in for the page. The argument (the server program) is not used."""
import os, shutil, subprocess, sys

if not shutil.which("node"):
    sys.exit(3)
app = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../src/doors/web/app.js")
JS = r"""
const src = require("fs").readFileSync(process.argv[1], "utf8").split("\n");
const from = start => src.findIndex(l => l.startsWith(start));
/** The lines of a function or an entry of ACT, up to the line that begins as `end`. */
const part = (start, end) => src.slice(from(start), src.findIndex((l, i) => i > from(start) && l.startsWith(end)) + 1).join("\n");
const acts = src.slice(from("  newcoll:"), from("  newindex:")).join("\n");
const select = from("const select = ") < 0 ? "" : part("const select = ", "};");
const pollPast = part("async function pollPast", "}");
const run = new Function("S", "D", `
  const ns = () => S.db + "." + S.coll, esc = String, kindOf = () => "collection", again = async () => {}, say = () => {};
  const cmd = async () => ({}), ask = (title, html, ok, done) => done(new Map([["db", "d"], ["coll", "new"]]));
  const sure = (title, text, name, ok, done) => done();
  ${select}
  const ACT = { ${acts} };
  return ACT;`);
const fresh = () => [{ db: "d", coll: "old", tab: "pipeline", filter: "{a:1}", sort: "{a:1}", from: [20] }, { piped: {}, stats: {}, rows: [], dbs: ["d"], colls: { d: [] } }];
(async () => {
  const bad = [];
  for (const act of ["newcoll", "dropcoll"]) {
    const [S, D] = fresh();
    await run(S, D)[act]();
    await new Promise(yes => setTimeout(yes, 10));
    if (S.filter || S.sort || S.from.length || S.tab !== "documents" || D.piped || D.stats || D.rows) bad.push([act, S, D]);
    if (act === "newcoll" && S.coll !== "new") bad.push([act, "not selected", S.coll]);
  }
  const S = { range: "day" }, D = { past: {}, live: [] };
  const poll = new Function("S", "D", `const own = async () => { S.range = "hour"; return { v: null, step: 60 } }, points = () => [1];${pollPast}; return pollPast;`)(S, D);
  await poll();
  if (D.past.hour || !D.past.day) bad.push(["pollPast", Object.keys(D.past)]);
  console.log("wrong:", JSON.stringify(bad));
  process.exit(bad.length ? 1 : 0);
})().catch(e => { console.log(e); process.exit(2) });
"""
sys.exit(subprocess.run(["node", "-e", JS, app]).returncode)
