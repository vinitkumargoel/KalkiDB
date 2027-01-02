"use strict";
// Filters that say more than "this and this": any of several conditions, none of them, groups in groups, and conditions that one item of a list has to
// meet together. They are a tree, which is drawn as rows here, in a sheet over the page Collections and in the stage $match of a pipeline.

{
const X = V.collections.parts;
SIGNS.builder ??= '<path d="M4 5h10M4 12h6M4 19h10"/><path d="M14 12h6M17 9v6"/>';
SIGNS.group ??= '<path d="M8 4H5v16h3M16 4h3v16h-3M9.500 9.500h5M9.500 14.500h5"/>';

// ---- a filter as a tree ----
/** A leaf is { field, op, value }, as in the list of conditions. A group is { how: "all" | "any" | "none", of }, and with `item` it is about one item of
 *  that list. Null for a filter that says what neither can. */
function treeOfFilter(filter, item) {
  const of = [];
  for (const [k, v] of filter) {
    if (k === "$and" || k === "$or" || k === "$nor") {
      if (!Array.isArray(v) || !v.length || !v.every(d => d instanceof Map && d.size)) return null;
      const parts = v.map(d => treeOfFilter(d));
      if (parts.includes(null)) return null;
      if (k === "$and") of.push(...parts.flatMap(p => p.of));
      else of.push({ how: k === "$or" ? "any" : "none", of: parts.map(p => p.of.length === 1 ? p.of[0] : p) });
      continue;
    }
    if (v instanceof Map && v.size === 1 && v.get("$elemMatch") instanceof Map) {
      const on = v.get("$elemMatch"), p = [...on.keys()].some(o => o[0] === "$" && !/^\$(and|or|nor)$/.test(o)) ? null : treeOfFilter(on);
      if (!p || !p.of.length) return null;
      of.push({ how: "all", item: k, of: p.of }); continue;
    }
    const all = X.conditions(new Map([[k, v]]));
    if (!all) return null;
    of.push(...all);
  }
  return { how: "all", ...item && { item }, of };
}
/** The filter that a tree stands for. */
function filterOfTree(t) {
  if (!t.item && t.how !== "all") return new Map([[t.how === "any" ? "$or" : "$nor", t.of.map(n => filterOfTree(n.how ? n : { how: "all", of: [n] }))]]);
  if (t.item) { const inner = { how: t.how, of: t.of }; return new Map([[t.item, new Map([["$elemMatch", filterOfTree(inner)]])]]) }
  const out = X.filterOf(t.of.filter(n => !n.how)), more = [];
  for (const n of t.of.filter(n => n.how)) for (const [k, v] of filterOfTree(n)) if (k === "$and") more.push(...v); else if (out.has(k)) more.push(new Map([[k, v]])); else out.set(k, v);
  if (more.length) out.set("$and", [...out.get("$and") || [], ...more]);
  return out;
}
const chipText = c => `${c.field} ${X.opWord(c.op, c.value instanceof Date ? "date" : "")} ${X.chipValue(c)}`.trim();
/** A group in a few words, for its chip. */
const inShort = (t, deep = 0) => { const s = t.of.map(n => n.how ? inShort(n, deep + 1) : chipText(n)).join(t.how === "all" ? " and " : " or "), all = t.item ? `an item of ${t.item} where ${s}` : t.how === "none" ? `not (${s})` : s; return deep && t.of.length > 1 && t.how !== "none" ? `(${all})` : all };

// ---- rows that one fills in ----
/** What is drawn: { tree, fields, changed } by the id of its place. A row is { field, op, text, kind }, its value as it is typed. `kind` is only there when
 *  the value is of another kind than the field usually has. */
const PLACES = {};
const MANY = new Set(["in", "nin", "all"]), NONE = new Set(["yes", "no"]);
const quoted = s => /^\s|\s$|[,"]|^$/.test(s) ? JSON.stringify(s) : s;
const rowOf = (c, known) => { const v = Array.isArray(c.value) && MANY.has(c.op) ? c.value : [c.value], kind = NONE.has(c.op) || !v.length ? "" : X.kindOfValue(v[0]), usual = known.get(c.field)?.kind; return { field: c.field, op: c.op, text: NONE.has(c.op) ? "" : MANY.has(c.op) ? v.map(x => typeof x === "string" ? quoted(x) : X.textOf(x)).join(", ") : X.textOf(c.value), kind: kind === usual || c.op === "size" ? "" : kind } };
const rowsOf = (t, known) => t.how ? { ...t, of: t.of.map(n => rowsOf(n, t.item ? within(known, t.item) : known)) } : rowOf(t, known);
/** The fields of the items of a list. */
const within = (known, item) => new Map([...known].filter(([k]) => k.startsWith(item + ".")).map(([k, f]) => [k.slice(item.length + 1), f]));
const blankRow = () => ({ field: "", op: "eq", text: "", kind: "" });
const isBlank = n => n.how ? n.of.every(isBlank) : !n.field.trim() && !n.text.trim();
const kindOfRow = (n, known) => n.op === "has" || n.op === "begins" ? "string" : n.op === "size" ? "int" : n.kind || known.get(n.field.trim())?.kind || "other";
/** The values in a list, with commas between them. One in quotes is a text, whatever stands in it. */
function listFrom(text, one) {
  const all = [];
  for (const m of text.matchAll(/\s*("(?:[^"\\]|\\.)*"|[^,]+)\s*(?:,|$)/g)) { const t = m[1].trim(); if (t) all.push(t[0] === '"' && t.length > 1 && t.at(-1) === '"' ? JSON.parse(t) : one(t)) }
  return all;
}
function valueOfRow(n, known) {
  const kind = kindOfRow(n, known), loose = t => { try { return parse(t) } catch { return t } };
  const one = t => t.trim() === "null" ? null : ["other", "null", "object", "array"].includes(kind) || !X.KINDS_TO_CHOOSE.includes(kind) ? loose(t) : X.valueFrom(t, kind);
  if (n.op === "has" || n.op === "begins") { if (!n.text) throw Error("Give the text to look for."); return n.text }
  if (MANY.has(n.op)) { const all = listFrom(n.text, one); if (!all.length) throw Error("Give some values, with commas between them."); return all }
  if (kind !== "string" && !n.text.trim()) throw Error("Give a value.");
  return one(n.text);
}
/** The tree that the rows stand for. Empty rows don't count. What is wrong is thrown with its `row`; with `loose`, such a row is left out. */
function treeOfRows(t, known, loose = false) {
  const of = [], inside = t.item ? within(known, t.item) : known;
  if (t.item != null && !t.item.trim() && !isBlank(t)) { if (loose) return null; throw Object.assign(Error("Name the list."), { row: t }) }
  for (const n of t.of) {
    if (isBlank(n)) continue;
    if (n.how) { const g = treeOfRows(n, inside, loose); if (g?.of.length) of.push(g); continue }
    try {
      const field = n.field.trim();
      if (!field) throw Error("Choose a field.");
      if (field[0] === "$") throw Error("The name of a field doesn't begin with $.");
      of.push(NONE.has(n.op) ? { field, op: n.op } : { field, op: n.op, value: valueOfRow(n, inside) });
    } catch (e) { if (!loose) throw Object.assign(e, { row: n }) }
  }
  return { how: t.how, ...t.item && { item: t.item.trim() }, of };
}

// ---- drawing them ----
const HOW = { all: "all", any: "any", none: "none" };
const nodeAt = (id, path) => path === "" ? PLACES[id].tree : path.split(".").reduce((n, i) => n.of[i], PLACES[id].tree);
/** What is known of the fields at a place in the tree: inside an item of a list, of those of the item. */
function knownAt(id, path) { let n = PLACES[id].tree, known = PLACES[id].fields(); for (const i of path === "" ? [] : path.split(".")) { if (n.item) known = within(known, n.item); n = n.of[i] } return known }
const hintFor = (n, kind) => MANY.has(n.op) ? "a, b, c" : kind === "date" ? "2026-12-31" : kind === "id" ? "24 hex digits" : n.op === "size" ? "3" : X.NUMBERS.includes(kind) ? "number" : "value";
function rowHtml(id, n, path, known) {
  const kind = kindOfRow(n, known), ops = [...new Set([...X.opsFor(known.get(n.field)?.kind || n.kind || "other"), n.op])], often = known.get(n.field)?.values, at = `${id}-${path.replace(/\./g, "-")}`;
  const value = NONE.has(n.op) ? '<span class="cb-value"></span>' : kind === "bool" && !MANY.has(n.op) ? `<select class="cb-value" data-cb="text" aria-label="Value"><option ${n.text === "false" ? "" : "selected"}>true</option><option ${n.text === "false" ? "selected" : ""}>false</option></select>`
    : `<input class="cb-value" data-cb="text" value="${esc(n.text)}" ${often?.size ? `list="cbv-${at}"` : ""} placeholder="${hintFor(n, kind)}" aria-label="Value" autocomplete="off" autocapitalize="off" spellcheck="false">${often?.size ? `<datalist id="cbv-${at}">${[...often].sort((a, b) => b[1] - a[1]).slice(0, 20).map(([v]) => `<option value="${esc(X.textOf(v))}"></option>`).join("")}</datalist>` : ""}`;
  return `<div class="cb-row ${NONE.has(n.op) ? "bare" : ""}" data-cbpath="${path}"><input class="cb-field" data-cb="field" value="${esc(n.field)}" list="cbf-${id}-${path.split(".").slice(0, -1).join("-")}" placeholder="field" aria-label="Field" autocomplete="off" autocapitalize="off" spellcheck="false"><select class="cb-op" data-cb="op" aria-label="Condition">${ops.map(o => `<option value="${o}" ${o === n.op ? "selected" : ""}>${X.opWord(o, kind)}</option>`).join("")}</select>${value}${signBtn("cbdrop", "close", "Remove this condition", `${id} ${path}`, "ghost small cb-x")}<p class="err" hidden></p></div>`;
}
function groupHtml(id, t, path, known) {
  const inside = t.item != null ? within(known, t.item) : known, deep = path === "" ? 0 : path.split(".").length, arg = `${id} ${path}`, lists = [...inside].filter(([, f]) => f.kind === "array").map(([k]) => k);
  return `<fieldset class="cb-group ${deep ? "in" : ""}" data-cbpath="${path}"><legend>Conditions</legend><div class="cb-top">${t.item != null ? `<span>An item of</span><input class="cb-item" data-cb="item" value="${esc(t.item)}" list="cbl-${id}-${path.replace(/\./g, "-")}" placeholder="list" aria-label="The list" autocomplete="off" spellcheck="false"><datalist id="cbl-${id}-${path.replace(/\./g, "-")}">${[...known].filter(([, f]) => f.kind === "array").map(([k]) => `<option value="${esc(k)}"></option>`).join("")}</datalist><span>meets</span>` : "<span>Match</span>"}<select data-cb="how" aria-label="How many of these conditions">${Object.entries(HOW).map(([k, w]) => `<option value="${k}" ${k === t.how ? "selected" : ""}>${w}</option>`).join("")}</select><span>of these</span>${deep ? signBtn("cbdrop", "trash", "Remove this group", arg, "ghost small cb-x") : ""}</div>
<datalist id="cbf-${id}-${path.replace(/\./g, "-")}">${[...inside.keys()].slice(0, 200).map(k => `<option value="${esc(k)}"></option>`).join("")}</datalist>
${t.of.map((n, i) => { const p = path === "" ? `${i}` : `${path}.${i}`; return n.how ? groupHtml(id, n, p, inside) : rowHtml(id, n, p, inside) }).join("")}
<div class="cb-add"><button type="button" class="small ghost x-with" data-act="cbadd" data-arg="${arg}">${sign("plus")}Condition</button>${deep < 3 ? `<button type="button" class="small ghost x-with" data-act="cbgroup" data-arg="${arg}">${sign("group")}Group</button>${lists.length ? `<button type="button" class="small ghost x-with" data-act="cbitem" data-arg="${arg}">${sign("array")}Item of a list</button>` : ""}` : ""}</div></fieldset>`;
}
/** Draws the rows of a tree at a place. `fields`: gives what is known of the fields there. `changed`: called after each change. */
function builder(id, tree, fields, changed) {
  const t = rowsOf(tree, fields());
  if (!t.of.length) t.of.push(blankRow());
  PLACES[id] = { tree: t, fields, changed };
  return placeHtml(id);
}
/** What is drawn there already, drawn again. */
const placeHtml = id => `<div class="cb" data-cbid="${id}">${groupHtml(id, PLACES[id].tree, "", PLACES[id].fields())}</div>`;
/** The filter that stands at a place. It throws what is wrong, unless `loose`, and marks the row. */
function filterAt(id, loose = false) {
  const p = PLACES[id], box = $(`[data-cbid="${id}"]`);
  try { return filterOfTree(treeOfRows(p.tree, p.fields(), loose)) } catch (e) { if (box && e.row) { const r = $$("[data-cbpath]", box).find(r => nodeAt(id, r.dataset.cbpath) === e.row), err = r && $(":scope>.err", r); if (err) { err.textContent = e.message; err.hidden = false; $(".cb-field", r).value.trim() ? $(".cb-value", r)?.focus() : $(".cb-field", r).focus() } else if (r) $(".cb-item", r)?.focus() } throw e }
}
function again1(id, focus) {
  const box = $(`[data-cbid="${id}"]`);
  box.outerHTML = placeHtml(id);
  const now = $(`[data-cbid="${id}"]`); finish(now);
  if (focus != null) $(`[data-cbpath="${focus}"] :is(.cb-item,.cb-field)`, now)?.focus({ preventScroll: true });
  PLACES[id].changed();
}
const placeOf = a => { const i = a.indexOf(" "); return [a.slice(0, i), a.slice(i + 1)] };
const under = (path, i) => path === "" ? `${i}` : `${path}.${i}`;
document.addEventListener("input", e => {
  const t = e.target, what = t.dataset?.cb, box = what && t.closest("[data-cbid]");
  if (!box) return;
  const id = box.dataset.cbid, line = t.closest("[data-cbpath]"), path = line.dataset.cbpath, n = nodeAt(id, path), known = knownAt(id, path), was = line.matches(".cb-row") && kindOfRow(n, known);
  n[what] = t.value;
  const err = $(":scope>.err", line); if (err) err.hidden = true;
  if (what === "field" || what === "op") {
    if (what === "field") n.kind = "";
    const kind = kindOfRow(n, known);
    if (what === "field" && !X.opsFor(known.get(n.field)?.kind || "other").includes(n.op)) n.op = "eq";
    if (kind === "bool" && !MANY.has(n.op) && !/^(true|false)$/.test(n.text)) n.text = "true";
    // the row is only drawn anew when it asks for something else: who types is not disturbed
    if (what === "op" || kind !== was || known.get(n.field)?.values.size) { const at = t.selectionStart; line.outerHTML = rowHtml(id, n, path, known); const now = $(`[data-cbpath="${path}"] [data-cb=${what}]`, box); now.focus({ preventScroll: true }); if (what === "field") now.setSelectionRange(at, at); finish(box) }
  }
  if (what === "field" && known.has(n.field) && known.get(n.field).kind !== "object") valuesFor(n.field, PLACES[id].fields === X.knownFields && known === X.knownFields()).then(all => all && fillValues(id, path, all));
  PLACES[id].changed();
});
function fillValues(id, path, all) { const l = $(`#cbv-${id}-${path.replace(/\./g, "-")}`); if (l) l.innerHTML = all.slice(0, 20).map(v => `<option value="${esc(X.textOf(v.v))}"></option>`).join("") }

// ---- values that a field has ----
const asked = {};
/** The values that are frequent among 1000 documents at random: { v, share } of each, or null. Kept for a while, as it is asked again with each letter. */
async function valuesFor(field, plain1 = true) {
  const at = `${ns()}\n${field}`, k = X.knownFields().get(field)?.kind;
  if (!plain1 || !["string", "int", "bool", "array"].includes(k)) return null;
  if (asked[at] && Date.now() - asked[at].t < 60000) return asked[at].all;
  asked[at] = { t: Date.now(), all: may(look(S.db, { aggregate: S.coll, pipeline: [{ $sample: { size: 1000 } }, ...k === "array" ? [{ $unwind: `$${field}` }] : [], { $group: { _id: `$${field}`, n: { $sum: 1 } } }, { $sort: { n: -1 } }, { $limit: 20 }], cursor: { batchSize: 20 }, maxTimeMS: 2000 })).then(r => {
    const all = (r?.cursor.firstBatch || []).map(d => [d instanceof Map ? d.get("_id") : d._id, Number(d instanceof Map ? d.get("n") : d.n)]).filter(([v]) => ["string", "int", "bool"].includes(X.kindOfValue(v)) && String(v).length < 60);
    return all.length && all[0][1] > 1 ? all.map(([v, n]) => ({ v, n })) : null;
  }) };
  return asked[at].all;
}

// ---- the sheet ----
/** Lets one build a filter. `text`: what it begins with. `done` gets the new text. `only`: the only fields that it may name. */
function open({ title = "Build a filter", text = "", done, yes = "Find", only = null }) {
  let tree;
  try { tree = treeOfFilter(parseDoc(text, "A filter")) } catch (e) { return say(e.message) }
  if (!tree) return say("This filter says more than can be built here. Change its text instead.");
  const fields = only ? () => new Map(only.map(k => [k, X.knownFields().get(k) || { kind: "other", values: new Map() }])) : X.knownFields, place = ns();
  let turn = 0, timer = 0;
  const told = () => {
    clearTimeout(timer);
    const f = filterAt("sheet", true), out = $("#cbtext"), n = $("#cbcount"), mine = ++turn;
    if (!out) return;
    out.innerHTML = f.size ? paint(plain(show(f))) : '<span class="help">{ }</span>';
    n.setAttribute("aria-busy", "true");
    timer = setTimeout(async () => {
      let r, why = ""; try { r = (await look(S.db, { aggregate: S.coll, pipeline: [{ $match: f }, { $count: "n" }], cursor: {}, maxTimeMS: 3000 })).cursor.firstBatch[0]; } catch (e) { why = e.code === 50 ? "More than can be counted in 3 seconds" : e.message }
      if (mine !== turn || !n.isConnected || place !== ns()) return;
      n.removeAttribute("aria-busy"); const got = Number((r instanceof Map ? r.get("n") : r?.n) ?? 0), all = D.stats?.count;
      n.innerHTML = why ? esc(why) : f.size ? `<b>${num(got)}</b>${all != null ? ` of ${num(all)}` : ""} ${got === 1 && all == null ? "document matches" : "documents match"}` : `All ${all != null ? `<b>${num(all)}</b> ` : ""}documents`;
    }, 300);
  };
  ask(title, `${builder("sheet", tree, fields, told)}<div class="cb-out"><p id="cbcount" role="status"></p><pre id="cbtext"></pre></div>`, yes, () => { const f = filterAt("sheet"); return done(f.size ? show(f) : "") }, "main", { shape: "sheet", help: `In <b>${esc(plain(ns()))}</b>${only ? `, by ${esc(only.join(", "))}` : ""}` });
  const first = $$(".cb-field", dlg).find(e => !e.value); if (first) first.focus(); else document.activeElement?.blur();
  told();
}

Object.assign(ACT, {
  cbadd: a => { const [id, p] = placeOf(a), g = nodeAt(id, p); g.of.push(blankRow()); again1(id, under(p, g.of.length - 1)) },
  cbgroup: a => { const [id, p] = placeOf(a), g = nodeAt(id, p), last = g.of.at(-1); if (last && isBlank(last)) g.of.pop(); g.of.push({ how: g.how === "any" ? "all" : "any", of: [blankRow(), blankRow()] }); again1(id, under(p, g.of.length - 1) + ".0") },
  cbitem: a => { const [id, p] = placeOf(a), g = nodeAt(id, p), known = knownAt(id, p), inside = g.item ? within(known, g.item) : known, last = g.of.at(-1); if (last && isBlank(last)) g.of.pop(); g.of.push({ how: "all", item: [...inside].find(([k, f]) => f.kind === "array" && within(inside, k).size)?.[0] || [...inside].find(([, f]) => f.kind === "array")?.[0] || "", of: [blankRow()] }); again1(id, under(p, g.of.length - 1) + ".0") },
  cbdrop: a => { const [id, p] = placeOf(a), i = p.lastIndexOf("."), up = i < 0 ? "" : p.slice(0, i), g = nodeAt(id, up); g.of.splice(+p.slice(i + 1), 1); if (!g.of.length) g.of.push(blankRow()); again1(id, under(up, Math.max(0, Math.min(+p.slice(i + 1), g.of.length - 1)))) },
  cbopen: () => { const f = $("#xbar form"); closePop(); return open({ text: f ? f.elements.filter.value : S.filter, done: text => ACT.xbuilt(text) }) },
});
X.filters = { treeOfFilter, filterOfTree, inShort, builder, placeHtml, filterAt, valuesFor, open, has: id => !!PLACES[id] };
}
