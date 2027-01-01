"""The dashboard's editor refuses what is no value of the kind it names, shows a name that is no UTF-8, and a CSV file holds texts and no formulas.

Runs src/doors/web/bson.js and transfer.js with node. The argument (the server program) is not used."""
import os, shutil, subprocess, sys
if not shutil.which("node"):
    sys.exit(3)
web = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../src/doors/web")
JS = r"""
const fs = require("fs"), read = f => fs.readFileSync(process.argv[1] + "/" + f, "utf8"), M = { exports: {} };
new Function("module", read("bson.js"))(M);
const { parse, show, decode, encode } = M.exports, bad = [];
const check = (what, good) => { if (!good) bad.push(what) };
for (const t of ['Int32("")', 'Long(" ")', 'Double("")', 'Double("abc")', 'ISODate("2023-02-30")', 'ISODate("2023-02-29T10:00:00Z")', 'BinData(256,"")', 'BinData(-1,"")', "Timestamp(-1,1)", "Timestamp(1,4294967296)", "1e400"]) {
  let r;
  try { r = show(parse(t)) } catch { continue }
  check(`${t} became ${r}`);
}
for (const [t, w] of [['Int32("5")', "5"], ['Double("NaN")', "NaN"], ["Double(5)", "5.0"], ['ISODate("2024-02-29")', 'ISODate("2024-02-29T00:00:00.000Z")'], ["Timestamp(1, 2)", "Timestamp(1, 2)"], ["Long(7)", 'Long("7")'], ["-5", "-5"]]) check(`${t} became ${show(parse(t))}`, show(parse(t)) === w);
const name = encode(new Map([["d", new Map([["in", new Map([["AB", 1]])]])]])), at = name.indexOf(65);
name[at] = 0xff;
const d = decode(name, ["d"]).d;
check("a document with an odd name can be changed", d.twice);
check("the field is not there", d.get("in").size === 1);
const plain = decode(encode(new Map([["d", new Map([["a", [1, new Map([["b", 2]])]]])]])), ["d"]).d;
check("a usual document can't be changed", !plain.twice);
// CSV: there and back
const src = read("bson.js").replace('"use strict";', "") + read("transfer.js").replace('"use strict";', "").replace(/}\s*$/, "ACT.parts = { writer, csvDocs } }");
const T = {}; new Function("module", "document", "addEventListener", "ACT", "V", "num", "many", src)({}, { addEventListener() {} }, () => {}, T, new Proxy({}, { get: (o, k) => o[k] ??= {} }), String, (n, w) => `${n} ${w}`);
(async () => {
  const w = T.parts.writer("csv"), one = new Map([["a", "=1+1"], ["b", "@SUM(1)"], ["c", "+49 123"], ["d", "'-5"], ["e", -5], ["=f", "x"], ["g", "it's"]]);
  w.add([one]);
  const file = await w.file(), text = await file.text();
  check("formulas: " + text, !/(^|[,\n"])[=+@]/.test(text) && text.includes(",-5,"));
  for await (const back of T.parts.csvDocs(new File([file], "x.csv"), { bytes: 0 }, ",", {})) check("read again: " + show(back), show(back) === show(one));
  console.log("wrong:", bad);
  process.exit(bad.length ? 1 : 0);
})().catch(e => { console.log(e); process.exit(2) });
"""
sys.exit(subprocess.run(["node", "-e", JS, web]).returncode)
