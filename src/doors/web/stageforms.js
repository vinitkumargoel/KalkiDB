"use strict";
// Forms for the common stages of a pipeline (pipeline.js): one chooses fields and what to work out of them, and the stage is written from that. What a
// form can't show stays text.

{
const X = V.collections.parts;
const UNITS = { "": "each value", minute: "minute", hour: "hour", day: "day", week: "week", month: "month", year: "year" };
const WORKS = { count: ["Count", null], sum: ["Sum of", "$sum"], avg: ["Average of", "$avg"], min: ["Lowest", "$min"], max: ["Highest", "$max"], first: ["First", "$first"], last: ["Last", "$last"], push: ["List of", "$push"], set: ["Different values of", "$addToSet"] };
const map = (...all) => new Map(all), pathOf = v => typeof v === "string" && /^\$[^$]/.test(v) ? v.slice(1) : null;
const given = (t, what = "Choose a field.") => { const s = t.trim(); if (!s) throw Error(what); if (s[0] === "$") throw Error("Write the name without $."); return s };
const wholeOf = (t, least) => { if (!/^\d+$/.test(t.trim()) || +t < least) throw Error(least ? "Give a whole number from 1 on." : "Give a whole number."); return +t };

// ---- what each form holds ----
/** `read`: the form for a value, or null if it says more. `write`: the value again. `after`: the fields that go on, from those that came. */
const FORMS1 = {
  $match: {
    read: v => v instanceof Map && X.filters.treeOfFilter(v) ? { filter: v } : null,
    write: m => m.filter,
  },
  $group: {
    read: v => {
      if (!(v instanceof Map) || !v.has("_id")) return null;
      const by = [], out = [], one = (e, name) => {
        const p = pathOf(e); if (p) return by.push({ field: p, unit: "", name });
        const t = e instanceof Map && e.size === 1 && e.get("$dateTrunc"), d = t instanceof Map && [...t.keys()].every(k => k === "date" || k === "unit") && pathOf(t.get("date"));
        return d && t.get("unit") in UNITS ? by.push({ field: d, unit: t.get("unit"), name }) : 0;
      };
      const id = v.get("_id");
      if (id !== null && !one(id, "") && !(id instanceof Map && id.size && ![...id.keys()].some(k => k[0] === "$") && [...id].every(([k, e]) => one(e, k)))) return null;
      for (const [name, e] of v) {
        if (name === "_id") continue;
        if (!(e instanceof Map) || e.size !== 1) return null;
        const [[op, of]] = e, k = op === "$count" && of instanceof Map && !of.size || op === "$sum" && of === 1 ? "count" : Object.keys(WORKS).find(k => WORKS[k][1] === op), p = pathOf(of);
        if (!k || k !== "count" && !p) return null;
        out.push({ name, work: k, field: p || "" });
      }
      return { by, out };
    },
    write: m => {
      const one = b => b.unit ? map(["$dateTrunc", map(["date", "$" + given(b.field)], ["unit", b.unit])]) : "$" + given(b.field), names = new Set(), by = m.by, last = b => b.name || b.field.trim().split(".").at(-1);
      let id = null;
      if (by.length === 1 && !by[0].name) id = one(by[0]);
      else if (by.length) id = new Map(by.map(b => { let n = last(b); while (names.has(n)) n += "_2"; names.add(n); return [n, one(b)] }));
      const v = map(["_id", id]);
      for (const o of m.out) { const n = given(o.name, "Name the result."); if (/\./.test(n)) throw Error("The name of a result has no dots."); if (v.has(n)) throw Error(`${n} is there twice.`); v.set(n, o.work === "count" ? map(["$sum", 1]) : map([WORKS[o.work][1], "$" + given(o.field)])) }
      return v;
    },
    after: (known, v) => { const out = new Map(), id = v.get("_id"), kind = e => known.get(pathOf(e) || pathOf(e?.get?.("$dateTrunc")?.get?.("date")))?.kind || "other"; out.set("_id", { kind: id instanceof Map && !id.has("$dateTrunc") ? "object" : kind(id) }); if (id instanceof Map && ![...id.keys()].some(k => k[0] === "$")) for (const [k, e] of id) out.set(`_id.${k}`, { kind: kind(e) }); for (const [k, e] of v) if (k !== "_id") { const op = e instanceof Map ? [...e.keys()][0] : ""; out.set(k, { kind: op === "$sum" || op === "$count" ? "int" : op === "$avg" ? "double" : op === "$push" || op === "$addToSet" ? "array" : kind([...e?.values?.() || []][0]) }) } return out },
  },
  $sort: {
    read: v => v instanceof Map && v.size && [...v.values()].every(x => Math.abs(Number(x)) === 1) ? { rows: [...v].map(([field, d]) => ({ field, down: Number(d) < 0 })) } : null,
    write: m => { const v = new Map(); for (const r of m.rows) { const f = given(r.field); if (v.has(f)) throw Error(`${f} is there twice.`); v.set(f, r.down ? -1 : 1) } return v },
  },
  $project: {
    read: v => {
      if (!(v instanceof Map) || !v.size) return null;
      const yes = x => x === true || Number(x) === 1 && typeof x !== "string", no = x => x === false || x === 0, rest = [...v].filter(([k]) => k !== "_id"), id = v.get("_id");
      if (!rest.length) return v.has("_id") && no(id) ? { keep: "out", fields: ["_id"], id: false } : null;
      if (rest.every(([, x]) => yes(x)) && (id === undefined || yes(id) || no(id))) return { keep: "in", fields: rest.map(e => e[0]), id: !no(id ?? 1) };
      return rest.every(([, x]) => no(x)) && (id === undefined || no(id)) ? { keep: "out", fields: [...v.keys()], id: id === undefined } : null;
    },
    write: m => { const v = new Map(); for (const f of m.fields) { if (!f.trim()) continue; v.set(given(f), m.keep === "in" ? 1 : 0) } if (!v.size) throw Error("Choose a field."); if (m.keep === "in" && !m.id) v.set("_id", 0); return v },
    after: (known, v) => { const all = [...v], part = k => all.filter(([f]) => k === f || k.startsWith(f + ".") || f.startsWith(k + ".")), out = all.every(([k, x]) => x === 0 || x === false || k === "_id"); if (out && all.some(([k]) => k !== "_id") || all.length === 1 && v.has("_id") && !v.get("_id")) return new Map([...known].filter(([k]) => !all.some(([f]) => k === f || k.startsWith(f + ".")))); const now = new Map([...known].filter(([k]) => k === "_id" ? !v.has("_id") || v.get("_id") : part(k).some(([, x]) => x))); for (const [k, x] of all) if (!now.has(k) && x) now.set(k, { kind: known.get(pathOf(x))?.kind || "other" }); return now },
  },
  $limit: { read: v => typeof v?.valueOf() === "number" ? { n: String(v) } : null, write: m => wholeOf(m.n, 1) },
  $skip: { read: v => typeof v?.valueOf() === "number" ? { n: String(v) } : null, write: m => wholeOf(m.n, 0) },
  $sample: { read: v => v instanceof Map && v.size === 1 && typeof v.get("size")?.valueOf() === "number" ? { n: String(v.get("size")) } : null, write: m => map(["size", wholeOf(m.n, 1)]) },
  $unwind: {
    read: v => pathOf(v) ? { field: pathOf(v), keep: false } : v instanceof Map && pathOf(v.get("path")) && [...v].every(([k, x]) => k === "path" || k === "preserveNullAndEmptyArrays" && typeof x === "boolean") ? { field: pathOf(v.get("path")), keep: v.get("preserveNullAndEmptyArrays") === true } : null,
    write: m => m.keep ? map(["path", "$" + given(m.field)], ["preserveNullAndEmptyArrays", true]) : "$" + given(m.field),
    after: (known, v) => { const f = pathOf(v) || pathOf(v.get?.("path")), out = new Map(known); if (f) out.set(f, { kind: [...known.keys()].some(k => k.startsWith(f + ".")) ? "object" : "other" }); return out },
  },
  $lookup: {
    read: v => v instanceof Map && v.size === 4 && ["from", "localField", "foreignField", "as"].every(k => typeof v.get(k) === "string") ? Object.fromEntries(v) : null,
    write: m => map(["from", given(m.from, "Choose a collection.")], ["localField", given(m.localField)], ["foreignField", given(m.foreignField)], ["as", given(m.as, "Name the field for what is found.")]),
    after: (known, v) => { const out = new Map(known), as = v.get("as"); if (typeof as === "string") { out.set(as, { kind: "array" }); for (const [k, f] of X.knownIn(v.get("from"))) out.set(`${as}.${k}`, f) } return out },
  },
  $unset: { read: v => typeof v === "string" ? { fields: [v] } : Array.isArray(v) && v.length && v.every(x => typeof x === "string") ? { fields: [...v] } : null, write: m => { const all = m.fields.filter(f => f.trim()).map(f => given(f)); if (!all.length) throw Error("Choose a field."); return all.length === 1 ? all[0] : all }, after: (known, v) => new Map([...known].filter(([k]) => ![v].flat().some(f => k === f || k.startsWith(f + ".")))) },
  $count: { read: v => typeof v === "string" ? { name: v } : null, write: m => given(m.name, "Name the number."), after: (_, v) => map([String(v), { kind: "int" }]) },
  $sortByCount: { read: v => pathOf(v) ? { field: pathOf(v) } : null, write: m => "$" + given(m.field), after: (known, v) => map(["_id", { kind: known.get(pathOf(v))?.kind || "other" }], ["count", { kind: "int" }]) },
};
const AFTER = { ...Object.fromEntries(Object.entries(FORMS1).filter(([, f]) => f.after).map(([k, f]) => [k, f.after])),
  $addFields: (known, v) => { const out = new Map(known); for (const [k, e] of v) out.set(k, { kind: known.get(pathOf(e))?.kind || "other" }); return out },
  $replaceRoot: (known, v) => { const p = pathOf(v.get("newRoot")); return p ? new Map([...known].filter(([k]) => k.startsWith(p + ".")).map(([k, f]) => [k.slice(p.length + 1), f])) : new Map() },
  $facet: (_, v) => new Map([...v.keys()].map(k => [k, { kind: "array" }])), $bucketAuto: () => map(["_id", { kind: "object" }], ["_id.min", { kind: "other" }], ["_id.max", { kind: "other" }], ["count", { kind: "int" }]) };
AFTER.$set = AFTER.$addFields;
/** The fields that reach the stage after these: what the collection has, and what the stages make of it. */
function fieldsAfter(stages) {
  let known = X.knownFields();
  for (const s of stages) { if (!s.on || !AFTER[s.op]) continue; try { known = AFTER[s.op](known, parse(s.text)) } catch { /* half written: then it changes nothing yet */ } }
  for (const f of known.values()) f.values ??= new Map();
  return known;
}

// ---- drawing ----
const listId = i => `sff-${i}`;
const input = (i, k, v, hint, more = "") => `<input data-sf="${k}" value="${esc(v)}" placeholder="${hint}" aria-label="${hint}" autocomplete="off" autocapitalize="off" spellcheck="false" ${more}>`;
const field = (i, k, v, hint = "field", list = listId(i)) => input(i, k, v, hint, `list="${list}"`);
const choose = (k, all, now, name) => `<select data-sf="${k}" aria-label="${name}">${Object.entries(all).map(([v, t]) => `<option value="${v}" ${v === now ? "selected" : ""}>${Array.isArray(t) ? t[0] : t}</option>`).join("")}</select>`;
const drop = (i, k, n) => signBtn("sfdrop", "close", "Remove", `${i} ${k} ${n}`, "ghost small");
const more = (i, k, text) => `<button type="button" class="small ghost x-with sf-more" data-act="sfadd" data-arg="${i} ${k}">${sign("plus")}${text}</button>`;
const PARTS1 = {
  $match: (m, i, known) => X.filters.builder(`st${i}`, X.filters.treeOfFilter(m.filter), () => known, () => noteMatch(i)),
  $group: (m, i) => `<p class="sf-head">One result for</p>${m.by.map((b, n) => `<div class="sf-row">${field(i, `by ${n} field`, b.field)}${b.unit || b.date ? choose(`by ${n} unit`, UNITS, b.unit, "How finely") : ""}${drop(i, "by", n)}</div>`).join("") || '<p class="help">all documents together</p>'}${more(i, "by", m.by.length ? "And for each" : "For each value of a field")}
<p class="sf-head">What to work out</p>${m.out.map((o, n) => `<div class="sf-row sf-work">${choose(`out ${n} work`, WORKS, o.work, "What to work out")}${o.work === "count" ? "<span></span>" : field(i, `out ${n} field`, o.field)}<span class="help">as</span>${input(i, `out ${n} name`, o.name, "name")}${drop(i, "out", n)}</div>`).join("")}${more(i, "out", "Another number")}`,
  $sort: (m, i) => `${m.rows.map((r, n) => `<div class="sf-row">${field(i, `rows ${n} field`, r.field)}<div class="seg" role="group" aria-label="Order">${[["", "Ascending", "asc"], ["1", "Descending", "desc"]].map(([d, t, s]) => `<button type="button" data-act="sfdown" data-arg="${i} ${n} ${d}" aria-pressed="${!!d === r.down}" aria-label="${t}" data-tip="${t}">${sign(s)}</button>`).join("")}</div>${m.rows.length > 1 ? drop(i, "rows", n) : ""}</div>`).join("")}${more(i, "rows", "Then by")}`,
  $project: (m, i) => `<div class="sf-row">${seg("Which fields go on", "sfkeep", { in: "Keep these", out: "Leave these out" }, m.keep).replace(/data-arg="/g, `data-arg="${i} `)}${m.keep === "in" ? `<label class="check"><input type="checkbox" data-sf="id" ${m.id ? "checked" : ""}>Also _id</label>` : ""}</div>${names(m, i)}`,
  $unset: (m, i) => names(m, i),
  $limit: (m, i) => `<div class="sf-row"><span class="help">The first</span>${input(i, "n", m.n, "20", 'inputmode="numeric"')}<span class="help">documents</span></div>`,
  $skip: (m, i) => `<div class="sf-row"><span class="help">The first</span>${input(i, "n", m.n, "20", 'inputmode="numeric"')}<span class="help">documents</span></div>`,
  $sample: (m, i) => `<div class="sf-row">${input(i, "n", m.n, "20", 'inputmode="numeric"')}<span class="help">documents</span></div>`,
  $unwind: (m, i) => `<div class="sf-row"><span class="help">The list</span>${field(i, "field", m.field, "list")}</div><label class="check"><input type="checkbox" data-sf="keep" ${m.keep ? "checked" : ""}>Keep documents without items</label>`,
  $lookup: (m, i) => { const colls = (D.colls[S.db] || []).map(c => c.name); return `<div class="sf-grid"><label>Collection<select data-sf="from">${[...new Set([...colls.includes(m.from) ? [] : [m.from], ...colls])].map(c => `<option ${c === m.from ? "selected" : ""}>${esc(c)}</option>`).join("")}</select></label><label>Found documents go into${input(i, "as", m.as, "name")}</label><label>Field here${field(i, "localField", m.localField)}</label><label>Is the same as its${field(i, "foreignField", m.foreignField, "field", `sfo-${i}`)}</label></div><datalist id="sfo-${i}">${[...X.knownIn(m.from).keys()].map(k => `<option value="${esc(k)}"></option>`).join("")}</datalist>` },
  $count: (m, i) => `<div class="sf-row"><span class="help">As</span>${input(i, "name", m.name, "name")}</div>`,
  $sortByCount: (m, i) => `<div class="sf-row"><span class="help">How often each value of</span>${field(i, "field", m.field)}</div>`,
};
const names = (m, i) => `<div class="sf-names">${m.fields.map((f, n) => `<span>${field(i, `fields ${n}`, f)}${m.fields.length > 1 ? drop(i, "fields", n) : ""}</span>`).join("")}${more(i, "fields", "Field")}</div>`;
/** The model of a stage's form, or null where it has to be text. It stays while one types, also with fields that are still empty. */
function modelOf(s) {
  if (s.raw || !FORMS1[s.op]) return null;
  if (!s.model || s.modelOf !== `${s.op} ${s.text}`) { try { s.model = FORMS1[s.op].read(parse(s.text)) } catch { s.model = null } s.modelOf = `${s.op} ${s.text}`; s.bad = "" }
  return s.model;
}
let H = null; // { at(i): the stage, before(i): those before it, wrote(i): after its text has changed, redraw(i) }
function stageForm(s, i) {
  const m = modelOf(s), known = fieldsAfter(H.before(i));
  if (!m) return "";
  if (m.by) m.by.forEach(b => b.date = known.get(b.field)?.kind === "date");
  return `<div class="sf" data-sfat="${i}"><datalist id="${listId(i)}">${[...known].slice(0, 200).map(([k]) => `<option value="${esc(k)}"></option>`).join("")}</datalist>${PARTS1[s.op](m, i, known)}</div>`;
}
/** Writes the stage from its form. What is missing is kept as what is wrong with it. */
function write1(i) {
  const s = H.at(i);
  try { s.text = X.bodyText(FORMS1[s.op].write(s.model)); s.bad = "" } catch (e) { s.bad = e.message }
  s.modelOf = `${s.op} ${s.text}`; H.wrote(i);
}
function noteMatch(i) { const s = H.at(i); if (!s?.model) return; try { s.model.filter = X.filters.filterAt(`st${i}`); s.text = X.bodyText(s.model.filter); s.bad = "" } catch (e) { s.bad = e.message } s.modelOf = `${s.op} ${s.text}`; H.wrote(i) }
const setIn = (m, path, v) => { const k = path.split(" "), last = k.pop(), on = k.reduce((o, x) => o[x], m); on[last] = v };
function typed(e) {
  const t = e.target, what = t.dataset?.sf, box = what && t.closest("[data-sfat]");
  if (!box) return;
  const i = +box.dataset.sfat, s = H.at(i), m = s.model, was = what.split(" ");
  setIn(m, what, t.type === "checkbox" ? t.checked : t.value);
  // a name that nobody has given follows from what is worked out
  if (was[0] === "out" && was[2] !== "name") { const o = m.out[was[1]]; if (!o.named && (was[2] === "field" || !o.name || o.work === "count")) o.name = o.work === "count" ? "count" : `${o.work}_${o.field.split(".").at(-1)}`.replace(/_$/, "") }
  if (was[2] === "name") m.out[was[1]].named = true;
  if (was[0] === "by") m.by[was[1]].name = "";
  write1(i);
  const known = fieldsAfter(H.before(i));
  if (t.tagName === "SELECT" || was[0] === "by" && was[2] === "field" && (known.get(t.value)?.kind === "date") !== !!m.by[was[1]].date) { const at = t.selectionStart; H.redraw(i); const now = $(`[data-sfat="${i}"] [data-sf="${what}"]`); now?.focus({ preventScroll: true }); if (at != null && now?.setSelectionRange && now.type !== "checkbox") try { now.setSelectionRange(at, at) } catch { } if (what === "from") learnFrom(t.value).then(() => H.redraw(i)) }
  else if (was[0] === "out" && was[2] === "field") { const n = $(`[data-sfat="${i}"] [data-sf="out ${was[1]} name"]`); if (n) n.value = m.out[was[1]].name }
}
document.addEventListener("input", typed);
/** The fields of another collection, for joining it. */
async function learnFrom(coll) { if (!coll || X.knownIn(coll).size) return; const r = await may(cmd(S.db, { aggregate: coll, pipeline: [{ $sample: { size: 20 } }], cursor: { batchSize: 20 }, maxTimeMS: 3000 })); if (r) X.learn(r.cursor.firstBatch, coll) }
const act3 = a => { const [i, k, n] = a.split(" "); return [+i, k, n, H.at(+i).model] };
const FRESH = { by: () => ({ field: "", unit: "", name: "" }), out: () => ({ name: "", work: "sum", field: "" }), rows: () => ({ field: "", down: false }), fields: () => "" };
Object.assign(ACT, {
  sfadd: a => { const [i, k, , m] = act3(a); m[k].push(FRESH[k]()); write1(i); H.redraw(i); $$(`[data-sfat="${i}"] [data-sf^="${k} "]:is([list])`).at(-1)?.focus({ preventScroll: true }) },
  sfdrop: a => { const [i, k, n, m] = act3(a); m[k].splice(+n, 1); write1(i); H.redraw(i) },
  sfdown: a => { const [i, n, d, m] = act3(a); m.rows[n].down = !!d; write1(i); H.redraw(i); $(`[data-sfat="${i}"] [data-act=sfdown][data-arg="${a}"]`)?.focus({ preventScroll: true }) },
  sfkeep: a => { const [i, k, , m] = act3(a); m.keep = k; if (k === "out") m.fields = m.fields.filter(f => f !== "_id"); if (!m.fields.length) m.fields.push(""); write1(i); H.redraw(i) },
});
X.stageForms = { form: stageForm, model: modelOf, has: op => !!FORMS1[op], fieldsAfter, learnFrom, host: h => { H = h } };
}
