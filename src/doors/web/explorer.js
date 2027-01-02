"use strict";
// The page Collections: one collection, its documents as a grid, a list or JSON, filters, the panel that edits a document, fields, indexes and details. The tabs
// Pipeline and Search are in pipeline.js and docsearch.js, and get what they need of this from V.collections.parts.

const kindOf = () => D.colls[S.db]?.find(c => c.name === S.coll)?.type || "collection";
const planOf = (p, o = []) => { if (p && typeof p === "object") { if (p.stage) o.push(p); Object.values(p).forEach(x => planOf(x, o)) } return o };
let asking = 0; // counts the loads of a collection, so that a late answer to an earlier one changes nothing
/** What a tab asks the server for. The others are set below. */
const LOAD = {
  indexes: () => loadIndexes(), // in databases.js
};
async function loadColl() {
  const mine = ++asking;
  if (!S.coll) return;
  if (kindOf() === "view" && S.tab === "indexes" || kindOf() !== "collection" && S.tab === "search") S.tab = "documents";
  // the documents are asked for along with the sizes; the other tabs come after them, as Indexes shows them
  const at = ns(), sizes = kindOf() === "view" ? null : may(look(S.db, { collStats: S.coll })), docs = S.tab === "documents" ? LOAD.documents(mine, sizes) : null;
  const [stats] = await Promise.all([sizes, docs]);
  if (mine !== asking || at !== ns()) return;
  D.stats = stats;
  const c = D.colls[S.db]?.find(c => c.name === S.coll);
  if (c && stats && c.type === "collection") { c.count = stats.count; const n = $(".x>.tree [aria-current] span:last-child"); if (n) n.textContent = short(Number(c.count)) }
  if (!docs) await LOAD[S.tab]();
}

/** What a tab shows. The others are set below. */
const T = {
  indexes: () => indexesTab(),
};
/** The index that this filter and order would need. */
const suggested = () => { try { const o = x => Object.fromEntries([...x].map(([k, v]) => [k, v instanceof Map ? o(v) : v])); return indexFor({ op: "query", planSummary: "COLLSCAN", docsExamined: 1e9, command: { filter: o(parseDoc(S.filter)), sort: o(parseDoc(S.sort)) } }) } catch { return null } };
/** Leaves the collections in the list whose name has this in it, and the databases with any of them. */
function sift(e) { D.sift = e.value; const q = e.value.toLowerCase(); for (const d of $$(".tree > div[data-db]")) { const all = $$(":scope > button", d); all.forEach(b => b.hidden = !b.firstChild.textContent.toLowerCase().includes(q)); d.hidden = !!q && all.every(b => b.hidden) } }

// Everything below stands in a block, so that its many short names are its own.
{
const X_SIGNS = {
  string: '<path d="M5 7V5h14v2M12 5v14M9 19h6"/>', number: '<path d="M9.5 4L7 20M17 4l-2.5 16M4.5 9h16M3.5 15h16"/>', date: '<rect x="4" y="5" width="16" height="15" rx="2"/><path d="M4 10h16M8.5 3v4M15.5 3v4"/>',
  id: '<path d="M12 3l8 4.5v9L12 21l-8-4.5v-9z"/><path d="M12 10v4"/>', bool: '<rect x="2.5" y="7" width="19" height="10" rx="5"/><circle cx="16.5" cy="12" r="2.2"/>', object: '<path d="M8.5 4C6 4 6.5 7 6.5 9S5.5 12 4 12c1.5 0 2.5 1 2.5 3s-.5 5 2 5M15.5 4c2.5 0 2 3 2 5s1 3 2.5 3c-1.5 0-2.5 1-2.5 3s.5 5-2 5"/>',
  array: '<path d="M8.5 4H5v16h3.5M15.5 4H19v16h-3.5"/>', null: '<circle cx="12" cy="12" r="7.5"/><path d="M6.8 17.200L17.2 6.8"/>', other: '<rect x="4" y="4" width="16" height="16" rx="2"/><path d="M9 9h6v6H9z"/>',
  sort: '<path d="M8 5v14M4.5 15.5L8 19l3.5-3.5M16 19V5M12.5 8.5L16 5l3.5 3.5"/>', columns: '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M9 4v16M15 4v16"/>', grid: '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M3 9.5h18M3 14.5h18M9 9.5V20"/>',
  open: '<path d="M14 4h6v6M20 4l-7 7M10 20H4v-6M4 20l7-7"/>', left: '<path d="M15 6l-6 6 6 6"/>', asc: '<path d="M12 19V5M6 11l6-6 6 6"/>', desc: '<path d="M12 5v14M6 13l6 6 6-6"/>',
  
  code: '<path d="M8.5 7l-5 5 5 5M15.5 7l5 5-5 5"/>', past: '<path d="M4 4v5h5M4.5 9A8.5 8.5 0 1 1 3.5 13M12 8v4.5l3 2"/>', hide: '<path d="M4 4l16 16M9.9 5.300A9.6 9.6 0 0 1 12 5c5.5 0 9 7 9 7a16 16 0 0 1-2.7 3.5M6.2 7A15.5 15.5 0 0 0 3 12s3.5 7 9 7a9 9 0 0 0 4-.9"/>', split: '<path d="M12 4v16M4 8h4M4 12h4M4 16h4M16 8h4M16 12h4M16 16h4"/>',
  list: '<path d="M9 6h12M9 12h12M9 18h12M4 6v.01M4 12v.01M4 18v.01"/>', gauge2: '<path d="M4.500 18a9 9 0 1 1 15 0M12 14l4-5"/>',
  run: '<path d="M7 4.5v15l12-7.5z"/>', index: '<path d="M13 3L5 13.5h6L10 21l8.5-11H12z"/>', undo: '<path d="M8 5L4 9l4 4M4 9h10a6 6 0 0 1 0 12h-3"/>',
};
for (const [k, v] of Object.entries(X_SIGNS)) SIGNS[k] ??= v;

/** What this section remembers. `cols` and `known` hold, for each collection, the choice of columns and the fields seen so far. */
const X = { pane: true, size: 50, raw: false, marked: new Set(), at: null, doc: null, cols: {}, known: {}, total: null, ms: 0, cond: null, tags: {}, last: null, shift: false, before: null, wrongIn: "", viewOn: "", field: "", fieldq: "", fieldpick: "all", undo: null, place: "", drafts: {}, missing: "", going: false };
/** On a phone, documents begin as a list: a table shows two of its columns there. */
const keepShape = () => { try { localStorage.setItem("explorer.shape", S.shape) } catch { } };
try { X.pane = localStorage.getItem("explorer.pane") !== "closed"; X.cols = JSON.parse(localStorage.getItem("explorer.cols")) || {} } catch { }

// ---- values ----
const KINDS = { string: "String", int: "Int32", double: "Double", long: "Int64", decimal: "Decimal128", bool: "Boolean", date: "Date", id: "ObjectId", null: "Null", object: "Object", array: "Array", uuid: "UUID", binary: "Binary", regex: "Regex", time: "Timestamp", other: "Other" };
function kindOfValue(v) {
  if (v === null) return "null";
  if (typeof v === "string") return "string";
  if (typeof v === "boolean") return "bool";
  if (typeof v === "bigint") return "long";
  if (typeof v === "number") return Number.isInteger(v) && !Object.is(v, -0) ? "int" : "double";
  if (v instanceof Double) return "double";
  if (v instanceof Decimal) return "decimal";
  if (v instanceof Id) return "id";
  if (v instanceof Date) return "date";
  if (Array.isArray(v)) return "array";
  if (v instanceof Raw) return v.type === 5 ? v.bytes[4] === 4 && v.bytes.length === 21 ? "uuid" : "binary" : v.type === 11 ? "regex" : v.type === 17 ? "time" : "other";
  return "object";
}
const NUMBERS = ["int", "double", "long", "decimal"];
/** The sign of a kind; all numbers share one. */
const kindSign = (k, title) => `<span class="x-kind" title="${title || KINDS[k]}">${sign(NUMBERS.includes(k) ? "number" : X_SIGNS[k] ? k : "other")}</span>`;
const group = k => NUMBERS.includes(k) ? "number" : k;
const cloneOf = v => v instanceof Map ? new Map([...v].map(([k, x]) => [k, cloneOf(x)])) : Array.isArray(v) ? v.map(cloneOf) : v;
const getAt = (d, path) => path.reduce((v, k) => v instanceof Map ? v.get(k) : Array.isArray(v) ? v[k] : undefined, d);
function setAt(d, path, v) { const on = getAt(d, path.slice(0, -1)), k = path.at(-1); if (on instanceof Map) on.set(k, v); else on[k] = v }
function dropAt(d, path) { const on = getAt(d, path.slice(0, -1)), k = path.at(-1); if (on instanceof Map) on.delete(k); else on.splice(k, 1) }
/** Whether a filter can name this field: a dot or a dollar in a name means something else there. */
const namable = path => path.every(k => typeof k === "number" || k && !/[.\0]|^\$/.test(k));
const when = v => v.toLocaleString("en-GB", { day: "2-digit", month: "short", year: "numeric", hour: "2-digit", minute: "2-digit", second: "2-digit" });
/** A value in a few words, for cells and folded parts. */
function brief(v, most = 160) {
  const k = kindOfValue(v);
  if (k === "string") return esc(plain(v.slice(0, most)).replace(/\s+/g, " ")) || '<span class="x-none">empty</span>';
  if (k === "id") return `<span class="x-id">${v.hex}</span>`;
  if (k === "date") return `<span title="${v.toISOString()}">${when(v)}</span>`;
  if (k === "bool") return `<span class="x-bool ${v}">${v}</span>`;
  if (k === "null") return '<span class="x-none">null</span>';
  if (k === "array") return `<span class="x-count">${num(v.length)}</span><span class="x-part">${esc(plain(show(v.slice(0, 5)).slice(0, most)))}</span>`;
  if (k === "object") return `<span class="x-part">${esc(plain(show(new Map([...v].slice(0, 8))).slice(0, most)))}</span>`;
  if (k === "double" || k === "decimal") return esc(v.text ?? String(v.valueOf()));
  return esc(k === "int" || k === "long" ? String(v) : show(v).slice(0, most));
}
/** What a person typed for a value of kind `k`. */
function valueFrom(text, k) {
  const t = text.trim(), whole = () => { if (!/^[+-]?\d+$/.test(t)) throw Error("This has to be a whole number."); return BigInt(t.replace("+", "")) };
  switch (k) {
    case "string": return text;
    case "int": { if (/^[+-]?\d*\.\d+$/.test(t)) return double(+t); const n = whole(); return BigInt.asIntN(32, n) === n ? Number(n) : long(n) }
    case "long": return long(whole());
    case "double": if (!t || isNaN(t) && !/^(NaN|[+-]?Infinity)$/.test(t)) throw Error("This has to be a number."); return double(+t);
    case "decimal": return CALLS.Decimal128(t);
    case "bool": if (!/^(true|false)$/i.test(t)) throw Error("Write true or false."); return /true/i.test(t);
    case "date": return CALLS.ISODate(t.replace(/^(\d{4}-\d\d-\d\d) (?=\d)/, "$1T"));
    case "id": return CALLS.ObjectId(t);
    case "null": return null;
  }
  const v = parse(t);
  if ((k === "object" || k === "array") && kindOfValue(v) !== k) throw Error(k === "array" ? "A list starts with [." : "An object starts with {.");
  return v;
}
/** The other way: what stands in the field where one changes it. */
const textOf = v => { const k = kindOfValue(v); return k === "string" ? v : k === "id" ? v.hex : k === "date" ? v.toISOString() : k === "decimal" ? v.text : ["int", "long", "double", "bool"].includes(k) ? String(v.valueOf()) : show(v) };
/** The nearest value of another kind. */
function turnInto(v, k) {
  const from = kindOfValue(v);
  try { return valueFrom(k === "string" ? textOf(v) : NUMBERS.includes(k) && NUMBERS.includes(from) && k !== "double" && k !== "decimal" ? String(Math.trunc(Number(textOf(v)))) : textOf(v), k) } catch { }
  return { string: "", int: 0, double: double(0), long: 0n, decimal: new Decimal("0"), bool: false, date: new Date(), id: newId(), null: null, object: new Map(), array: [] }[k];
}

// ---- menus and small windows over the page ----
/** Opens one below a button, or at a point. `cls`: x-menu for a menu, x-form for a small form. */
function float(from, html, cls = "x-menu") { openPop(from, html, { menu: cls.startsWith("x-menu") }); pop.classList.add(...cls.split(" ")); $("[autofocus]", pop)?.focus() }
const item = (act, arg, text, s = "", more = "") => menuItems([{ act, arg, text, sign: s, danger: more === "danger", keys: more === "danger" ? "" : more }]);
const RULE = "<hr>";
const iconBtn = (act, s, name, arg = "", cls = "") => signBtn(act, s, esc(name), arg, `x-icon ${cls}`);

// ---- a text field that colours what is in it ----
/** The coloured text lies under the field, which has the same letters in no colour. `lines`: with numbers. */
const editor = (name, text, { lines = false, id = "", hint = "", label = name, fixed = false } = {}) => `<div class="x-code ${lines ? "lines" : ""}"><pre aria-hidden="true">${coloured(text, lines)}</pre><textarea ${id ? `id="${id}"` : ""} name="${name}" aria-label="${esc(label)}" rows="1" spellcheck="false" autocomplete="off" autocapitalize="off" placeholder="${esc(hint)}" ${fixed ? "readonly" : ""}>${"\n" + esc(text)}</textarea></div>`;
const coloured = (text, lines) => lines ? text.split("\n").map(l => `<div>${paint(l) || " "}</div>`).join("") : paint(text) + "\n";
const recolour = t => { const b = t.closest(".x-code"); $("pre", b).innerHTML = coloured(t.value, b.classList.contains("lines")) };
function setText(t, text) { t.value = text; recolour(t); t.dispatchEvent(new Event("input", { bubbles: true })) }
const OPERATORS = ["$eq", "$ne", "$gt", "$gte", "$lt", "$lte", "$in", "$nin", "$exists", "$regex", "$and", "$or", "$nor", "$not", "$all", "$elemMatch", "$size", "$type", "$expr", "$mod"];
/** Names of fields and operators that begin with what stands before the cursor. */
function suggest(t) {
  const box = t.closest(".x-code"), word = /[$\w.]+$/.exec(t.value.slice(0, t.selectionStart))?.[0] || "";
  $(".x-hints", box)?.remove();
  if (!word || t.selectionStart !== t.selectionEnd || (t.value.slice(0, t.selectionStart).split('"').length % 2 === 0 && word[0] !== "$")) return;
  const inPipe = t.name === "pipe" || t.name === "stage", fields = [...t.name === "stage" ? PARTS.fieldsFor(t) : knownFields()].map(([k, f]) => [k, f.kind]), quoted = word[0] === "$" && inPipe ? fields.map(([k, s]) => ["$" + k, s]) : [];
  const all = word[0] === "$" ? [...(t.name === "pipe" ? PARTS.stageNames : []).concat(OPERATORS).map(o => [o, ""]), ...quoted] : fields;
  const hits = all.filter(([k]) => k.toLowerCase().startsWith(word.toLowerCase()) && k !== word).slice(0, 7);
  if (!hits.length) return;
  box.insertAdjacentHTML("beforeend", `<div class="x-hints" role="listbox">${hits.map(([k, s], i) => `<button type="button" role="option" tabindex="-1" data-hint="${esc(k)}" aria-selected="${!i}">${s ? kindSign(s) : sign("code")}<span>${esc(k)}</span></button>`).join("")}<p><kbd>Tab</kbd> to take it</p></div>`);
}
function takeHint(t, hint) {
  const at = t.selectionStart, word = /[$\w.]+$/.exec(t.value.slice(0, at))?.[0] || "", text = /^[$\w.]+$/.test(hint) && (!hint.includes(".") || hint[0] === "$") ? hint : JSON.stringify(hint);
  t.focus(); t.setRangeText(text, at - word.length, at, "end"); recolour(t); $(".x-hints", t.closest(".x-code"))?.remove();
}

// ---- what fields there are ----
const knownFields = () => X.known[ns()] ||= new Map(), knownIn = coll => X.known[`${S.db}.${coll}`] ||= new Map();
/** Notes the fields of documents that came along, with the values they often have. */
function learn(docs, coll = S.coll) {
  const all = knownIn(coll);
  for (const f of all.values()) f.values = new Map();
  const add = (d, at) => { for (const [k, v] of d) {
    if (!namable([k])) continue;
    const name = at + k, kind = kindOfValue(v), f = all.get(name) || { kind, values: new Map() };
    if (f.kind === "null") f.kind = kind;
    all.set(name, f);
    if (kind === "object" && at.split(".").length < 4) add(v, name + ".");
    else if (kind === "array") { const o = v.find(x => x instanceof Map); if (o && at.split(".").length < 3) add(o, name + ".") }
    else if (["string", "bool", "int"].includes(kind) && String(v).length < 60) f.values.set(v, (f.values.get(v) || 0) + 1);
  } };
  docs.forEach(d => add(d, ""));
}

// ---- filters as a list of conditions ----
const OPS = { eq: ["is", "$eq"], ne: ["is not", "$ne"], has: ["contains", "$regex"], begins: ["begins with", "$regex"], gt: [">", "$gt"], gte: ["≥", "$gte"], lt: ["<", "$lt"], lte: ["≤", "$lte"], in: ["is any of", "$in"], nin: ["is none of", "$nin"], all: ["has all of", "$all"], size: ["has this many items", "$size"], yes: ["exists", "$exists"], no: ["is missing", "$exists"] };
const DATE_WORDS = { gt: "is after", gte: "is on or after", lt: "is before", lte: "is on or before" };
/** One item of a list is enough for these. */
const LIST_WORDS = { eq: "has the item", ne: "doesn't have", in: "has any of", nin: "has none of" };
const opWord = (op, kind) => kind === "date" && DATE_WORDS[op] || kind === "array" && LIST_WORDS[op] || OPS[op][0];
const opsFor = kind => kind === "bool" ? ["eq", "ne", "yes", "no"] : kind === "date" || NUMBERS.includes(kind) ? ["eq", "ne", "gt", "gte", "lt", "lte", "in", "yes", "no"] : kind === "array" ? ["eq", "ne", "in", "nin", "all", "size", "yes", "no"] : kind === "object" ? ["eq", "yes", "no"] : kind === "id" ? ["eq", "ne", "in", "yes", "no"] : ["eq", "ne", "has", "begins", "in", "nin", ...kind === "other" ? ["gt", "gte", "lt", "lte"] : [], "yes", "no"];
const literal = s => s.replace(/[\\^$.*+?()[\]{}|]/g, "\\$&"), unliteral = s => s.replace(/\\([\\^$.*+?()[\]{}|])/g, "$1");
/** The conditions of a filter, or null if it says more than a list of them can. */
function conditions(filter) {
  const all = [];
  const one = (field, v) => {
    if (field === "$and" && Array.isArray(v)) return v.every(d => d instanceof Map && [...d].every(([k, x]) => one(k, x)));
    if (field[0] === "$") return false;
    if (v instanceof Raw && v.type === 11) return pattern(field, v);
    const ops = v instanceof Map ? [...v] : [];
    if (!ops.some(([k]) => k[0] === "$")) { all.push({ field, op: "eq", value: v }); return true }
    return ops.every(([k, x]) => {
      if (k === "$exists") { all.push({ field, op: x === false || x === 0 ? "no" : "yes" }); return true }
      if (k === "$regex") return !v.has("$options") && x instanceof Raw && pattern(field, x);
      const op = Object.keys(OPS).find(o => OPS[o][1] === k);
      if (!op || ["in", "nin", "all"].includes(op) && !Array.isArray(x)) return false;
      all.push({ field, op, value: x }); return true;
    });
  };
  /** Only a plain text without regard to case is what "contains" stands for. */
  const pattern = (field, v) => { const [p, flags] = text8.decode(v.bytes).split("\0"); const begins = p[0] === "^", t = begins ? p.slice(1) : p; if (flags !== "i" || literal(unliteral(t)) !== t) return false; all.push({ field, op: begins ? "begins" : "has", value: unliteral(t) }); return true };
  return [...filter].every(([k, v]) => one(k, v)) ? all : null;
}
function filterOf(all) {
  const out = new Map(), more = [];
  for (const { field, op, value } of all) {
    const v = op === "eq" && !(value instanceof Map && [...value.keys()].some(k => k[0] === "$")) ? value : new Map([[OPS[op][1], op === "yes" ? true : op === "no" ? false : op === "has" ? CALLS.RegExp(literal(value), "i") : op === "begins" ? CALLS.RegExp("^" + literal(value), "i") : value]]), was = out.get(field);
    if (was === undefined) out.set(field, v instanceof Map && v.has("$regex") ? v.get("$regex") : v);
    else if (was instanceof Map && v instanceof Map && ![...v.keys()].some(k => was.has(k)) && [...was.keys()].every(k => k[0] === "$")) for (const [k, x] of v) was.set(k, x);
    else more.push(new Map([[field, v instanceof Map && v.has("$regex") ? v.get("$regex") : v]]));
  }
  return more.length ? new Map([["$and", [...[...out].map(e => new Map([e])), ...more]]]) : out;
}
/** The conditions of the filter, with groups of them where it has some (conditions.js). */
const nowConditions = () => { try { return PARTS.filters.treeOfFilter(parseDoc(S.filter))?.of ?? null } catch { return null } };
const setConditions = all => find(all.length ? show(PARTS.filters.filterOfTree({ how: "all", of: all })) : "", S.sort);
const nowSort = () => { try { return [...parseDoc(S.sort)].map(([k, v]) => [k, Number(v) < 0 ? -1 : 1]) } catch { return [] } };
const setSort = all => find(S.filter, all.length ? show(new Map(all)) : "");
const addCondition = c => { const all = nowConditions(); if (!all) { X.raw = true; redraw(); return say("The filter is too special for this. Change its text instead.") } return setConditions([...all.filter(a => !(a.field === c.field && a.op === c.op)), c]) };
/** Finds with another filter or order, from the first page on. */
function find(filter, sort) {
  Object.assign(S, { filter, sort, from: [] });
  if (filter || sort) noteRecent(filter, sort); // in saved.js
  return refresh(true);
}

// ---- loading documents ----
/** After another collection was selected, by whatever way: nothing of the one before stays, but a document with changes waits there. */
function settle() {
  if (X.place === ns()) return;
  if (X.doc && !cleanDoc()) X.drafts[X.place] = X.doc;
  X.place = ns(); X.doc = X.drafts[X.place] || null; delete X.drafts[X.place];
  X.raw = false;
}
async function loadDocuments(mine, sizes) {
  settle();
  const place = ns();
  X.before = D.rows?.length ? { place, rows: D.rows } : X.before?.place === place ? X.before : null; // stays in sight if the filter can't be used
  D.rows = null; D.wrong = X.wrongIn = ""; D.plan = null; D.next = 0; X.total = X.last = null; X.marked.clear();
  let filter, sort;
  try { X.wrongIn = "filter"; filter = parseDoc(S.filter, "A filter"); X.wrongIn = "sort"; sort = parseDoc(S.sort, "A sort order"); X.wrongIn = "" } catch (e) { D.wrong = `Can't read the ${X.wrongIn}. ${e.message}`; X.raw = true; return }
  const size = X.size, command = { find: S.coll, filter, sort, skip: S.from.at(-1) || 0, limit: size + 1, maxTimeMS: READ_TIME }, asked = filter.size + sort.size, db = S.db, from = performance.now();
  // large documents fill a reply before it has all of them: the cursor then stays open, which tells that there are more
  const found = cmd(db, command).then(r => { X.ms = performance.now() - from; if (Number(r.cursor.id)) may(cmd(db, { killCursors: command.find, cursors: [r.cursor.id] })); return r });
  try {
    // the rows wait for the sizes, so that they are drawn as soon as they can be clicked
    const [r, plan] = await Promise.all([found, asked ? may(look(db, { explain: command, verbosity: "queryPlanner" })) : null, sizes, loadView()]);
    if (mine !== asking) return;
    const got = r.cursor.firstBatch;
    D.rows = got.slice(0, size);
    D.next = got.length > size || Number(r.cursor.id) ? command.skip + D.rows.length : 0; // where the next page starts
    D.plan = planOf(plan?.queryPlanner?.winningPlan);
    learn(D.rows);
    if (filter.size && !D.next) X.total = command.skip + D.rows.length;
    else if (filter.size || kindOf() === "view") countAll(mine, db, command.find, filter);
  } catch (e) { if (e.code === "gone") throw e; if (mine !== asking) return; X.wrongIn = asked ? "filter" : ""; D.wrong = e.code === 50 ? `This took longer than ${READ_TIME / 1000} seconds and was stopped. An index on the fields of the filter makes it faster.` : e.message }
}
/** How many documents a filter finds. Nobody waits for it, and it gives up soon. */
async function countAll(mine, db, coll, filter) {
  const r = await may(look(db, { aggregate: coll, pipeline: [{ $match: filter }, { $count: "n" }], cursor: {}, maxTimeMS: 3000 }));
  if (mine === asking && r?.cursor.firstBatch[0]) { X.total = Number(r.cursor.firstBatch[0].n); fill("xfoot", footer()) }
}
const fill = (id, html) => { const e = $("#" + id); if (e) { e.innerHTML = html; finish(e) } };
/** Asks again and draws only what may be different, so that nothing else on the page moves. */
async function refresh(top = false) {
  if (!$("#xresults") || S.tab !== "documents") return part();
  const at = ns();
  $("#xresults").setAttribute("aria-busy", "true");
  try { await loadColl() } catch (e) { return part() }
  if (at !== ns() || !$("#xresults") || S.tab !== "documents") return;
  if (D.rows === null && !D.wrong) return; // a later one is on its way
  redraw(top);
}
function redraw(top = false) {
  if (!$("#xresults")) return draw();
  const hold = document.activeElement, was = hold?.closest?.("#xbar") ? hold.name : "", grid = $("#xgrid"), y = grid?.scrollTop || 0, x = grid?.scrollLeft || 0;
  rehome(); fill("xbar", queryBar()); fill("xresults", results()); fill("xfoot", footer()); fill("xnums", headNumbers());
  $("#xresults").removeAttribute("aria-busy");
  const now = $("#xgrid");
  if (now) { now.scrollLeft = x; now.scrollTop = top ? 0 : y }
  const spot = X.raw && X.wrongIn && $(`#xbar [name=${X.wrongIn}]`), n = Number(/at character (\d+)\.$/.exec(D.wrong)?.[1]);
  if (spot) { spot.focus({ preventScroll: true }); if (n) spot.setSelectionRange(Math.min(n - 1, spot.value.length - 1), n) } // the place that is wrong
  else if (was) $(`#xbar [name=${was}]`)?.focus({ preventScroll: true });
}

// ---- the page ----
/** X.away: what a secondary says of its set. It only gives documents out; they are changed on the primary. */
const canWrite = () => kindOf() === "collection" && !X.away;
const awayText = () => `This server is a secondary. Documents are changed on the primary${X.away.primary ? `, ${X.away.primary}` : ""}.`;
const headNumbers = () => {
  const s = D.stats, one = (n, t) => `<span><b>${n}</b> ${t}</span>`;
  return kindOf() === "view" ? `<span>A view${D.info?.name === S.coll && D.info.options?.viewOn ? ` of <b>${esc(plain(`${S.db}.${D.info.options.viewOn}`))}</b>` : ""}</span>` : !s ? "" : (kindOf() === "timeseries" ? "" : one(num(s.count ?? 0), Number(s.count) === 1 ? "document" : "documents")) + one(size(s.size), "of data") + (Number(s.avgObjSize) ? one(size(s.avgObjSize), "on average") : "") + one(size(s.totalIndexSize), `in ${many(s.nindexes, "index").replace("indexs", "indexes")}`);
};
/** `popped`: the same list in a popover, for windows without room for it beside the documents. */
function treeOf(popped = false) {
  const line = (d, c) => `<button type="button" data-act="xopen" data-arg="${esc(d + "." + c.name)}" title="${esc(c.name)}" ${d + "." + c.name === ns() ? 'aria-current="true"' : ""}><span>${esc(plain(c.name))}</span><span>${c.type === "view" ? "view" : c.count != null ? short(Number(c.count)) : ""}</span></button>`;
  return `<nav class="tree" aria-label="Collections"><div class="x-find"><label class="with">${sign("search")}<input ${popped ? "data-sift" : 'id="treeq"'} type="search" placeholder="Find" aria-label="Find a collection" value="${esc(D.sift || "")}" autocomplete="off" spellcheck="false"></label>${iconBtn("newcoll", "plus", "New collection")}${popped ? "" : iconBtn("xpane", "panel", "Hide the list")}</div>${D.dbs.map(d => `<div data-db="${esc(d)}"><h3><button type="button" data-act="${popped ? "xpickdb" : "db"}" data-arg="${esc(d)}" aria-expanded="${D.open.has(d)}">${sign("next")}<span>${esc(plain(d))}</span></button></h3>${D.open.has(d) ? (D.colls[d] || []).map(c => line(d, c)).join("") : ""}</div>`).join("")}</nav>`;
}
function explorer() {
  settle();
  noteAddress();
  if (!S.db) return head("Collections", "Programs create collections by adding documents, or add one here.", btn("newcoll", sign("plus") + "New collection", "main"));
  const s = D.stats, view = kindOf() === "view", kind = view ? "View" : kindOf() === "timeseries" ? "Time series" : s?.capped ? "Capped" : "";
  const tabs = { documents: "Documents", ...kindOf() === "collection" ? { search: "Search" } : {}, pipeline: "Pipeline", fields: "Fields", ...view ? {} : { indexes: "Indexes" }, details: "Details" }, name = esc(plain(S.coll)) || "Collections";
  return `<div class="x ${X.pane ? "" : "closed"} ${X.away ? "away" : ""}">${treeOf()}<div class="x-main"><div class="head x-head"><div class="x-title">${iconBtn("xpane", "panel", "Show the list of collections", "", "x-side x-line")}<div><h1><span class="cut x-name1">${name}</span><button type="button" class="x-other" data-act="xpick1" aria-haspopup="dialog" aria-label="Choose another collection"><span class="cut">${name}</span>${sign("both")}</button>${kind ? `<span class="x-badge">${kind}</span>` : ""}${X.away ? `<span class="x-badge" tabindex="0" data-tip="${esc(awayText())}">Read only</span>` : ""}</h1><p id="xnums">${headNumbers()}</p></div></div><div class="row">${S.coll ? `${canWrite() ? `<button type="button" class="main x-with" data-act="insert" aria-label="Add document">${sign("plus")}<span>Add document</span></button>` : ""}${iconBtn("xmore", "more", "More about this collection", "", "x-line")}` : btn("newcoll", sign("plus") + "New collection", "main")}</div></div>
${S.coll ? `<div class="tabs" role="tablist">${Object.entries(tabs).map(([k, t]) => `<button type="button" role="tab" data-act="xtab" data-arg="${k}" aria-selected="${S.tab === k}">${t}${k === "indexes" && s ? `<span class="x-n">${s.nindexes}</span>` : ""}</button>`).join("")}</div><div class="x-body xt-${S.tab}">${T[S.tab](s)}</div>` : X.missing ? empty("collections", `There is no collection ${esc(plain(X.missing))}`, "It may have been deleted or renamed, or your user may not see it. Select another one.") : `<p class="help x-pad">${esc(S.db)} has no collection that your user may see.</p>`}</div></div>`;
}

// ---- the tab Documents ----
const documentsTab = () => { if (!cleanDoc()) rehome(); return `<div class="x-docs"><div class="x-left"><div id="xbar">${queryBar()}</div><div id="xresults">${results()}</div><div id="xfoot">${footer()}</div></div>${docAside()}</div>`; };
const docAside = () => `<aside id="xdoc" aria-label="Document" ${X.doc ? "" : "hidden"}>${X.doc ? docPanel() : ""}</aside>`;
const chipValue = c => c.op === "yes" || c.op === "no" ? "" : ["in", "nin", "all"].includes(c.op) ? c.value.slice(0, 3).map(v => textOf(v)).join(", ") + (c.value.length > 3 ? ` and ${c.value.length - 3} more` : "") : c.value instanceof Date ? c.value.toISOString().replace(/T00:00:00\.000Z$/, "").replace(/\.000Z$/, "Z") : c.value === "" ? '""' : textOf(c.value);
function queryBar() {
  const all = nowConditions(), raw = X.raw || !all, sorts = nowSort(), wrong = D.wrong && X.wrongIn ? alert(esc(D.wrong)) : "";
  const tools = `<div class="x-tools">${canWrite() ? bulkButton() : ""}${raw ? "" : `<button type="button" class="x-with ${sorts.length ? "set" : ""}" data-act="xsorts" aria-haspopup="menu">${sign("sort")}<span>${sorts.length ? `${esc(plain(sorts[0][0]))}${sorts.length > 1 ? ` and ${sorts.length - 1} more` : ""}` : "Sort"}</span>${sorts.length ? sign(sorts[0][1] > 0 ? "asc" : "desc") : ""}</button>`}
${S.shape !== "json" ? `<button type="button" class="x-with" data-act="xcolumns" aria-haspopup="dialog">${sign("columns")}<span>Columns</span>${hiddenCount() ? `<span class="x-n">${hiddenCount()} hidden</span>` : ""}</button>` : ""}
<div class="seg" role="group" aria-label="Show documents as">${[["table", "Table", "grid"], ["list", "List", "list"], ["json", "JSON", "object"]].map(([k, t, s]) => `<button type="button" class="x-with" data-act="xshape" data-arg="${k}" aria-pressed="${S.shape === k}" aria-label="${t}" data-tip="${t}">${sign(s)}<span>${t}</span></button>`).join("")}</div>${iconBtn("xreload", "refresh", "Refresh", "", "x-line x-again")}</div>`;
  const ends = `${all || raw ? iconBtn("cbopen", "builder", "Build the filter: any or all, groups") : ""}${recentOf().length ? iconBtn("xrecent", "past", "Recent filters") : ""}${savedButton("filter")}<button type="button" class="x-icon ${raw ? "on" : ""}" data-act="xraw" aria-pressed="${raw}" aria-label="Write the filter as text" data-tip="Write the filter as text">${sign("code")}</button>`;
  if (raw) return `<form class="x-query raw ${X.wrongIn ? "bad1" : ""}" data-form="find"><div class="x-line1"><span class="x-word">Filter</span>${editor("filter", S.filter, { hint: '{ status: "paid", total: { $gt: 100 } }', label: "Filter" })}</div><div class="x-line1 x-order"><span class="x-word">Sort</span>${editor("sort", S.sort, { hint: "{ at: -1 }", label: "Sort" })}</div><div class="x-ends"><button class="main small">Find</button>${S.filter || S.sort ? btn("clear", "Clear", "small") : ""}${ends}</div></form>${tools}${wrong}`;
  return `<div class="x-query"><div class="x-chips">${all.map((c, i) => c.how ? `<span class="x-chip cb-chip"><button type="button" data-act="cbopen" aria-haspopup="dialog" title="${esc(plain(PARTS.filters.inShort(c)))}"><b class="cut">${esc(plain(PARTS.filters.inShort(c)))}</b></button><button type="button" data-act="xunchip" data-arg="${i}" aria-label="Remove this group">${sign("close")}</button></span>` : `<span class="x-chip"><button type="button" data-act="xchip" data-arg="${i}" aria-haspopup="dialog"><b>${esc(plain(c.field))}</b> ${opWord(c.op, c.value instanceof Date ? "date" : "")} <span class="v">${esc(plain(chipValue(c)))}</span></button><button type="button" data-act="xunchip" data-arg="${i}" aria-label="Remove this condition">${sign("close")}</button></span>`).join("")}<button type="button" class="x-add" data-act="xaddfilter" aria-haspopup="dialog">${sign(all.length ? "plus" : "filter")}${all.length ? "Add" : "Filter documents"}</button></div><div class="x-ends">${all.length ? btn("xclear", "Clear", "link small") : ""}${ends}</div></div>${tools}${wrong}`;
}

// ---- the grid ----
const prefs = () => X.cols[ns()] ||= { hide: [], split: [], wide: {}, first: [] };
const keepPrefs = () => { try { localStorage.setItem("explorer.cols", JSON.stringify(Object.fromEntries(Object.entries(X.cols).slice(-60)))) } catch { } };
const idOf = path => JSON.stringify(path);
/** The columns for these documents. `p`: what the person has chosen; objects in `split` have a column for each of their fields. */
function columnsOf(docs, p = { hide: [], split: [], wide: {}, first: [] }) {
  const all = [];
  const add = (parts, at) => { const names = new Set(parts.flatMap(d => d instanceof Map ? [...d.keys()] : [])); for (const k of names) { const path = [...at, k], id = idOf(path), values = parts.map(d => d instanceof Map ? d.get(k) : undefined); if (p.split.includes(id) && values.some(v => v instanceof Map)) add(values, path); else all.push({ path, id, name: path.join("."), values }) } };
  add(docs, []);
  for (const c of all) {
    const have = c.values.filter(v => v !== undefined && v !== null), kinds = new Set(have.map(v => group(kindOfValue(v))));
    c.kind = kinds.size === 1 ? kindOfValue(have[0]) : kinds.size ? "other" : "null";
    c.right = have.filter(v => group(kindOfValue(v)) === "number").length * 2 > have.length; c.mixed = kinds.size > 1;
    const seen = new Set(have), tags = X.tags[ns()] ||= new Set(), short1 = c.kind === "string" && have.every(v => /^[\w-]{1,16}$/.test(v));
    if (short1 && docs.length >= 8 && seen.size > 1 && seen.size <= 6 && seen.size * 3 <= have.length) tags.add(c.id);
    c.few = short1 && tags.has(c.id); // it stays so when a filter leaves only one of them
    const long = Math.max(0, ...have.slice(0, 50).map(v => { const k = kindOfValue(v); return k === "id" ? (innerWidth < 1280 ? 10 : 25) : k === "date" ? 21 : k === "object" || k === "array" ? Math.min(34, show(v).length) : textOf(v).length }));
    c.width = p.wide[c.id] || Math.round(Math.max(76, Math.min(340, Math.max(c.name.length * 7.8 + 74, long * 7.4 + (c.few ? 44 : 28)))));
  }
  const rank = c => { const i = p.first.indexOf(c.id); return i < 0 ? 1e9 : i };
  return all.filter(c => !p.hide.includes(c.id)).map((c, i) => [c, i]).sort((a, b) => rank(a[0]) - rank(b[0]) || a[1] - b[1]).map(e => e[0]).slice(0, 80);
}
const hiddenCount = () => prefs().hide.length;
const gridCell = (v, c) => v === undefined ? '<span class="x-none" title="Not in this document">–</span>' : c.few && typeof v === "string" ? `<span class="x-tag">${esc(plain(v))}</span>` : v instanceof Id && c.width < 190 ? `<span class="x-id" title="${v.hex}">…${v.hex.slice(-8)}</span>` : brief(v);
const mark = (i, n) => `<td class="x-pin"><label><input type="checkbox" data-mark="${i}" ${X.marked.has(i) ? "checked" : ""} aria-label="Choose document ${n}"><span>${num(n)}</span></label><button type="button" data-act="doc" data-arg="${i}" aria-label="Open document ${n}">${sign("open")}</button></td>`;
/** `live`: the documents of the collection, which can be chosen, sorted and changed. */
function grid(docs, cols, live, first = 1) {
  const sorts = live ? nowSort() : [], sum = cols.reduce((n, c) => n + c.width, live ? 78 : 48);
  return `<table class="x-t" role="grid" width="${sum}" aria-rowcount="${docs.length}"><colgroup><col width="${live ? 78 : 48}">${cols.map(c => `<col width="${c.width}">`).join("")}<col></colgroup><thead><tr><th class="x-pin">${live ? `<label><input type="checkbox" data-all aria-label="Choose all on this page" ${docs.length && X.marked.size === docs.length ? "checked" : ""}></label>` : ""}</th>${cols.map((c, i) => { const s = sorts.find(s => s[0] === c.name), at = `${kindSign(c.kind, c.mixed ? "Values of different types" : "")}<span class="cut" title="${esc(c.name)}">${esc(plain(c.name))}</span>${s ? sign(s[1] > 0 ? "asc" : "desc") : ""}`; return `<th class="${c.right ? "r" : ""}" ${s ? `aria-sort="${s[1] > 0 ? "ascending" : "descending"}"` : ""}>${live ? `<button type="button" data-act="xcolmenu" data-arg="${i}" aria-haspopup="menu">${at}${sign("down")}</button><i class="x-size" data-size="${i}"></i>` : `<div>${at}</div>`}</th>` }).join("")}<th></th></tr></thead>
<tbody>${docs.map((d, i) => `<tr ${live ? `data-row="${i}" class="${X.marked.has(i) ? "marked" : ""} ${X.doc?.at === i ? "now" : ""}"` : ""}>${live ? mark(i, first + i) : `<td class="x-pin"><span>${i + 1}</span></td>`}${cols.map((c, j) => { const v = getAt(d, c.path); return `<td ${live ? `data-c="${j}" tabindex="${i || j ? -1 : 0}"` : ""} class="${(v == null ? c.right : NUMBERS.includes(kindOfValue(v))) ? "r" : ""} k-${v === undefined ? "none" : kindOfValue(v)}">${gridCell(v, c)}</td>` }).join("")}<td></td></tr>`).join("")}</tbody></table>`;
}
// ---- documents as a list ----
const NAMES = ["name", "title", "subject", "headline", "label", "full_name", "fullName", "email", "username", "slug", "sku", "code", "number"];
/** What a person would call this document: the field that seems to name it, or its _id. `html` is for the page. */
function titleOf(d) {
  const one = (name, v) => ({ name, html: esc(plain(String(v).slice(0, 160))) }), word = v => typeof v === "string" && v.trim() || typeof v === "number";
  for (const k of NAMES) if (word(d.get(k))) return one(k, k === "number" ? `#${d.get(k)}` : d.get(k));
  const text = [...d].find(([k, v]) => k !== "_id" && typeof v === "string" && v.length > 8 && /\s/.test(v));
  return text ? one(...text) : d.has("_id") ? { name: "_id", html: `<span class="mono">${esc(plain(textOf(d.get("_id")).slice(0, 80)))}</span>` } : one("", "A document");
}
/** The first `n` values of a document beside their names, without those in `but`. `all`: names and values, if not those of the document. */
const factsOf = (d, but = [], n = 4, all = [...d]) => all.filter(([k, v]) => !but.includes(k) && v != null && v !== "" && !(v instanceof Map && !v.size)).sort(([, a], [, b]) => (a instanceof Map || Array.isArray(a)) - (b instanceof Map || Array.isArray(b))).slice(0, n).map(([k, v]) => `<span class="x-fact"><span class="help">${esc(plain(k))}</span> <span class="cut">${inWords(v)}</span></span>`).join("");
/** A value for a line of them: an object by its name, a list by its length. */
const inWords = v => Array.isArray(v) ? many(v.length, "item") : v instanceof Map ? (t => NAMES.includes(t.name) ? t.html : brief(v, 60))(titleOf(v)) : brief(v, 60);
function listItem(d, i) {
  const t = titleOf(d), tags = X.columns.filter(c => c.few && typeof getAt(d, c.path) === "string" && c.name !== t.name).slice(0, 2), but = [t.name, "_id", ...tags.map(c => c.name)];
  return `<article class="x-item ${X.marked.has(i) ? "marked" : ""} ${X.doc?.at === i ? "now" : ""}" data-row="${i}"><label><input type="checkbox" data-mark="${i}" ${X.marked.has(i) ? "checked" : ""} aria-label="Choose this document"></label><div><div class="x-itop"><button type="button" class="cut" data-act="doc" data-arg="${i}">${t.html}</button>${tags.map(c => `<span class="x-tag">${esc(plain(getAt(d, c.path)))}</span>`).join("")}</div><p class="x-facts1">${factsOf(d, but, 5, X.columns.map(c => [c.name, getAt(d, c.path)]))}</p></div>${sign("next")}</article>`;
}
function results() {
  if (D.wrong) return !X.wrongIn ? `<div class="x-pad">${alert(esc(D.wrong))}</div>` : X.before?.place === ns() ? S.shape === "list" ? `<div class="x-list2 x-dim" inert>${X.before.rows.map(listItem).join("")}</div>` : `<div class="x-grid x-dim" id="xgrid" inert>${grid(X.before.rows, columnsOf(X.before.rows, prefs()), false)}</div>` : "";
  if (!D.rows) return '<div class="x-pad help">Loading.</div>';
  if (!D.rows.length) {
    const [t, help, b] = S.from.length ? ["No more documents", "This was the last page.", btn("page", "Back", "", -1)] : S.filter ? ["No document matches", "Change a condition, or remove the filter to see everything.", btn("xclear", "Remove the filter")] : ["No documents yet", canWrite() ? "Programs add documents through a driver. You can add the first one here." : "", canWrite() ? `<div class="row">${btn("insert", "Add document", "main")}${btn("ximport", "Import a file")}</div>` : ""];
    return `<div class="x-empty"><span class="mark">${sign(S.filter ? "search" : "collections")}</span><h2>${t}</h2><p class="help">${help}</p>${b}</div>`;
  }
  X.columns = columnsOf(D.rows, prefs());
  return S.shape === "list" ? `<div class="x-list2" id="xgrid">${D.rows.map(listItem).join("")}</div>` : S.shape === "json" ? `<div class="x-cards" id="xgrid">${D.rows.map((d, i) => docCard(d, i, true)).join("")}</div>` : `<div class="x-grid" id="xgrid">${grid(D.rows, X.columns, true, (S.from.at(-1) || 0) + 1)}</div>`;
}
/** What the server did for these documents. The button opens the numbers. */
const howBtn = html => `<button type="button" class="x-howbtn" data-act="xhow" aria-haspopup="dialog">${html}${sign("down")}</button>`;
const STEPS = { COLLSCAN: "Read the whole collection", IXSCAN: "Went through an index", FETCH: "Got the documents", SORT: "Sorted them in memory", LIMIT: "Kept one page of them", SKIP: "Left some out", PROJECTION_SIMPLE: "Chose fields", IDHACK: "Found by _id", OR: "Put several results together", SORT_MERGE: "Merged results in order", SHARD_MERGE: "Asked several shards" };
async function showHow(b) {
  const from = S.from.at(-1) || 0, r = await may(look(S.db, { explain: { find: S.coll, filter: parseDoc(S.filter), sort: parseDoc(S.sort), skip: from, limit: X.size + 1, maxTimeMS: READ_TIME }, verbosity: "executionStats" }));
  if (!b.isConnected) return;
  const e = r?.executionStats, plan = planOf(r?.queryPlanner?.winningPlan), key = suggested(), seen = Number(e?.totalDocsExamined ?? 0), gave = Number(e?.nReturned ?? 0);
  if (!e) return say("The server didn't say how it ran this.");
  const waste = seen > 1000 && seen > 20 * Math.max(1, gave);
  openPop(b, `<div class="x-run"><h3>How the server ran this</h3><dl class="x-facts"><div><dt>Documents read</dt><dd>${num(seen)}</dd></div><div><dt>Index entries read</dt><dd>${num(Number(e.totalKeysExamined ?? 0))}</dd></div><div><dt>Documents found</dt><dd>${num(gave)}</dd></div></dl><ol>${[...plan].reverse().map(p => `<li><b>${STEPS[p.stage] || esc(p.stage)}</b>${p.indexName ? ` <code>${esc(p.indexName)}</code>` : ""}</li>`).join("")}</ol>${waste ? `<p class="help">It read ${num(seen / Math.max(1, gave))} documents for each one that it found.${key ? " An index would find them directly." : ""}</p>` : ""}${key && canWrite() && plan.some(p => p.stage === "COLLSCAN") ? btn("newindex", `Create an index on ${esc(Object.keys(key).join(", "))}`, "small", show(key)) : ""}</div>`, { name: "How the server ran this" });
  pop.classList.add("x-runpop");
}
function footer() {
  if (!D.rows) return "";
  if (X.marked.size) return `<div class="x-marked"><b>${many(X.marked.size, "document").replace(/ (\S+)$/, "<span> $1</span>")} chosen</b>${btn("xcopymarked", "Copy", "small")}<button type="button" class="small x-with" data-act="xexport" aria-haspopup="menu">Export</button>${canWrite() ? btn("bulkmarked", "Change", "small") + btn("xdelmarked", "Delete", "small danger") : ""}${iconBtn("xunmark", "close", "Choose none")}</div>`;
  const plan = D.plan || [], ix = plan.filter(p => p.indexName), key = suggested(), c = D.stats, from = S.from.at(-1) || 0, total = S.filter || kindOf() === "view" ? X.total : c?.count;
  const how = !plan.length ? "" : ix.length ? howBtn(state("ok", `Used index ${esc(ix[0].indexName)}`)) : plan.some(p => /^(IDHACK|CLUSTERED|EXPRESS)/.test(p.stage)) ? howBtn(state("ok", "Found by _id")) : plan.some(p => p.stage === "COLLSCAN") ? `${howBtn(state("warn", c?.count != null ? `Reads all ${many(c.count, "document")}` : "Reads the whole collection"))}${key && canWrite() ? btn("newindex", `Create an index on ${esc(Object.keys(key).join(", "))}`, "link", show(key)) : ""}` : "";
  return `<div class="x-how">${D.rows.length ? `<span class="help x-range">Documents ${num(from + 1)} to ${num(from + D.rows.length)}</span>${total != null ? `<span class="help">of ${num(total)}</span>` : ""}` : ""}<span class="help x-ms">${num(Math.max(1, X.ms))} ms</span>${how}</div><div class="x-pages"><label class="x-size-of"><span class="help">Rows</span><select data-change="xsize" aria-label="Rows on a page">${[20, 50, 100, 200].map(n => `<option ${n === X.size ? "selected" : ""}>${n}</option>`).join("")}</select></label><button type="button" class="small" data-act="page" data-arg="-1" ${S.from.length ? "" : "disabled"}>Previous</button><button type="button" class="small" data-act="page" data-arg="1" ${D.next ? "" : "disabled"}>Next</button></div>`;
}

// ---- documents as JSON, with parts that fold ----
function tree(v, comma = "", key = "", deep = 0, opened = 1) {
  const name = key === "" ? "" : `<span class="k">${esc(plain(plainName.test(key) ? key : JSON.stringify(key)))}</span>: `, box = v instanceof Map || Array.isArray(v);
  if (!box || !(v.size ?? v.length)) return `<div class="x-l">${name}${paint(plain(show(v)))}${comma}</div>`;
  const list = Array.isArray(v), all = list ? v.map(x => ["", x]) : [...v], [a, b] = list ? "[]" : "{}", some = all.slice(0, 200);
  return `<details ${deep < opened || all.length <= 4 && deep < 3 && show(v).length < 400 ? "open" : ""}><summary>${name}${a}<span class="x-fold">${list ? many(v.length, "item") : esc(plain([...v.keys()].slice(0, 5).join(", ") + (v.size > 5 ? ", …" : "")))}</span><span class="x-fold2">${b}${comma}</span></summary><div class="x-in">${some.map(([k, x], i) => tree(x, i < all.length - 1 ? "," : "", k, deep + 1, opened)).join("")}${all.length > 200 ? `<div class="x-l help">and ${num(all.length - 200)} more</div>` : ""}</div><div class="x-l">${b}${comma}</div></details>`;
}
const docCard = (d, i, live) => `<article class="x-card ${live && X.doc?.at === i ? "now" : ""}" ${live ? `data-row="${i}"` : ""}>${live ? `<div class="x-acts">${iconBtn("doc", canWrite() ? "edit" : "open", "Open document", i)}${iconBtn("xcopydoc", "copy", "Copy as JSON", i)}${canWrite() ? iconBtn("deldoc", "trash", "Delete document", i) : ""}</div>` : ""}<div class="x-json">${tree(d)}</div></article>`;

// ---- the panel for one document ----
/** X.doc: `old` as it came, `now` with the changes, `text` while it is changed as text, `at` its row, -1 when the results no longer have it, or null
 *  for a new one. `wrong`: what was typed for a field and can't be read, by the path of the field. */
const cleanDoc = () => !X.doc || !X.doc.wrong?.size && (X.doc.text != null ? X.doc.text === X.doc.first : !changesIn(X.doc.old, X.doc.now).length);
/** Asks before changes to a document are lost. */
const leave = then => cleanDoc() ? then() : ask("Leave without saving?", "<p>The changes to this document are lost.</p>", "Discard changes", async () => { X.doc = null; await then() }, "danger");
function openDoc(at, old = D.rows[at]) {
  X.doc = { at, old, now: cloneOf(old), text: null, form: X.form || "fields", fixed: !canWrite() || old.twice || !old.has("_id"), wrong: new Map(), bad: "" };
  if (X.doc.form === "json" || old.twice) asText();
  showDoc();
}
/** After other rows have come: finds the row of the open document again. One without changes shows what is there now. */
function rehome() {
  const o = X.doc;
  if (!o || o.at == null || !D.rows) return;
  const id = show(o.old.get("_id") ?? null), at = D.rows.findIndex(d => show(d.get("_id") ?? null) === id), moved = at !== o.at;
  if (at >= 0 && D.rows[at] !== o.old && cleanDoc()) { const hold = document.activeElement; openDoc(at); if (hold?.isConnected) hold.focus({ preventScroll: true }); return }
  o.at = at;
  if (moved && $("#xdoc .x-phead")) $("#xdoc .x-phead").outerHTML = docHead();
}
/** The objects and lists in the panel that are unfolded. */
const openBoxes = () => X.doc.open ||= new Set($$("#xdoc .x-openbox[aria-expanded=true]").map(b => b.dataset.arg));
/** The document that a button is about: that of a row, or the one in the panel. */
const docOf = a => a === "open" ? X.doc.old : D.rows[a];
function asText() { const o = X.doc; o.form = "json"; o.text = o.first = show(o.now, true); if (o.at != null && changesIn(o.old, o.now).length) o.first = show(o.old, true) }
function showDoc(keep = false) {
  const e = $("#xdoc"), y = keep ? $(".x-pbody", e)?.scrollTop : 0;
  e.hidden = !X.doc; e.innerHTML = X.doc ? docPanel() : "";
  $$(".now[data-row]").forEach(r => r.classList.remove("now"));
  if (!X.doc) return;
  if (X.doc.at >= 0) $(`[data-row="${X.doc.at}"]`)?.classList.add("now");
  if (keep) $(".x-pbody", e).scrollTop = y; else if (innerWidth > 760 || X.doc.at == null) ($("#doc", e) && X.doc.at == null ? $("#doc", e) : $("[data-act=xclosedoc]", e)).focus({ preventScroll: true });
}
/** Where two documents differ: the path, what was there and what is. */
function changesIn(a, b, path = []) {
  if (a instanceof Map && b instanceof Map) return [...new Set([...a.keys(), ...b.keys()])].flatMap(k => changesIn(a.get(k), b.get(k), [...path, k]));
  if (a === undefined || b === undefined || show(a) !== show(b)) return [{ path, was: a, is: b }];
  return [];
}
const KINDS_TO_CHOOSE = ["string", "int", "double", "long", "decimal", "bool", "date", "id", "null", "object", "array"];
/** Whether what one looks for is in the name or the value of a field, or in anything in it. */
const sought = (k, v, q) => String(k).toLowerCase().includes(q) || (v instanceof Map ? [...v].some(([k, x]) => sought(k, x, q)) : Array.isArray(v) ? v.some((x, i) => sought(i, x, q)) : textOf(v).toLowerCase().includes(q));
const fieldsIn = v => v instanceof Map ? [...v.values()].reduce((n, x) => n + 1 + fieldsIn(x), 0) : Array.isArray(v) ? v.reduce((n, x) => n + 1 + fieldsIn(x), 0) : 0;
/** Where a field is added: a button, or the line for its name and type once that was pressed. */
function addLine(path, list) {
  const id = idOf(path);
  if (X.doc.adding !== id) return `<button type="button" class="link small" data-act="xaddfield" data-arg="${esc(id)}">${list ? "Add item" : "Add field"}</button>`;
  const at = path.filter(k => typeof k === "string").map(k => k + ".").join(""), has = getAt(X.doc.now, path), names = [...knownFields().keys()].filter(k => k.startsWith(at) && !k.slice(at.length).includes(".") && !has.has(k.slice(at.length)));
  return `<form class="x-new" data-form="xnewfield"><input name="name" list="xnewnames" placeholder="name" aria-label="Name of the field" autocomplete="off" autocapitalize="off" spellcheck="false"><datalist id="xnewnames">${names.map(k => `<option value="${esc(k.slice(at.length))}"></option>`).join("")}</datalist><select name="kind" aria-label="Type">${KINDS_TO_CHOOSE.map(t => `<option value="${t}">${KINDS[t]}</option>`).join("")}</select><button class="small">Add</button>${iconBtn("xnotfield", "close", "Cancel")}<p class="err" role="alert" hidden></p></form>`;
}
function fieldRows(v, path, old, deep) {
  const q = X.doc.q?.trim().toLowerCase() || "", over = path.some(k => String(k).toLowerCase().includes(q));
  return (Array.isArray(v) ? v.map((x, i) => [i, x]) : [...v]).map(([k, x]) => {
    if (q && !over && !sought(k, x, q)) return "";
    const at = [...path, k], id = esc(idOf(at)), kind = kindOfValue(x), was = old instanceof Map || Array.isArray(old) ? getAt(old, [k]) : undefined, other = was === undefined || show(was) !== show(x) || X.doc.wrong?.has(idOf(at)), fixed = X.doc.fixed || at.length === 1 && k === "_id";
    const box = kind === "object" || kind === "array", open = box && (q && !String(k).toLowerCase().includes(q) && !over ? true : X.doc.open?.has(idOf(at)) ?? (deep < 1 && (x.size ?? x.length) <= 6));
    const bad = X.doc.wrong?.get(idOf(at)), type = fixed || !KINDS_TO_CHOOSE.includes(kind) ? `<span class="x-type">${KINDS[kind]}</span>` : `<select class="x-type" data-kind="${id}" aria-label="Type of ${esc(k)}">${KINDS_TO_CHOOSE.map(t => `<option value="${t}" ${t === kind ? "selected" : ""}>${KINDS[t]}</option>`).join("")}</select>`;
    const value = box ? `<button type="button" class="x-openbox" data-act="xfold" data-arg="${id}" aria-expanded="${open}">${sign("next")}${kind === "array" ? many(x.length, "item") : many(x.size, "field")}</button>` : kind === "null" ? '<span class="x-val x-none">null</span>' : fixed || !KINDS_TO_CHOOSE.includes(kind) ? `<span class="x-val ${kind === "string" ? "" : "mono"}">${esc(plain(kind === "string" ? x : textOf(x)))}</span>` : kind === "bool" ? `<select class="x-val" data-value="${id}" aria-label="${esc(k)}"><option ${x ? "selected" : ""}>true</option><option ${x ? "" : "selected"}>false</option></select>` : `<textarea class="x-val ${kind === "string" ? "" : "mono"}" data-value="${id}" rows="1" spellcheck="false" aria-label="${esc(k)}" ${bad ? 'aria-invalid="true"' : ""}>${"\n" + esc(bad ? bad.text : textOf(x))}</textarea>`;
    return `<div class="x-f d${Math.min(deep, 6)} ${other && X.doc.at != null ? "other" : ""}"><span class="x-name" title="${esc(k)}">${kindSign(kind)}<span class="cut">${esc(plain(String(k)))}</span></span><div>${value}${was !== undefined && !fixed && X.doc.at != null && !box && !(was instanceof Map) && !Array.isArray(was) ? `<del title="Before">${esc(plain(textOf(was).slice(0, 200)))}</del>` : ""}<p class="err" ${bad ? "" : "hidden"}>${bad ? esc(bad.why) : ""}</p></div>${type}${fixed ? "" : iconBtn("xdropfield", "close", `Remove ${k}`, idOf(at))}</div>${open ? fieldRows(x, at, was, deep + 1) + (fixed ? "" : `<div class="x-f d${Math.min(deep + 1, 6)} add">${addLine(at, kind === "array")}</div>`) : ""}`;
  }).join("");
}
function docHead() {
  const o = X.doc, id = o.old.get("_id") ?? null, last = (D.rows?.length || 0) - 1;
  return `<div class="x-phead">${o.at == null ? "<h2>New document</h2>" : `<h2 class="cut" title="${esc(textOf(id))}"><span class="help">_id</span> <span class="mono">${esc(plain(textOf(id)))}</span></h2>${o.at < 0 ? '<span class="x-badge">Not in these results</span>' : iconBtn("xstep", "up", "Previous document", -1, o.at ? "" : "off") + iconBtn("xstep", "down", "Next document", 1, o.at < last ? "" : "off")}${iconBtn("xdocmenu", "more", "More")}`}${iconBtn("xclosedoc", "close", "Close")}</div>`;
}
function docPanel() {
  const o = X.doc, fresh = o.at == null;
  return `${docHead()}
${fresh ? "" : `<div class="x-psub"><div class="seg" role="group" aria-label="Edit as">${[["fields", "Fields"], ["json", "JSON"]].map(([k, t]) => `<button type="button" data-act="xform" data-arg="${k}" aria-pressed="${o.form === k}" ${o.old.twice && k === "fields" ? "disabled" : ""}>${t}</button>`).join("")}</div><span class="help">${size(encode(o.now).length)}</span></div>`}
<div class="x-pbody">${fresh ? `<p class="help">One document, or a list of them in [ ]. Without an _id it gets a new one.${knownFields().size ? ` ${btn("xskeleton", "Fill in the usual fields", "link")}` : ""}</p>` : ""}${o.fixed && !fresh ? `<p class="help">${o.old.twice ? "Two fields of this document have the same name, or one has a name that is no proper text, so it can't be changed here." : X.away ? esc(awayText()) : "Documents can't be changed here."}</p>` : ""}${o.form === "json" ? editor("doc", o.text, { id: "doc", lines: true, label: "Document", fixed: o.fixed && !fresh }) : `${fieldsIn(o.now) > 14 ? `<label class="with x-docq"><span class="hidden">Find in this document</span>${sign("search")}<input type="search" id="xdocq" value="${esc(o.q || "")}" placeholder="Find a field or value" autocomplete="off" spellcheck="false"></label>` : ""}<div class="x-fields" id="xdocfields">${fieldRows(o.now, [], o.old, 0)}${o.fixed ? "" : `<div class="x-f add">${addLine([], false)}</div>`}</div>`}</div>
<div id="xsave">${saveBar()}</div>`;
}
function saveBar() {
  const o = X.doc, fresh = o.at == null;
  if (o.fixed && !fresh) return "";
  if (!fresh && cleanDoc() && !o.bad) return "";
  const wrong = o.wrong?.size, n = fresh || o.text != null ? 0 : changesIn(o.old, o.now).length;
  return `<div class="x-save"><p class="err" role="alert" ${o.bad ? "" : "hidden"}>${esc(o.bad)}</p><span class="help">${fresh ? "" : wrong ? `${many(wrong, "value")} to correct` : n ? many(n, "change") : "Changed"}</span>${fresh || wrong ? "" : btn("xreview", "Review", "ghost")}${btn(fresh ? "xclosedoc" : "xrevert", fresh ? "Cancel" : "Discard", "")}${btn("save", fresh ? "Add document" : "Save changes", "main")}</div>`;
}
/** Puts a document in the place of another, only if that is still what the person has seen. */
async function replace(old, d) {
  const r = await cmd(S.db, { update: S.coll, updates: [{ q: { ...same(old), $expr: { $eq: ["$$ROOT", { $literal: old }] } }, u: d }] });
  if (!r.n) throw Object.assign(Error("Someone else has changed or deleted this document meanwhile."), { late: true });
}
/** The same among the rows on the page, wherever it stands by now. */
const UNDO = "You can undo it for 10 seconds.";
/** Puts deleted documents back. */
const putBack = (db, coll, docs) => async () => { await cmd(db, { insert: coll, documents: docs, ordered: false }); if (ns() === `${db}.${coll}`) await refresh() };
const swap = (old, d) => { const i = D.rows?.indexOf(old) ?? -1; if (i >= 0) D.rows[i] = d; PARTS.redrawHits?.() };
/** Says something, with a way back. */
function sayUndo(text, undo) { X.undo = undo; say(text); clearTimeout(timer); timer = setTimeout(() => $("#toast").classList.remove("on"), 10000); $("#toast").insertAdjacentHTML("beforeend", btn("xundo", "Undo", "small")) }
async function saveDoc() {
  const o = X.doc, b = $("#xsave [data-act=save]");
  if (o.wrong?.size) {
    const [id] = o.wrong.keys(), e = $$("#xdoc [data-value]").find(e => e.dataset.value === id);
    o.bad = `Correct ${JSON.parse(id).join(".")} first.`; fill("xsave", saveBar()); return e?.focus();
  }
  if (b) b.disabled = true;
  try {
    if (o.at == null) {
      const v = parse(o.text.trim() || "{}"), docs = Array.isArray(v) ? v : [v];
      if (!docs.length || !docs.every(d => d instanceof Map)) throw Error("A document starts with {, and a list of them has nothing else in it.");
      await cmd(S.db, { insert: S.coll, documents: docs.map((d, i) => new Map([["_id", d.has("_id") ? d.get("_id") : (o.ids ??= [])[i] ??= newId()], ...d])) /* (the same ids again, if the answer was lost) */ });
      X.doc = null; showDoc(); await refresh(); return say(docs.length === 1 ? "Document added." : `${num(docs.length)} documents added.`);
    }
    const d = o.text != null ? parseDoc(o.text) : o.now, old = o.old, at = o.at;
    if (!d.has("_id")) d.set("_id", old.get("_id")); else if (show(d.get("_id")) !== show(old.get("_id"))) throw Error("The _id of a document can't be changed.");
    await replace(old, d);
    swap(old, d); X.doc = null; fill("xresults", results()); openDoc(at, d);
    sayUndo("Document saved.", async () => { await replace(d, old); swap(d, old); if (X.doc?.old === d) openDoc(X.doc.at, old); redraw() });
  } catch (e) { if (e.late && o.old && o.at != null) return merge(o); o.bad = e.message; fill("xsave", saveBar()) }
}
/** What to do with changes to a document that someone else has changed since. What only one of the two has touched needs no question. */
async function merge(o) {
  const mine = o.text != null ? parseDoc(o.text) : o.now, now = (await cmd(S.db, { find: S.coll, filter: same(o.old), limit: 1 })).cursor.firstBatch[0];
  if (X.doc !== o) return;
  if (!now) { o.bad = "Someone else has deleted this document meanwhile. To have it back, copy it as JSON and add it again."; return fill("xsave", saveBar()) }
  const ours = changesIn(o.old, mine), theirs = changesIn(o.old, now), meets = (a, b) => a.every((k, i) => i >= b.length || b[i] === k), name = c => esc(plain(c.path.join("."))), value = v => v === undefined ? '<span class="x-none">removed</span>' : brief(v, 80);
  const both = ours.map(c => [c, theirs.filter(t => meets(c.path, t.path))]).filter(([c, t]) => t.length && !(t.length === 1 && t[0].path.length === c.path.length && show(t[0].is ?? null) === show(c.is ?? null)));
  const clash = new Set(both.flatMap(([, t]) => t)), rest = theirs.filter(t => !clash.has(t));
  const list = (title, all) => all.length ? `<div class="x-merge"><p class="x-label">${title}</p><ul>${all.map(c => `<li><b class="cut">${name(c)}</b><span>${value(c.is)}</span></li>`).join("")}</ul></div>` : "";
  ask("Someone else changed this document", `${both.length ? `<div class="x-merge"><p class="x-label">You both changed these. Which one stays?</p>${both.map(([c, t], i) => `<fieldset><legend>${name(c)}</legend><label class="check"><input type="radio" name="c${i}" value="mine" checked><span><b>Yours</b> ${value(c.is)}</span></label><label class="check"><input type="radio" name="c${i}" value="theirs"><span><b>Theirs</b> ${t.map(t => value(t.is)).join(", ")}</span></label></fieldset>`).join("")}</div>` : ""}${list("Their changes, which stay", rest)}${list("Your changes, which are added", ours.filter(c => !both.some(b => b[0] === c)))}`, "Save both", async f => {
    const to = cloneOf(now);
    ours.forEach(c => { const i = both.findIndex(b => b[0] === c); if (i >= 0 && f.get(`c${i}`) === "theirs") return; if (c.is === undefined) { if (getAt(to, c.path) !== undefined) dropAt(to, c.path) } else { for (let n = 1; n < c.path.length; n++) if (!(getAt(to, c.path.slice(0, n)) instanceof Map)) setAt(to, c.path.slice(0, n), new Map()); setAt(to, c.path, cloneOf(c.is)) } });
    try { await replace(now, to) } catch (e) { if (e.late) throw Error("It has changed once more just now. Cancel, and save again."); throw e }
    swap(o.old, to); X.doc = null; fill("xresults", results()); openDoc(o.at, to); say("Document saved, with the changes of both.");
  }, "main", { help: "Since you opened it. Nothing of yours is saved yet." });
}

// ---- changing a cell in its place ----
function editCell(td) {
  const i = +td.closest("tr").dataset.row, c = X.columns[td.dataset.c], old = D.rows[i], v = getAt(old, c.path), kind = v === undefined || v === null ? group(c.kind) === "number" ? "int" : ["null", "other", "object", "array"].includes(c.kind) ? "string" : c.kind : kindOfValue(v);
  if (!canWrite() || old.twice || c.path[0] === "_id" || !KINDS_TO_CHOOSE.includes(kind) || kind === "object" || kind === "array" || v === undefined && c.path.length > 1 && !(getAt(old, c.path.slice(0, -1)) instanceof Map)) return leave(() => openDoc(i));
  const was = td.innerHTML, text = v === undefined || v === null ? "" : textOf(v);
  td.classList.add("edits");
  td.innerHTML = kind === "bool" ? `<select aria-label="${esc(c.name)}"><option ${v ? "selected" : ""}>true</option><option ${v ? "" : "selected"}>false</option></select>` : `<input value="${esc(text)}" aria-label="${esc(c.name)}" spellcheck="false" autocomplete="off">`;
  const field = td.firstChild; let done = false;
  field.focus(); field.select?.();
  const end = html => {  done = true; td.classList.remove("edits"); td.innerHTML = html; focusCell(td) };
  const keep = async () => {
    if (done || !td.isConnected) return;
    if (field.value === text && v != null) return end(was);
    if (field.value === "" && v == null) return end(was);
    let to;
    try { to = valueFrom(field.value, kind) } catch (e) { field.setAttribute("aria-invalid", "true"); $(".err", td)?.remove(); td.insertAdjacentHTML("beforeend", `<p class="err" role="alert">${esc(e.message)}</p>`); return field.focus() }
    done = true;
    const d = cloneOf(old);
    setAt(d, c.path, to);
    try {
      await replace(old, d); swap(old, d); end(gridCell(to, c)); td.classList.toggle("r", NUMBERS.includes(kindOfValue(to)));
      if (X.doc?.old === old && cleanDoc()) { openDoc(i, d); focusCell(td) }
      sayUndo(`${c.name} saved.`, async () => { await replace(d, old); swap(d, old); redraw() });
    } catch (e) { end(was); say(e.message) }
  };
  field.addEventListener("blur", keep);
  field.addEventListener("input", () => { field.removeAttribute("aria-invalid"); $(".err", td)?.remove() });
  field.addEventListener("keydown", e => { e.stopPropagation(); if (e.key === "Escape") end(was); if (e.key === "Enter" || e.key === "Tab") { e.preventDefault(); keep() } });
}
function focusCell(td) { if (!td) return; $$(".x-t [tabindex='0'][data-c]").forEach(e => e.tabIndex = -1); td.tabIndex = 0; td.focus(); X.at = [+td.closest("tr").dataset.row, +td.dataset.c] }
function gridKey(e, td) {
  const r = td.closest("tr"), step = { ArrowLeft: [0, -1], ArrowRight: [0, 1], ArrowUp: [-1, 0], ArrowDown: [1, 0], Home: [0, -1e3], End: [0, 1e3] }[e.key];
  if (step) { e.preventDefault(); const t = step[0] ? (step[0] > 0 ? r.nextElementSibling : r.previousElementSibling) : r, c = Math.max(0, Math.min(X.columns.length - 1, +td.dataset.c + step[1])); return focusCell(t && $(`[data-c="${c}"]`, t)) }
  if (e.key === "Enter") { e.preventDefault(); return leave(() => openDoc(+r.dataset.row)) }
  if (e.key === "F2") { e.preventDefault(); return editCell(td) }
  if (e.key === " ") { e.preventDefault(); return markRow(+r.dataset.row, !X.marked.has(+r.dataset.row)) }
  if (e.key.toLowerCase() === "c" && (e.ctrlKey || e.metaKey) && !String(getSelection())) { e.preventDefault(); const v = getAt(D.rows[r.dataset.row], X.columns[td.dataset.c].path); if (v !== undefined) ACT.copy(textOf(v)) }
}
function markRow(i, on) {
  if (on) X.marked.add(i); else X.marked.delete(i);
  const r = $(`#xgrid [data-row="${i}"]`); r?.classList.toggle("marked", on); if (r) $("[data-mark]", r).checked = on;
  const all = $("[data-all]"); if (all) { all.checked = X.marked.size === D.rows.length; all.indeterminate = X.marked.size > 0 && !all.checked }
  $("#xgrid")?.classList.toggle("marking", X.marked.size > 0);
  fill("xfoot", footer());
}
const markedDocs = () => X.marked.size ? [...X.marked].sort((a, b) => a - b).map(i => D.rows[i]) : D.rows;

// ---- the tab Fields ----
const SAMPLE = 500, BINS = 24;
async function loadFields() {
  D.fields = null; D.wrongFields = "";
  let all;
  try { all = (await cmd(S.db, { aggregate: S.coll, pipeline: [{ $sample: { size: SAMPLE } }], cursor: { batchSize: SAMPLE }, maxTimeMS: READ_TIME })).cursor } catch (e) { if (e.code === "gone") throw e; D.wrongFields = e.message; return }
  if (Number(all.id)) may(cmd(S.db, { killCursors: S.coll, cursors: [all.id] }));
  const fields = new Map(), docs = all.firstBatch, ix = kindOf() === "view" ? null : await may(list(S.db, { listIndexes: S.coll, cursor: { batchSize: 200 } }));
  const add = (d, at, deep) => { for (const [k, v] of d) {
    const name = at + k, kind = kindOfValue(v), f = fields.get(name) || { name, short: k, deep, n: 0, kinds: {}, values: new Map(), all: [], lens: [], named: namable([k]) };
    fields.set(name, f); f.n++; f.kinds[kind] = (f.kinds[kind] || 0) + 1;
    if (kind === "object") { if (deep < 4) add(v, name + ".", deep + 1); continue }
    if (NUMBERS.includes(kind)) f.all.push(Number(textOf(v))); else if (kind === "date") f.all.push(+v); else if (kind === "array") f.lens.push(v.length);
    if (["string", "bool", "int", "long", "double"].includes(kind)) { const x = show(v); if (f.values.size < 1000 || f.values.has(x)) { const e = f.values.get(x) || { v, n: 0 }; e.n++; f.values.set(x, e) } }
  } };
  docs.forEach(d => add(d, "", 0));
  // parts stand below what they are part of
  const order = [], put1 = at => { for (const f of fields.values()) if (f.name === at + f.short && f.deep === (at ? at.split(".").length - 1 : 0) && !order.includes(f)) { order.push(f); if (f.kinds.object) put1(f.name + ".") } };
  put1("");
  for (const f of fields.values()) {
    if (!order.includes(f)) order.push(f);
    f.main = Object.entries(f.kinds).sort((a, b) => b[1] - a[1])[0][0];
    f.mixed = new Set(Object.keys(f.kinds).filter(k => k !== "null").map(group)).size > 1;
    f.all = f.all.filter(Number.isFinite).sort((a, b) => a - b);
    f.often = [...f.values.values()].sort((a, b) => b.n - a.n);
    f.index = ix?.find(i => Object.keys(i.key)[0] === f.name)?.name;
    const share = f.often[0]?.n || 0;
    f.form = !f.mixed && f.all.length && f.all[0] < f.all.at(-1) && !(f.often.length && f.often.length <= 6 && f.main !== "date") ? "bins" : f.often.length && share > 1 && f.main !== "array" ? "values" : "";
  }
  D.fields = { n: docs.length, all: order };
  if (!fields.has(X.field)) X.field = innerWidth > 1080 ? (order.find(f => f.form && f.name !== "_id") || order[0])?.name || "" : "";
}
const edge = (f, x) => f.main === "date" ? day(new Date(x)) : num(x, x % 1 && Math.abs(x) < 1000 ? 2 : 0);
function binsOf(f, n = BINS) {
  const a = f.all[0], b = f.all.at(-1), whole = f.main === "int" || f.main === "long", k = whole ? Math.min(n, b - a + 1) : n, step = (b - a + (whole ? 1 : 0)) / k, out = Array.from({ length: k }, (_, i) => ({ from: a + i * step, to: a + (i + 1) * step, n: 0 }));
  for (const x of f.all) out[Math.min(k - 1, Math.floor((x - a) / step))].n++;
  return out;
}
/** A small picture of the values: how numbers and times are spread, or the shares of the most frequent texts. */
function sketch(f) {
  if (f.form === "bins") { const b = binsOf(f, 20), most = Math.max(...b.map(x => x.n)); return `<span class="x-sketch"><svg viewBox="0 0 120 26" width="104" height="24" preserveAspectRatio="none" aria-hidden="true">${b.map((x, i) => { const w = 120 / b.length, h = x.n ? Math.max(2, 25 * x.n / most) : 0; return `<rect x="${(i * w).toFixed(1)}" y="${(26 - h).toFixed(1)}" width="${Math.max(1, w - 1).toFixed(1)}" height="${h.toFixed(1)}"/>` }).join("")}</svg><span class="help">${edge(f, f.all[0])} to ${edge(f, f.all.at(-1))}</span></span>` }
  if (f.form === "values") return `<span class="x-shares">${f.often.slice(0, 3).map(e => `<span class="x-tag">${esc(plain(textOf(e.v).slice(0, 28))) || "empty"} <span>${num(100 * e.n / f.n)}%</span></span>`).join("")}${[1, 3].map(k => f.often.length > k ? `<span class="help more${k}">+${num(f.often.length - k)}</span>` : "").join("")}</span>`;
  if (f.lens.length) return `<span class="help">${Math.min(...f.lens) === Math.max(...f.lens) ? many(f.lens[0], "item") : `${num(Math.min(...f.lens))} to ${num(Math.max(...f.lens))} items`}</span>`;
  return f.all.length ? `<span class="help">${edge(f, f.all[0])}${f.all[0] < f.all.at(-1) ? ` to ${edge(f, f.all.at(-1))}` : ""}</span>` : f.often.length ? '<span class="help">All different</span>' : "";
}
const kindShares = f => Object.entries(f.kinds).sort((a, b) => b[1] - a[1]).map(([k, n]) => `<span class="x-kinds">${kindSign(k)}${KINDS[k]}${n < f.n ? ` <span class="help">${num(100 * n / f.n)}%</span>` : ""}</span>`).join("");
/** Which fields the list can be kept to. */
const FIELD_PICKS = { all: ["All", () => true], mixed: ["Mixed types", f => f.mixed], some: ["Not in all", f => f.n < D.fields.n], index: ["Indexed", f => f.index] };
function siftFields() {
  const q = X.fieldq.trim().toLowerCase(), of = FIELD_PICKS[X.fieldpick][1];
  let n = 0;
  for (const r of $$(".x-ft tbody tr[data-arg]")) { const f = D.fields.all[r.dataset.i]; r.hidden = !(f.name.toLowerCase().includes(q) && of(f)); n += !r.hidden }
  $(".x-ft")?.classList.toggle("sought", !!q || X.fieldpick !== "all");
  const e = $("#xnofield"); if (e) e.hidden = n > 0;
}
function fieldsTab() {
  if (D.wrongFields) return `<div class="x-pad">${alert(esc(D.wrongFields))}</div>`;
  const { n, all } = D.fields || { n: 0, all: [] };
  if (!n) return `<div class="x-empty"><span class="mark">${sign("collections")}</span><h2>No documents yet</h2><p class="help">The fields show up here once there are documents.</p></div>`;
  const total = Number(D.stats?.count || n), picks = Object.entries(FIELD_PICKS).map(([k, [t, of]]) => [k, t, all.filter(of).length]).filter(([k, , c]) => k === "all" || c && c < all.length);
  if (!picks.some(([k]) => k === X.fieldpick)) X.fieldpick = "all";
  const q = X.fieldq.trim().toLowerCase(), hid = f => !(f.name.toLowerCase().includes(q) && FIELD_PICKS[X.fieldpick][1](f));
  const one = (f, i) => `<tr data-act="xfield" data-arg="${esc(f.name)}" data-i="${i}" tabindex="0" ${hid(f) ? "hidden" : ""} class="${f.name === X.field ? "now" : ""}" aria-selected="${f.name === X.field}"><td class="d${Math.min(f.deep, 4)}">${kindSign(f.main)}<span class="x-fname" title="${esc(f.name)}">${f.deep ? `<span class="help">${esc(plain(f.name.slice(0, -f.short.length)))}</span>` : ""}${esc(plain(f.short))}</span>${f.index ? `<span class="x-ix" title="Index ${esc(f.index)}">${sign("index")}</span>` : ""}</td><td>${f.mixed ? `<span title="${esc(Object.entries(f.kinds).map(([k, c]) => `${KINDS[k]} ${num(100 * c / f.n)}%`).join(", "))}">${state("warn", "Mixed")}</span>` : kindShares(f)}</td><td><div class="share"><span>${num(100 * f.n / n)}%</span><span class="meter">${bar(100 * f.n / n)}</span></div></td><td>${sketch(f)}</td></tr>`;
  return `<div class="x-schema"><div class="x-list"><div class="x-bar">${searchBox("xfieldq", "Find a field", X.fieldq)}${picks.length > 1 ? `<div class="seg x-picks" role="group" aria-label="Which fields">${picks.map(([k, t, c]) => `<button type="button" data-act="xfieldpick" data-arg="${k}" aria-pressed="${k === X.fieldpick}">${t} <span>${num(c)}</span></button>`).join("")}</div>` : ""}<span class="x-gap"></span><p class="nowrap x-from" title="Taken at random">From <b>${num(n)}</b> of ${many(total, "document")}</p>${signBtn("xresample", "refresh", "Take another sample", "", "small")}</div><div class="x-grid"><table class="x-ft ${q || X.fieldpick !== "all" ? "sought" : ""}"><thead><tr><th>Field</th><th>Type</th><th>In documents</th><th>Values</th></tr></thead><tbody>${all.map(one).join("")}</tbody></table><p class="help x-pad" id="xnofield" ${all.every(hid) ? "" : "hidden"}>No field like that.</p></div></div><aside class="x-field" id="xfield" aria-label="Field" ${X.field ? "" : "hidden"}>${fieldPanel()}</aside></div>`;
}
function fieldPanel() {
  const { n, all } = D.fields, f = all.find(f => f.name === X.field);
  if (!f) return "";
  const sum = f.all.reduce((a, b) => a + b, 0), mid = f.all[f.all.length >> 1], canFind = f.name.split(".").every(k => namable([k])) && f.named, facts1 = [["In documents", `${num(100 * f.n / n, f.n < n ? 1 : 0)}%`]];
  if (f.often.length) facts1.push(["Different values", f.often.length === f.n ? "All different" : f.values.size >= 1000 ? "Over 1,000" : num(f.often.length)]);
  if (f.all.length && !f.mixed) facts1.push(["Lowest", edge(f, f.all[0])], ["Median", edge(f, mid)], ...f.main === "date" ? [] : [["Mean", num(sum / f.all.length, 2)]], ["Highest", edge(f, f.all.at(-1))]);
  if (f.lens.length) facts1.push(["Items", `${num(Math.min(...f.lens))} to ${num(Math.max(...f.lens))}`]);
  let chart1 = "";
  if (f.form === "bins") {
    const b = binsOf(f), most = Math.max(...b.map(x => x.n)), w = 360 / b.length;
    chart1 = `<section><h3>How the values are spread</h3><svg class="x-hist" viewBox="0 0 360 132" role="group" aria-label="Number of documents for each range of values"><path class="x-base" d="M0 120.5h360"/>${b.map((x, i) => { const h = x.n ? Math.max(3, 112 * x.n / most) : 0, y = 120 - h, r = Math.min(3, h, w / 3), a = i * w + 1, z = (i + 1) * w - 1; return `<g ${canFind ? `data-act="xbin" data-arg="${i}" tabindex="0" role="button"` : ""} aria-label="${edge(f, x.from)} to ${edge(f, x.to)}: ${many(x.n, "document")}"><title>${edge(f, x.from)} to ${edge(f, x.to)}: ${many(x.n, "document")}, ${num(100 * x.n / f.n, 1)}%</title><rect class="hit1" x="${(i * w).toFixed(1)}" y="0" width="${w.toFixed(1)}" height="120"/><path d="M${a.toFixed(1)} 120V${(y + r).toFixed(1)}q0 ${-r} ${r} ${-r}H${(z - r).toFixed(1)}q${r} 0 ${r} ${r}V120z"/></g>` }).join("")}</svg><div class="x-ends1"><span>${edge(f, f.all[0])}</span><span>${edge(f, f.all.at(-1))}</span></div>${canFind ? '<p class="help">Select a bar to find its documents.</p>' : ""}</section>`;
  } else if (f.form === "values") {
    const top = f.often.slice(0, 12), most = top[0].n;
    chart1 = `<section><h3>Most frequent values</h3><div class="x-top">${top.map((e, i) => `<button type="button" ${canFind ? `data-act="xvalue" data-arg="${i}"` : "disabled"} title="${num(e.n)} of ${num(f.n)}"><span class="cut">${esc(plain(textOf(e.v).slice(0, 80))) || '<span class="x-none">empty</span>'}</span><span class="n">${num(100 * e.n / f.n, e.n / f.n < .1 ? 1 : 0)}%</span>${bar(100 * e.n / most)}</button>`).join("")}</div>${f.often.length > 12 ? `<p class="help">and ${num(f.often.length - 12)} more</p>` : ""}</section>`;
  } else if (f.often.length) chart1 = `<section><h3>Some of the values</h3><div class="x-some">${f.often.slice(0, 6).map(e => `<span class="mono">${esc(plain(textOf(e.v).slice(0, 120)))}</span>`).join("")}</div></section>`;
  return `<div class="x-phead"><h2 class="cut" title="${esc(f.name)}">${kindSign(f.main)} ${esc(plain(f.name))}</h2>${iconBtn("xnofield", "close", "Close", "", "x-fclose")}</div><div class="x-pbody"><div class="row">${canFind ? `<button type="button" class="small x-with" data-act="xfilteron" data-arg="${esc(f.name)}" aria-haspopup="dialog">${sign("filter")}Filter</button>` : ""}${f.index ? `<span class="ok">${icon("ok")}Index ${esc(plain(f.index))}</span>` : canWrite() && canFind && f.main !== "object" ? `<button type="button" class="small x-with" data-act="newindex" data-arg="${esc(show(new Map([[f.name, 1]])))}">${sign("index")}Create index</button>` : ""}</div>
${f.mixed ? alert(`<b>This field has values of different types.</b> A filter for one of them doesn't find the others. ${Object.entries(f.kinds).map(([k, c]) => `${KINDS[k]} ${num(100 * c / f.n, 1)}%`).join(", ")}.`, "warn") : ""}
<dl class="x-facts">${facts1.map(([k, v]) => `<div><dt>${k}</dt><dd>${v}</dd></div>`).join("")}</dl>${chart1}</div>`;
}

// ---- the tab Details ----
function detailsTab(c) {
  const o = D.info?.options || {}, view = kindOf() === "view";
  return `<div class="x-details"><section><h2>About</h2>${facts([["Name", `<span class="mono">${esc(ns())}</span>`], ["Kind", view ? `View of ${esc(o.viewOn)}` : kindOf() === "timeseries" ? "Time series" : o.capped ? `Capped at ${size(o.size)}` : o.clusteredIndex ? "Clustered by _id" : "Plain collection"], c?.count != null && ["Documents", num(c.count)], c?.avgObjSize && ["Average document", size(c.avgObjSize)], c && ["Data", size(c.size)], c && ["Indexes", `${size(c.totalIndexSize)} of memory`]])}</section>
${view ? `<section><h2>Pipeline</h2><pre>${paint(show(o.pipeline, true))}</pre></section>` : kindOf() === "timeseries" ? "" : vrSection(o)}
${X.away ? "" : `<section class="x-danger"><div><h2>Delete this ${view ? "view" : "collection"}</h2><p class="help">${view ? "The documents that it shows stay where they are." : `Deletes ${c ? `all ${many(c.count ?? 0, "document")}` : "all documents"} and the indexes. This can't be undone.`}</p></div>${btn("dropcoll", view ? "Delete view" : "Delete collection", "danger")}</section>`}</div>`;
}

// ---- the windows of the filter, the order and the columns ----
const fieldList = (act, q = "") => { const all = [...knownFields()].filter(([k]) => k.toLowerCase().includes(q.toLowerCase())).slice(0, 60); return all.map(([k, f]) => `<button type="button" class="x-pickone" data-act="${act}" data-arg="${esc(k)}">${kindSign(f.kind)}<span class="cut">${esc(plain(k))}</span></button>`).join("") + (q && !knownFields().has(q) ? `<button type="button" class="x-pickone" data-act="${act}" data-arg="${esc(q)}">${sign("plus")}<span class="cut">Use "${esc(q)}"</span></button>` : "") || '<p class="help x-pad">No fields yet. Type a name.</p>' };
const fieldPicker = act => `<label class="with">${sign("search")}<input data-fieldq="${act}" placeholder="Find a field" aria-label="Find a field" autocomplete="off" spellcheck="false" autofocus></label><div class="x-list1" id="xfound">${fieldList(act)}</div>`;
/** The kind that a value for this field should have. */
const kindFor = c => c.value instanceof Date ? "date" : c.op === "has" || c.op === "begins" ? "string" : c.op === "size" ? "array" : knownFields().get(c.field)?.kind || (c.value !== undefined ? kindOfValue(Array.isArray(c.value) ? c.value[0] ?? "" : c.value) : "other");
function conditionForm(from) {
  const c = X.cond, kind = kindFor(c), ops = opsFor(kind), many1 = ["in", "nin", "all"].includes(c.op), none = c.op === "yes" || c.op === "no", known = knownFields().get(c.field);
  const text = c.text ?? (c.value === undefined ? "" : many1 ? (Array.isArray(c.value) ? c.value : [c.value]).map(textOf).join(", ") : textOf(Array.isArray(c.value) ? c.value[0] ?? "" : c.value));
  const often = known && !none && c.op !== "has" ? [...known.values].sort((a, b) => b[1] - a[1]).filter(([, n], i, all) => all[0][1] > 1).slice(0, 8) : [];
  float(from, `<form data-form="xcond"><div class="x-ctop">${kindSign(kind)}<b class="cut">${esc(plain(c.field))}</b></div><select name="op" aria-label="Condition" data-op>${[...new Set([...ops, c.op])].map(o => `<option value="${o}" ${o === c.op ? "selected" : ""}>${opWord(o, kind)}</option>`).join("")}</select>
${none ? "" : kind === "bool" && !many1 ? `<select name="value" aria-label="Value" autofocus><option ${text === "true" ? "selected" : ""}>true</option><option ${text === "false" ? "selected" : ""}>false</option></select>` : `<input name="value" value="${esc(text)}" aria-label="Value" placeholder="${many1 ? "Values, with commas between them" : kind === "date" ? "2026-12-31 or 2026-12-31T10:00" : kind === "id" ? "24 hex digits" : NUMBERS.includes(kind) ? "A number" : "Value"}" autocomplete="off" spellcheck="false" autofocus>`}
${known && !none && c.op !== "has" && c.op !== "begins" && c.op !== "size" ? `<div class="x-often" id="xoften">${often.map(([v]) => `<button type="button" class="x-tag" data-often="${esc(textOf(v))}">${esc(plain(String(v))) || "empty"}</button>`).join("")}</div>` : ""}<p class="err" role="alert" hidden></p><div class="end"><button class="main small">${c.at == null ? "Add filter" : "Apply"}</button></div></form>`, "x-form");
  // those of the page are there at once; the ones of many documents follow, with how frequent they are
  if ($("#xoften")) PARTS.filters.valuesFor(c.field).then(all => { const e = $("#xoften"), sum = all?.reduce((n, v) => n + v.n, 0); if (e && all && X.cond === c) e.innerHTML = all.slice(0, 10).map(({ v, n }) => `<button type="button" class="x-tag" data-often="${esc(textOf(v))}">${esc(plain(String(v))) || "empty"} <span class="help">${num(Math.max(1, 100 * n / sum))}%</span></button>`).join("") });
}
function conditionFrom(f) {
  const c = X.cond, op = f.get("op"), kind = kindFor({ ...c, op }), text = f.get("value") ?? "";
  const one = t => { const k = kind; if (/^null$/.test(t.trim())) return null; if (k === "other" || k === "null" || k === "object" || k === "array") { try { return parse(t) } catch { return t } } return valueFrom(t, k) };
  if (op === "yes" || op === "no") return { field: c.field, op };
  if (op === "has") { if (!text) throw Error("Give the text to look for."); return { field: c.field, op, value: text } }
  if (op === "begins") { if (!text) throw Error("Give the text it begins with."); return { field: c.field, op, value: text } }
  if (op === "size") { if (!/^\d+$/.test(text.trim())) throw Error("This has to be a whole number."); return { field: c.field, op, value: +text } }
  if (["in", "nin", "all"].includes(op)) return { field: c.field, op, value: text.split(",").map(t => t.trim()).filter(Boolean).map(one) };
  return { field: c.field, op, value: one(text) };
}
function sortForm(from) {
  const all = nowSort();
  float(from, `<div class="x-sorts">${all.map(([k, d], i) => `<div class="x-srow"><span class="cut">${esc(plain(k))}</span><div class="seg"><button type="button" data-act="xsortset" data-arg="${i} 1" aria-pressed="${d > 0}">Ascending</button><button type="button" data-act="xsortset" data-arg="${i} -1" aria-pressed="${d < 0}">Descending</button></div>${iconBtn("xsortset", "close", "Remove", `${i} 0`)}</div>`).join("")}</div><p class="x-label">${all.length ? "Then by" : "Sort by"}</p>${fieldPicker("xsortadd")}`, "x-form");
}
function columnForm(from) {
  const p = prefs(), all = columnsOf(D.rows || [], { ...p, hide: [] });
  float(from, `<div class="x-list1">${all.map(c => `<label class="check"><input type="checkbox" data-column="${esc(c.id)}" ${p.hide.includes(c.id) ? "" : "checked"}>${kindSign(c.kind)}<span class="cut">${esc(plain(c.name))}</span></label>`).join("")}</div><div class="end">${btn("xcolreset", "Reset", "small")}</div>`, "x-form");
}
const inPlace = f => { f(prefs()); keepPrefs(); redraw() };

/** X.going: another page has opened a collection, and may have chosen a tab for it in S.tab. The address says which collection and which tab: #collections/shop/orders/fields. When it has changed, it decides; else what was selected
 *  does, and the address follows. */
async function loadPage() {
  if (!X.shaped) { X.shaped = true; let k; try { k = localStorage.getItem("explorer.shape") } catch { } S.shape = ["table", "list", "json"].includes(k) ? k : innerWidth <= 620 ? "list" : "table" }
  const [db, coll, tab] = rest(), asked = (location.hash !== X.address || X.missing && !S.coll) && db && coll;
  if (asked) { if (db !== S.db || coll !== S.coll) turnTo(db, coll); if (T[tab] || !X.going) S.tab = T[tab] ? tab : "documents"; D.open.add(db) }
  X.going = false;
  const [h] = await Promise.all([ME.set ? may(look("admin", { hello: 1 })) : null, loadDbs()]);
  X.away = h && h.isWritablePrimary === false ? { primary: h.primary } : null;
  X.missing = asked && ns() !== `${db}.${coll}` ? `${db}.${coll}` : "";
  if (X.missing) select(S.db, "");
  noteAddress();
  await loadColl();
}
const noteAddress = (add = false) => { if (X.missing && !S.coll) return void (X.address = location.hash); const to = S.coll ? hrefTo("collections", S.db, S.coll, ...S.tab === "documents" ? [] : [S.tab]) : "#collections"; if (where() === "collections" && location.hash !== to) history[add ? "pushState" : "replaceState"](null, "", to); X.address = location.hash };
const turnTo = (db, coll) => { select(db, coll); settle() };
/** What pipeline.js, docsearch.js and bulk.js use of this. They add to it what is asked of them from here. */
const PARTS = { markedDocs: () => markedDocs(), UNDO, putBack, refresh: () => refresh(), conditions, filterOf, chipValue, opWord, opsFor, NUMBERS, grid, columnsOf, docCard, knownFields, knownIn, learn, titleOf, factsOf, kindSign, kindOfValue, valueFrom, textOf, brief, cloneOf, getAt, changesIn, KINDS, KINDS_TO_CHOOSE, sayUndo, leave, docAside, openAt: () => X.doc?.at, closeDoc: () => { if (X.doc) { X.doc = null; showDoc() } } };
/** `conditions` and `filterOf` are for the tests, which ask them directly, `editor` is for validate.js. */
V.collections = { load: loadPage, html: () => explorer(), cls: "full", crumbs: () => S.coll ? [[S.db, hrefTo("databases", S.db)], S.coll] : [], conditions, filterOf, editor, parts: PARTS };
Object.assign(LOAD, { documents: loadDocuments, fields: loadFields, pipeline: async () => { if (S.coll && !knownFields().size) learn(await siSample()) }, details: async () => { D.info = (await list(S.db, { listCollections: 1, filter: { name: S.coll }, cursor: {} }))[0] } });
/** The tabs that other files draw put themselves in here. */
V.collections.tabs = T;
Object.assign(T, { documents: () => documentsTab(), fields: () => fieldsTab(), details: c => detailsTab(c) });
/** What a view looks at. */
const loadView = async () => { if (kindOf() === "view" && D.info?.name !== S.coll) D.info = (await may(list(S.db, { listCollections: 1, filter: { name: S.coll }, cursor: {} })))?.[0] };
Object.assign(ACT, {
  db: async a => { if (!D.open.delete(a)) { D.open.add(a); if (!D.colls[a]) await loadColls(a) } draw() },
  // who calls this may set S.tab or S.filter right after it
  open: async a => {
    dlg.close(); turnTo(...refs(a)); D.open.add(S.db);
    if (where() !== "collections") { X.going = true; location.hash = hrefTo("collections", S.db, S.coll); return }
    await null; noteAddress(true); return part();
  },
  xopen: a => leave(() => { X.doc = null; return ACT.open(a) }),
  xtab: a => leave(async () => { X.doc = null; S.tab = a; noteAddress(true); await part(); $("[role=tab][aria-selected=true]")?.focus() }),
  tab: a => ACT.xtab(a),
  xpane: () => { X.pane = !X.pane; try { localStorage.setItem("explorer.pane", X.pane ? "open" : "closed") } catch { } $(".x").classList.toggle("closed", !X.pane); hideTip(); $(X.pane ? ".tree [data-act=xpane]" : ".x-side").focus() },
  xhow: (_, b) => showHow(b),
  xpick1: (_, b) => { openPop(b, treeOf(true), { name: "Collections" }); pop.classList.add("x-treepop"); sift({ value: D.sift || "" }); $("[aria-current]", pop)?.scrollIntoView({ block: "nearest" }) },
  xpickdb: async a => { if (!D.open.delete(a)) { D.open.add(a); if (!D.colls[a]) await loadColls(a) } if (pop.classList.contains("x-treepop")) { pop.innerHTML = treeOf(true); $$("[data-act=xpickdb]", pop).find(b => b.dataset.arg === a)?.focus() } },
  xmore: (_, b) => float(b, (S.tab === "documents" ? item("xreload", "", "Refresh", "refresh") : "") + item("copy", ns(), "Copy the name", "copy") + (canWrite() ? item("ximport", "", "Import documents", "upload") : "") + item("xexportmenu", "", "Export documents", "download") + (X.away ? "" : (kindOf() === "view" ? "" : item("newindex", "", "Create an index", "index")) + item("newcoll", "", "New collection", "plus") + RULE + item("dropcoll", "", kindOf() === "view" ? "Delete this view" : "Delete this collection", "trash", "danger"))),
  xexportmenu: async () => { if (S.tab !== "documents") await ACT.xtab("documents"); setTimeout(() => ACT.xexport("", $("[data-act=xmore]"))) }, // after the menu that this was chosen from has closed
  xexport: (_, b) => { const n = X.marked.size, all = S.filter ? X.total : Number(D.stats?.count ?? 0), most = S.filter ? "all that match" : "all"; float(b, `<p class="x-label">${n ? many(n, "chosen document") : "This page"}</p>${item("xsaveas", "json", "As JSON", "object")}${item("xsaveas", "csv", "As CSV", "grid")}${n ? "" : `<p class="x-label">Everything: ${most}</p>${item("xsaveas", "json all", "As JSON", "object")}${item("xsaveas", "csv all", "As CSV", "grid")}`}`) },
  xsaveas: how => exportDocs(how, markedDocs()),
  ximport: () => leave(async () => { if (S.tab !== "documents") await ACT.xtab("documents"); importDocs(refresh) }),
  xreload: () => refresh(),
  page: a => leave(() => { if (X.doc) { X.doc = null; showDoc() } if (+a < 0) S.from.pop(); else if (D.next) S.from.push(D.next); else return; D.next = 0; return refresh(true) }), // a second click before the answer does nothing
  xsize: n => { X.size = +n; S.from = []; return refresh(true) },
  xshape: a => { S.shape = a; keepShape(); if (S.tab === "documents") redraw(true); else draw() },
  clear: () => { X.raw = true; return find("", "") },
  xclear: () => find("", S.sort),
  xraw: () => {
    const f = $("#xbar form");
    if (!f) { X.raw = true; redraw(); return $("#xbar [name=filter]").focus() }
    // what was typed goes along
    const [filter, sort] = ["filter", "sort"].map(k => f.elements[k].value.trim());
    let all; try { all = PARTS.filters.treeOfFilter(parseDoc(filter)); parseDoc(sort) } catch { return find(filter, sort) }
    if (!all) return say("This filter says more than the list of conditions can show.");
    X.raw = false;
    return filter === S.filter && sort === S.sort ? redraw() : find(filter, sort);
  },
  xrecent: (_, b) => float(b, `<p class="x-label">Recent filters</p>${recentOf().map((r, i) => `<button type="button" role="menuitem" data-act="xagain" data-arg="${i}"><span class="mono cut">${paint(plain([r.filter, r.sort && `sort ${r.sort}`].filter(Boolean).join(" ").slice(0, 200)))}</span></button>`).join("")}`, "x-menu wide"),
  xagain: i => { const r = recentOf()[i]; return find(r.filter, r.sort) },
  // for saved.js: a saved filter is applied at once; a saved pipeline waits for Run, as it may write
  xquery: (filter, sort) => find(filter, sort),
  xpipeline: text => {
    const was = S.pipe;
    PARTS.pipeTools.use(text);
    if (was !== text) sayUndo("Pipeline replaced.", () => PARTS.pipeTools.use(was));
  },
  /** What the builder made goes where the filter is written now. */
  xbuilt: text => { X.raw = false; const f = $("#xbar form"); return find(text, f ? f.elements.sort.value.trim() : S.sort) },
  xaddfilter: (_, b) => float(b, `${fieldPicker("xpick")}<hr><button type="button" class="x-pickone" data-act="cbopen">${sign("builder")}<span>Any or all, and groups</span></button>`, "x-form"),
  xpick: a => { const k = knownFields().get(a)?.kind; X.cond = { field: a, op: k === "date" ? "gte" : k === "object" || k === "array" ? "yes" : "eq" }; conditionForm(popFrom) },
  xchip: (i, b) => { X.cond = { ...nowConditions()[i], at: +i }; conditionForm(b) },
  xunchip: i => setConditions(nowConditions().filter((_, n) => n !== +i)),
  xsorts: (_, b) => sortForm(b),
  xsortadd: a => { closePop(); return setSort([...nowSort().filter(s => s[0] !== a), [a, 1]]) },
  xsortset: async a => { const [i, d] = a.split(" ").map(Number), all = nowSort(); if (d) all[i][1] = d; else all.splice(i, 1); closePop(); await setSort(all) },
  xsortby: a => { const [i, d] = a.split(" ").map(Number); return setSort(d ? [[X.columns[i].name, d]] : []) },
  xcolumns: (_, b) => columnForm(b),
  xcolreset: () => { delete X.cols[ns()]; keepPrefs(); redraw() },
  xcolmenu: (i, b) => {
    const c = X.columns[i], p = prefs(), s = nowSort().find(s => s[0] === c.name), can = namable(c.path), parent = idOf(c.path.slice(0, -1));
    float(b, (can ? item("xsortby", `${i} 1`, "Sort ascending", "asc") + item("xsortby", `${i} -1`, "Sort descending", "desc") + (s ? item("xsortby", `${i} 0`, "Don't sort", "close") : "") + item("xfilteron", c.name, "Filter by this field", "filter") + RULE : "") + (c.kind === "object" ? item("xsplit", c.id, "A column for each field", "split") : "") + (p.split.includes(parent) ? item("xjoin", parent, `Put ${esc(plain(String(c.path.at(-2))))} together again`, "object") : "") + (+i ? item("xmove", `${i} -1`, "Move left", "left") : "") + (+i < X.columns.length - 1 ? item("xmove", `${i} 1`, "Move right", "next") : "") + item("xhide", c.id, "Hide column", "hide") + item("copy", c.name, "Copy the name", "copy") + (can && canWrite() ? RULE + item("newindex", show(new Map([[c.name, 1]])), "Create an index", "index") : ""));
  },
  xsplit: a => inPlace(p => p.split.push(a)),
  xjoin: a => inPlace(p => p.split = p.split.filter(x => x !== a)),
  xhide: a => inPlace(p => p.hide.push(a)),
  xmove: a => { const [i, d] = a.split(" ").map(Number), all = X.columns.map(c => c.id); [all[i], all[i + d]] = [all[i + d], all[i]]; inPlace(p => p.first = all) },
  xfilteron: async a => { if (S.tab !== "documents") await ACT.xtab("documents"); X.raw = false; if (!nowConditions()) return ACT.xraw(); redraw(); const k = knownFields().get(a)?.kind; X.cond = { field: a, op: k === "date" ? "gte" : k === "object" || k === "array" ? "yes" : "eq" }; conditionForm($(".x-add")) },
  xcellis: a => { const [i, c, op] = a.split(" "), v = getAt(D.rows[i], X.columns[c].path), field = X.columns[c].name; return addCondition(v === undefined ? { field, op: op === "eq" ? "no" : "yes" } : { field, op, value: v }) },
  xcellcopy: a => { const [i, c] = a.split(" "), v = getAt(D.rows[i], X.columns[c].path); return ACT.copy(v === undefined ? "" : textOf(v)) },
  xcelledit: a => { const [i, c] = a.split(" "); editCell($(`#xgrid tr[data-row="${i}"] [data-c="${c}"]`)) },
  xunmark: () => { X.marked.clear(); redraw() },
  xcopymarked: () => ACT.copy(`[\n${markedDocs().map(d => show(d)).join(",\n")}\n]`),
  xdelmarked: () => { const docs = markedDocs(); const back = putBack(S.db, S.coll, docs); ask(`Delete ${many(docs.length, "document")}?`, `<p>${UNDO}</p>`, `Delete ${many(docs.length, "document")}`, async () => { const r = await cmd(S.db, { delete: S.coll, deletes: [{ q: { _id: { $in: docs.map(d => d.get("_id")) } }, limit: 0 }] }); if (docs.includes(X.doc?.old)) { X.doc = null; showDoc() } await refresh(); sayUndo(`${many(r.n, "document")} deleted.`, back) }, "danger") },

  doc: a => leave(() => openDoc(+a)),
  xclosedoc: () => leave(() => { const at = X.doc?.at; X.doc = null; showDoc(); const cell = $(`#xgrid tr[data-row="${at}"] [data-c="${X.at?.[1] || 0}"]`); if (cell) focusCell(cell); else $(`.x-body [data-row="${at}"] [data-act=doc]`)?.focus({ preventScroll: true }) }),
  xstep: a => { const to = X.doc.at + +a; if (D.rows[to]) return leave(() => { openDoc(to); $(`[data-row="${to}"]`)?.scrollIntoView({ block: "nearest" }); $(`#xdoc [data-act=xstep][data-arg="${a}"]`)?.focus() }) },
  xform: a => {
    const o = X.doc;
    if (a === o.form) return;
    if (a === "json") { if (o.wrong.size) return saveDoc(); asText() }
    else { try { o.now = parseDoc(o.text); o.bad = "" } catch (e) { o.bad = `Correct this first: ${e.message}`; return fill("xsave", saveBar()) } o.text = null; o.form = "fields" }
    X.form = o.form; showDoc();
  },
  xdocmenu: (_, b) => float(b, item("xcopydoc", "open", "Copy as JSON", "copy") + item("copy", textOf(X.doc.old.get("_id") ?? null), "Copy the _id", "id") + (canWrite() ? item("xduplicate", "open", "Duplicate", "plus") + RULE + item("deldoc", "open", "Delete document", "trash", "danger") : "")),
  xcopydoc: i => ACT.copy(show(docOf(i), true)),
  xduplicate: i => leave(() => { const d = cloneOf(docOf(i)); d.delete("_id"); X.doc = { at: null, old: new Map(), now: d, form: "json", text: show(d, true), first: "" }; showDoc() }),
  xfold: a => { const open = openBoxes(); if (!open.delete(a)) open.add(a); showDoc(true); $$("#xdoc .x-openbox").find(b => b.dataset.arg === a)?.focus({ preventScroll: true }) },
  xdropfield: a => { const o = X.doc, path = JSON.parse(a), up = idOf(path.slice(0, -1)).slice(0, -1); dropAt(o.now, path); for (const k of o.wrong.keys()) if (k === a || typeof path.at(-1) === "number" && k.startsWith(up)) o.wrong.delete(k); o.bad = ""; showDoc(true) },
  xaddfield: a => {
    const path = JSON.parse(a), on = getAt(X.doc.now, path);
    if (Array.isArray(on)) {
      const at = idOf([...path, on.length]), last = on.at(-1), blank = v => v instanceof Map ? new Map([...v].map(([k, x]) => [k, blank(x)])) : turnInto("", kindOfValue(v));
      on.push(on.length ? blank(last) : ""); openBoxes().add(at); showDoc(true);
      return $$("#xdoc [data-value]").find(e => e.dataset.value.startsWith(at.slice(0, -1)))?.focus();
    }
    X.doc.adding = a; showDoc(true); $(".x-new [name=name]").focus();
  },
  xnotfield: () => { const a = X.doc.adding; X.doc.adding = null; showDoc(true); $$("#xdoc [data-act=xaddfield]").find(b => b.dataset.arg === a)?.focus() },
  xreview: () => { const o = X.doc; let now; try { now = o.text != null ? parseDoc(o.text) : o.now } catch (e) { o.bad = e.message; return fill("xsave", saveBar()) } return ask("Save these changes?", textDiff(show(o.old, true), show(now, true), { title: `<span class="mono">${esc(plain(textOf(o.old.get("_id") ?? null)))}</span>` }), "Save changes", () => { setTimeout(saveDoc) }) },
  xrevert: () => { const o = X.doc; X.doc = null; openDoc(o.at, o.old) },
  save: saveDoc,
  xundo: async () => { const u = X.undo; X.undo = null; if (u) { await u(); say("Undone.") } },
  deldoc: a => { const d = docOf(a), back = putBack(S.db, S.coll, [d]); return ask("Delete this document?", `<pre>${esc(show(d.get("_id")))}</pre><p>${d.twice ? "This can't be undone." : UNDO}</p>`, "Delete document", async () => { const r = await cmd(S.db, { delete: S.coll, deletes: [{ q: same(d), limit: 1 }] }); if (X.doc?.old === d) { X.doc = null; showDoc() } await refresh(); if (r.n && !d.twice) sayUndo("Document deleted.", back); else say(r.n ? "Document deleted." : "It had been deleted already.") }, "danger") },
  insert: () => leave(async () => { if (S.tab !== "documents") await ACT.xtab("documents"); X.doc = { at: null, old: new Map(), now: new Map(), form: "json", text: "{\n  \n}", first: "{\n  \n}" }; showDoc(); const t = $("#doc"); t.setSelectionRange(4, 4) }),
  xskeleton: () => { const d = new Map(); for (const [k, f] of knownFields()) if (!k.includes(".") && k !== "_id") d.set(k, turnInto("", f.kind)); setText($("#doc"), show(d, true)) },

  xresample: () => part(),
  xfield: a => { X.field = a; $$(".x-ft tr.now").forEach(r => { r.classList.remove("now"); r.setAttribute("aria-selected", "false") }); const r = $$(".x-ft tr[data-arg]").find(r => r.dataset.arg === a); r?.classList.add("now"); r?.setAttribute("aria-selected", "true"); fill("xfield", fieldPanel()); $("#xfield").hidden = false; if (innerWidth <= 1080) $(".x-fclose").focus({ preventScroll: true }) },
  xnofield: () => { const r = $(".x-ft tr.now"); X.field = ""; r?.classList.remove("now"); r?.setAttribute("aria-selected", "false"); $("#xfield").hidden = true; r?.focus({ preventScroll: true }) },
  xfieldpick: k => { X.fieldpick = k; $$(".x-picks button").forEach(b => b.setAttribute("aria-pressed", b.dataset.arg === k)); siftFields() },
  xvalue: async i => { const f = D.fields.all.find(f => f.name === X.field), value = f.often[i].v; S.tab = "documents"; X.raw = false; noteAddress(true); S.from = []; S.filter = show(filterOf([{ field: f.name, op: "eq", value }])); await part() },
  xbin: async i => { const f = D.fields.all.find(f => f.name === X.field), all = binsOf(f), b = all[i], to = x => f.main === "date" ? new Date(Math.floor(x)) : f.main === "int" || f.main === "long" ? Math.ceil(x) : x; S.tab = "documents"; X.raw = false; noteAddress(true); S.from = []; S.filter = show(filterOf([{ field: f.name, op: "gte", value: to(b.from) }, +i === all.length - 1 && f.main !== "int" && f.main !== "long" ? { field: f.name, op: "lte", value: to(f.all.at(-1)) } : { field: f.name, op: "lt", value: to(b.to) }])); await part() },
});
Object.assign(FORMS, {
  find: f => find(f.get("filter").trim(), f.get("sort").trim()),
  xnewfield: f => {
    const o = X.doc, path = JSON.parse(o.adding), on = getAt(o.now, path), k = f.get("name");
    if (!k) throw Error("Give it a name.");
    if (on.has(k)) throw Error(`There is a field ${k} already.`);
    on.set(k, turnInto("", f.get("kind"))); o.adding = null; openBoxes().add(idOf([...path, k])); showDoc(true);
    $$("#xdoc [data-value]").find(e => e.dataset.value === idOf([...path, k]))?.focus();
  },
  xcond: async f => { const c = conditionFrom(f), at = X.cond.at, all = nowConditions() || []; if (at == null) all.push(c); else all[at] = c; closePop(); await setConditions(all) },
});

// ---- what the pointer and the keys do here ----
addEventListener("beforeunload", e => { if (!cleanDoc() || Object.keys(X.drafts).length) e.preventDefault() });
document.addEventListener("click", e => {
  const hint = e.target.closest("[data-hint]"), often = e.target.closest("[data-often]"), td = e.target.closest(".x-t td[data-c]");
  if (hint) return takeHint($("textarea", hint.closest(".x-code")), hint.dataset.hint);
  if (often) { const f = $("#pop [name=value]"), many1 = /^(n?in|all)$/.test($("#pop [name=op]").value); f.value = many1 && f.value.trim() ? `${f.value}, ${often.dataset.often}` : often.dataset.often; return many1 ? f.focus() : f.form.requestSubmit() }
  const row = !td && e.target.closest(".x-item[data-row],.ds-hit[data-row]");
  if (row && !e.target.closest("button,label,a") && !String(getSelection())) return act("doc", row.dataset.row);
  if (!td || td.classList.contains("edits")) return;
  focusCell(td);
  // a finger has no second click to spare; and with the panel open, it goes along
  if (e.pointerType === "touch" || X.doc && X.doc.at !== +td.closest("tr").dataset.row && X.doc.at != null) act("doc", td.closest("tr").dataset.row);
});
document.addEventListener("dblclick", e => { const td = e.target.closest(".x-t td[data-c]"); if (td && !td.classList.contains("edits")) editCell(td) });
document.addEventListener("contextmenu", e => {
  const td = e.target.closest(".x-t td[data-c]");
  if (!td || td.classList.contains("edits")) return;
  e.preventDefault(); focusCell(td);
  const i = td.closest("tr").dataset.row, c = td.dataset.c, at = `${i} ${c}`, col = X.columns[c], v = getAt(D.rows[i], col.path), can = namable(col.path), k = v === undefined ? "" : kindOfValue(v), r = td.getBoundingClientRect();
  float({ x: e.clientX || r.left + 12, y: e.clientY || r.bottom }, item("doc", i, "Open document", "open", "Enter") + (canWrite() && col.path[0] !== "_id" ? item("xcelledit", at, "Edit value", "edit", "F2") : "") + item("xcellcopy", at, "Copy value", "copy") + item("xcopydoc", i, "Copy document", "object") + (can ? RULE + item("xcellis", `${at} eq`, v === undefined ? "Only without this field" : "Only this value", "filter") + item("xcellis", `${at} ne`, v === undefined ? "Only with this field" : "All but this value", "filter") + (NUMBERS.includes(k) || k === "date" ? item("xcellis", `${at} gte`, k === "date" ? "From this time on" : "This and higher", "filter") + item("xcellis", `${at} lte`, k === "date" ? "Up to this time" : "This and lower", "filter") : "") : "") + (canWrite() ? RULE + item("deldoc", i, "Delete document", "trash", "danger") : ""));
});
document.addEventListener("keydown", e => {
  const t = e.target;
  if (e.key === "Tab" || e.key === "ArrowDown" || e.key === "ArrowUp" || e.key === "Escape" || e.key === "Enter") {
    const box = t.closest?.(".x-code"), hints = box && $(".x-hints", box);
    if (hints) {
      const all = $$("[data-hint]", hints), now = all.findIndex(h => h.getAttribute("aria-selected") === "true");
      if (e.key === "Tab" || e.key === "Enter" && hints.dataset.moved) { e.preventDefault(); return takeHint(t, all[now].dataset.hint) }
      if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); return hints.remove() }
      if (e.key !== "Enter" && e.key !== "Tab") { e.preventDefault(); all[now].setAttribute("aria-selected", "false"); all[(now + (e.key === "ArrowDown" ? 1 : -1) + all.length) % all.length].setAttribute("aria-selected", "true"); hints.dataset.moved = "1"; return }
      hints.remove();
    }
  }
  if (t.matches?.(".x-t td[data-c]")) return gridKey(e, t);
  if (t.matches?.(".x-code textarea")) {
    if (e.key === "Enter" && (e.ctrlKey || e.metaKey) && t.id === "doc") { e.preventDefault(); return act("save") }
    if (e.key === "Enter" && t.form && (e.ctrlKey || e.metaKey || !e.shiftKey && !["pipe", "stage", "rules"].includes(t.name))) { e.preventDefault(); return t.form.requestSubmit() }
    if (e.key === "Enter" && !e.isComposing) { e.preventDefault(); const lead = /[^\n]*$/.exec(t.value.slice(0, t.selectionStart))[0], deep = /^ */.exec(lead)[0] + (/[{[]\s*$/.test(lead) ? "  " : ""); t.setRangeText("\n" + deep, t.selectionStart, t.selectionEnd, "end"); t.dispatchEvent(new Event("input", { bubbles: true })) }
    return;
  }
  if (e.target.closest?.("#pop") && ["ArrowDown", "ArrowUp"].includes(e.key) && !t.matches("select")) {
    const all = $$("#pop .x-pickone, #pop input[data-fieldq]"), now = all.indexOf(document.activeElement);
    if (all.length) { e.preventDefault(); all[(now + (e.key === "ArrowDown" ? 1 : -1) + all.length) % all.length].focus() }
  }
  if (e.key === "Enter" && t.dataset?.fieldq) { e.preventDefault(); $("#xfound button")?.click() }
  if (e.key === "Enter" && t.closest?.(".x-hist g")) { e.preventDefault(); act("xbin", t.dataset.arg) }
  if (e.key === "Escape" && X.doc && t.closest?.("#xdoc") && !dlg.open) act("xclosedoc");
  if (e.key === "Escape" && innerWidth <= 1080 && t.closest?.("#xfield")) act("xnofield");
});
document.addEventListener("input", e => {
  const t = e.target;
  if (t.matches(".x-code textarea")) {
    recolour(t);
    if (e.isTrusted && t.id !== "doc") suggest(t);
    if (t.id === "doc") { const o = X.doc, was = cleanDoc() && !o.bad; o.text = t.value; o.bad = ""; if (was !== cleanDoc() || $("#xsave .err:not([hidden])")) fill("xsave", saveBar()) }
  }
  if (t.dataset.sift != null) sift(t);
  if (t.id === "xdocq") { X.doc.q = t.value; const e = $("#xdocfields"), add = X.doc.fixed ? "" : `<div class="x-f add">${addLine([], false)}</div>`; e.innerHTML = (fieldRows(X.doc.now, [], X.doc.old, 0) || `<p class="help x-pad">Nothing here has that.</p>`) + add; finish(e) }
  if (t.id === "xfieldq") { X.fieldq = t.value; siftFields() }
  if (t.dataset.fieldq) $("#xfound").innerHTML = fieldList(t.dataset.fieldq, t.value.trim());
  if (t.dataset.value) {
    const path = JSON.parse(t.dataset.value), err = $(".err", t.closest(".x-f"));
    X.doc.bad = "";
    try { setAt(X.doc.now, path, valueFrom(t.value, kindOfValue(getAt(X.doc.now, path)))); err.hidden = true; t.removeAttribute("aria-invalid"); X.doc.wrong.delete(t.dataset.value) } catch (x) { err.textContent = x.message; err.hidden = false; t.setAttribute("aria-invalid", "true"); X.doc.wrong.set(t.dataset.value, { text: t.value, why: x.message }) }
    fill("xsave", saveBar()); t.closest(".x-f").classList.toggle("other", X.doc.wrong.has(t.dataset.value) || show(getAt(X.doc.old, path) ?? null) !== show(getAt(X.doc.now, path)));
  }
});
document.addEventListener("change", e => {
  const t = e.target;
  if (t.dataset.mark) { const i = +t.dataset.mark, from = X.shift && X.last != null ? X.last : i; for (let k = Math.min(i, from); k <= Math.max(i, from); k++) markRow(k, t.checked); X.last = i; X.shift = false }
  if (t.matches("[data-all]")) { D.rows.forEach((_, i) => t.checked ? X.marked.add(i) : X.marked.delete(i)); redraw(); $("#xgrid").classList.toggle("marking", X.marked.size > 0) }
  if (t.dataset.kind) { const path = JSON.parse(t.dataset.kind); setAt(X.doc.now, path, turnInto(getAt(X.doc.now, path), t.value)); X.doc.wrong.delete(t.dataset.kind); X.doc.bad = ""; showDoc(true) }
  if (t.dataset.column) { const p = prefs(), id = t.dataset.column; if (t.checked) p.hide = p.hide.filter(x => x !== id); else p.hide.push(id); keepPrefs(); redraw() }
  if (t.matches("[data-op]")) { X.cond = { ...X.cond, op: t.value, text: $("#pop [name=value]")?.value }; conditionForm(popFrom) }
});
document.addEventListener("mousedown", e => { if (e.target.closest?.(".x-pin")) { X.shift = e.shiftKey; if (e.shiftKey) e.preventDefault() } });
/** Dragging the edge of a column. */
document.addEventListener("pointerdown", e => {
  const h = e.target.closest?.("[data-size]");
  if (!h) { if (!e.target.closest?.(".x-hints")) $$(".x-hints").forEach(x => x.remove()); return }
  e.preventDefault();
  const i = +h.dataset.size, c = X.columns[i], t = h.closest("table"), col = $$("col", t)[i + 1], from = e.clientX, was = c.width, whole = Number(t.getAttribute("width"));
  const move = m => { c.width = Math.max(56, Math.round(was + m.clientX - from)); col.setAttribute("width", c.width); t.setAttribute("width", whole + c.width - was) };
  h.setPointerCapture(e.pointerId); h.classList.add("on");
  h.addEventListener("pointermove", move);
  h.addEventListener("lostpointercapture", () => { h.removeEventListener("pointermove", move); h.classList.remove("on"); prefs().wide[c.id] = c.width; keepPrefs() }, { once: true });
});
}
