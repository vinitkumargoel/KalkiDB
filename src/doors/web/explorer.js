"use strict";
// The page Collections: one collection, its documents, pipelines, fields and indexes.

const kindOf = () => D.colls[S.db]?.find(c => c.name === S.coll)?.type || "collection";
const planOf = (p, o = []) => { if (p && typeof p === "object") { if (p.stage) o.push(p); Object.values(p).forEach(x => planOf(x, o)) } return o };
let asking = 0; // counts the loads of a collection, so that a late answer to an earlier one changes nothing
const LOAD = {
  documents: async (mine, sizes) => {
    D.rows = null; D.wrong = ""; D.plan = null; D.next = 0;
    let filter, sort;
    try { filter = parseDoc(S.filter, "A filter"); sort = parseDoc(S.sort, "A sort order") } catch (e) { D.wrong = `Can't read the filter or sort. ${e.message}`; return }
    const find = { find: S.coll, filter, sort, skip: S.from.at(-1) || 0, limit: 21, maxTimeMS: READ_TIME }, asked = filter.size + sort.size, db = S.db;
    // large documents fill a reply before it has 21 of them: the cursor then stays open, which tells that there are more
    const found = cmd(db, find).then(r => { if (Number(r.cursor.id)) may(cmd(db, { killCursors: find.find, cursors: [r.cursor.id] })); return r });
    try {
      // the rows wait for the sizes, so that they are drawn as soon as they can be clicked
      const [r, plan] = await Promise.all([found, asked ? may(look(db, { explain: find, verbosity: "queryPlanner" })) : null, sizes]);
      if (mine !== asking) return;
      D.rows = r.cursor.firstBatch;
      D.next = D.rows.length > 20 || Number(r.cursor.id) ? find.skip + Math.min(20, D.rows.length) : 0; // where the next page starts
      D.plan = planOf(plan?.queryPlanner?.winningPlan);
    } catch (e) { if (e.code === "gone") throw e; if (mine !== asking) return; D.wrong = e.code === 50 ? `This took longer than ${READ_TIME / 1000} seconds and was stopped. An index on the fields of the filter makes it faster.` : e.message }
  },
  fields: loadFields,
  pipeline: async () => {},
  indexes: async () => {
    const [stats, all] = await Promise.all([may(list(S.db, { aggregate: S.coll, pipeline: [{ $indexStats: {} }], cursor: { batchSize: 200 } })), list(S.db, { listIndexes: S.coll, cursor: { batchSize: 200 } })]);
    D.ix = all.map(i => ({ ...i, uses: stats?.find(s => s.name === i.name)?.accesses.ops, size: D.stats?.indexSizes?.[i.name] }));
  },
  details: async () => D.info = (await list(S.db, { listCollections: 1, filter: { name: S.coll }, cursor: {} }))[0],
};
async function loadColl() {
  const mine = ++asking;
  if (!S.coll) return;
  if (kindOf() === "view" && S.tab === "indexes") S.tab = "documents";
  // the documents are asked for along with the sizes; the other tabs come after them, as Indexes shows them
  const at = ns(), sizes = kindOf() === "view" ? null : may(look(S.db, { collStats: S.coll })), docs = S.tab === "documents" ? LOAD.documents(mine, sizes) : null;
  const [stats] = await Promise.all([sizes, docs]);
  if (mine !== asking || at !== ns()) return;
  D.stats = stats;
  const c = D.colls[S.db]?.find(c => c.name === S.coll);
  if (c && stats && c.type === "collection") c.count = stats.count;
  if (!docs) await LOAD[S.tab]();
}

// ---- the collections screen ----
/** A field that leaves only the names with a text in them, above a list of many. */
const sifter = () => `<label class="with">${sign("search")}<input id="treeq" placeholder="Find" aria-label="Part of a name" value="${esc(D.sift || "")}" autocomplete="off" spellcheck="false"></label>`;
function sift(e) { D.sift = e.value; for (const b of $$(".tree > div > button")) b.hidden = !b.textContent.toLowerCase().includes(e.value.toLowerCase()) }
function collections() {
  const s = D.stats, top = S.coll ? head(`<span class="cut">${esc(ns())}</span>`, kindOf() === "view" ? "A view: a pipeline over another collection" : s ? `${many(s.count ?? 0, "document")} · ${size(s.size)} of data · ${size(s.totalIndexSize)} of indexes` : "", btn("newcoll", "New collection")) : head("Collections", "", btn("newcoll", "New collection"));
  if (!S.db) return top + `<p>There are no collections yet. Programs create them by adding documents, or add one here.</p>`;
  const pick = `<label class="pick">Collection<select data-pick>${D.dbs.map(d => `<optgroup label="${esc(d)}">${(D.colls[d] || []).map(c => `<option value="${esc(d + "." + c.name)}" ${d + "." + c.name === ns() ? "selected" : ""}>${esc(c.name)}</option>`).join("")}</optgroup>`).join("")}</select></label>`;
  const tree = `<nav class="tree" aria-label="Collections">${sifter()}${D.dbs.map(d => `<div><h3><button type="button" data-act="db" data-arg="${esc(d)}" aria-expanded="${D.open.has(d)}"><span>${esc(d)}</span></button></h3>${D.open.has(d) ? (D.colls[d] || []).map(c => `<button type="button" data-act="open" data-arg="${esc(d + "." + c.name)}" title="${esc(c.name)}" ${d + "." + c.name === ns() ? 'aria-current="true"' : ""}><span>${esc(c.name)}</span><span>${c.type === "view" ? "view" : c.count != null ? short(Number(c.count)) : ""}</span></button>`).join("") : ""}</div>`).join("")}</nav>`;
  if (!S.coll) return `${top}${pick}<div class="browse">${tree}<p class="help">${esc(S.db)} has no collection that your user may see.</p></div>`;
  const c = D.stats, view = kindOf() === "view", tabs = { documents: "Documents", pipeline: "Pipeline", fields: "Fields", ...view ? {} : { indexes: c ? `Indexes (${c.nindexes})` : "Indexes" }, details: "Details" };
  return `${top}${pick}<div class="browse">${tree}<div class="col"><div class="tabs" role="tablist">${Object.entries(tabs).map(([k, t]) => `<button type="button" role="tab" data-act="tab" data-arg="${k}" aria-selected="${S.tab === k}">${t}</button>`).join("")}</div>${T[S.tab](c)}</div></div>`;
}
const T = {
  documents: c => {
    const rows = (D.rows || []).slice(0, 20), cols = [...new Set(rows.flatMap(d => [...d.keys()]))].slice(0, 7), number = k => rows.every(d => ["number", "bigint", "undefined"].includes(typeof d.get(k)) || d.get(k) instanceof Double || d.get(k) instanceof Decimal);
    const plan = D.plan || [], ix = plan.filter(p => p.indexName), key = suggested();
    const how = !plan.length ? "" : ix.length ? state("ok", `Used index ${esc(ix[0].indexName)}`) : plan.some(p => /^(IDHACK|CLUSTERED|EXPRESS)/.test(p.stage)) ? state("ok", "Found by _id") : plan.some(p => p.stage === "COLLSCAN") ? `${state("warn", c ? `Reads all ${many(c.count, "document")}` : "Reads the whole collection")} ${key ? btn("newindex", `Create an index on ${esc(Object.keys(key).join(", "))}`, "link", show(key)) : ""}` : "";
    return `<form class="find" data-form="find"><label>Filter<input class="mono" name="filter" spellcheck="false" autocomplete="off" placeholder='{ status: "paid", total: { $gt: 100 } }' value="${esc(S.filter)}"></label><label>Sort<input class="mono" name="sort" spellcheck="false" autocomplete="off" placeholder="{ at: -1 }" value="${esc(S.sort)}"></label><div class="row"><button class="main">Find</button>${S.filter || S.sort ? btn("clear", "Clear") : ""}</div></form>
${D.wrong ? alert(esc(D.wrong)) : !D.rows ? '<p class="help">Loading.</p>' : `<div class="head"><div class="row">${how || `<span class="help">Select a ${S.shape === "json" ? "document to edit it" : "row to see the whole document"}.</span>`}</div><div class="row"><div class="seg" role="group" aria-label="Show documents as">${[["table", "Table"], ["json", "JSON"]].map(([k, t]) => `<button type="button" data-act="shape" data-arg="${k}" aria-pressed="${S.shape === k}">${t}</button>`).join("")}</div>${kindOf() === "view" ? "" : btn("insert", "Add document")}</div></div>
${S.shape === "json" && rows.length ? `<div class="docs">${rows.map((d, i) => { const text = show(d, true), long = text.split("\n").length > 11; return `<div class="doc ${long ? "long" : ""}"><pre role="button" data-act="doc" data-arg="${i}" tabindex="0">${paint(text)}</pre>${long ? btn("whole", "Show all", "small") : ""}</div>` }).join("")}</div>` : table(cols.length ? cols.map(k => (number(k) ? ">" : "") + esc(k)) : ["Documents"], rows.map((d, i) => `<tr data-act="doc" data-arg="${i}" tabindex="0">${cols.map(k => `<td class="cut ${number(k) ? "n" : ""}">${cell(d.get(k))}</td>`).join("")}</tr>`), S.from.length ? "There are no more documents." : S.filter ? "No document matches this filter." : "There are no documents yet.", "wideonly")}
<div class="head"><span class="help">${rows.length ? `Documents ${num((S.from.at(-1) || 0) + 1)} to ${num((S.from.at(-1) || 0) + rows.length)}` : ""}</span><div class="row"><button type="button" data-act="page" data-arg="-1" ${S.from.length ? "" : "disabled"}>Previous</button><button type="button" data-act="page" data-arg="1" ${D.next ? "" : "disabled"}>Next</button></div></div>`}`;
  },
  fields: fieldsTab,
  pipeline: () => `<form class="fields" data-form="pipe"><label>Stages<textarea name="pipe" rows="7" spellcheck="false">${esc(S.pipe)}</textarea></label><div class="row"><button class="main">Run</button><span class="help">Stops after ${READ_TIME / 1000} seconds. Shows the first 20 results.</span></div></form><div id="piped">${piped()}</div>`,
  indexes: c => `<div class="head"><p class="help">Indexes are kept in memory${c ? `, ${size(c.totalIndexSize)} here` : ""}. One that is never used can go.</p>${btn("newindex", "New index")}</div>` + table(["Name", "Fields", "Options", ">Size", ">Times used", ""], (D.ix || []).map((i, n) => `<tr><td><b>${esc(i.name)}</b></td><td class="mono">${esc(show(i.key))}</td><td>${esc(options(i))}</td><td class="n">${i.size != null ? size(i.size) : ""}</td><td class="n">${i.uses == null ? "" : Number(i.uses) ? num(i.uses) : i.name === "_id_" ? "0" : state("warn", "Never")}</td><td class="n">${i.name === "_id_" ? "" : btn("dropindex", "Delete", "small danger", n)}</td></tr>`).concat([...D.building].filter(b => b.startsWith(ns() + " ")).map(b => `<tr><td><b>${esc(b.slice(ns().length + 1))}</b></td><td colspan="5">${state("info", "Building")}</td></tr>`))),
  details: c => {
    const o = D.info?.options || {}, view = kindOf() === "view", rules = o.validator && Object.keys(o.validator).length;
    return facts([c && ["Documents", num(c.count ?? 0)], c?.avgObjSize && ["Average document", size(c.avgObjSize)], c && ["Data", size(c.size)], c && ["Indexes", `${size(c.totalIndexSize)} of memory`],
      ["Kind", view ? `View of ${esc(o.viewOn)}` : kindOf() === "timeseries" ? "Time series" : o.capped ? `Capped at ${size(o.size)}` : o.clusteredIndex ? "Clustered by _id" : "Plain collection"], !view && ["Rules for documents", rules ? "" : "None. Any document is accepted."]])
      + (rules ? `<pre>${esc(show(o.validator, true))}</pre>` : "") + (view ? `<pre>${esc(show(o.pipeline, true))}</pre>` : "")
      + `<section><h3>Delete this ${view ? "view" : "collection"}</h3><div class="row"><p class="help">${view ? "The documents that it shows stay where they are." : `Deletes ${c ? `all ${many(c.count ?? 0, "document")}` : "all documents"} and the indexes. This can't be undone.`}</p>${btn("dropcoll", view ? "Delete view" : "Delete collection", "danger")}</div></section>`;
  },
};
const options = i => [i.unique && "Unique", i.sparse && "Sparse", i.partialFilterExpression && "Partial", i.expireAfterSeconds != null && `Expires after ${span(Number(i.expireAfterSeconds))}`, i.hidden && "Hidden", i.collation && `Collation ${i.collation.locale}`].filter(Boolean).join(", ");
const piped = () => !D.piped ? "" : D.piped.err ? alert(esc(D.piped.err)) : `<pre>${esc(D.piped.docs.map(d => show(d)).join("\n") || "No results.")}</pre>`;
/** The index that this filter and order would need. */
const suggested = () => { try { const o = x => Object.fromEntries([...x].map(([k, v]) => [k, v instanceof Map ? o(v) : v])); return indexFor({ op: "query", planSummary: "COLLSCAN", docsExamined: 1e9, command: { filter: o(parseDoc(S.filter)), sort: o(parseDoc(S.sort)) } }) } catch { return null } };
const cell = v => {
  if (v === undefined) return "";
  if (v instanceof Id) return `<span class="mono" title="${v.hex}">…${v.hex.slice(-8)}</span>`;
  if (v instanceof Date) return `<span title="${v.toISOString()}">${v.toLocaleString("en-GB", { day: "numeric", month: "short", year: "numeric", hour: "2-digit", minute: "2-digit", second: "2-digit" })}</span>`;
  if (Array.isArray(v)) return `<span class="help">${many(v.length, "item")}</span>`;
  if (typeof v === "string") return esc(v.slice(0, 200));
  if (v instanceof Double || v instanceof Decimal) return esc(v.text ?? show(v));
  return typeof v === "object" && v ? `<span class="mono">${esc(show(v).slice(0, 200))}</span>` : esc(String(v));
};

// ---- the fields of a collection ----
const SAMPLE = 500;
const typeOf = v => v === null ? "Null" : v instanceof Id ? "ObjectId" : v instanceof Date ? "Date" : Array.isArray(v) ? "Array" : v instanceof Map ? "Object" : v instanceof Double || typeof v === "number" || typeof v === "bigint" ? "Number" : v instanceof Decimal ? "Decimal128" : typeof v === "string" ? "Text" : typeof v === "boolean" ? "Yes or no" : "Other";
async function loadFields() {
  D.fields = null; D.wrongFields = "";
  let all;
  try { all = (await cmd(S.db, { aggregate: S.coll, pipeline: [{ $sample: { size: SAMPLE } }], cursor: { batchSize: SAMPLE }, maxTimeMS: READ_TIME })).cursor } catch (e) { if (e.code === "gone") throw e; D.wrongFields = e.message; return }
  if (Number(all.id)) may(cmd(S.db, { killCursors: S.coll, cursors: [all.id] }));
  const fields = new Map(), docs = all.firstBatch;
  const add = (d, at) => { for (const [k, v] of d) { const name = at + k, f = fields.get(name) || { n: 0, types: {}, values: new Map(), least: Infinity, most: -Infinity }, t = typeOf(v); fields.set(name, f); f.n++; f.types[t] = (f.types[t] || 0) + 1; if (v instanceof Map) { if (at.split(".").length < 4) add(v, name + "."); continue } if (t === "Number") { const x = Number(v.valueOf()); f.least = Math.min(f.least, x); f.most = Math.max(f.most, x) } else if (t === "Date") { f.least = Math.min(f.least, +v); f.most = Math.max(f.most, +v) } else if (t === "Text" || t === "Yes or no") { const x = String(v).slice(0, 60); if (f.values.size < 200 || f.values.has(x)) f.values.set(x, (f.values.get(x) || 0) + 1) } } };
  docs.forEach(d => add(d, ""));
  D.fields = { n: docs.length, all: [...fields] };
}
function fieldsTab() {
  if (D.wrongFields) return alert(esc(D.wrongFields));
  const { n, all } = D.fields || { n: 0, all: [] };
  const what = f => { const t = Object.keys(f.types)[0], often = [...f.values].sort((a, b) => b[1] - a[1]); return Object.keys(f.types).length === 1 && t === "Number" ? `${num(f.least, f.least % 1 ? 2 : 0)} to ${num(f.most, f.most % 1 ? 2 : 0)}` : Object.keys(f.types).length === 1 && t === "Date" ? `${day(new Date(f.least))} to ${day(new Date(f.most))}` : often.length && often[0][1] > 1 ? often.slice(0, 4).map(([v, k]) => `<span class="tag" title="${esc(v)}">${esc(plain(v)) || "(empty)"} <span class="help">${num(100 * k / f.n)}%</span></span>`).join(" ") : often.length ? '<span class="help">All different</span>' : "" };
  return `<p class="help">${n ? `What ${many(n, "document")}, taken at random, have in them.` : ""}</p>${table(["Field", "Type", "In documents", "Values"], all.map(([name, f]) => `<tr><td class="mono cut" title="${esc(name)}">${esc(plain(name))}</td><td>${Object.entries(f.types).sort((a, b) => b[1] - a[1]).map(([t, k]) => `<span class="tag">${esc(t)}${k < f.n ? ` <span class="help">${num(100 * k / f.n)}%</span>` : ""}</span>`).join(" ")}</td><td class="wide"><div class="share"><span>${num(Math.min(100, 100 * f.n / n))}%</span><span>${bar(100 * f.n / n)}</span></div></td><td class="values">${what(f)}</td></tr>`), "There are no documents yet.")}`;
}

V.collections = { load: async () => { await loadDbs(); await loadColl() }, html: collections, crumbs: () => S.coll ? [S.db, S.coll] : [] };

Object.assign(ACT, {
  db: async a => { if (!D.open.delete(a)) { D.open.add(a); if (!D.colls[a]) await loadColls(a) } draw() },
  open: a => { dlg.close(); select(...refs(a)); D.open.add(S.db); if (where() === "collections") part(); else location.hash = "collections" },
  tab: async a => { S.tab = a; await part(); $("[role=tab][aria-selected=true]")?.focus() },
  page: a => { if (+a < 0) S.from.pop(); else if (D.next) S.from.push(D.next); else return; D.next = 0; part() }, // a second click before the answer does nothing
  clear: () => { S.filter = S.sort = ""; S.from = []; part() },
  doc: (a, tr) => {
    const d = D.rows[a], fixed = kindOf() !== "collection" || d.twice || !d.has("_id");
    openSide("Document", `<label>${esc(ns())}<textarea id="doc" rows="18" spellcheck="false" ${fixed ? "readonly" : ""}>${esc(show(d, true))}</textarea></label><p class="err" role="alert" hidden></p><div class="row">${fixed ? "" : btn("save", "Save changes", "main", a)}${btn("copydoc", "Copy")}${fixed ? "" : btn("deldoc", "Delete document", "danger", a)}</div>${fixed ? `<p class="help">${d.twice ? "Two fields of this document have the same name, so it can't be changed here." : "Documents can't be changed here."}</p>` : ""}`, tr);
  },
  copydoc: () => ACT.copy($("#doc").value),
  save: async (a, b) => {
    const old = D.rows[a], err = $(".err", side);
    b.disabled = true;
    try {
      const d = parseDoc($("#doc").value);
      if (!d.has("_id")) d.set("_id", old.get("_id")); else if (show(d.get("_id")) !== show(old.get("_id"))) throw Error("The _id of a document can't be changed.");
      // only if it is still what the person has seen
      const r = await cmd(S.db, { update: S.coll, updates: [{ q: { ...same(old), $expr: { $eq: ["$$ROOT", { $literal: old }] } }, u: d }] });
      if (!r.n) throw Error("Someone else has changed or deleted this document meanwhile. Copy your text, close this and look again.");
      await part(); say("Document saved.");
    } catch (e) { err.textContent = e.message; err.hidden = false } finally { b.disabled = false }
  },
  deldoc: a => ask("Delete this document?", `<pre>${esc(show(D.rows[a].get("_id")))}</pre><p>This can't be undone.</p>`, "Delete document", async () => { const r = await cmd(S.db, { delete: S.coll, deletes: [{ q: same(D.rows[a]), limit: 1 }] }); await part(); say(r.n ? "Document deleted." : "It had been deleted already.") }, "danger"),
  insert: () => ask(`Add a document to ${esc(S.coll)}`, `<label>Document<textarea name="doc" rows="8" spellcheck="false">{\n  \n}</textarea></label><p class="help">Leave out _id to get a new one.</p>`, "Add document", async f => { const d = parseDoc(f.get("doc")); if (!d.has("_id")) d.set("_id", newId()); await cmd(S.db, { insert: S.coll, documents: [new Map([["_id", d.get("_id")], ...d])] }); await part(); say("Document added.") }),
  dropcoll: () => sure(`Delete ${esc(ns())}?`, kindOf() === "view" ? "The documents that it shows stay where they are." : "All its documents are deleted. This can't be undone.", S.coll, "Delete", async () => { await cmd(S.db, { drop: S.coll }); select(S.db, ""); delete D.colls[S.db]; await again(); say("Deleted.") }),
  newindex: a => ask("New index", `<label>Fields<input class="mono" name="key" value="${esc(a || "{ field: 1 }")}" spellcheck="false" autocomplete="off"></label><p class="help">1 sorts upwards, -1 downwards. Also "text", "2dsphere" and "hashed".${D.stats?.count ? ` It will take about ${size(Number(D.stats.count) * 17)} of memory or more.` : ""}</p><label class="check"><input type="checkbox" name="unique">Unique: refuse two documents with the same value</label><label>Delete documents after, in seconds<input name="ttl" inputmode="numeric" placeholder="Never" autocomplete="off"></label>`, "Create index", async f => {
    const ttl = f.get("ttl").trim(), key = parseDoc(f.get("key"), "The list of fields"), more = {};
    if (!key.size) throw Error("Name at least one field.");
    if (ttl && !/^\d{1,9}$/.test(ttl)) throw Error("Give the time as a whole number of seconds.");
    if (ttl && key.size > 1) throw Error("Documents can only expire by an index on one field.");
    if (f.get("unique")) more.unique = true;
    if (ttl) more.expireAfterSeconds = +ttl;
    addIndex(ns(), key, more); S.tab = "indexes"; await part();
  }),
  dropindex: a => { const i = D.ix[a]; ask("Delete this index?", `<pre>${esc(i.name)}</pre><p>${Number(i.uses) ? `It was used ${many(i.uses, "time")} since the server started. Queries that need it will get slower.` : "Nothing has used it since the server started."}</p>`, "Delete index", async () => { await cmd(S.db, { dropIndexes: S.coll, index: i.name }); await part(); say("Index deleted.") }, "danger") },
});
Object.assign(FORMS, {
  find: f => { Object.assign(S, { filter: f.get("filter"), sort: f.get("sort"), from: [] }); return part().then(() => $("[name=filter]")?.focus({ preventScroll: true })) },
  pipe: async f => {
    S.pipe = f.get("pipe");
    try {
      const pipeline = parse(S.pipe);
      if (!Array.isArray(pipeline)) throw Error("A pipeline starts with [.");
      put("piped", '<p class="help">Running.</p>');
      const { cursor } = await cmd(S.db, { aggregate: S.coll, pipeline, cursor: { batchSize: 20 }, maxTimeMS: READ_TIME });
      D.piped = { docs: cursor.firstBatch };
      if (/\$(out|merge)\b/.test(S.pipe)) D.stale = true;
      if (Number(cursor.id)) may(cmd(S.db, { killCursors: S.coll, cursors: [cursor.id] }));
    } catch (e) { D.piped = { err: e.code === 50 ? `This took longer than ${READ_TIME / 1000} seconds and was stopped.` : e.message } }
    put("piped", piped());
  },
});
