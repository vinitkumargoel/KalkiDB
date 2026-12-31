// The editor without a database: a document is a list of blocks, and an operation changes one of them. Text positions count code points, as $substrCP does.
export function rng(seed) { let a = seed >>> 0; const f = () => { a = a + 0x6D2B79F5 | 0; let t = Math.imul(a ^ a >>> 15, 1 | a); t = t + Math.imul(t ^ t >>> 7, 61 | t) ^ t; return ((t ^ t >>> 14) >>> 0) / 4294967296; };
  f.int = n => Math.floor(f() * n); f.pick = l => l[f.int(l.length)]; f.chance = p => f() < p; return f; }
const cp = s => Array.from(s);
export const len = s => cp(s).length;
const WORDS = ["alpha", "beta", "жук", "日本語", "e\u0301a", "👩‍👩‍👧", "naïve", "$price", "a.b", "", "\n", "tab\t", "ß", "zebra", "quick brown", "0", "🙂"];
export const words = (r, n) => Array.from({ length: n }, () => r.pick(WORDS)).join(" ");
export function apply(blocks, o) {
  const i = blocks.findIndex(b => b.id == o.b), b = blocks[i];
  if (o.t == "ins") { const at = Math.min(o.at, blocks.length); return [...blocks.slice(0, at), structuredClone(o.block), ...blocks.slice(at)]; }
  if (i < 0) return blocks;
  if (o.t == "del") return blocks.filter(x => x.id != o.b);
  if (o.t == "move") { const rest = blocks.filter(x => x.id != o.b), at = Math.min(o.at, rest.length); return [...rest.slice(0, at), b, ...rest.slice(at)]; }
  const n = structuredClone(b);
  if (o.t == "text") { const c = cp(b.text); n.text = c.slice(0, o.pos).join("") + o.ins + c.slice(o.pos + o.del).join(""); n.n++; }
  if (o.t == "mark") n.marks = [...n.marks, o.mark].sort((x, y) => x.s - y.s || x.e - y.e || (x.k < y.k ? -1 : x.k > y.k ? 1 : 0)).slice(-6);
  if (o.t == "unmark") n.marks = n.marks.filter(m => m.k != o.k);
  if (o.t == "attr") n.attrs[o.k] = o.v;
  if (o.t == "unattr") delete n.attrs[o.k];
  return blocks.map((x, j) => j == i ? n : x);
}
// o was made without knowing p, which the log has first
export function transform(o, p) {
  if (o.t != "text" || p.t != "text" || o.b != p.b) return o;
  const n = len(p.ins); let a = o.pos, z = o.pos + o.del; const pz = p.pos + p.del;
  const move = (x, right) => x < p.pos || (x == p.pos && !right) ? x : x >= pz ? x + n - p.del : p.pos + (right ? n : 0);
  const na = move(a, true), nz = o.del ? Math.max(na, move(z, false)) : na;
  return { ...o, pos: na, del: nz - na };
}
export function randomOp(r, blocks, id) {
  const b = blocks.length && r.pick(blocks), k = r();
  if (!b || k < 0.14) return { t: "ins", b: id, at: r.int(blocks.length + 1), block: { id, kind: r.pick(["p", "h1", "code"]), text: words(r, 1 + r.int(30)), n: 0, marks: [], attrs: {} } };
  if (k < 0.19) return { t: "del", b: b.id };
  if (k < 0.27) return { t: "move", b: b.id, at: r.int(blocks.length) };
  if (k < 0.37) { const s = r.int(50); return { t: "mark", b: b.id, mark: { s, e: s + 1 + r.int(9), k: r.pick(["b", "i", "u", "link"]) } }; }
  if (k < 0.41) return { t: "unmark", b: b.id, k: r.pick(["b", "i"]) };
  if (k < 0.47) return { t: "attr", b: b.id, k: r.pick(["align", "lvl", "x"]), v: r.pick([1, "left", null, [1, 2], { a: 1 }, true]) };
  if (k < 0.49) return { t: "unattr", b: b.id, k: r.pick(["align", "lvl", "x"]) };
  const n = len(b.text), pos = r.int(n + 1); return { t: "text", b: b.id, pos, del: Math.min(n - pos, r.chance(0.5) ? r.int(8) : 0), ins: r.chance(0.8) ? words(r, 1 + r.int(3)) : "" };
}
// The update that makes the database do what apply() does. way chooses between operators and a pipeline.
export function toUpdate(o, way) {
  const af = [{ "b.id": o.b }], P = "blocks.$[b].", each = f => ({ $map: { input: "$blocks", as: "b", in: { $cond: [{ $eq: ["$$b.id", o.b] }, { $mergeObjects: ["$$b", f] }, "$$b"] } } });
  switch (o.t) {
    case "ins": return way ? [[{ $set: { blocks: { $concatArrays: [{ $cond: [{ $gt: [o.at, 0] }, { $slice: ["$blocks", Math.max(1, o.at)] }, []] }, [{ $literal: o.block }], { $cond: [{ $lt: [o.at, { $size: "$blocks" }] }, { $slice: ["$blocks", o.at, 100000] }, []] }] } } }]]
      : [{ $push: { blocks: { $each: [o.block], $position: o.at } } }];
    case "del": return way ? [[{ $set: { blocks: { $filter: { input: "$blocks", as: "b", cond: { $ne: ["$$b.id", o.b] } } } } }]] : [{ $pull: { blocks: { id: o.b } } }];
    case "move": return [[{ $set: { blocks: { $let: { vars: { one: { $filter: { input: "$blocks", as: "b", cond: { $eq: ["$$b.id", o.b] } } }, rest: { $filter: { input: "$blocks", as: "b", cond: { $ne: ["$$b.id", o.b] } } } },
      in: { $concatArrays: [{ $cond: [{ $gt: [o.at, 0] }, { $slice: ["$$rest", Math.max(1, o.at)] }, []] }, "$$one", { $slice: ["$$rest", o.at, 100000] }] } } } } }]];
    case "text": return [[{ $set: { blocks: each({ text: { $concat: [{ $substrCP: ["$$b.text", 0, o.pos] }, { $literal: o.ins }, { $substrCP: ["$$b.text", o.pos + o.del, 10000000] }] }, n: { $add: ["$$b.n", 1] } }) } }]];
    case "mark": return [{ $push: { [P + "marks"]: { $each: [o.mark], $sort: { s: 1, e: 1, k: 1 }, $slice: -6 } } }, af];
    case "unmark": return [{ $pull: { [P + "marks"]: { k: o.k } } }, af];
    case "attr": return way ? [[{ $set: { blocks: each({ attrs: { $mergeObjects: ["$$b.attrs", { $literal: { [o.k]: o.v } }] } }) } }]] : [{ $set: { [P + "attrs." + o.k]: o.v } }, af];
    case "unattr": return [{ $unset: { [P + "attrs." + o.k]: "" } }, af];
  }
}
