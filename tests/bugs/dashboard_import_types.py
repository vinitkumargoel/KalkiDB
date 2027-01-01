"""What the dashboard exports as JSON comes back as it was, for every type, and its import refuses values that are none of their type.

Runs src/doors/web/bson.js and transfer.js with node. The argument (the server program) is not used."""
import os, shutil, subprocess, sys
if not shutil.which("node"):
    sys.exit(3)
web = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../../src/doors/web")
JS = r"""
const fs = require("fs"), read = f => fs.readFileSync(process.argv[1] + "/" + f, "utf8").replace('"use strict";', "");
const src = read("bson.js") + read("transfer.js").replace(/}\s*$/, "ACT.parts = { writer, jsonDocs, encode, decode } }"), T = {}, bad = [];
new Function("module", "document", "addEventListener", "ACT", "V", "num", "many", src)({}, { addEventListener() {} }, () => {}, T, new Proxy({}, { get: (o, k) => o[k] ??= {} }), String, (n, w) => `${n} ${w}`);
const { writer, jsonDocs, encode, decode } = T.parts;
const le32 = n => { const b = Buffer.alloc(4); b.writeInt32LE(n); return b }, le64 = n => { const b = Buffer.alloc(8); b.writeBigInt64LE(BigInt(n)); return b }, zero = Buffer.alloc(1);
const str = s => Buffer.concat([le32(Buffer.byteLength(s) + 1), Buffer.from(s), zero]), dbl = x => { const b = Buffer.alloc(8); b.writeDoubleLE(x); return b };
const doc = all => { const body = Buffer.concat(all.map(([t, k, v]) => Buffer.concat([Buffer.from([t]), Buffer.from(k), zero, v]))); return Buffer.concat([le32(body.length + 5), body, zero]) };
const scoped = (c, s) => Buffer.concat([le32(4 + c.length + s.length), c, s]), none = Buffer.alloc(0);
const cases = {
  double: [1, dbl(1.5)], whole: [1, dbl(2)], negative_zero: [1, dbl(-0)], nan: [1, dbl(NaN)], infinity: [1, dbl(-Infinity)], string: [2, str("a\0b é")], binary: [5, Buffer.concat([le32(3), Buffer.from([128, 1, 2, 3])])],
  undefined: [6, none], id: [7, Buffer.alloc(12, 7)], bool: [8, Buffer.from([1])], date: [9, le64(1700000000123)], far_date: [9, le64("9000000000000000000")], old_date: [9, le64("-9000000000000000000")], year_minus_1: [9, le64(-62200000000000)], null: [10, none],
  regex: [11, Buffer.from("a/b\\d\0i\0")], pointer: [12, Buffer.concat([str("db.c"), Buffer.alloc(12, 1)])], code: [13, str("function(){ return \"é\" }")], symbol: [14, str("sym")],
  code_with_scope: [15, scoped(str("x"), doc([[16, "a", le32(1)], [1, "b", dbl(3)], [3, "c", doc([[18, "l", le64(5)]])]]))], code_empty_scope: [15, scoped(str(""), doc([]))],
  int: [16, le32(-5)], time: [17, Buffer.concat([le32(1), le32(1700000000)])], long: [18, le64("9223372036854775807")], small_long: [18, le64(5)], min: [255, none], max: [127, none],
};
const back = async text => { const all = []; for await (const d of jsonDocs(new File([text], "x.json"), { bytes: 0 })) all.push(d); return all };
(async () => {
  for (const [name, [t, v]] of Object.entries(cases)) {
    const b = doc([[16, "_id", le32(1)], [t, "v", v]]), w = writer("json");
    w.add([decode(new Uint8Array(doc([[3, "d", b]])), ["d"]).d]);
    const text = await (await w.file()).text();
    try { if (!Buffer.from(encode((await back(text))[0])).equals(b)) bad.push(`${name} came back as something else: ${text}`) } catch (e) { bad.push(`${name}: ${e.message}`) }
  }
  for (const v of ['{"$numberDouble":"abc"}', '{"$numberDouble":""}', '{"$numberDouble":true}', '{"$numberLong":""}', '{"$numberLong":true}', '{"$numberLong":"1.5"}', '{"$numberLong":"0x10"}', '{"$numberLong":"9223372036854775808"}', '{"$numberInt":""}', '{"$numberInt":"2147483648"}', '{"$date":null}', '{"$date":true}', '{"$date":"2026-02-30"}', '{"$date":"2026-02-30T10:00:00Z"}', '{"$code":5}', '{"$binary":{"base64":"AA==","subType":"zz"}}']) {
    let d;
    try { d = await back(`{"v":${v}}`) } catch { continue }
    bad.push(`${v} was taken as ${Buffer.from(encode(d[0])).toString("hex")}`);
  }
  for (const [v, t] of [['{"$date":"2026-02-28"}', 9], ['{"$date":1700000000000}', 9], ['{"$date":{"$numberLong":"5"}}', 9], ['{"$numberLong":5}', 18], ['{"$numberDouble":"1e3"}', 1], ['{"$numberInt":"-7"}', 16]]) {
    try { const b = encode((await back(`{"v":${v}}`))[0]); if (b[4] !== t) bad.push(`${v} became type ${b[4]}`) } catch (e) { bad.push(`${v}: ${e.message}`) }
  }
  console.log("wrong:", bad);
  process.exit(bad.length ? 1 : 0);
})().catch(e => { console.log(e); process.exit(2) });
"""
sys.exit(subprocess.run(["node", "-e", JS, web]).returncode)
