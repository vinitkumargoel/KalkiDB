"use strict";
// The databases, what is in each of them, and their indexes; making, renaming and deleting all of these. The page of one collection is in
// explorer.js; it has its list of indexes from here.

/** At most as many as somebody reads. */
const MOST_DBS = 200, MOST_COLLS = 1000;
/** What these pages show. `find`, `sort` and `only` are what the person chose for each list. */
const DBP = { all: [], one: null, system: false, find: {}, sort: { dbs: ["size", -1], colls: ["size", -1], indexes: ["size", -1] }, only: { colls: "all", indexes: "added" } };
const dbAt = () => rest()[0] || "";
const dbTab = () => rest()[1] === "indexes" ? "indexes" : "collections";
const dbHref = (name, tab) => hrefTo("databases", name, ...tab ? [tab] : []);
/** Turns to a tab without asking the server again; the way back leads to the one before. */
const toTab = tab => { const to = dbHref(dbAt(), tab === "indexes" ? tab : ""); if (location.hash !== to) history.pushState(null, "", to) };
/** What a collection or a database takes on the disk. */
const sizeOf = s => Number(s?.storageSize || 0) + Number(s?.totalIndexSize ?? s?.indexSize ?? 0);
const kindFor = c => c.type === "view" ? "view" : c.type === "timeseries" ? "series" : c.options?.capped || c.stats?.capped ? "capped" : c.options?.clusteredIndex ? "clustered" : "plain";

// ---- what the server says ----
/** How often each collection was read and written since the server started; null for a user who may not see that. */
async function loadUse() {
  const [top, now] = await Promise.all([may(look("admin", { top: 1 })), may(look("admin", { serverStatus: 1, none: true }))]);
  DBP.up = Number(now?.uptime) || 0;
  DBP.use = top && Object.fromEntries(Object.entries(top.totals).filter(([k]) => k !== "note").map(([k, x]) => [k, { r: Number(x.queries.count) + Number(x.getmore.count), w: Number(x.insert.count) + Number(x.update.count) + Number(x.remove.count) }]));
}
const useOf = (db, coll) => {
  if (!DBP.use) return null;
  const all = coll ? [DBP.use[`${db}.${coll}`]] : Object.entries(DBP.use).filter(([k]) => refs(k)[0] === db).map(([, u]) => u);
  return all.filter(Boolean).reduce((a, u) => ({ r: a.r + u.r, w: a.w + u.w }), { r: 0, w: 0 });
};
async function loadDatabases() {
  const [all] = await Promise.all([may(look("admin", { listDatabases: 1, authorizedDatabases: true })), loadNames(), loadUse()]), names = D.dbs.slice(0, MOST_DBS);
  const stats = await Promise.all(names.map(n => may(look(n, { dbStats: 1 }))));
  DBP.all = names.map((name, i) => ({ name, system: HIDDEN.has(name), size: Number(all?.databases.find(d => d.name === name)?.sizeOnDisk ?? stats[i]?.totalSize ?? 0), stats: stats[i], use: useOf(name) }));
}
/** One answer for many collections: what `stage` says of each. `more` is added to its pipeline. */
async function ofEach(db, names, more) {
  const out = [];
  for (let i = 0; i < names.length; i += 100) {
    const [first, ...rest] = names.slice(i, i + 100);
    out.push(...await may(list(db, { aggregate: first, pipeline: [...more(first), ...rest.map(coll => ({ $unionWith: { coll, pipeline: more(coll) } }))], cursor: { batchSize: 100000 } })) || []);
  }
  return out;
}
async function loadDatabase(db) {
  const listed = nameOnly => list(db, { listCollections: 1, ...nameOnly && { nameOnly, authorizedCollections: true }, cursor: { batchSize: 10000 } });
  const [found, stats] = await Promise.all([listed(false).catch(e => { if (e.code !== 13) throw e; return listed(true) }), may(look(db, { dbStats: 1 })), loadUse(), D.dbs.length && !D.stale ? null : may(loadNames())]);
  const all = found.filter(c => !c.name.startsWith("system.") || c.name === "system.profile").sort((a, b) => a.name < b.name ? -1 : 1), names = all.filter(c => c.type !== "view").slice(0, MOST_COLLS).map(c => c.name);
  const [sizes, uses] = await Promise.all([
    ofEach(db, names, coll => [{ $collStats: { storageStats: {} } }, { $project: { _id: 0, coll: { $literal: coll }, s: "$storageStats" } }]),
    ofEach(db, names, coll => [{ $indexStats: {} }, { $project: { _id: 0, coll: { $literal: coll }, name: 1, key: 1, spec: 1, uses: "$accesses.ops", since: "$accesses.since" } }]),
  ]);
  const size = new Map(sizes.map(s => [s.coll, s.s]));
  DBP.one = {
    name: db, stats, system: HIDDEN.has(db), there: all.length > 0 || D.dbs.includes(db),
    colls: all.map(c => ({ ...c, stats: size.get(c.name), use: c.type === "view" ? null : useOf(db, c.name) })),
    indexes: uses.map(i => ({ ...i.spec, name: i.name, key: i.key, coll: i.coll, uses: i.uses, since: i.since, size: size.get(i.coll)?.indexSizes?.[i.name] })),
  };
}

// ---- pieces ----
Object.assign(SIGNS, {
  view: '<path d="M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12z"/><circle cx="12" cy="12" r="2.8"/>',
  hide: '<path d="M3 3l18 18M10 5.8A9 9 0 0 1 12 5.5c6 0 9.5 6.5 9.5 6.5a17 17 0 0 1-3 3.8M6.5 7.5A17 17 0 0 0 2.5 12S6 18.5 12 18.5a9 9 0 0 0 4-1"/>',
  capped: '<path d="M20 12a8 8 0 1 1-2.4-5.7L20 8.5M20 4v4.5h-4.5"/>', clustered: '<path d="M4 6h16M4 10h16M4 14h16M4 18h16"/>', index: '<path d="M4 6h9M4 12h7M4 18h5M17 5v14M13.5 15.5L17 19l3.5-3.5"/>',
});
const dbTile = (k, cls = "") => `<i class="db-tile ${cls}" aria-hidden="true">${sign(k)}</i>`;
/** The menu of a row or of a page. `items`: [action, argument, sign, words, "danger"]; null draws a line. */
const dbMenu = (name, items, more) => menuBtn(items.map(i => i === null ? "-" : i && { act: i[0], arg: i[1], sign: i[2], text: i[3], danger: i[4] }), { name, ...more });
/** A table whose columns sort it. `cols`: [words, what sorts it or "", "n" for numbers]. */
function dbTable(which, cols, rows, empty) {
  const [by, way] = DBP.sort[which];
  return table(cols.map(([t, k, n]) => k ? sortHead(t, "dbsort", `${which} ${k}`, by === k ? way : 0, !!n) : t), rows, empty, `db-list db-of-${which}`);
}
const dbSorted = (which, all, of) => { const [k, way] = DBP.sort[which], f = of[k]; return [...all].sort((a, b) => { const x = f(a), y = f(b); return (x < y ? -1 : x > y ? 1 : 0) * way || (a.name < b.name ? -1 : 1) }) };
const dbFinder = (which, words) => searchBox(`db-find-${which}`, words, DBP.find[which] || "");
/** What a list says when nothing is left of it. */
const dbNothing = (which, what, else_) => DBP.find[which] ? `<p>No ${what} matches “${esc(DBP.find[which])}”.</p>${btn("dbclear", "Clear search", "small", which)}` : else_;
const dbMatches = (which, ...texts) => { const q = (DBP.find[which] || "").toLowerCase().trim(); return !q || texts.some(t => t.toLowerCase().includes(q)) };
const dbPicks = (which, all) => seg("Show", "dbonly", Object.fromEntries(Object.entries(all).map(([k, [t, n]]) => [`${which} ${k}`, `${t}<span class="db-count">${num(n)}</span>`])), `${which} ${DBP.only[which]}`);
/** Data and indexes as one bar, as long as its share of the largest. */
const dbSplit = (data, index, most) => {
  const all = 100 * (data + index) / Math.max(1, most);
  return `<span class="db-split" title="${size(data)} of data, ${size(index)} of indexes">${!all ? "" : all < 9 ? `<i class="c0" data-width="${Math.max(3, all)}"></i>` : `<i class="c0" data-width="${100 * data / most}"></i><i class="c2" data-width="${100 * index / most}"></i>`}</span>`; // (two colours can't be told apart in a very short one)
};
const dbSize = (data, index, most) => `<td class="n db-size"><span>${size(data + index)}</span>${dbSplit(data, index, most)}</td>`;
const dbCount = n => n == null ? '<span class="help">–</span>' : `<span title="${num(n)}">${n < 1e7 ? num(n) : short(Number(n))}</span>`;
const dbFigures = all => `<div class="tiles strip db-figures">${all.filter(Boolean).map(t => tile(...t)).join("")}</div>`;
const dbSince = () => DBP.up ? `since the server started ${span(DBP.up)} ago` : "since the server started";

/** How many collections there are; the server counts the views among them. */
const plainColls = s => Number(s?.collections || 0) - Number(s?.views || 0);
const collsText = (n, views) => `${many(n, "collection")}${views ? ` and ${many(views, "view")}` : ""}`;

// ---- all databases ----
const DB_COLOURS = 4;
function storageCard(own) {
  const all = [...own].sort((a, b) => b.size - a.size).filter(d => d.size), sum = all.reduce((n, d) => n + d.size, 0), fs = own.find(d => Number(d.stats?.fsTotalSize))?.stats;
  const parts = all.length <= DB_COLOURS + 1 ? all : [...all.slice(0, DB_COLOURS), { name: "", size: all.slice(DB_COLOURS).reduce((n, d) => n + d.size, 0), n: all.length - DB_COLOURS }];
  const of = k => own.reduce((n, d) => n + Number(d.stats?.[k] || 0), 0), docs = of("objects");
  return `<section class="db-store"><div class="db-store-top"><div><span class="help">Storage in use</span><b class="db-big">${size(sum)}</b></div>${fs ? `<span class="help">${size(fs.fsTotalSize - fs.fsUsedSize)} free on the disk</span>` : ""}</div>
${split(parts.map(d => ({ value: d.size, name: d.name ? `<a href="${dbHref(d.name)}">${esc(plain(d.name))}</a>` : many(d.n, "other"), text: `${size(d.size)} <span class="help">${d.size / sum < .001 ? "under 0.1" : num(100 * d.size / sum, d.size / sum < .01 ? 1 : 0)}%</span>` })))}
<dl class="db-sums">${[["Collections", num(of("collections") - of("views"))], ["Documents", num(docs)], ["Average document", docs ? size(of("dataSize") / docs) : "–"], ["Indexes", `${num(of("indexes"))} <span class="help">${size(of("indexSize"))} in memory</span>`]].map(([k, v]) => `<div><dt>${k}</dt><dd>${v}</dd></div>`).join("")}</dl></section>`;
}
function dbRows() {
  const all = DBP.all.filter(d => (DBP.system || !d.system) && dbMatches("dbs", d.name)), most = Math.max(1, ...all.map(d => sizeOf(d.stats)));
  const rows = dbSorted("dbs", all, { name: d => d.name.toLowerCase(), colls: d => plainColls(d.stats), docs: d => Number(d.stats?.objects || 0), size: d => sizeOf(d.stats), reads: d => d.use?.r || 0, writes: d => d.use?.w || 0 });
  return dbTable("dbs", [["Database", "name"], ["Collections", "colls", "n"], ["Documents", "docs", "n"], ["Storage", "size", "n"], ["Reads", "reads", "n"], ["Writes", "writes", "n"], ["", ""]], rows.map(d => `<tr data-act="goto" data-arg="${esc(dbHref(d.name).slice(1))}"><td><span class="db-name">${dbTile("databases")}<span><a href="${dbHref(d.name)}">${esc(plain(d.name))}</a><span class="help db-brief">${d.stats ? `${many(d.stats.objects, "document")} · ${size(sizeOf(d.stats))}` : ""}</span></span>${d.system ? badge("System") : ""}</span></td><td class="n">${dbCount(d.stats && plainColls(d.stats))}</td><td class="n">${dbCount(d.stats?.objects)}</td>${dbSize(Number(d.stats?.storageSize || 0), Number(d.stats?.indexSize || 0), most)}<td class="n">${dbCount(d.use?.r)}</td><td class="n">${dbCount(d.use?.w)}</td><td class="db-end">${dbMenu(`Actions for ${esc(plain(d.name))}`, [["goto", dbHref(d.name).slice(1), "collections", "Open"], ["dbindexes", d.name, "index", "Show indexes"], ["copy", d.name, "copy", "Copy name"], ...d.system ? [] : [["newcoll", d.name, "plus", "New collection"], null, ["dropdb", d.name, "trash", "Delete database", "danger"]]])}</td></tr>`), dbNothing("dbs", "database", "Your user may not see any database."));
}
const dbLegend = () => `<span class="db-legend"><span><i class="c0"></i>Data</span><span><i class="c2"></i>Indexes</span></span>`;
function databasesList() {
  const own = DBP.all.filter(d => !d.system), system = DBP.all.length - own.length;
  const top = head("Databases", "Each holds collections of documents.", btn("reload", "Refresh", "db-second") + btn("newdb", sign("plus") + "New database", "main"));
  if (!own.length && !DBP.system) return top + empty("databases", "No databases yet", "Programs make them by adding documents. You can also start here, with a name and a first collection.", btn("newdb", sign("plus") + "New database", "main") + btn("connect", "Connect a program") + (system ? btn("dbsystem", "Show system databases") : ""));
  return top + storageCard(own) + `<section class="db-card"><div class="toolbar">${dbFinder("dbs", "Find a database")}<span class="grow"></span>${dbLegend()}${system ? `<label class="check"><input type="checkbox" data-dbsystem ${DBP.system ? "checked" : ""}>System databases</label>` : ""}</div><div id="db-dbs">${dbRows()}</div></section><p class="help">Reads and writes count the commands of programs ${dbSince()}.${D.dbs.length > MOST_DBS ? ` These are the first ${MOST_DBS} of ${num(D.dbs.length)} databases.` : ""}</p>`;
}

// ---- one database ----
const DB_TELLS = {
  view: c => `View${c.options?.viewOn ? ` of ${esc(plain(c.options.viewOn))}` : ""}`,
  series: c => `Time series${c.options?.timeseries ? ` by ${esc(plain(c.options.timeseries.timeField))}` : ""}${c.options?.expireAfterSeconds != null ? `, kept for ${span(Number(c.options.expireAfterSeconds))}` : ""}`,
  capped: c => `Capped at ${size(c.options?.size ?? c.stats?.maxSize ?? 0)}${c.options?.max || c.stats?.max > 0 ? ` or ${many(Number(c.options?.max || c.stats.max), "document")}` : ""}`,
  clustered: () => "Clustered by _id", plain: () => "",
};
const DB_KIND_SIGN = { plain: "collections", view: "view", series: "clock", capped: "capped", clustered: "clustered" };
function collRows() {
  const one = DBP.one, only = DBP.only.colls, all = one.colls.filter(c => dbMatches("colls", c.name) && (only === "all" || (only === "views") === (c.type === "view"))), data = c => Number(c.stats?.storageSize || 0), most = Math.max(1, ...all.map(c => sizeOf(c.stats)));
  const rows = dbSorted("colls", all, { name: c => c.name.toLowerCase(), docs: c => Number(c.stats?.count || 0), avg: c => Number(c.stats?.avgObjSize || 0), size: c => sizeOf(c.stats), indexes: c => Number(c.stats?.nindexes || 0), reads: c => c.use?.r || 0, writes: c => c.use?.w || 0 });
  return dbTable("colls", [["Collection", "name"], ["Documents", "docs", "n"], ["Average", "avg", "n"], ["Storage", "size", "n"], ["Indexes", "indexes", "n"], ["Reads", "reads", "n"], ["Writes", "writes", "n"], ["", ""]], rows.map(c => {
    const at = `${one.name}.${c.name}`, k = kindFor(c), tells = [DB_TELLS[k](c), c.options?.validator && Object.keys(c.options.validator).length && "Checks documents"].filter(Boolean).join(" · "), s = c.stats;
    return `<tr data-act="open" data-arg="${esc(at)}"><td><span class="db-name">${dbTile(DB_KIND_SIGN[k])}<span><button type="button" class="link" data-act="open" data-arg="${esc(at)}">${esc(plain(c.name))}</button>${tells ? `<span class="help cut" title="${tells}">${tells}</span>` : ""}${s ? `<span class="help db-brief">${s.count == null ? "" : `${many(s.count, "document")} · `}${size(sizeOf(s))}</span>` : ""}</span></span></td><td class="n">${dbCount(s ? s.count : null)}</td><td class="n">${s?.avgObjSize ? size(s.avgObjSize) : '<span class="help">–</span>'}</td>${s ? dbSize(data(c), Number(s.totalIndexSize), most) : '<td class="n"><span class="help">–</span></td>'}<td class="n">${dbCount(s?.nindexes)}</td><td class="n">${dbCount(c.use?.r)}</td><td class="n">${dbCount(c.use?.w)}</td><td class="db-end">${dbMenu(`Actions for ${esc(plain(c.name))}`, [["open", at, "collections", k === "view" ? "Open view" : "Open documents"], k !== "view" && ["openindexes", at, "index", "Show indexes"], !one.system && k !== "view" && ["newindex", `|${at}`, "plus", "New index"], ["copy", at, "copy", "Copy name"], ...one.system ? [] : [k !== "series" && k !== "view" && ["renamecoll", at, "edit", "Rename"], null, ["dropcoll", at, "trash", k === "view" ? "Delete view" : "Delete collection", "danger"]]])}</td></tr>`;
  }), dbNothing("colls", "collection", "There is nothing of this kind."));
}
/** Whether an index is only a cost: nothing has read by it for a day or longer, and it upholds nothing. */
const idleIndex = i => i.uses != null && Date.now() - i.since > 864e5 && !Number(i.uses) && i.name !== "_id_" && !i.unique && i.expireAfterSeconds == null && !i.clustered;
const DB_WAYS = { 1: "↑", "-1": "↓" };
/** The fields as they were asked for: of an index of words the server tells names of its own, and the fields as weights. */
const askedKey = i => i.weights ? Object.fromEntries(Object.entries(i.key).flatMap(([k, v]) => k === "_fts" ? Object.keys(i.weights).map(w => [w, "text"]) : k === "_ftsx" ? [] : [[k, v]])) : i.key;
const indexKey = key => `<span class="db-chips">${(key instanceof Map ? [...key] : Object.entries(key)).map(([f, v]) => `<code title="${esc(f)}">${esc(plain(f))} <b>${DB_WAYS[v?.valueOf()] || esc(String(v?.valueOf()))}</b></code>`).join("")}</span>`;
const indexTraits = i => [i.unique && "Unique", i.sparse && "Sparse", i.partialFilterExpression && "Partial", i.expireAfterSeconds != null && `Expires after ${span(Number(i.expireAfterSeconds))}`, i.collation && `Collation ${esc(i.collation.locale)}`].filter(Boolean).map(t => badge(t)).join("") + (i.hidden ? badge("Hidden") : "");
/** Rows of indexes. `coll`: those of one collection, on its own page. */
function indexRows(all, coll, system) {
  const most = Math.max(1, ...all.map(i => Number(i.size || 0))), making = [...D.building].map(b => [b.slice(0, b.lastIndexOf(" ")), b.slice(b.lastIndexOf(" ") + 1)]).filter(([at]) => coll ? at === coll : refs(at)[0] === DBP.one?.name);
  const rows = dbSorted("indexes", all, { name: i => i.name.toLowerCase(), coll: i => i.coll.toLowerCase(), size: i => Number(i.size || 0), uses: i => Number(i.uses || 0) });
  return dbTable("indexes", [["Index", "name"], ...coll ? [] : [["Collection", "coll"]], ["Properties", ""], ["Size", "size", "n"], ["Times used", "uses", "n"], ["", ""]], [...making.map(([at, name]) => `<tr><td><span class="db-name">${dbTile("index")}<b>${esc(name)}</b></span></td>${coll ? "" : `<td>${esc(refs(at)[1])}</td>`}<td>${state("info", "Building")}</td><td class="n"></td><td class="n"></td><td></td></tr>`), ...rows.map(i => {
    const at = coll || `${DBP.one.name}.${i.coll}`, id = JSON.stringify([at, i.name]), base = i.name === "_id_";
    return `<tr class="${i.hidden ? "db-dim" : ""}"><td><span class="db-name">${dbTile("index")}<span><b>${esc(plain(i.name))}</b>${indexKey(askedKey(i))}<span class="help db-brief">${[coll ? "" : esc(plain(i.coll)), i.size != null && size(i.size), !base && i.uses != null && (Number(i.uses) ? `used ${many(i.uses, "time")}` : idleIndex(i) && "never used")].filter(Boolean).join(" · ")}</span>${base ? "" : `<span class="db-traits db-brief db-badges">${indexTraits(i)}</span>`}</span></span></td>${coll ? "" : `<td><button type="button" class="link" data-act="openindexes" data-arg="${esc(at)}">${esc(plain(i.coll))}</button></td>`}<td><span class="db-traits">${base ? '<span class="help">Built in</span>' : indexTraits(i)}</span></td><td class="n db-size"><span>${i.size != null ? size(i.size) : "–"}</span>${Number(i.size) ? `<span class="db-split"><i class="c2" data-width="${100 * Number(i.size) / most}"></i></span>` : ""}</td><td class="n">${i.uses == null ? "–" : Number(i.uses) ? num(i.uses) : idleIndex(i) ? state("warn", "Never") : "0"}</td><td class="db-end">${dbMenu(`Actions for ${esc(plain(i.name))}`, [["copy", `db.getCollection(${JSON.stringify(refs(at)[1])}).createIndex(${show(askedKey(i))}${Object.keys(indexOptions(i)).length ? `, ${show(indexOptions(i))}` : ""})`, "copy", "Copy as command"], ["copy", i.name, "copy", "Copy name"], ...base || system ? [] : [["hideindex", id, i.hidden ? "view" : "hide", i.hidden ? "Show to queries again" : "Hide from queries"], null, ["dropindex", id, "trash", "Delete index", "danger"]]])}</td></tr>`;
  })], dbNothing("indexes", "index", "There is no index of this kind."));
}
const indexOptions = i => Object.fromEntries(["unique", "sparse", "expireAfterSeconds", "partialFilterExpression", "collation", "weights", "hidden"].filter(k => i[k] != null && i[k] !== false && (k !== "weights" || Object.values(i[k]).some(w => Number(w) !== 1))).map(k => [k, i[k]]));
const INDEX_PICKS = { added: ["Added", i => i.name !== "_id_"], all: ["All", () => true], idle: ["Never used", idleIndex], unique: ["Unique", i => i.unique], expiring: ["Expiring", i => i.expireAfterSeconds != null] };
/** The parts above the rows, for the indexes of a database and for those of a collection. */
function indexesPart(all, coll, system) {
  if (DBP.only.indexes === "added" && !all.some(INDEX_PICKS.added[1])) DBP.only.indexes = "all";
  const n = Object.fromEntries(Object.entries(INDEX_PICKS).map(([k, [t, f]]) => [k, [t, all.filter(f).length]]).filter(([k, [, n]]) => n || k === "all" || k === DBP.only.indexes));
  const lazy = all.filter(idleIndex);
  return (lazy.length ? alert(`<b>${many(lazy.length, "index")}`.replace("indexs", "indexes") + ` ${lazy.length === 1 ? "was" : "were"} never used in a day or longer.</b> ${lazy.length === 1 ? "It takes" : "They take"} ${size(lazy.reduce((n, i) => n + Number(i.size || 0), 0))} of memory, and time on every write. Hide one first to see whether anything misses it.`, "warn") : "")
    + `<section class="db-card"><div class="toolbar">${dbFinder("indexes", "Find an index or a field")}${dbPicks("indexes", n)}<span class="grow"></span>${system ? "" : btn("newindex", sign("plus") + "New index", "", coll ? `|${coll}` : "")}</div><div id="db-indexes">${shownIndexes(all, coll, system)}</div></section><p class="help">Indexes are kept in memory. Uses count from when the server started or the index was made.</p>`;
}
const shownIndexes = (all, coll, system) => indexRows(all.filter(i => INDEX_PICKS[DBP.only.indexes][1](i) && dbMatches("indexes", i.name, i.coll || "", Object.keys(askedKey(i)).join(" "))), coll, system);
function databasePage() {
  const { name, stats: s, colls, indexes, system, there } = DBP.one, views = colls.filter(c => c.type === "view").length;
  const menu = dbMenu(`Actions for ${esc(plain(name))}`, [["copy", name, "copy", "Copy name"], ["reload", "", "refresh", "Refresh"], ...system || !there ? [] : [null, ["dropdb", name, "trash", "Delete database", "danger"]]], { text: `${sign("more")}<span class="hidden">Actions for ${esc(name)}</span>`, cls: "only" }).replace("has-menu", "has-menu db-second");
  const top = `<div class="head"><div class="db-title">${dbTile("databases", "db-large")}<div><h1 class="cut">${esc(plain(name))}</h1><p>${system ? "A database of the server itself. It can be read here, not changed." : `${collsText(colls.length - views, views)}`}</p></div></div><div class="row">${menu}${system ? "" : btn("newcoll", sign("plus") + "New collection", "main", name)}</div></div>`;
  if (!colls.length) return (there ? top.replace(/<button[^>]*data-act="newcoll".*?<\/button>/, "") : "") + `<div class="empty"><span class="mark">${sign("collections")}</span>${there ? "<h2>No collections</h2>" : `<h1>There is no database named ${esc(plain(name))}</h1>`}<p class="help">${system ? "There is nothing here that your user may see." : "A database appears with its first collection, and disappears with its last."}</p><div class="row">${system ? "" : btn("newcoll", sign("plus") + "New collection", "main", name)}${there ? "" : '<a class="btn" href="#databases">All databases</a>'}</div></div>`;
  const use = useOf(name), tabs = { collections: ["Collections", colls.length], indexes: ["Indexes", indexes.length] };
  return top + dbFigures([["Documents", s ? num(s.objects) : "–", s && Number(s.objects) ? `${size(s.avgObjSize)} each` : ""], ["Data", s ? size(s.dataSize) : "–", s ? `${size(s.storageSize)} on disk` : ""], ["Indexes", s ? size(s.indexSize) : "–", s ? "in memory" : ""], use && ["Reads", dbCount(use.r), DBP.up ? `in ${span(DBP.up)}` : ""], use && ["Writes", dbCount(use.w), DBP.up ? `in ${span(DBP.up)}` : ""]])
    + `<div class="tabs" role="tablist">${Object.entries(tabs).map(([k, [t, n]]) => `<button type="button" role="tab" id="db-tab-${k}" aria-controls="db-panel" tabindex="${dbTab() === k ? 0 : -1}" data-act="dbtab" data-arg="${k}" aria-selected="${dbTab() === k}">${t}<span class="db-count">${num(n)}</span></button>`).join("")}</div>`
    + `<div class="db-panel" role="tabpanel" id="db-panel" aria-labelledby="db-tab-${dbTab()}">` + (dbTab() === "indexes" ? indexesPart(indexes, "", system) : `<section class="db-card"><div class="toolbar">${dbFinder("colls", "Find a collection")}${views ? dbPicks("colls", { all: ["All", colls.length], collections: ["Collections", colls.length - views], views: ["Views", views] }) : ""}<span class="grow"></span>${dbLegend()}</div><div id="db-colls">${collRows()}</div></section>${colls.length > MOST_COLLS ? `<p class="help">Sizes are shown for the first ${num(MOST_COLLS)} collections.</p>` : ""}`) + "</div>";
}
const DATABASES_PAGE = {
  load: async () => { const at = dbAt(); if (at) { if (DBP.one?.name !== at) { DBP.one = null; Object.assign(DBP, { find: { dbs: DBP.find.dbs }, only: { colls: "all", indexes: "added" } }) } await loadDatabase(at) } else await loadDatabases() },
  html: () => dbAt() && DBP.one ? databasePage() : databasesList(),
  crumbs: () => dbAt() ? [dbAt()] : [],
};
V.databases = DATABASES_PAGE;
/** The tab Indexes of a collection: what it needs, and what it shows. */
async function loadIndexes() {
  if (DBP.on !== ns()) { DBP.on = ns(); DBP.find.indexes = ""; DBP.only.indexes = "all" }
  const [stats, all] = await Promise.all([may(list(S.db, { aggregate: S.coll, pipeline: [{ $indexStats: {} }], cursor: { batchSize: 200 } })), list(S.db, { listIndexes: S.coll, cursor: { batchSize: 200 } }), siLoad()]); // siLoad: in searchindexes.js
  D.ix = all.map(i => { const s = stats?.find(s => s.name === i.name)?.accesses; return { ...i, uses: s?.ops, since: s?.since, size: D.stats?.indexSizes?.[i.name] } });
}
const indexesTab = () => indexesPart(D.ix || [], ns(), HIDDEN.has(S.db)) + (HIDDEN.has(S.db) ? "" : siCard());
/** Only the rows, so that the field one types in stays as it is. */
function redrawRows() {
  if ($("#db-dbs")) put("db-dbs", dbRows());
  if ($("#db-colls")) put("db-colls", collRows());
  if ($("#db-indexes")) put("db-indexes", where() === "databases" ? shownIndexes(DBP.one.indexes, "", DBP.one.system) : shownIndexes(D.ix || [], ns(), HIDDEN.has(S.db)));
}
document.addEventListener("input", e => { const which = /^db-find-(\w+)$/.exec(e.target.id)?.[1]; if (which) { DBP.find[which] = e.target.value; redrawRows() } });
document.addEventListener("change", e => { if (e.target.matches("[data-dbsystem]")) { DBP.system = e.target.checked; redrawRows() } });

document.addEventListener("keydown", e => { const step = { ArrowRight: 1, ArrowLeft: -1 }[e.key]; if (!step || !e.target.matches?.("[data-act=dbtab]")) return; e.preventDefault(); const all = $$("[data-act=dbtab]"); all[(all.indexOf(e.target) + step + all.length) % all.length].click() });

// ---- making a collection ----
const DB_NEW = { plain: ["Standard", "Documents of any shape. The right choice for nearly everything."], series: ["Time series", "Measurements over time, stored small and read fast by time."], capped: ["Capped", "Keeps the newest documents up to a size, and lets go of the oldest."], clustered: ["Clustered", "Stored in the order of _id, without an index beside it."], view: ["View", "Shows what a pipeline makes of another collection. Holds nothing itself."] };
const DB_UNITS = { 1: "seconds", 60: "minutes", 3600: "hours", 86400: "days" };
const dbTime = (name, label, help) => `<label>${label}<span class="db-pair"><input name="${name}" inputmode="numeric" placeholder="Never" autocomplete="off" aria-label="${label}"><select name="${name}unit" aria-label="Unit">${Object.entries(DB_UNITS).map(([k, t]) => `<option value="${k}" ${k === "86400" ? "selected" : ""}>${t}</option>`).join("")}</select></span>${help ? `<span class="help">${help}</span>` : ""}</label>`;
/** What is wrong with one field of a form. It is shown below that field, see dbAsk(). */
const wrongField = (field, text) => Object.assign(Error(text), { field });
const collName = (name, field) => { if (!name) throw wrongField(field, "Give it a name."); if (/[$\0]/.test(name)) throw wrongField(field, "A name can't have $ in it."); if (name.startsWith("system.")) throw wrongField(field, "Names that start with system. belong to the server.") };
const dbTimeOf = (f, name) => { const t = (f.get(name) || "").trim(); if (!t) return undefined; const s = Number(t) * Number(f.get(name + "unit")); if (!/^\d+$/.test(t) || s > 2147483647) throw wrongField(name, "Give a whole number, of 68 years at most."); return s };
/** What the form asks the server for. `loose`: for the command that is shown while one types, with stand-ins for what is missing. */
function newCollection(f, loose) {
  const get = k => (f.get(k) || "").trim(), db = get("db"), coll = get("coll"), kind = f.get("kind") || "plain", o = {}, check = (ok, field, text) => { if (!ok && !loose) throw wrongField(field, text) };
  check(db, "db", "Give it a name."); check(!/[\s./\\$"]/.test(db), "db", 'A name can\'t have spaces or . / \\ $ " in it.');
  if (!loose) collName(coll, "coll");
  if (kind === "series") {
    check(get("time"), "time", "Name the field that holds the time.");
    o.timeseries = { timeField: get("time") || "at", ...get("meta") && { metaField: get("meta") }, granularity: f.get("grain") };
    let keep; try { keep = dbTimeOf(f, "keep") } catch (e) { if (!loose) throw e }
    if (keep !== undefined) o.expireAfterSeconds = keep;
  }
  if (kind === "capped") {
    const mb = Number(get("mb")), max = get("max"), whole = /^[1-9]\d{0,8}$/.test(max);
    check(mb > 0, "mb", "Give a number of megabytes."); check(!max || whole, "max", "Give a whole number.");
    o.capped = true; o.size = Math.ceil((mb > 0 ? mb : 100) * 1e6); if (whole) o.max = +max;
  }
  if (kind === "clustered") o.clusteredIndex = { key: { _id: 1 }, unique: true };
  if (kind === "view") {
    check(get("on"), "on", "Name the collection that the view shows.");
    o.viewOn = get("on") || "collection"; o.pipeline = [];
    try { const p = parseDoc(`{ p: ${get("pipeline") || "[]"} }`, "The pipeline").get("p"); if (!Array.isArray(p)) throw Error("A pipeline is a list of stages, in [ ]."); o.pipeline = p } catch (e) { check(false, "pipeline", e.message) }
  }
  return { db: db || "database", coll: coll || "collection", o };
}
const DB_NEW_PARTS = {
  series: () => `<label>Field with the time<input name="time" value="at" autocomplete="off" spellcheck="false"></label><label>Field that names the source<input name="meta" placeholder="Such as sensor, optional" autocomplete="off" spellcheck="false"></label><label>A source sends about every<select name="grain"><option value="seconds">second</option><option value="minutes">minute</option><option value="hours">hour</option></select></label>${dbTime("keep", "Delete after")}`,
  capped: () => `<label>Largest size, in MB<input name="mb" inputmode="decimal" value="100" autocomplete="off"></label><label>Most documents<input name="max" inputmode="numeric" placeholder="No limit" autocomplete="off"></label>`,
  view: () => `<label class="db-whole">Shows the collection<input name="on" list="db-colls-of" autocomplete="off" spellcheck="false"><datalist id="db-colls-of"></datalist></label><label class="db-whole">Pipeline<textarea name="pipeline" rows="4" spellcheck="false">[\n  { $match: { } }\n]</textarea></label>`,
};
const dbPreview = () => `<div class="db-shell"><span class="help">The same in the shell</span><pre id="db-shell"></pre></div>`;
/** Shows below a form what it does, as a command. */
function dbDrawShell() { const form = $("form", dlg), at = $("#db-shell", dlg); if (form && at) at.textContent = dlg.shell(new FormData(form)) }
/** A dialog that says below a field what is wrong with it. */
function dbAsk(title, body, yes, done, more = { shape: "sheet" }) {
  ask(title, body, yes, async f => {
    $$(".db-wrong", dlg).forEach(e => e.remove()); $$("[aria-invalid]", dlg).forEach(e => e.removeAttribute("aria-invalid"));
    try { await done(f) } catch (e) {
      const at = e.field && $$(`[name="${e.field}"]`, dlg)[e.nth || 0];
      if (!at) throw e;
      const box = at.closest("details"); if (box) box.open = true;
      (at.closest(".db-field") || at.closest("label")).insertAdjacentHTML("beforeend", `<span class="err db-wrong" id="db-wrong" role="alert">${esc(e.message)}</span>`);
      at.setAttribute("aria-invalid", "true"); at.setAttribute("aria-describedby", "db-wrong"); at.focus();
      throw Error(""); // (the line for the whole form stays empty)
    }
  }, "main", more);
}
document.addEventListener("input", e => { if (e.target.matches("[aria-invalid]") && dlg.contains(e.target)) { e.target.removeAttribute("aria-invalid"); $(".db-wrong", dlg)?.remove() } });
/** Deletes only once the name is typed. */
function dbSure(title, text, name, yes, done) {
  sure(title, text, name, yes, async () => { await done(); dlg.addEventListener("close", () => setTimeout(() => { const h = $("main h1"); if (h) { h.tabIndex = -1; h.focus() } }), { once: true }) });
  const b = $(".end .danger", dlg), i = $("[name=name]", dlg);
  b.disabled = true; i.addEventListener("input", () => b.disabled = i.value !== name);
}
function openNewCollection(db, first) {
  const known = !first && db && D.dbs.includes(db);
  dbAsk(first ? "New database" : "New collection", `${first ? '<p class="help">A database appears with its first collection.</p>' : ""}<div class="db-form"><label>Database${known ? `<input name="db" value="${esc(db)}" readonly>` : `<input name="db" list="dbs" value="${esc(first ? "" : db)}" autocomplete="off" spellcheck="false">${first ? "" : `<datalist id="dbs">${D.dbs.filter(d => !HIDDEN.has(d)).map(d => `<option>${esc(d)}</option>`).join("")}</datalist>`}`}</label><label>${first ? "First collection" : "Collection"}<input name="coll" autocomplete="off" spellcheck="false"></label></div>
<fieldset class="db-kinds"><legend>Kind</legend><div>${Object.entries(DB_NEW).filter(([k]) => !first || k !== "view").map(([k, [t]], i) => `<label><input type="radio" name="kind" value="${k}" ${i ? "" : "checked"}>${sign(DB_KIND_SIGN[k])}<span>${t}</span></label>`).join("")}</div><p class="help" id="db-kind-help">${DB_NEW.plain[1]}</p></fieldset><div class="db-form" id="db-more" hidden></div>${dbPreview()}`, first ? "Create database" : "Create collection", async f => {
    const { db, coll, o } = newCollection(f);
    if (first && D.dbs.includes(db)) throw wrongField("db", "There is already a database with this name.");
    if ((D.colls[db] || await may(loadColls(db)).then(() => D.colls[db]))?.some(c => c.name === coll)) throw wrongField("coll", `There is already a collection named ${coll}.`);
    await cmd(db, { create: coll, ...o }).catch(e => { throw e.code === 48 ? wrongField("coll", `There is already a collection named ${coll}.`) : e });
    D.stale = true; delete D.colls[db];
    if (where() === "collections") { select(db, coll); await again() } else if (dbAt() === db) await again(); else location.hash = dbHref(db);
    say(first ? `Database ${db} created.` : `${o.viewOn ? "View" : "Collection"} ${coll} created.`);
  });
  dlg.shell = f => { const { db, coll, o } = newCollection(f, true), { viewOn, pipeline, ...rest } = o; return `use ${db}\n` + (viewOn ? `db.createView(${JSON.stringify(coll)}, ${JSON.stringify(viewOn)}, ${show(pipeline)})` : `db.createCollection(${JSON.stringify(coll)}${Object.keys(rest).length ? `, ${show(rest)}` : ""})`) };
  $(known ? "[name=coll]" : "[name=db]", dlg).focus();
  dbDrawShell();
}
document.addEventListener("change", async e => {
  if (e.target.name !== "kind" || !e.target.closest(".db-kinds")) return;
  const more = $("#db-more", dlg), part = DB_NEW_PARTS[e.target.value];
  $("#db-kind-help", dlg).textContent = DB_NEW[e.target.value][1];
  more.innerHTML = part ? part() : ""; more.hidden = !part; dbDrawShell();
  const db = $("[name=db]", dlg).value.trim();
  if (e.target.value === "view" && db) { if (!D.colls[db]) await may(loadColls(db)); const l = $("#db-colls-of"); if (l) l.innerHTML = (D.colls[db] || []).map(c => `<option>${esc(c.name)}</option>`).join("") }
});
for (const t of ["input", "change"]) document.addEventListener(t, e => { if (e.target.closest?.("#dlg")) dbDrawShell() });

// ---- making an index ----
const INDEX_WAYS = { 1: "Ascending", "-1": "Descending", text: "Words in text", "2dsphere": "Places on earth", hashed: "Hashed" };
const dbField = (name = "", way = "1") => `<div class="db-field"><input name="field" class="mono" list="db-fields" value="${esc(name)}" placeholder="Name of a field" aria-label="Field" autocomplete="off" spellcheck="false"><select name="way" aria-label="Order">${Object.entries(INDEX_WAYS).map(([k, t]) => `<option value="${k}" ${k === String(way) ? "selected" : ""}>${t}</option>`).join("")}</select><button type="button" class="only" data-act="fieldup" aria-label="Move up">${sign("up")}</button><button type="button" class="only" data-act="fieldoff" aria-label="Remove field">${sign("close")}</button></div>`;
function newIndex(f, loose) {
  const names = f.getAll("field").map(x => x.trim()), ways = f.getAll("way"), key = new Map(), more = {}, at = f.get("at") || "db.collection", check = (ok, field, text, nth) => { if (!ok && !loose) throw Object.assign(wrongField(field, text), { nth }) };
  let ttl; try { ttl = dbTimeOf(f, "ttl") } catch (e) { if (!loose) throw e }
  names.forEach((n, i) => { if (!n) return; check(!key.has(n), "field", `The field ${n} is there twice.`, i); key.set(n, /^-?1$/.test(ways[i]) ? +ways[i] : ways[i]) });
  check(key.size, "field", "Name at least one field."); if (!key.size) key.set("field", 1);
  check(ttl === undefined || key.size === 1, "ttl", "Documents can only expire by an index on one field.");
  for (const k of ["unique", "sparse", "hidden"]) if (f.get(k)) more[k] = true;
  if (ttl !== undefined) more.expireAfterSeconds = ttl;
  const part = f.get("part").trim();
  if (part) { try { more.partialFilterExpression = parseDoc(part, "The filter") } catch (e) { check(false, "part", e.message) } check(!more.sparse, "part", "An index is either sparse or has a condition, not both.") }
  return { at, key, more };
}
/** `arg`: fields as text, then | and the collection. Either may be missing. */
function openNewIndex(arg = "") {
  const cut = arg.lastIndexOf("|"), text = cut < 0 ? arg : arg.slice(0, cut), at = cut < 0 ? where() === "collections" ? ns() : "" : arg.slice(cut + 1);
  let key = [["", 1]];
  if (text) key = [...parseDoc(text, "The list of fields")].map(([k, v]) => [k, v?.valueOf()]);
  const colls = at ? [] : DBP.one.colls.filter(c => !["view"].includes(kindFor(c))).map(c => `${DBP.one.name}.${c.name}`);
  dbAsk("New index", `${at ? `<p class="help">On <b>${esc(at)}</b></p><input type="hidden" name="at" value="${esc(at)}">` : `<label>Collection<select name="at" data-dbfields>${colls.map(c => `<option value="${esc(c)}">${esc(refs(c)[1])}</option>`).join("")}</select></label>`}
<fieldset class="db-fieldset"><legend>Fields</legend><div id="db-rows">${key.map(([k, v]) => dbField(k, v)).join("")}</div><datalist id="db-fields"></datalist><div>${btn("fieldadd", "Add field", "small")}</div><p class="help">The order counts: put fields that are compared with one value first, then the one you sort by, then ranges.</p></fieldset>
<label class="check"><input type="checkbox" name="unique"><span>Unique<span class="help">Refuses two documents with the same value.</span></span></label>
<details><summary>More options</summary><div class="db-more-options">${dbTime("ttl", "Delete documents after", "Counted from the time in the field. For an index on one field.")}<label>Only documents that match<input class="mono" name="part" placeholder='{ status: "open" }' autocomplete="off" spellcheck="false"><span class="help">A smaller index, for queries with the same condition.</span></label><div class="db-form"><label class="check"><input type="checkbox" name="sparse"><span>Sparse<span class="help">Leaves out documents without the field.</span></span></label><label class="check"><input type="checkbox" name="hidden"><span>Hidden<span class="help">Kept up to date, but no query uses it until you show it.</span></span></label></div></div></details>${dbPreview()}`, "Create index", async f => {
    const { at, key, more } = newIndex(f);
    addIndex(at, key, more);
    if (where() === "collections") { S.tab = "indexes"; await part() } else if (dbAt()) { toTab("indexes"); await again() }
  });
  dlg.shell = f => { const { at, key, more } = newIndex(f, true); return `use ${refs(at)[0]}\ndb.getCollection(${JSON.stringify(refs(at)[1])}).createIndex(${show(key)}${Object.keys(more).length ? `, ${show(more)}` : ""})` };
  $("[name=field]", dlg).focus();
  dbDrawShell(); suggestFields(at || colls[0]);
}
/** The fields that some documents have, for the person to choose from. */
async function suggestFields(at) {
  if (!at) return;
  const [db, coll] = refs(at), docs = await may(cmd(db, { aggregate: coll, pipeline: [{ $sample: { size: 40 } }], cursor: { batchSize: 40 }, maxTimeMS: 3000 }).then(r => { if (Number(r.cursor.id)) may(cmd(db, { killCursors: coll, cursors: [r.cursor.id] })); return r.cursor.firstBatch })), names = new Set();
  const add = (d, before) => { for (const [k, v] of d) { names.add(before + k); if (v instanceof Map && before.split(".").length < 4) add(v, `${before}${k}.`) } };
  (docs || []).forEach(d => add(d, ""));
  const l = $("#db-fields"); if (l) l.innerHTML = [...names].filter(n => n !== "_id").sort().slice(0, 200).map(n => `<option>${esc(n)}</option>`).join("");
}
document.addEventListener("change", e => { if (e.target.matches("[data-dbfields]")) suggestFields(e.target.value) });

// ---- what the buttons do ----
Object.assign(ACT, {
  dbsort: a => { const [which, k] = a.split(" "), s = DBP.sort[which]; DBP.sort[which] = [k, s[0] === k ? -s[1] : ["name", "coll"].includes(k) ? 1 : -1]; redrawRows(); $(`[data-act=dbsort][data-arg="${a}"]`)?.focus() },
  dbonly: a => { const [which, k] = a.split(" "); DBP.only[which] = k; $$(`[data-act=dbonly]`).forEach(b => b.setAttribute("aria-pressed", b.dataset.arg === a)); redrawRows() },
  dbclear: which => { DBP.find[which] = ""; redrawRows(); const i = $(`#db-find-${which}`); i.value = ""; i.focus() },
  dbtab: a => { toTab(a); draw(); $("[role=tab][aria-selected=true]")?.focus() },
  dbsystem: () => { DBP.system = true; draw() },
  dbindexes: a => { location.hash = dbHref(a, "indexes") },
  openindexes: a => { location.hash = hrefTo("collections", ...refs(a), "indexes") },
  newdb: () => openNewCollection("", true),
  newcoll: a => openNewCollection(a || S.db || ""),
  newindex: openNewIndex,
  fieldadd: () => { $("#db-rows").insertAdjacentHTML("beforeend", dbField()); $$("[name=field]", dlg).at(-1).focus(); dbDrawShell() },
  fieldoff: (_, b) => { if ($$(".db-field", dlg).length > 1) b.closest(".db-field").remove(); else $("[name=field]", dlg).value = ""; dbDrawShell(); $$("[name=field]", dlg).at(-1).focus() },
  fieldup: (_, b) => { const r = b.closest(".db-field"); r.previousElementSibling?.before(r); dbDrawShell(); b.focus() },
  renamecoll: a => {
    const [db, coll] = refs(a);
    dbAsk("Rename collection", `<p class="help">Programs that use the old name won't find it any more.</p><label>New name<input name="to" value="${esc(coll)}" autocomplete="off" spellcheck="false"></label>`, "Rename", async f => {
      const to = f.get("to").trim();
      collName(to, "to");
      if (to === coll) return;
      await cmd("admin", { renameCollection: a, to: `${db}.${to}` }).catch(e => { throw e.code === 48 ? wrongField("to", `There is already a collection named ${to}.`) : e });
      delete D.colls[db]; if (ns() === a) S.coll = to;
      await again(); say(`Renamed to ${to}.`);
    }, {});
    $("[name=to]", dlg).select();
  },
  dropcoll: a => {
    const [db, coll] = a ? refs(a) : [S.db, S.coll], here = where() === "databases" && DBP.one?.colls.find(c => c.name === coll), view = here ? here.type === "view" : kindOf() === "view", n = here ? here.stats?.count : D.stats?.count;
    dbSure(`Delete ${esc(`${db}.${coll}`)}?`, view ? "The documents that it shows stay where they are." : `${n == null ? "All its documents" : `${many(n, "document")}`} and all its indexes are deleted. This can't be undone.`, coll, "Delete", async () => { await cmd(db, { drop: coll }); D.stale = true; if (S.db === db && S.coll === coll) select(S.db, ""); delete D.colls[db]; await again(); say(`${coll} deleted.`) });
  },
  dropdb: a => {
    const s = (DBP.one?.name === a && dbAt() ? DBP.one : DBP.all.find(d => d.name === a))?.stats;
    dbSure(`Delete the database ${esc(a)}?`, `${s ? `${collsText(plainColls(s), Number(s.views))} with ${many(s.objects, "document")}` : "All its collections"} and all indexes are deleted. This can't be undone.`, a, "Delete database", async () => { await cmd(a, { dropDatabase: 1 }); D.stale = true; delete D.colls[a]; D.open.delete(a); if (S.db === a) select("", ""); if (dbAt()) history.pushState(null, "", "#databases"); await again(); say(`Database ${a} deleted.`) });
  },
  hideindex: async a => { const [at, name] = JSON.parse(a), [db, coll] = refs(at), i = (where() === "databases" ? DBP.one.indexes : D.ix).find(i => i.name === name && (!i.coll || i.coll === coll)); await cmd(db, { collMod: coll, index: { name, hidden: !i.hidden } }); await again(); say(i.hidden ? `Queries may use ${name} again.` : `Queries no longer use ${name}. It is still kept up to date.`) },
  dropindex: a => {
    const [at, name] = JSON.parse(a), [db, coll] = refs(at), i = (where() === "databases" ? DBP.one.indexes : D.ix).find(i => i.name === name && (!i.coll || i.coll === coll));
    ask("Delete this index?", `<pre>${esc(name)}</pre><p>${Number(i.uses) ? `It was used ${many(i.uses, "time")} since the server started. Queries that need it will get slower.` : i.unique ? "Without it, two documents may have the same value." : "Nothing has used it since the server started."}${i.hidden ? "" : " To try first how queries do without it, hide it."}</p>`, "Delete index", async () => { await cmd(db, { dropIndexes: coll, index: name }); await again(); say("Index deleted.") }, "danger");
  },
});
