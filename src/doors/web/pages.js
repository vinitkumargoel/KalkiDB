"use strict";
// Pages and pieces that show the server as a whole: Metrics, Databases, Buckets, the fields of a collection, the search over everything,
// and how a program connects. Loaded before app.js, which has the pieces that all pages are made of; nothing here runs before that has.

// ---- icons ----
const SIGNS = {
  overview: '<rect x="3" y="3" width="7.5" height="9" rx="1.5"/><rect x="13.5" y="3" width="7.5" height="5" rx="1.5"/><rect x="13.5" y="12" width="7.5" height="9" rx="1.5"/><rect x="3" y="16" width="7.5" height="5" rx="1.5"/>',
  metrics: '<path d="M3 3v16a2 2 0 0 0 2 2h16"/><path d="M7 15l4-5 3.5 3L20 7"/>',
  databases: '<ellipse cx="12" cy="5.5" rx="8" ry="2.8"/><path d="M4 5.5v13c0 1.5 3.6 2.8 8 2.8s8-1.3 8-2.8v-13"/><path d="M4 12c0 1.5 3.6 2.8 8 2.8s8-1.3 8-2.8"/>',
  collections: '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M3 9.5h18M9 9.5V20"/>',
  buckets: '<path d="M4 7l1.8 12.2a2 2 0 0 0 2 1.8h8.4a2 2 0 0 0 2-1.8L20 7"/><ellipse cx="12" cy="6" rx="8" ry="3"/>',
  files: '<path d="M3 7a2 2 0 0 1 2-2h4l2.5 3H19a2 2 0 0 1 2 2v7a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>',
  "slow-queries": '<circle cx="12" cy="13" r="8"/><path d="M12 9v4l2.5 2M9.5 2h5"/>',
  connections: '<path d="M9 7V3M15 7V3M6.5 7h11v4a5.5 5.5 0 0 1-11 0zM12 16.5V21"/>',
  users: '<circle cx="9" cy="8" r="3.5"/><path d="M2.5 20c0-3.6 2.9-6 6.5-6s6.5 2.4 6.5 6M16 4.8a3.5 3.5 0 0 1 0 6.4M18.5 14.5c1.9.9 3 2.9 3 5.5"/>',
  agents: '<rect x="4" y="8" width="16" height="12" rx="2.5"/><path d="M12 8V4M9 13v2M15 13v2M2 13v3M22 13v3"/>',
  "api-keys": '<circle cx="8" cy="15.5" r="4.5"/><path d="M11.2 12.3L20 3.5M16.5 7l3 3"/>',
  replication: '<rect x="8.5" y="3" width="7" height="5.5" rx="1.5"/><rect x="2.5" y="15.5" width="7" height="5.5" rx="1.5"/><rect x="14.5" y="15.5" width="7" height="5.5" rx="1.5"/><path d="M12 8.5V12M6 15.5V12h12v3.5"/>',
  server: '<rect x="3" y="4" width="18" height="7" rx="2"/><rect x="3" y="13" width="18" height="7" rx="2"/><path d="M7 7.5v.01M7 16.5v.01M11 7.5h6M11 16.5h6"/>',
  search: '<circle cx="11" cy="11" r="7"/><path d="M20.5 20.5L16 16"/>', sun: '<circle cx="12" cy="12" r="4"/><path d="M12 2.5v2M12 19.5v2M2.5 12h2M19.5 12h2M5.3 5.3l1.4 1.4M17.3 17.3l1.4 1.4M18.7 5.3l-1.4 1.4M6.7 17.3l-1.4 1.4"/>',
  moon: '<path d="M20 14.5A8.5 8.5 0 0 1 9.5 4a8.5 8.5 0 1 0 10.5 10.5z"/>', menu: '<path d="M4 6.5h16M4 12h16M4 17.5h16"/>', file: '<path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8zM14 3v5h5"/>',
  image: '<rect x="3" y="4" width="18" height="16" rx="2"/><circle cx="8.5" cy="9.5" r="1.5"/><path d="M21 16l-5-5L6 20"/>', out: '<path d="M15 4h3a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2h-3M10 16l-4-4 4-4M6 12h9"/>', next: '<path d="M9 6l6 6-6 6"/>', close: '<path d="M6 6l12 12M18 6L6 18"/>',
};
const sign = k => `<svg class="s" viewBox="0 0 24 24" aria-hidden="true">${SIGNS[k] || SIGNS.file}</svg>`;
/** A tile with one number. `line`: a small chart of it. */
const tile = (name, value, help = "", line = "") => `<div class="tile"><span>${name}</span><b>${value}</b><span>${help}</span>${line}</div>`;
const meter = share => `<span class="meter ${share >= 95 ? "full" : share >= 85 ? "much" : ""}">${bar(share)}</span>`;

// ---- the choice of a time range, for all pages with charts of the server ----
const ranges = () => `<div class="seg" role="group" aria-label="Time range">${Object.entries(RANGES).map(([k, r]) => `<button type="button" data-act="range" data-arg="${k}" aria-pressed="${S.range === k}">${r[0]}</button>`).join("")}</div>${S.range === "live" ? btn("pause", S.paused ? "Resume" : "Pause") : ""}`;
/** When the past of the chosen range has a new point. */
const pastDue = n => S.range !== "live" && n % RANGES[S.range][2] === 0 ? [pollPast()] : [];
const drawCharts = () => { if (!S.paused || S.range !== "live") $$(".chart").forEach(chart) };

// ---- metrics ----
const METRICS = [["Operations", ["ops", "kinds", "docs", "commands"]], ["Speed", ["time", "seen"]], ["Network", ["net", "conns"]], ["Machine", ["cpu", "memory"]]];
/** How much room everything takes. */
async function loadSizes() {
  const all = await may(look("admin", { listDatabases: 1 })), name = all?.databases.reduce((a, b) => Number(b.sizeOnDisk) > Number(a.sizeOnDisk) ? b : a, { sizeOnDisk: 0 }).name; // (one that has nothing yet doesn't know the disk)
  D.sizes = all?.databases || null; D.used = all?.totalSize;
  const disk = name ? await may(look(name, { dbStats: 1 })) : null;
  D.disk = Number(disk?.fsTotalSize) ? disk : null;
}
const diskFacts = () => { const d = D.disk, full = d && 100 * Number(d.fsUsedSize) / Number(d.fsTotalSize); return !d ? '<p class="help">Not known: there is no data yet, or your user may not see it.</p>' : `<div class="amount"><b>${size(d.fsTotalSize - d.fsUsedSize)}</b><span class="help">free of ${size(d.fsTotalSize)}</span></div>${meter(full)}<p class="help">${num(full)}% of the disk is in use, ${D.used == null ? "" : `${size(D.used)} of it by the database`}.</p>` };
function sizeBars() {
  const all = [...D.sizes || []].sort((a, b) => Number(b.sizeOnDisk) - Number(a.sizeOnDisk)), most = Math.max(1, ...all.map(d => Number(d.sizeOnDisk)));
  return all.length ? `<div class="bars">${all.slice(0, 8).map(d => `<div><span class="cut" title="${esc(d.name)}">${esc(d.name)}</span><span>${bar(100 * Number(d.sizeOnDisk) / most)}</span><span class="n">${size(d.sizeOnDisk)}</span></div>`).join("")}</div>${all.length > 8 ? `<p class="help">And ${num(all.length - 8)} smaller ones.</p>` : ""}` : '<p class="help">There is nothing to show yet.</p>';
}
const METRICS_PAGE = {
  load: async () => { const past = pollPast(); await Promise.all([past, pollNow(past), loadSizes()]) },
  html: () => head("Metrics", "What the server does, and what it takes. It keeps a day of this in memory.", ranges() + btn("savemetrics", "Download CSV"))
    + METRICS.map(([t, all]) => `<h2 class="group">${t}</h2><div class="charts">${all.map(k => plot(k, undefined, true)).join("")}</div>`).join("")
    + `<h2 class="group">Storage</h2><div class="charts"><section><h2>Disk</h2>${diskFacts()}</section><section><h2>Size of the databases</h2>${sizeBars()}</section></div>`,
  tick: n => [...S.paused ? [] : [pollNow()], ...pastDue(n)],
  show: drawCharts,
};
/** What the charts show, as a file for a spreadsheet. */
function saveMetrics() {
  const all = Object.entries(CHARTS).filter(([, c]) => !c.data && !c.dots).flatMap(([k, c]) => c.lines.map((f, i) => [`${c.title}: ${c.names[i]}${k === "time" ? " (ms)" : c.bytes ? " (bytes)" : c.most ? " (%)" : ""}`, f]));
  const from = Date.now() - RANGES[S.range][1] * 1000, rows = seriesOf(CHARTS.ops, S.range).filter(p => p.t >= from).map(p => [new Date(p.t).toISOString(), ...all.map(([, f]) => { const v = f(p.v); return v === null ? "" : +v.toFixed(3) })]);
  saveAs(new Blob([[["Time", ...all.map(a => `"${a[0]}"`)], ...rows].map(r => r.join(",")).join("\n") + "\n"], { type: "text/csv" }), `kalkidb-metrics-${new Date().toISOString().slice(0, 16).replace(":", "-")}.csv`);
}
const saveAs = (blob, name) => { const a = document.createElement("a"); a.href = URL.createObjectURL(blob); a.download = name; a.click(); setTimeout(() => URL.revokeObjectURL(a.href), 60000) };

// ---- databases ----
/** At most as many as somebody reads. */
const MOST_DBS = 100, MOST_COLLS = 100;
async function loadDatabases() {
  const [all] = await Promise.all([may(look("admin", { listDatabases: 1, authorizedDatabases: true })), loadNames()]), names = D.dbs.slice(0, MOST_DBS), at = D.view;
  const stats = await Promise.all(names.map(n => may(look(n, { dbStats: 1 }))));
  D.all = names.map((name, i) => ({ name, disk: all?.databases.find(d => d.name === name)?.sizeOnDisk, ...stats[i] }));
  if (!names.includes(at)) D.view = names.find(n => !HIDDEN.has(n)) || "";
  await loadInside();
}
/** The collections of the database that is chosen, with their sizes. */
async function loadInside() {
  const db = D.view;
  D.inside = [];
  if (!db) return;
  await loadColls(db);
  const all = D.colls[db].slice(0, MOST_COLLS), stats = await Promise.all(all.map(c => c.type === "view" ? null : may(look(db, { collStats: c.name }))));
  if (db === D.view) D.inside = all.map((c, i) => ({ ...c, stats: stats[i] }));
}
const DATABASES_PAGE = {
  load: loadDatabases,
  html: () => {
    const all = D.all || [], sum = k => all.filter(d => !HIDDEN.has(d.name)).reduce((n, d) => n + Number(d[k] || 0), 0), own = all.filter(d => !HIDDEN.has(d.name)).length;
    return head("Databases", "Each holds collections of documents. Select one to see what is in it.", btn("reload", "Refresh") + btn("newcoll", "New collection", "main"))
      + `<div class="tiles">${tile("Databases", num(own), all.length > own ? `and ${num(all.length - own)} system databases` : "")}${tile("Collections", num(sum("collections")), sum("views") ? `and ${many(sum("views"), "view")}` : "")}${tile("Documents", num(sum("objects")), sum("objects") ? `${size(sum("dataSize") / sum("objects"))} each on average` : "")}${tile("Data", size(sum("dataSize")), `and ${size(sum("indexSize"))} of indexes`)}</div>`
      + table(["Database", ">Collections", ">Documents", ">Data", ">On the disk", ">Indexes"], all.map(d => `<tr data-act="viewdb" data-arg="${esc(d.name)}" tabindex="0" ${d.name === D.view ? 'class="now" aria-selected="true"' : ""}><td><span class="named">${sign("databases")}<b>${esc(d.name)}</b>${HIDDEN.has(d.name) ? '<span class="help">system</span>' : ""}</span></td><td class="n">${d.collections == null ? "" : num(d.collections)}</td><td class="n">${d.objects == null ? "" : num(d.objects)}</td><td class="n">${d.dataSize == null ? "" : size(d.dataSize)}</td><td class="n">${d.disk == null ? "" : size(d.disk)}</td><td class="n">${d.indexSize == null ? "" : size(d.indexSize)}</td></tr>`), "There are no databases yet. A new collection makes the first one.")
      + (D.view ? `<section><div class="head"><h2>Collections in ${esc(D.view)}</h2></div>${table(["Collection", "Kind", ">Documents", ">Average size", ">Data", ">Indexes", ">Size of indexes"], (D.inside || []).map(({ name, type, stats: s }) => `<tr data-act="open" data-arg="${esc(`${D.view}.${name}`)}" tabindex="0"><td><span class="named">${sign("collections")}<b>${esc(name)}</b></span></td><td>${type === "view" ? "View" : type === "timeseries" ? "Time series" : s?.capped ? "Capped" : "Plain"}</td><td class="n">${s ? num(s.count ?? 0) : ""}</td><td class="n">${s?.avgObjSize ? size(s.avgObjSize) : ""}</td><td class="n">${s ? size(s.size) : ""}</td><td class="n">${s ? num(s.nindexes) : ""}</td><td class="n">${s ? size(s.totalIndexSize) : ""}</td></tr>`), "It has no collection that your user may see.")}${(D.colls[D.view] || []).length > MOST_COLLS ? `<p class="help">These are the first ${MOST_COLLS} of ${num(D.colls[D.view].length)}. The page Collections has all of them.</p>` : ""}</section>` : "");
  },
};

// ---- buckets ----
const BUCKETS_PAGE = {
  load: async () => { await Promise.all([loadBuckets(), F.all === "keys" ? loadS3Keys() : F.all === "use" ? null : loadStorage()]) },
  html: () => head("Buckets", "Files, stored beside the database. Programs use them with S3's protocol.", F.all === "keys" ? ME.auth && F.keys ? btn("news3key", "New key", "main") : "" : F.all === "buckets" && F.writes && F.buckets?.length ? btn("newbucket", "New bucket", "main") : "")
    + tabsOf(BUCKETS_TABS, F.all) + { buckets: bucketList, overview: storagePage, keys: s3KeysPage, use: usePage }[F.all](),
  get tick() { return F.all === "overview" ? storageTick : undefined },
  show: storageShow,
};
function bucketList() {
  const stats = new Map((O.d?.buckets || []).map(b => [b.name, b]));
  return !F.buckets.length ? noBuckets() : table(["Bucket", "Created", ">Files", ">Size", "Limit"], F.buckets.map(b => { const s = stats.get(b.name), of = s && storeLimit(s); return `<tr data-act="storebucket" data-arg="${esc(b.name)}" tabindex="0"><td><span class="named">${sign("buckets")}<b>${esc(b.name)}</b></span></td><td class="nowrap">${b.at ? day(b.at) : ""}</td><td class="n">${!s ? "" : s.files == null ? '<span class="help">Counting</span>' : num(s.files)}</td><td class="n">${s?.bytes == null ? "" : size(s.bytes)}</td><td class="wide">${of == null ? '<span class="help">None</span>' : `<div class="share"><span>${num(of)}%</span>${meter(of)}</div>`}</td></tr>` }))
    + (O.d ? `<p class="help">${storedLine()}.</p>` : "");
}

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
/** A document as text, its names, words and numbers in colours. */
const paint = text => text.replace(/("(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*')(\s*:)?|([\w$]+)(\s*:)|(-?\b\d[\w.+-]*)|\b(true|false|null)\b|([^"'\w$-]+|[\w$]+|.)/gs, (_, s, sc, k, kc, n, w, rest) => s != null ? (sc ? `<span class="k">${esc(s)}</span>${sc}` : `<span class="t">${esc(s)}</span>`) : k != null ? `<span class="k">${esc(k)}</span>${kc}` : n != null ? `<span class="d">${esc(n)}</span>` : w != null ? `<span class="d">${w}</span>` : esc(rest));

// ---- the search over everything ----
/** Where it can lead: name, what that is, its sign, and what a choice of it does, as the name and argument of an action. */
function places() {
  const pages = Object.entries(NAV).filter(([k]) => k !== "files").map(([k, t]) => [t, "Page", k, "goto", k]);
  const colls = Object.entries(D.colls).flatMap(([db, all]) => HIDDEN.has(db) ? [] : all.map(c => [`${db}.${c.name}`, c.type === "view" ? "View" : "Collection", "collections", "open", `${db}.${c.name}`]));
  return [...pages, ...colls, ...(F.buckets || []).map(b => [b.name, "Bucket", "buckets", "gobucket", b.name])];
}
function found(q) {
  const parts = q.toLowerCase().split(/\s+/).filter(Boolean), all = places().filter(p => parts.every(w => p[0].toLowerCase().includes(w))).slice(0, 12);
  return all.map(([t, kind, s, act, arg], i) => `<button type="button" role="option" class="hit" data-act="${act}" data-arg="${esc(arg)}" aria-selected="${!i}">${sign(s)}<span class="cut">${esc(plain(t))}</span><span class="help">${kind}</span></button>`).join("") || '<p class="help none">Nothing has that name.</p>';
}
async function openSearch() {
  if (!inside() || dlg.open) return;
  dlg.innerHTML = `<div class="search-all"><label class="with">${sign("search")}<input id="q" placeholder="Go to a page, a collection or a bucket" aria-label="Search" autocomplete="off" spellcheck="false" role="combobox" aria-expanded="true" aria-controls="hits"></label><div id="hits" role="listbox" aria-label="Found">${found("")}</div><p class="help keys"><kbd>↑</kbd> <kbd>↓</kbd> to choose, <kbd>Enter</kbd> to open, <kbd>Esc</kbd> to close</p></div>`;
  dlg.className = "find-all"; dlg.showModal(); $("#q").focus();
  // names that no page has asked for yet
  await Promise.all([formNames().catch(() => {}), F.buckets ? null : may(askFiles("buckets").catch(() => null)).then(r => { if (r) { F.buckets = r.buckets; F.writes = r.writes } })]);
  if ($("#q")) $("#hits").innerHTML = found($("#q").value);
}
function searchKey(e) {
  const all = $$(".hit", dlg), now = all.findIndex(h => h.getAttribute("aria-selected") === "true"), step = { ArrowDown: 1, ArrowUp: -1 }[e.key];
  if (step && all.length) { e.preventDefault(); all[now]?.setAttribute("aria-selected", false); const to = all[(now + step + all.length) % all.length]; to.setAttribute("aria-selected", true); to.scrollIntoView({ block: "nearest" }) }
  if (e.key === "Enter") { e.preventDefault(); all[now]?.click() }
}

// ---- how a program connects ----
function openConnect() {
  const u = uri("<password>"), part = (t, help, text) => `<section><h3>${t}</h3>${help ? `<p class="help">${help}</p>` : ""}${copy(text)}</section>`;
  ask("Connect", `${part("Address", ME.auth ? "For any MongoDB driver, and for Compass. Put the password of the user in place of &lt;password&gt;." : "For any MongoDB driver, and for Compass.", u)}
${part("Shell", "", ME.auth ? `mongosh "${uri()}"` : `mongosh "${u}"`)}
${part("Node.js", "", `import { MongoClient } from "mongodb";\n\nconst client = await MongoClient.connect("${u}");\nconst db = client.db("${S.db || "shop"}");`)}
${part("Python", "", `from pymongo import MongoClient\n\ndb = MongoClient("${u}")["${S.db || "shop"}"]`)}
<p class="help">Files have the protocol of S3: ${btn("s3use", "how programs use it", "link")}. Over HTTP it takes an ${btn("goto", "API key", "link", "api-keys")}.</p>`, "Done", () => {});
  $(".end [data-act=cancel]", dlg).remove();
}

// ---- light and dark ----
const themeNow = () => document.documentElement.dataset.theme || (matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light");
try { const t = localStorage.getItem("theme"); if (t) document.documentElement.dataset.theme = t } catch { }

const PAGE_ACTS = {
  search: openSearch,
  connect: openConnect,
  goto: a => { dlg.close(); location.hash = a },
  gobucket: a => { dlg.close(); openBucket(a); return toBucket() },
  s3use: () => { dlg.close(); return toBuckets("use") },
  jump: a => $(`[data-group="${a}"]`)?.scrollIntoView({ block: "start" }),
  whole: (_, b) => { b.textContent = b.closest(".doc").classList.toggle("whole") ? "Show less" : "Show all" },
  viewdb: async a => { D.view = a; await load(true, loadInside) },
  savemetrics: saveMetrics,
  shape: a => { S.shape = a; draw() },
  theme: () => { const t = themeNow() === "dark" ? "light" : "dark"; document.documentElement.dataset.theme = t; try { localStorage.setItem("theme", t) } catch { } draw() },
};
