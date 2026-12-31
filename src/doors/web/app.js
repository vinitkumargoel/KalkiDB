"use strict";
// The dashboard's pages. Everything they show comes from the server's commands, see api() and cmd(); src/doors/dashboard answers them.
const $ = (s, e = document) => e.querySelector(s), $$ = (s, e = document) => [...e.querySelectorAll(s)];
const esc = s => String(s).replace(/[&<>"']/g, c => `&#${c.charCodeAt(0)};`);

// ---- numbers and words ----
const num = (n, d = 0) => Number(n).toLocaleString("en", { maximumFractionDigits: d, minimumFractionDigits: d });
const size = b => (b = Number(b), b < 1e3 ? num(b) + " B" : b < 1e6 ? num(b / 1e3) + " KB" : b < 1e9 ? num(b / 1e6, b < 1e7 ? 1 : 0) + " MB" : num(b / 1e9, 1) + " GB");
const short = n => n < 1e3 ? num(n) : n < 1e6 ? num(n / 1e3) + "K" : num(n / 1e6, 1) + "M";
const per = n => num(n, n && n < 10 ? 1 : 0);
const many = (n, w) => `${num(n)} ${Number(n) === 1 ? w : /[^aeiou]y$/.test(w) ? w.slice(0, -1) + "ies" : w + "s"}`;
const span = s => s < 60 ? many(Math.round(s), "second") : s < 3600 ? many(Math.floor(s / 60), "minute") : s < 86400 ? many(Math.floor(s / 3600), "hour") : many(Math.floor(s / 86400), "day");
const since = t => { const s = Math.max(0, (Date.now() - t) / 1000); return s < 2 ? "just now" : span(s) + " ago" };
const ICON = { ok: '<path d="M2.5 8.5l3.5 3.5 7.5-8"/>', warn: '<path d="M8 2L1.5 13.5h13zM8 6.5v3.3M8 11.8v.1"/>', bad: '<circle cx="8" cy="8" r="6.3"/><path d="M5.8 5.8l4.4 4.4M10.2 5.8l-4.4 4.4"/>', info: '<circle cx="8" cy="8" r="6.3"/><path d="M8 7.3v3.7M8 5v.1"/>' };
const icon = k => `<svg class="i" viewBox="0 0 16 16" aria-hidden="true">${ICON[k]}</svg>`;
const state = (k, t) => `<span class="${k}">${icon(k)}${t}</span>`;
const alert = (t, k = "bad") => `<div class="say ${k}">${icon(k)}<div>${t}</div></div>`;

// ---- the server ----
class Refused extends Error { constructor(text, code) { super(text); this.code = code } }
async function api(path, doc = {}, asMaps) {
  let r, body;
  try {
    r = await fetch("/api/" + path, { method: "POST", headers: { "Content-Type": "application/bson" }, body: encode(doc) });
    body = new Uint8Array(await r.arrayBuffer());
  } catch { throw new Refused("Can't reach the server. Check that it is running.", "gone") }
  if (r.ok) return decode(body, asMaps);
  if (r.status === 401 && ME.user) { ME = await api("state"); draw() }
  throw new Refused(new TextDecoder().decode(body), r.status);
}
const answered = r => { if (r.ok) return r; throw new Refused(r.errmsg, r.code) };
/** Runs a command that a person asked for. Documents in a cursor's batch come back as Maps. */
const cmd = async (db, command) => {
  const r = answered(await api("command", { ...command, $db: db }, ["firstBatch"]));
  if (r.writeErrors?.length) throw new Refused(r.writeErrors[0].errmsg, r.writeErrors[0].code);
  if (r.writeConcernError) throw new Refused(r.writeConcernError.errmsg, r.writeConcernError.code);
  return r;
};
/** The same for what the page itself wants to know. The server doesn't count these, so that watching it leaves no trace in the numbers. */
const look = async (db, command) => answered(await api("look", { ...command, $db: db }));
const list = async (db, command) => (await look(db, command)).cursor.firstBatch;
const own = async (path, doc) => answered(await api(path, doc));
const may = p => p.catch(e => { if (e.code === "gone" || e.code === 401) throw e; return null });
const READ_TIME = 10000;
const explained = e => e.code === 13 ? "Your user may not see this. A user with the role root, or clusterMonitor for what the server does, can." : e.code === 13436 ? "This server belongs to a replica set that has not been started, or it is still copying the data of the others. The page Replication says more." : esc(e.message);

// ---- what the page remembers ----
/** Who is signed in, and what the server says of itself. */
let ME = {};
/** What the screens show. `from` holds how many documents to skip for each page after the first, up to the one shown. */
const S = { db: "", coll: "", tab: "documents", filter: "", sort: "", from: [], range: "live", paused: false, shape: "table", trail: 100, pipe: '[\n  { $match: {  } },\n  { $limit: 20 }\n]', log: "" };
/** What came from the server. */
const D = { dbs: [], colls: {}, open: new Set(), live: [], past: {}, ops: [], conns: [], hot: null, slow: [], building: new Set() };
const ns = () => `${S.db}.${S.coll}`;
const refs = a => { const i = a.indexOf("."); return [a.slice(0, i), a.slice(i + 1)] };

// ---- pieces of a page ----
const btn = (act, text, cls = "", arg = "") => `<button type="button" class="${cls}" data-act="${act}" data-arg="${esc(arg)}">${text}</button>`;
const table = (heads, rows, empty = "Nothing here.", cls = "") => `<div class="scroll ${cls}" tabindex="0"><table><thead><tr>${heads.map(h => h[0] === ">" ? `<th class="n">${h.slice(1)}</th>` : `<th>${h}</th>`).join("")}</tr></thead><tbody>${rows.join("") || `<tr><td colspan="${heads.length}" class="help">${empty}</td></tr>`}</tbody></table></div>`;
const copy = t => `<div class="copy"><code>${esc(t)}</code>${btn("copy", "Copy", "small", t)}</div>`;
const head = (t, sub, right = "") => `<div class="head"><div><h1>${t}</h1>${sub ? `<p>${sub}</p>` : ""}</div><div class="row">${right}</div></div>`;
const facts = all => `<dl>${all.filter(Boolean).map(([k, v]) => `<dt>${k}</dt><dd>${v}</dd>`).join("")}</dl>`;
/** A bar gets its width in finish(), because the server lets no style attributes through. */
const bar = share => `<span class="bar" data-width="${Math.max(0, Math.min(100, share))}"></span>`;
const finish = e => { $$("[data-width]", e).forEach(b => b.style.width = b.dataset.width + "%"); $$(".chart", e).forEach(chart); $$(".scroll table", e).forEach(t => { const names = $$("th", t).map(h => h.textContent.trim()); $$("tbody tr", t).forEach(r => [...r.cells].forEach((c, i) => { if (c.colSpan === 1) c.dataset.name = names[i] })) }); $$(".tabs", e).forEach(t => { const on = $("[aria-selected=true]", t); if (on) t.scrollLeft = on.offsetLeft - t.offsetLeft - 40 }) };
const put = (id, html) => { const e = $("#" + id); if (e && e.last !== html) { e.innerHTML = e.last = html; finish(e) } };

// ---- what changes while one looks ----
/** `first` is what has to be applied before this: pollPast fills D.live when it is empty or old. */
async function pollNow(first) {
  const r = await own("now"); await first;
  const v = new DataView(r.v.bytes.buffer, 5), all = Array.from({ length: POINT }, (_, i) => v.getFloat64(8 * i, true)), before = D.now, now = { up: Number(r.up), all }, gap = before ? now.up - Number(before.up) : 0;
  D.now = { ...r, all, at: performance.now() };
  // each point is the mean of the 5 seconds before it, as those of the past are: until there are so many, the last one of the past helps out
  if (!(gap > 0 && gap < 15000)) { D.counts = [now]; D.last = D.live.at(-1); return }
  D.counts.push(now);
  while (D.counts.length > 2 && now.up - D.counts[1].up >= 4900) D.counts.shift();
  const from = D.counts[0], secs = (now.up - from.up) / 1000, share = D.last && Date.now() - D.last.t < 15000 ? Math.min(1, secs / 5) : 1;
  D.live.push({ t: Date.now(), v: all.map((x, i) => i < SUMS ? (x - from.all[i]) / secs * share + (share < 1 ? D.last.v[i] * (1 - share) : 0) : x) });
  while (D.live.length > 150) D.live.shift();
}
async function pollPast() {
  const range = S.range; // the one asked for: another may be chosen while the answer is on its way
  const r = await own("past", { day: /^day/.test(range) }), all = points(r.v), now = Date.now(), of = all.map((v, i) => ({ t: now - (all.length - 1 - i) * r.step * 1000, v }));
  if (range !== "live") D.past[range] = of;
  else if (!(now - D.live.at(-1)?.t < 4000)) D.live = of.slice(-24); // empty, or left alone while another page was open
}
const RUNNING = { aggregate: 1, pipeline: [{ $currentOp: { allUsers: true } }, { $match: { active: true, microsecs_running: { $gte: 1000000 } } }, { $sort: { microsecs_running: -1 } }, { $limit: 50 }], cursor: {} };
const pollOps = async () => D.ops = await list("admin", RUNNING);
/** Which collections took the most time since the last look. */
async function pollTop() {
  const t = (await look("admin", { top: 1 })).totals, now = performance.now(), before = D.top;
  D.top = { t, now };
  if (!before) return;
  const secs = (now - before.now) / 1000, zero = { time: 0, count: 0 }, all = [];
  for (const [name, x] of Object.entries(t)) {
    if (name === "note" || /^(admin|config|local|kalkidb_files)\.|\.system\./.test(name)) continue; // the server's own: mostly this page asking
    const was = before.t[name] || {}, d = (k, f) => Math.max(0, Number(x[k][f]) - Number((was[k] || zero)[f]));
    if (d("total", "count")) all.push({ name, time: d("total", "time"), r: d("readLock", "count") / secs, w: d("writeLock", "count") / secs });
  }
  const sum = all.reduce((s, h) => s + h.time, 0) || 1;
  D.hot = all.sort((a, b) => b.time - a.time).slice(0, 8).map(h => ({ ...h, share: 100 * h.time / sum }));
}
async function pollConns() {
  D.conns = await list("admin", { aggregate: 1, pipeline: [{ $currentOp: { allUsers: true, idleConnections: true } }, { $match: { client: { $exists: true }, appName: { $ne: "KalkiDB dashboard" } } },
    { $group: { _id: { app: "$appName", driver: "$clientMetadata.driver.name", version: "$clientMetadata.driver.version", from: { $first: { $getField: { field: "captures", input: { $regexFind: { input: "$client", regex: "^(.*):[0-9]+$" } } } } } }, n: { $sum: 1 } } },
    { $sort: { n: -1 } }, { $limit: 100 }], cursor: { batchSize: 100 } });
}

// ---- slow queries ----
const KIND = { query: "find", remove: "delete" };
/** A filter without its values: alike ones look the same. */
const shape = v => Array.isArray(v) ? v.length && typeof v[0] === "object" && v[0]?.constructor === Object ? v.slice(0, 5).map(shape) : "?" : v?.constructor === Object ? Object.fromEntries(Object.entries(v).map(([k, x]) => [k, shape(x)])) : "?";
const shapeText = v => show(shape(v)).replaceAll('"?"', "?");
const direction = v => v === 1 || v === -1 ? v : Number(v) < 0 ? -1 : 1;
/** What an operation looked for: its filter and its order. */
function wants(d) {
  const c = d.command || {}, first = Array.isArray(c.pipeline) ? c.pipeline : [], stages = first.map(s => Object.keys(s)[0]);
  const filter = c.filter || c.q || c.query || c.updates?.[0]?.q || c.deletes?.[0]?.q || (stages[0] === "$match" ? first[0].$match : null) || {};
  const sort = c.sort || (stages[stages[0] === "$match" ? 1 : 0] === "$sort" ? first[stages[0] === "$match" ? 1 : 0].$sort : null) || {};
  return { filter: filter.constructor === Object ? filter : {}, sort: sort.constructor === Object ? sort : {}, stages };
}
/** The index that would find these documents: fields with one value, then the order, then ranges. Null: none we can tell. */
function indexFor(d) {
  if (!["query", "command", "update", "remove"].includes(d.op) || !(/^COLLSCAN/.test(d.planSummary) || d.hasSortStage) || !(d.docsExamined > 1000)) return null;
  const { filter, sort } = wants(d), same = [], range = [];
  for (const [k, v] of Object.entries(filter)) {
    if (k[0] === "$") return null;
    const ops = v?.constructor === Object ? Object.keys(v).filter(o => o[0] === "$") : [];
    if (ops.some(o => !["$eq", "$in", "$gt", "$gte", "$lt", "$lte"].includes(o))) continue;
    (ops.length && !ops.includes("$eq") ? range : same).push(k);
  }
  const key = {}, back = Number(d.nreturned ?? d.nMatched ?? d.ndeleted ?? 0), groups = wants(d).stages.some(s => s === "$group" || s === "$count");
  for (const k of same) key[k] = 1;
  for (const [k, v] of Object.entries(sort)) if (!(k in key) && Number.isFinite(Number(v))) key[k] = direction(v);
  for (const k of range) key[k] ??= 1;
  if (!Object.keys(key).length || "_id" in key || Object.keys(key).length > 32) return null;
  // finding half of a collection is no faster through an index
  return !groups && !Object.keys(sort).length && back * 5 > d.docsExamined ? null : key;
}
const WAITS = { collectionLock: "Another change to the collection", catalogLock: "A change to the list of collections", transaction: "An open transaction", fsyncLock: "The lock of fsync", freeThread: "A free thread", chunkMigration: "Documents moving to another shard", diskFlush: "Writing to the disk", diskRead: "Reading from the disk", otherMembers: "Other members of the replica set" };
const WORK = { cleaning: "Cleaning up data files", expiry: "Deleting expired documents", indexBuild: "Building an index", diskFlush: "Flushing to disk", catalogSave: "Saving the list of collections", memoryReturn: "Returning memory to the system", compression: "Compressing a data file" };
const took = us => (us = Number(us), us < 1e6 ? `${+(us / 1000).toFixed(us < 1e4 ? 2 : 0)} ms` : `${num(us / 1e6, 1)} s`);
/** Who was in the way: a command, the server's own work, or reads. */
const blamed = by => !by ? "" : by === "reads" ? ", behind reads" : `, held up by ${WORK[by] ? WORK[by][0].toLowerCase() + WORK[by].slice(1) : by}`;
const waitTables = () => `<section><h2>What operations waited for</h2>${table(["Reason", ">Times", ">In all", ">Longest"], Object.entries(D.waits || {}).filter(([, w]) => Number(w.count)).map(([k, w]) => `<tr><td>${esc(WAITS[k] || k)}</td><td class="n">${num(w.count)}</td><td class="n">${took(w.totalMicros)}</td><td class="n">${took(w.longestMicros)}</td></tr>`), "Nothing has waited since the server started.")}</section>
<section><h2>The server's own work</h2>${table(["Work", ">Times", ">In all", ">Longest", "When that was"], Object.entries(D.work || {}).filter(([, w]) => Number(w.runs)).map(([k, w]) => `<tr><td>${esc(WORK[k] || k)}</td><td class="n">${num(w.runs)}</td><td class="n">${took(w.totalMicros)}</td><td class="n">${took(w.longestMicros)}</td><td>${since(w.longestAt)}</td></tr>`), "None since the server started.")}</section>`;
async function loadSlow() {
  const r = await own("slow"), all = new Map();
  r.list = r.list.filter(d => !(d.appName === "KalkiDB dashboard" && (d.command?.filesStatus || d.command?.pipeline?.[0]?.$collStats || /^(admin|kalkidb_files)\./.test(d.ns)))); // the page's own questions
  D.limit = r.ms; D.waits = r.waits; D.work = r.work;
  for (const d of r.list) {
    const w = wants(d), text = w.stages.length ? `[${w.stages.map(s => s === "$match" ? `$match ${shapeText(w.filter)}` : s).join(", ")}]` : Object.keys(w.filter).length ? shapeText(w.filter) : "";
    const what = d.op === "command" || d.op === "getmore" ? Object.keys(d.command || {})[0] || d.op : KIND[d.op] || d.op, sort = w.stages.length || !Object.keys(w.sort).length ? "" : ` sort ${show(w.sort)}`;
    const id = [d.ns, what, text, sort].join("\n"), g = all.get(id) || { ns: d.ns, what, text: text + sort, first: d, runs: 0, sum: 0, max: 0, read: 0, back: 0, wait: 0, why: {}, key: indexFor(d) };
    for (const [k, w] of Object.entries(d.waits || {})) { const us = Number(w.micros), y = g.why[k] ??= { sum: 0, most: 0 }; g.wait += us; y.sum += us; if (us >= y.most) { y.most = us; y.by = w.by } }
    g.runs++; g.sum += Number(d.millis); g.max = Math.max(g.max, Number(d.millis)); g.read += Number(d.docsExamined || 0); g.back += Number(d.nreturned ?? d.nMatched ?? d.ndeleted ?? 0);
    all.set(id, g);
  }
  // an index that is there by now needs no suggestion
  const groups = [...all.values()].sort((a, b) => b.sum - a.sum), places = [...new Set(groups.filter(g => g.key).map(g => g.ns))].slice(0, 20);
  await Promise.all(places.map(async p => {
    const [db, coll] = refs(p), have = await may(list(db, { listIndexes: coll, cursor: { batchSize: 200 } }));
    for (const g of groups.filter(g => g.ns === p && g.key)) {
      const key = Object.entries(g.key).map(e => e.join()).join();
      if (!have) g.key = null; else if (have.some(i => (Object.entries(i.key).map(e => e.join()).join() + ",").startsWith(key + ","))) g.made = true;
    }
  }));
  D.slow = groups;
  D.each = r.list.map(d => ({ t: +d.ts, y: Number(d.millis), kind: /^(insert|update|remove)$/.test(d.op) || /^(insert|update|delete|findAndModify|bulkWrite)$/.test(Object.keys(d.command || {})[0]) ? 1 : 0, what: d.ns }));
}
const missing = () => D.slow.filter(s => s.key && !s.made);
const building = (place, key) => D.building.has(`${place} ${nameOf(key)}`);

// ---- collections ----
const HIDDEN = new Set(["admin", "config", "local", "kalkidb_files"]);
/** The databases' names, the server's own last. D.stale: a pipeline may have made a database since these were read. */
async function loadNames() {
  D.dbs = (await look("admin", { listDatabases: 1, nameOnly: true, authorizedDatabases: true })).databases.map(d => d.name).sort((a, b) => HIDDEN.has(a) - HIDDEN.has(b) || (a < b ? -1 : 1));
  D.stale = false;
}
async function loadDbs() {
  await loadNames();
  if (!D.dbs.includes(S.db)) [S.db, S.coll] = [D.dbs.find(d => !HIDDEN.has(d)) || "", ""];
  if (S.db) D.open.add(S.db);
  if (D.dbs.length <= 8) D.dbs.filter(d => !HIDDEN.has(d)).forEach(d => D.open.add(d));
  await Promise.all([...D.open].filter(d => D.dbs.includes(d)).map(loadColls));
  if (S.db && !D.colls[S.db]?.some(c => c.name === S.coll)) S.coll = D.colls[S.db]?.[0]?.name || "";
}
async function loadColls(db) {
  const all = (await list(db, { listCollections: 1, nameOnly: true, authorizedCollections: true, cursor: { batchSize: 10000 } })).filter(c => !c.name.startsWith("system.") || c.name === "system.profile").sort((a, b) => a.name < b.name ? -1 : 1);
  D.colls[db] = all;
  // one question for the sizes of all of them; views have none
  const plain = all.filter(c => c.type === "collection").slice(0, 100), count = [{ $collStats: { count: {} } }, { $project: { ns: 1, count: 1 } }];
  if (!plain.length) return;
  const counts = await may(list(db, { aggregate: plain[0].name, pipeline: [...count, ...plain.slice(1).map(c => ({ $unionWith: { coll: c.name, pipeline: count } }))], cursor: { batchSize: 100 } }));
  for (const n of counts || []) { const c = all.find(c => c.name === refs(n.ns)[1]); if (c) c.count = n.count }
}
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

// ---- screens: what each needs, and what it shows ----
const opsTable = brief => table(["Operation", ...(brief ? [] : ["Collection", "Program"]), ">Running for", ""], D.ops.map(o => { const what = opText(o); return `<tr><td class="cut mono" title="${esc(what)}">${brief ? esc(o.ns) + " " : ""}${esc(what)}</td>${brief ? "" : `<td>${esc(o.ns)}</td><td>${esc(o.appName || "")}</td>`}<td class="n">${num(Number(o.microsecs_running) / 1e6, 1)} s</td><td class="n">${btn("stop", "Stop", "small", o.opid)}</td></tr>` }), "No operation has been running for longer than a second.");
const opText = o => { const { lsid, $db, $clusterTime, cursor, ...c } = o.command || {}, [name, , ...rest] = Object.entries(c).flatMap(([k, v], i) => i ? [[k, v]] : [k, v]); return `${name || o.op} ${rest.length ? show(Object.fromEntries(rest)) : ""}` };
const tiles = () => {
  const p = D.live.at(-1)?.v, n = D.now;
  if (!n) return "";
  const each1 = (time, runs) => { const ms = p && each(time, runs); return ms ? `${num(ms, 2)} ms each` : "None right now" };
  return tile("Reads per second", p ? per(reads(p)) : "–", p ? each1(p[7], p[8]) : "", spark(reads)) + tile("Writes per second", p ? per(writes(p)) : "–", p ? each1(p[9], p[10]) : "", spark(writes, 1))
    + tile("Processor", p ? percent(processor(p)) : "–", `of ${many(n.cores, "core")}`, spark(processor, 2)) + tile("Memory", size(n.all[MEMORY] * 1024), `and ${size(Number(n.file) * 1024)} of file cache`, spark(v => v[MEMORY], 4))
    + tile("Connections", num(n.all[CONNS]), `of ${num(n.most)} allowed`, spark(v => v[CONNS], 3));
};
const up = () => state("ok", `Running for ${span(Number(D.now.up) / 1000)}`);
const hot = () => D.hot ? table(["Collection", "Share of time", ">Reads/s", ">Writes/s"], D.hot.map(h => `<tr><td>${btn("open", esc(h.name), "link", h.name)}</td><td><div class="share"><span>${num(h.share, 1)}%</span><span>${bar(h.share)}</span></div></td><td class="n">${per(h.r)}</td><td class="n">${per(h.w)}</td></tr>`), "Nothing was read or written in the last seconds.") : '<p class="help">Measuring for a few seconds.</p>';
const charts = () => `<div class="two">${plot("ops")}${plot("time")}${plot("net")}${plot("docs")}</div>`;
/** What this server is and how it is set up, in short. */
const deployed = () => facts([["Version", esc(ME.version)], ["Kind", ME.set ? `${D.hello?.isWritablePrimary ? "Primary" : "Member"} of ${esc(ME.set)}` : "Single server"], ["Sign-in", ME.auth ? state("ok", "Required") : state("warn", "Off")], ["Encryption", ME.tls ? state("ok", "On") : '<span class="help">Off</span>'],
  D.maySave && ["Backup", !D.saved ? state("info", "Off") : late() || D.saved.state === "failing" ? state("bad", "Behind") : D.saved.state === "waiting" ? state("info", "Waiting") : state("ok", "Up to date")], D.disk && ["Free disk", `${size(D.disk.fsTotalSize - D.disk.fsUsedSize)} of ${size(D.disk.fsTotalSize)}`], D.used != null && ["Data on the disk", size(D.used)]]);
const role = () => ME.set ? D.hello?.isWritablePrimary ? ` · primary of ${esc(ME.set)}` : ` · member of ${esc(ME.set)}` : "";
const asksAlert = () => D.waits4me?.length ? alert(`<b>${D.waits4me.length === 1 ? "An agent waits" : `${num(D.waits4me.length)} changes wait`} for your approval.</b> Nothing happens until you decide. <a href="#agents">Review</a>`, "warn") : "";
// what the server says of --backupTo
const loadSaved = async () => { D.saved = (await look("admin", { serverStatus: 1, none: true, kalkidb: 1 })).kalkidb?.backup };
const late = () => D.saved && (D.saved.state === "failing" || D.saved.state === "ok" && !D.saved.message && Number(D.saved.secondsBehind) > 300);
const savedAlert = () => late() ? alert(`<b>The backup doesn't get what is new.</b> ${esc(D.saved.message || "")} ${D.saved.savedUpTo ? `It holds everything up to ${since(D.saved.savedUpTo)}.` : "It holds nothing yet."}`) : "";
const savedFact = () => { const b = D.saved; return !b ? state("warn", "Off: start with --backupTo to save every change on another disk") : `${b.state === "failing" ? state("bad", esc(b.message)) : b.state === "waiting" ? state("info", esc(b.message)) : state("ok", `Everything up to ${since(b.savedUpTo)}`)}<br><span class="help">In ${esc(b.to)}${b.encrypted ? ", encrypted" : ""}. ${b.fullBackupSince ? "A full backup is being made." : b.lastFullBackup ? `Last full backup ${since(b.lastFullBackup)}.` : "No full backup yet."}</span>` };
const V = {
  overview: {
    load: async () => { const past = pollPast(); await Promise.all([look("admin", { hello: 1 }).then(r => D.hello = r), past, pollNow(past), pollOps(), pollTop(), may(loadSlow()), may(loadSaved().then(() => true)).then(r => D.maySave = r), pollWaiting(), loadStoredLine(), loadSizes()]) },
    html: () => head("Overview", `${esc(address())}${role()}${D.now ? ` · <span id="up">${up()}</span>` : ""}`, ranges())
      + (missing().length ? alert(`<b>${many(missing().length, "slow query")} would be faster with an index.</b> The slowest took ${num(Math.max(...missing().map(s => s.max)))} ms. <a href="#slow-queries">Show slow queries</a>`, "warn") : "")
      + `<div id="saved">${savedAlert()}</div><div id="storedalert">${storedAlert()}</div><div id="asks">${asksAlert()}</div><div class="tiles five" id="tiles">${tiles()}</div>${charts()}<div class="most"><section><div class="head"><h2>Busiest collections</h2><a class="more" href="#databases">All databases</a></div><div id="hot">${hot()}</div></section><section><div class="head"><h2>This server</h2><a class="more" href="#server">Settings and log</a></div>${deployed()}<div id="stored">${storedShort()}</div></section></div><section><h2>Running now</h2><div id="ops">${opsTable(true)}</div></section>`,
    tick: n => { const p = S.paused ? [] : [pollNow()]; if (n % 2 === 0) p.push(pollOps()); if (n % 5 === 2) p.push(pollTop()); if (n % 5 === 4 && ME.auth) p.push(pollWaiting()); if (n % 30 === 9) p.push(may(loadSaved()), loadStoredLine()); return [...p, ...pastDue(n)] },
    show: () => { put("up", up()); put("saved", savedAlert()); put("storedalert", storedAlert()); put("stored", storedShort()); put("asks", asksAlert()); put("nwaits", waitCount()); put("tiles", tiles()); put("hot", hot()); put("ops", opsTable(true)); drawCharts() },
  },
  metrics: METRICS_PAGE, databases: DATABASES_PAGE, buckets: BUCKETS_PAGE,
  collections: { load: async () => { await loadDbs(); await loadColl() }, html: collections },
  files: { load: loadFiles, html: filesPage },
  "slow-queries": {
    load: loadSlow,
    html: () => head("Slow queries", `Operations that took ${num(D.limit || 100)} ms or longer, alike ones together. The server keeps the last 200 in memory.`, btn("reload", "Refresh") + btn("threshold", "Change limit"))
      + (D.slow.length ? `<div class="tiles">${tile("Kinds of slow queries", num(D.slow.length), `${many(D.each.length, "operation")} in all`)}${tile("Slowest", took(1000 * Math.max(...D.slow.map(s => s.max))), "of those kept")}${tile("Would be faster with an index", num(missing().length), missing().length ? "marked below" : "nothing to do")}${tile("Waited for others", took(D.slow.reduce((n, s) => n + s.wait, 0)), "in all")}</div>${plot("slow")}` : "")
      + table(["Query", "Collection", ">Runs", ">Average", ">Slowest", ">Waited", ">Read per result", "Suggestion"], D.slow.map((s, i) => `<tr data-act="slow" data-arg="${i}" tabindex="0"><td class="mono cut" title="${esc(s.what)} ${esc(s.text)}">${esc(s.what)} ${esc(s.text)}</td><td>${esc(s.ns)}</td><td class="n">${num(s.runs)}</td><td class="n">${num(s.sum / s.runs)} ms</td><td class="n">${num(s.max)} ms</td><td class="n">${s.wait >= 1000 ? `${num(s.wait / 1000 / s.runs)} ms` : ""}</td><td class="n">${s.read ? num(s.read / Math.max(1, s.back)) : ""}</td><td>${!s.key ? '<span class="help">None</span>' : s.made ? state("ok", "Index is there") : building(s.ns, s.key) ? state("info", "Index building") : state("warn", "Add an index")}</td></tr>`), `Nothing has taken ${num(D.limit || 100)} ms since the server started.`) + waitTables(),
  },
  ...ACCESS_PAGES,
};
const address = () => D.hello?.me || `${location.hostname}:${ME.port}`;
const uri = password => { const more = [ME.auth && ME.db && `authSource=${encodeURIComponent(ME.db)}`, ME.set && `replicaSet=${encodeURIComponent(ME.set)}`, ME.tls && "tls=true"].filter(Boolean).join("&"); return `mongodb://${ME.auth ? encodeURIComponent(ME.user) + (password ? ":" + password : "") + "@" : ""}${location.hostname}:${ME.port}/${more ? "?" + more : ""}` };
const LEVELS = { I: '<span class="help">Info</span>', W: state("warn", "Warning"), E: state("bad", "Error") };
const logRows = () => `<div class="log">${table(["When", "Level", "Message"], D.log.filter(l => l.msg.toLowerCase().includes(S.log.toLowerCase())).slice(0, 300).map(l => `<tr><td class="nowrap">${since(new Date(l.t.$date))}</td><td>${LEVELS[l.s] || esc(l.s)}</td><td>${esc(l.msg)}</td></tr>`), "No line has that text.")}</div>`;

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

// ---- what agents change ----
const WRITE = { insert: "Add documents", update: "Change documents", delete: "Delete documents", "create collection": "Create collection", "create index": "Create index", "drop collection": "Drop collection", "drop index": "Drop index",
  made: "Agent created", changed: "Settings changed", "new key": "New key", stopped: "Agent stopped", started: "Agent started", deleted: "Agent deleted" };
const WSTATE = { waiting: ["info", "Waiting"], running: ["info", "Running"], done: ["ok", "Done"], failed: ["bad", "Failed"], refused: ["warn", "Refused"], expired: ["warn", "Nobody decided"], interrupted: ["bad", "Interrupted"] };
const wstate = w => state(...(WSTATE[w.state] || ["bad", esc(w.state)]));
/** Characters that nobody can see, or that turn the text around, are shown as their numbers: what is approved has to be what it looks like. */
const plain = s => s.replace(/[\u00ad\u034f\u061c\u115f\u1160\u17b4\u17b5\u180b-\u180f\u200b-\u200f\u2028-\u202e\u2060-\u206f\u3164\ufe00-\ufe0f\ufeff\uffa0\ufff0-\ufffb]|[\u{e0000}-\u{e0fff}]/gu, c => `\\u{${c.codePointAt(0).toString(16)}}`);
/** JSON with line breaks. It works on the text, so that no number or repeated field gets lost. */
function pretty(json) {
  let o = "", deep = 0;
  const line = () => "\n" + "  ".repeat(deep);
  for (const [t] of json.matchAll(/"(?:[^"\\]|\\.)*"|[{}[\],:]|[^\s"{}[\],:]+/g)) o += t === "{" || t === "[" ? (deep++, t + line()) : t === "}" || t === "]" ? (deep--, line() + t) : t === "," ? t + line() : t === ":" ? ": " : t;
  return plain(o.replace(/([{[])\s+([}\]])/g, "$1$2"));
}
/** The fields of an object in JSON, each with its text. Null: it is something else, or one is there twice. */
function parts(json) {
  if (json?.[0] !== "{") return null;
  const all = new Map();
  let deep = 0, key = null, text = "";
  for (const [t] of json.matchAll(/"(?:[^"\\]|\\.)*"|[{}[\],:]|[^\s"{}[\],:]+/g)) {
    if (deep === 1 && t === ":" && key === null) { key = text; text = ""; continue }
    if (deep === 1 && (t === "," || t === "}")) { if (key !== null) { if (all.has(key)) return null; all.set(key, text) } key = null; text = ""; if (t === "}") deep--; continue }
    if (t === "}" || t === "]") deep--;
    if (deep++ || t !== "{") text += t;
    if (t !== "{" && t !== "[") deep--;
  }
  return all;
}
/** What differs between two objects: the path, and its text before and after. */
function differ(a, b, at = "") {
  const x = parts(a), y = parts(b);
  if (!x || !y || at && Object.keys(JSON.parse(a)).concat(Object.keys(JSON.parse(b))).some(k => k[0] === "$")) return [[at, a, b]];
  return [...new Set([...x.keys(), ...y.keys()])].filter(k => x.get(k) !== y.get(k)).flatMap(k => { const p = (at && at + ".") + JSON.parse(k); return x.has(k) && y.has(k) ? differ(x.get(k), y.get(k), p) : [[p, x.get(k), y.get(k)]] });
}
const lineOf = (k, sign, t) => `<div class="${k}"><b>${sign}</b><code>${esc(pretty(t))}</code></div>`;
/** One changed document: all of it if it came or went, or else the fields that differ. */
const change = c => {
  const [a, b] = [c.before, c.after], id = parts(b || a)?.get('"_id"') || "";
  const rows = a && b ? differ(a, b).map(([p, x, y]) => `<div class="path">${esc(plain(p))}</div>${x == null ? "" : lineOf("was", "−", x)}${y == null ? "" : lineOf("is", "+", y)}`).join("") : a ? lineOf("was", "−", a) : b ? lineOf("is", "+", b) : "";
  return `<div class="diff"><div class="row"><b>_id</b> <code>${esc(plain(id))}</code></div>${rows}</div>`;
};
const day = d => d.toLocaleDateString("en-GB", { day: "numeric", month: "short", year: "numeric" });
// ---- drawing ----
const NAV = { overview: "Overview", metrics: "Metrics", databases: "Databases", collections: "Collections", "slow-queries": "Slow queries", connections: "Connections", buckets: "Buckets", files: "Files", users: "Users", "api-keys": "API keys", agents: "Agents", replication: "Replication", server: "Server" };
const GROUPS = { Monitor: ["overview", "metrics"], Database: ["databases", "collections", "slow-queries", "connections"], Storage: ["buckets"], Access: ["users", "api-keys", "agents"], System: ["replication", "server"] };
const waitCount = () => D.waits4me?.length ? num(D.waits4me.length) : "";
const inside = () => ME.auth === false || !!ME.user;
const where = () => V[location.hash.slice(1)] ? location.hash.slice(1) : "overview";
let turn = 0;
function draw(keep = true) {
  const app = $("#app"), y = scrollY, w = where();
  closeSide();
  if (!inside()) { document.title = "Sign in · KalkiDB"; app.innerHTML = ME.auth ? door() : `<main>${alert(esc(ME.failed || "Loading."), ME.failed ? "bad" : "info")}</main>`; return }
  document.title = `${NAV[w]} · KalkiDB`;
  const body = D.fail ? head(NAV[w]) + alert(explained(D.fail)) + (D.fail.code === "gone" ? `<div>${btn("reload", "Try again")}</div>` : "") : D.shown === w ? V[w].html() : head(NAV[w], "Loading.") + '<div class="soon" aria-hidden="true"><i></i><i></i><i></i></div>';
  const page = w === "files" ? "buckets" : w, link = k => `<a href="#${k}" ${k === page ? 'aria-current="page"' : ""}>${sign(k)}<span>${NAV[k]}</span>${k === "slow-queries" && missing().length ? `<b>${missing().length}</b>` : ""}${k === "agents" ? `<b id="nwaits">${waitCount()}</b>` : ""}</a>`;
  const place = w === "collections" && S.coll && D.shown === w ? [S.db, S.coll] : w === "files" && F.bucket && D.shown === w ? [F.bucket] : [], crumbs = [Object.keys(GROUPS).find(g => GROUPS[g].includes(page)), w === page ? NAV[w] : `<a href="#${page}">${NAV[page]}</a>`, ...place.map(p => esc(plain(p)))];
  app.innerHTML = `<div class="shell"><header class="nav" id="nav"><div><a class="brand" href="#overview"><img src="icon.svg" alt=""><span><b>KalkiDB</b><span>${esc(address())}</span></span></a><nav class="links" aria-label="Main">${Object.entries(GROUPS).map(([g, all]) => `<div><h2>${g}</h2>${all.map(link).join("")}</div>`).join("")}</nav><div class="who">${ME.auth ? `<i aria-hidden="true">${esc((ME.user[0] || "?").toUpperCase())}</i><span>Signed in as <b>${esc(ME.user)}</b></span>${btn("signout", "Sign out", "link")}` : "<span>No sign-in required</span>"}</div></div></header>
<div class="page"><div class="top"><button type="button" id="menu" class="only" data-act="menu" aria-expanded="false" aria-controls="nav" aria-label="Menu">${sign("menu")}</button><div class="crumbs">${crumbs.map((c, i) => i === crumbs.length - 1 ? `<b>${c}</b>` : `<span>${c}</span>${sign("next")}`).join("")}</div><button type="button" class="seek" data-act="search" aria-label="Search">${sign("search")}<span>Search</span><kbd>${/Mac|iP/.test(navigator.platform) ? "Cmd" : "Ctrl"} K</kbd></button><button type="button" class="only" data-act="theme" aria-label="Change between light and dark">${sign(themeNow() === "dark" ? "sun" : "moon")}</button>${btn("connect", "Connect")}</div><main>${body}</main></div></div>`;
  finish(app);
  scrollTo(0, keep ? y : 0);
}
/** Gets what the screen needs, then draws it, unless the person has gone on meanwhile. */
async function load(keep = true, what = V[where()].load) {
  const mine = ++turn, w = where();
  if (!inside()) return draw();
  try { await what(); if (mine !== turn) return; D.fail = null } catch (e) { if (mine !== turn || !inside()) return; if (!(e instanceof Refused)) console.error(e); if (e.code === 13 && !location.hash) return void (location.hash = "collections"); D.fail = e }
  D.shown = w;
  draw(keep);
}
const go = () => { D.fail = null; D.shown = null; draw(false); return load(false) };
const again = () => load(true, V[where()].load), part = () => load(true, loadColl);

// ---- dialogs, the side panel, messages ----
const dlg = $("#dlg"), side = $("#side");
let back = null, timer = 0;
dlg.addEventListener("close", () => { if (!dlg.open) { dlg.innerHTML = ""; dlg.className = "" } }); // it may hold a password
const say = t => { const e = $("#toast"); e.textContent = t; e.classList.add("on"); clearTimeout(timer); timer = setTimeout(() => e.classList.remove("on"), 5000) };
function ask(title, body, yes, done, cls = "main") {
  dlg.className = "";
  dlg.innerHTML = `<form method="dialog"><h2>${title}</h2>${body}<p class="err" role="alert" hidden></p><div class="end">${btn("cancel", "Cancel")}<button class="${cls}">${yes}</button></div></form>`;
  dlg.done = done; dlg.showModal(); $("input,textarea,select", dlg)?.focus();
}
const sure = (title, text, name, yes, done) => ask(title, `<p>${text}</p><label>Type <b>${esc(name)}</b> to confirm<input name="name" autocomplete="off"></label>`, yes, f => { if (f.get("name") !== name) throw Error(`That is not ${name}.`); return done() }, "danger");
function openSide(title, body, from) { back = document.activeElement; $(".on[data-act]")?.classList.remove("on"); from?.classList.add("on"); side.innerHTML = `<div class="head"><h2>${title}</h2>${btn("close", "Close", "small")}</div>${body}`; side.hidden = false; side.scrollTop = 0; $("button", side).focus() }
function closeSide() { if (!side.hidden) { side.hidden = true; $(".on[data-act]")?.classList.remove("on"); if (back?.isConnected) back.focus() } }
/** Waits for something a form started, and says below its fields what went wrong. */
async function submit(form, work) {
  const button = $("button:not([type=button])", form), err = $(".err", form);
  button.disabled = true; err.hidden = true;
  try { await work(); return true } catch (e) { err.textContent = e.message; err.hidden = false } finally { button.disabled = false }
}
const nameOf = k => (k instanceof Map ? [...k] : Object.entries(k)).map(([f, v]) => `${f}_${v?.valueOf()}`).join("_");
/** Starts building an index. That can take minutes, so nobody waits for it. */
function addIndex(place, key, more = {}) {
  const [db, coll] = refs(place), name = nameOf(key), id = `${place} ${name}`;
  D.building.add(id);
  say(`Building index ${name}.`);
  cmd(db, { createIndexes: coll, indexes: [{ key, name, ...more }] }).then(() => say(`Index ${name} is ready.`), e => ask("The index was not created", `<p>${esc(e.message)}</p>`, "Close", () => {})).finally(() => { D.building.delete(id); if (!dlg.open && side.hidden && ["collections", "slow-queries"].includes(where())) again() });
}

// ---- what buttons do ----
const same = d => ({ _id: { $eq: d.get("_id") } });
/** Turns to another collection, of which nothing that was set or loaded for the one before it holds. */
const select = (db, coll) => {
  [S.db, S.coll] = [db, coll];
  Object.assign(S, { tab: "documents", filter: "", sort: "", from: [] });
  D.piped = D.stats = D.rows = null;
};
const ACT = {
  ...FILE_ACTS, ...STORAGE_ACTS, ...BUCKET_ACTS,
  ...PAGE_ACTS, ...ACCESS_ACTS,
  menu: (_, b) => b.setAttribute("aria-expanded", $(".shell").classList.toggle("open")),
  signout: async () => { await api("signout"); const t = localStorage.getItem("theme"); localStorage.clear(); if (t) localStorage.setItem("theme", t); location.reload() },
  reload: () => again(),
  range: a => { S.range = a; S.paused = false; draw(); if (a !== "live") load(true, pollPast) },
  pause: () => { S.paused = !S.paused; draw() },
  db: async a => { if (!D.open.delete(a)) { D.open.add(a); if (!D.colls[a]) await loadColls(a) } draw() },
  open: a => { dlg.close(); select(...refs(a)); D.open.add(S.db); if (where() === "collections") part(); else location.hash = "collections" },
  tab: async a => { S.tab = a; await part(); $("[role=tab][aria-selected=true]")?.focus() },
  page: a => { if (+a < 0) S.from.pop(); else if (D.next) S.from.push(D.next); else return; D.next = 0; part() }, // a second click before the answer does nothing
  clear: () => { S.filter = S.sort = ""; S.from = []; part() },
  copy: a => navigator.clipboard?.writeText(a).then(() => say("Copied."), () => say("Your browser didn't allow copying. Select the text instead.")) ?? say("Browsers only copy over an encrypted connection. Select the text instead."),
  cancel: () => dlg.close(),
  close: closeSide,
  stop: a => {
    const o = D.ops.find(o => o.opid == a);
    if (o) ask("Stop this operation?", `<pre>${esc(opText(o).slice(0, 2000))}</pre><p>${esc(o.appName || "The program")} gets an error for it. Nothing it has already written is undone.</p>`, "Stop operation", async () => { await cmd("admin", { killOp: 1, op: o.opid }); await pollOps(); draw(); say("Operation stopped.") });
  },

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
  newcoll: () => ask("New collection", `<label>Database<input name="db" list="dbs" value="${esc(S.db)}" autocomplete="off" required><datalist id="dbs">${D.dbs.map(d => `<option>${esc(d)}</option>`).join("")}</datalist></label><label>Collection<input name="coll" autocomplete="off" required></label><p class="help">A new database appears with its first collection.</p>`, "Create collection", async f => {
    const db = f.get("db").trim(), coll = f.get("coll").trim();
    if (!db || /[\s./\\$"]/.test(db)) throw Error('A database name can\'t be empty or have spaces or . / \\ $ " in it.');
    if (!coll || /[$\0]/.test(coll) || coll.startsWith("system.")) throw Error("A collection name can't be empty, have $ in it or start with system.");
    await cmd(db, { create: coll }); select(db, coll); await again(); say("Collection created.");
  }),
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

  slow: (a, tr) => {
    const s = D.slow[a], d = s.first, plan = d.planSummary || "";
    const how = [/^COLLSCAN/.test(plan) ? "Reads the whole collection" : /^IXSCAN/.test(plan) ? `Uses the index ${plan.slice(7)}` : plan, d.hasSortStage && "sorts in memory"].filter(Boolean).join(", ");
    openSide("Slow query", `<pre>${esc(show(d.command || {}, true))}</pre>${facts([["Collection", esc(s.ns)], ["Program", esc([d.appName, d.user, d.client].filter(Boolean).join(", "))], ["Runs", `${num(s.runs)}, the last ${since(d.ts)}`], ["Time", `${num(s.sum / s.runs)} ms on average, ${num(s.max)} ms at most`], ...Object.entries(s.why).map(([k, y]) => ["Waited for", `${esc(WAITS[k] || k)}: ${took(y.sum / s.runs)} on average${esc(blamed(y.by))}`]), how && ["How it ran", esc(how)], s.read && ["Documents", `${num(s.read / s.runs)} read, ${num(s.back / s.runs)} found, on average`], d.errMsg && ["Error", esc(d.errMsg)]])}
${!s.key ? /^COLLSCAN/.test(plan) ? '<p class="help">There is no index that would surely make this faster.</p>' : "" : s.made ? state("ok", "An index for this is there now.") : building(s.ns, s.key) ? state("info", "The index is being built") : `<section><h3>This index would help</h3><pre>${esc(show(s.key))}</pre><p class="help">Then it finds its documents directly instead of reading all of ${esc(s.ns)}. The index costs memory and a little time on every write.</p><div>${btn("suggest", "Create index", "main", a)}</div></section>`}`, tr);
  },
  suggest: a => { const s = D.slow[a]; addIndex(s.ns, s.key); draw() },
  logs: () => {
    const now = Date.now(), at = ms => { const d = new Date(ms); return new Date(ms - d.getTimezoneOffset() * 60000).toISOString().slice(0, 16) };
    ask("Download the log of a time frame", `<p>Errors, crashes and slow queries, in one file to send to whoever helps you.</p><div class="fields"><label>From<input type="datetime-local" name="from" value="${at(now - 3600000)}" required></label><label>To<input type="datetime-local" name="to" value="${at(now + 60000)}" required></label></div><p class="help">In this computer's time. The file has names of collections, fields, users and programs, and addresses of clients, but no values of documents or queries.</p>`, "Download", async f => {
      const from = new Date(f.get("from")), r = await fetch("/api/logs", { method: "POST", headers: { "Content-Type": "application/bson" }, body: encode({ from, to: new Date(f.get("to")) }) });
      if (!r.ok) throw Error(await r.text());
      const a = document.createElement("a");
      a.href = URL.createObjectURL(await r.blob()); a.download = `kalkidb-logs-${from.toISOString().slice(0, 19).replaceAll(":", "-")}Z.log`; a.click();
      setTimeout(() => URL.revokeObjectURL(a.href), 60000);
    });
  },
  threshold: () => ask("Which operations are slow?", `<label>Slower than, in ms<input name="ms" inputmode="numeric" value="${D.limit}" autocomplete="off"></label><p class="help">Holds until the server restarts. A lower limit fills the list faster.</p>`, "Save", async f => { if (!/^\d{1,7}$/.test(f.get("ms"))) throw Error("Give a whole number of milliseconds."); await own("limit", { ms: +f.get("ms") }); await again(); say("Limit saved.") }),

};
const newId = () => { const b = crypto.getRandomValues(new Uint8Array(12)); new DataView(b.buffer).setUint32(0, Date.now() / 1000); return new Id(hex(b)) };
const FORMS = {
  ...FILE_FORMS, ...STORAGE_FORMS, ...BUCKET_FORMS, ...ACCESS_FORMS,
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
};
const act = async (name, arg, b) => { try { await ACT[name](arg, b) } catch (e) { say(e.message); if (!(e instanceof Refused)) console.error(e) } };

document.addEventListener("click", e => { const b = e.target.closest("[data-act]"); if (b && !b.disabled) act(b.dataset.act, b.dataset.arg, b) });
document.addEventListener("keydown", e => { if (e.key.toLowerCase() === "k" && (e.metaKey || e.ctrlKey)) { e.preventDefault(); openSearch(); return } if (e.target.id === "q") return searchKey(e); if (e.key === "Escape" && !dlg.open) closeSide(); if ((e.key === "Enter" || e.key === " ") && e.target.matches("tr[data-act],pre[data-act]")) { e.preventDefault(); e.target.click() } });
document.addEventListener("submit", async e => {
  e.preventDefault();
  const form = e.target, f = new FormData(form);
  if (form.closest("dialog")) { const done = dlg.done; if (await submit(form, () => done(f)) && form.isConnected) dlg.close() }
  else if ($(".err", form)) submit(form, () => FORMS[form.dataset.form](f));
  else FORMS[form.dataset.form](f);
});
document.addEventListener("change", e => { if (e.target.matches("[data-pick]")) act("open", e.target.value); if (e.target.matches("[data-change]")) act(e.target.dataset.change, e.target.value); if (e.target.matches("[data-write]")) $(".acts", e.target.closest(".place")).hidden = e.target.value !== "own" });
document.addEventListener("input", e => { if (e.target.id === "q") $("#hits").innerHTML = found(e.target.value); if (e.target.id === "treeq") sift(e.target); if (e.target.id === "logq") { S.log = e.target.value; put("log", logRows()) } });
for (const t of ["pointermove", "pointerdown"]) document.addEventListener(t, e => point(e.target, e.clientX, e.clientY));
document.addEventListener("click", e => { if (e.target.matches(".shell.open")) ACT.menu(0, $("#menu")); if (e.target === dlg && dlg.className) dlg.close() });
addEventListener("hashchange", go);
let wide = innerWidth;
addEventListener("resize", () => { if (wide !== innerWidth) { wide = innerWidth; $$(".chart").forEach(chart) } });

// once a second, not before the last answers are here, and not at all in a hidden tab
let n = 0, busy = false;
setInterval(async () => {
  const v = V[where()];
  if (document.hidden || busy || !v.tick || D.shown !== where() || D.fail && D.fail.code !== "gone") return;
  busy = true;
  try { await Promise.all(v.tick(++n)); if (D.fail) { D.fail = null; draw() } else if (v === V[where()]) v.show() }
  catch (e) { if (e.code === "gone" && !D.fail) { D.fail = e; draw() } }
  busy = false;
}, 1000);
api("state").then(r => { ME = r; go() }, e => { ME = { failed: e.message }; draw() });
