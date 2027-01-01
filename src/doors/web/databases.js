"use strict";
// The databases, what is in each of them, and their indexes; making, renaming and deleting all of these. The page of one collection is in
// explorer.js; it has its list of indexes from here.

/** At most as many as somebody reads. */
const MOST_DBS = 200, MOST_COLLS = 1000;
/** What these pages show. `find`, `sort` and `only` are what the person chose for each list. */
const DBP = { all: [], one: null, system: false, open: new Set(), inside: {}, find: {}, sort: { dbs: ["size", -1], colls: ["size", -1], indexes: ["size", -1] }, only: { colls: "all", indexes: "added" } };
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
  for (const n of DBP.open) if (!names.includes(n)) DBP.open.delete(n);
  await Promise.all([...DBP.open].map(n => may(peekInto(n))));
}
/** What is in a database, for its row in the list of all. */
async function peekInto(db) {
  const all = (await list(db, { listCollections: 1, nameOnly: true, authorizedCollections: true, cursor: { batchSize: 10000 } })).filter(c => !c.name.startsWith("system.") || c.name === "system.profile"), names = all.filter(c => c.type !== "view").slice(0, 100).map(c => c.name);
  const size = new Map((await ofEach(db, names, coll => [{ $collStats: { storageStats: {} } }, { $project: { _id: 0, coll: { $literal: coll }, s: "$storageStats" } }])).map(s => [s.coll, s.s]));
  DBP.inside[db] = all.map(c => ({ ...c, stats: size.get(c.name), use: c.type === "view" ? null : useOf(db, c.name) })).sort((a, b) => sizeOf(b.stats) - sizeOf(a.stats) || (a.name < b.name ? -1 : 1));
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
const dbSize = (data, index, most) => `<td class="n db-size"><span>${dbSplit(data, index, most)}<span>${size(data + index)}</span></span></td>`;
const dbCount = n => n == null ? '<span class="help">–</span>' : `<span title="${num(n)}">${n < 1e7 ? num(n) : short(Number(n))}</span>`;
/** The numbers on top of a page, in one frame. The first says what takes the room, as a bar. */
const dbFigure = (name, value, help = "") => `<div><span>${name}</span><b>${value}</b>${help ? `<span class="help">${help}</span>` : ""}</div>`;
const dbSince = () => DBP.up ? `since the server started ${span(DBP.up)} ago` : "since the server started";

/** How many collections there are; the server counts the views among them. */
const plainColls = s => Number(s?.collections || 0) - Number(s?.views || 0);
const collsText = (n, views) => `${many(n, "collection")}${views ? ` and ${many(views, "view")}` : ""}`;

// ---- all databases ----
const DB_COLOURS = 4, MOST_INSIDE = 8;
function storageCard(own) {
  const all = [...own].sort((a, b) => b.size - a.size).filter(d => d.size), sum = all.reduce((n, d) => n + d.size, 0), fs = own.find(d => Number(d.stats?.fsTotalSize))?.stats;
  const parts = all.length <= DB_COLOURS + 1 ? all : [...all.slice(0, DB_COLOURS), { name: "", size: all.slice(DB_COLOURS).reduce((n, d) => n + d.size, 0), n: all.length - DB_COLOURS }];
  const index = own.reduce((n, d) => n + Number(d.stats?.indexSize || 0), 0);
  return `<section class="db-store"><div class="db-store-sum"><span class="help">Storage in use</span><b>${size(sum)}</b><span class="help">${[fs && `${size(fs.fsTotalSize - fs.fsUsedSize)} free on the disk`, `${size(index)} of indexes in memory`].filter(Boolean).map(t => `<span>${t}</span>`).join("")}</span></div>
${split(parts.map(d => ({ value: d.size, name: d.name ? `<a href="${dbHref(d.name)}">${esc(plain(d.name))}</a>` : many(d.n, "other"), text: `${size(d.size)} <span class="help">${d.size / sum < .001 ? "under 0.1" : num(100 * d.size / sum, d.size / sum < .01 ? 1 : 0)}%</span>` })))}</section>`;
}
/** The collections of a database as rows below its own, the largest first. */
function insideRows(d, most) {
  const all = DBP.inside[d.name] || [], at = c => esc(`${d.name}.${c.name}`);
  return all.slice(0, MOST_INSIDE).map(c => `<tr class="db-inside" data-act="open" data-arg="${at(c)}"><td><span class="db-name">${sign(DB_KIND_SIGN[kindFor(c)])}<span><button type="button" class="link" data-act="open" data-arg="${at(c)}">${esc(plain(c.name))}</button><span class="help db-brief">${c.stats ? `${many(c.stats.count || 0, "document")} · ${size(sizeOf(c.stats))}` : "View"}</span></span></span></td><td class="n"></td><td class="n">${dbCount(c.stats?.count)}</td>${c.stats ? dbSize(Number(c.stats.storageSize || 0), Number(c.stats.totalIndexSize || 0), most) : '<td class="n"><span class="help">–</span></td>'}<td class="n">${dbCount(c.use?.r)}</td><td class="n">${dbCount(c.use?.w)}</td><td></td></tr>`).join("")
    + (all.length > MOST_INSIDE || !all.length ? `<tr class="db-inside db-rest"><td colspan="7">${all.length ? `<a href="${dbHref(d.name)}">All ${num(all.length)} collections</a>` : "There is no collection that your user may see."}</td></tr>` : "");
}
function dbRows() {
  const all = DBP.all.filter(d => (DBP.system || !d.system) && dbMatches("dbs", d.name)), most = Math.max(1, ...all.map(d => sizeOf(d.stats)));
  const rows = dbSorted("dbs", all, { name: d => d.name.toLowerCase(), colls: d => plainColls(d.stats), docs: d => Number(d.stats?.objects || 0), size: d => sizeOf(d.stats), reads: d => d.use?.r || 0, writes: d => d.use?.w || 0 });
  return dbTable("dbs", [["Database", "name"], ["Collections", "colls", "n"], ["Documents", "docs", "n"], ["Storage", "size", "n"], ["Reads", "reads", "n"], ["Writes", "writes", "n"], ["", ""]], rows.map(d => {
    const on = DBP.open.has(d.name), name = esc(plain(d.name));
    return `<tr data-act="goto" data-arg="${esc(dbHref(d.name).slice(1))}" class="${on ? "db-opened" : ""}"><td><span class="db-name"><button type="button" class="only ghost small db-peek" data-act="dbpeek" data-arg="${esc(d.name)}" aria-expanded="${on}" aria-label="Collections in ${name}">${sign("next")}</button>${sign("databases")}<span><a href="${dbHref(d.name)}">${name}</a><span class="help db-brief">${d.stats ? `${many(d.stats.objects, "document")} · ${size(sizeOf(d.stats))}` : ""}</span></span>${d.system ? badge("System") : ""}</span></td><td class="n">${dbCount(d.stats && plainColls(d.stats))}</td><td class="n">${dbCount(d.stats?.objects)}</td>${dbSize(Number(d.stats?.storageSize || 0), Number(d.stats?.indexSize || 0), most)}<td class="n">${dbCount(d.use?.r)}</td><td class="n">${dbCount(d.use?.w)}</td><td class="db-end">${dbMenu(`Actions for ${esc(plain(d.name))}`, [["goto", dbHref(d.name).slice(1), "collections", "Open"], ["dbindexes", d.name, "index", "Show indexes"], ["copy", d.name, "copy", "Copy name"], ...d.system ? [] : [["newcoll", d.name, "plus", "New collection"], null, ["dropdb", d.name, "trash", "Delete database", "danger"]]])}</td></tr>${on ? insideRows(d, most) : ""}`;
  }), dbNothing("dbs", "database", "Your user may not see any database."));
}
const dbLegend = () => `<span class="db-legend"><span><i class="c0"></i>Data</span><span><i class="c2"></i>Indexes</span></span>`;
function databasesList() {
  const own = DBP.all.filter(d => !d.system), system = DBP.all.length - own.length, of = k => own.reduce((n, d) => n + Number(d.stats?.[k] || 0), 0);
  const top = head("Databases", own.length ? `${many(own.length, "database")} with ${collsText(of("collections") - of("views"), of("views"))}, ${many(of("objects"), "document")} in all` : "Each holds collections of documents.", signBtn("reload", "refresh", "Refresh") + btn("newdb", sign("plus") + "New database", "main"));
  if (!own.length && !DBP.system) return top.replace(/<button[^>]*data-act="newdb".*?<\/button>/, "") + empty("databases", "No databases yet", "Programs make them by adding documents. You can also start here, with a name and a first collection.", btn("newdb", sign("plus") + "New database", "main") + btn("connect", "Connect a program") + (system ? btn("dbsystem", "Show system databases") : ""));
  return top + (of("storageSize") ? storageCard(own) : "") + `<section class="db-card"><div class="toolbar">${dbFinder("dbs", "Find a database")}<span class="grow"></span>${dbLegend()}${system ? `<label class="check"><input type="checkbox" data-dbsystem ${DBP.system ? "checked" : ""}>System databases</label>` : ""}</div><div id="db-dbs">${dbRows()}</div></section><p class="help db-note">Reads and writes count the commands of programs ${dbSince()}.${D.dbs.length > MOST_DBS ? ` These are the first ${MOST_DBS} of ${num(D.dbs.length)} databases.` : ""}</p>`;
}

// ---- one database ----
const DB_TELLS = {
  view: c => `View${c.options?.viewOn ? ` of ${esc(plain(c.options.viewOn))}` : ""}`,
  series: c => `Time series${c.options?.timeseries ? ` by ${esc(plain(c.options.timeseries.timeField))}` : ""}${c.options?.expireAfterSeconds != null ? `, kept for ${span(Number(c.options.expireAfterSeconds))}` : ""}`,
  capped: c => `Capped at ${size(c.options?.size ?? c.stats?.maxSize ?? 0)}${c.options?.max || c.stats?.max > 0 ? ` or ${many(Number(c.options?.max || c.stats.max), "document")}` : ""}`,
  clustered: () => "Clustered by _id", plain: () => "",
};
const DB_KIND_NAME = { plain: "Standard" };
const DB_KIND_SIGN = { plain: "collections", view: "view", series: "clock", capped: "capped", clustered: "clustered" };
function collRows() {
  const one = DBP.one, only = DBP.only.colls, all = one.colls.filter(c => dbMatches("colls", c.name) && (only === "all" || (only === "views") === (c.type === "view"))), data = c => Number(c.stats?.storageSize || 0), most = Math.max(1, ...all.map(c => sizeOf(c.stats)));
  const rows = dbSorted("colls", all, { name: c => c.name.toLowerCase(), docs: c => Number(c.stats?.count || 0), avg: c => Number(c.stats?.avgObjSize || 0), size: c => sizeOf(c.stats), indexes: c => Number(c.stats?.nindexes || 0), reads: c => c.use?.r || 0, writes: c => c.use?.w || 0 });
  return dbTable("colls", [["Collection", "name"], ["Type", ""], ["Documents", "docs", "n"], ["Average", "avg", "n"], ["Storage", "size", "n"], ["Indexes", "indexes", "n"], ["Reads", "reads", "n"], ["Writes", "writes", "n"], ["", ""]], rows.map(c => {
    const at = `${one.name}.${c.name}`, k = kindFor(c), s = c.stats, checked = c.options?.validator && Object.keys(c.options.validator).length && c.options.validationLevel !== "off", tells = [DB_TELLS[k](c) || DB_KIND_NAME[k], checked && "checks documents"].filter(Boolean).join(", ");
    return `<tr data-act="open" data-arg="${esc(at)}"><td><span class="db-name">${sign(DB_KIND_SIGN[k])}<span><button type="button" class="link" data-act="open" data-arg="${esc(at)}">${esc(plain(c.name))}</button>${k === "plain" && !checked ? "" : `<span class="help db-brief db-what">${tells}</span>`}${s ? `<span class="help db-brief">${[s.count != null && many(s.count, "document"), size(sizeOf(s))].filter(Boolean).join(" · ")}</span>` : ""}</span></span></td><td class="db-type help"><span class="cut" title="${tells}">${tells}</span></td><td class="n">${dbCount(s ? s.count : null)}</td><td class="n">${s?.avgObjSize ? size(s.avgObjSize) : '<span class="help">–</span>'}</td>${s ? dbSize(data(c), Number(s.totalIndexSize), most) : '<td class="n"><span class="help">–</span></td>'}<td class="n">${dbCount(s?.nindexes)}</td><td class="n">${dbCount(c.use?.r)}</td><td class="n">${dbCount(c.use?.w)}</td><td class="db-end">${dbMenu(`Actions for ${esc(plain(c.name))}`, [["open", at, "collections", k === "view" ? "Open view" : "Open documents"], k !== "view" && ["openindexes", at, "index", "Show indexes"], !one.system && k !== "view" && ["newindex", `|${at}`, "plus", "New index"], ["copy", at, "copy", "Copy name"], null, !one.system && k !== "view" && ["dbimport", at, "upload", "Import a file"], ["dbexport", `json ${at}`, "download", "Export as JSON"], ["dbexport", `csv ${at}`, "download", "Export as CSV"], ...one.system ? [] : [null, k !== "series" && k !== "view" && ["renamecoll", at, "edit", "Rename"], ["dropcoll", at, "trash", k === "view" ? "Delete view" : "Delete collection", "danger"]]])}</td></tr>`;
  }), dbNothing("colls", "collection", "There is nothing of this kind."));
}
/** Whether an index is only a cost: nothing has read by it for a day or longer, and it upholds nothing. */
const idleIndex = i => i.uses != null && Date.now() - i.since > 864e5 && !Number(i.uses) && i.name !== "_id_" && !i.unique && i.expireAfterSeconds == null && !i.clustered;
const DB_WAYS = { 1: "↑", "-1": "↓" };
/** The fields as they were asked for: of an index of words the server tells names of its own, and the fields as weights. */
const askedKey = i => i.weights ? Object.fromEntries(Object.entries(i.key).flatMap(([k, v]) => k === "_fts" ? Object.keys(i.weights).map(w => [w, "text"]) : k === "_ftsx" ? [] : [[k, v]])) : i.key;
const indexKey = key => `<span class="db-chips">${(key instanceof Map ? [...key] : Object.entries(key)).map(([f, v]) => `<code title="${esc(f)}">${esc(plain(f))} <b>${DB_WAYS[v?.valueOf()] || esc(String(v?.valueOf()))}</b></code>`).join("")}</span>`;
const indexTraits = i => [i.unique && "Unique", i.sparse && "Sparse", i.partialFilterExpression && "Partial", i.expireAfterSeconds != null && `Expires after ${span(Number(i.expireAfterSeconds))}`, i.collation && `Collation ${esc(i.collation.locale)}`].filter(Boolean).map(t => badge(t)).join("") + (i.hidden ? badge("Hidden") : "");
/** Rows of indexes. `coll`: those of one collection, on its own page. Those of a database stand below the collection that they belong to. */
function indexRows(all, coll, system) {
  const most = Math.max(1, ...all.map(i => Number(i.size || 0))), making = [...D.building].map(b => [b.slice(0, b.lastIndexOf(" ")), b.slice(b.lastIndexOf(" ") + 1)]).filter(([at]) => coll ? at === coll : refs(at)[0] === DBP.one?.name);
  const rows = dbSorted("indexes", all, { name: i => i.name.toLowerCase(), size: i => Number(i.size || 0), uses: i => Number(i.uses || 0) });
  const building = ([at, name]) => `<tr><td><span class="db-name">${sign("index")}<b>${esc(name)}</b></span></td><td>${state("info", "Building")}</td><td class="n"></td><td class="n"></td><td></td></tr>`;
  const row = i => {
    const at = coll || `${DBP.one.name}.${i.coll}`, id = JSON.stringify([at, i.name]), base = i.name === "_id_";
    return `<tr class="${i.hidden ? "db-dim" : ""}"><td><span class="db-name">${sign("index")}<span>${indexKey(askedKey(i))}<b class="db-iname">${esc(plain(i.name))}</b><span class="help db-brief">${[i.size != null && size(i.size), !base && i.uses != null && (Number(i.uses) ? `used ${many(i.uses, "time")}` : idleIndex(i) && "never used")].filter(Boolean).join(" · ")}</span>${base ? "" : `<span class="db-traits db-brief db-badges">${indexTraits(i)}</span>`}</span></span></td><td><span class="db-traits">${base ? '<span class="help">Built in</span>' : indexTraits(i)}</span></td><td class="n db-size"><span>${Number(i.size) ? `<span class="db-split"><i class="c2" data-width="${100 * Number(i.size) / most}"></i></span>` : ""}<span>${i.size != null ? size(i.size) : "–"}</span></span></td><td class="n">${i.uses == null ? "–" : Number(i.uses) ? num(i.uses) : idleIndex(i) ? state("warn", "Never") : "0"}</td><td class="db-end">${dbMenu(`Actions for ${esc(plain(i.name))}`, [["copy", `db.getCollection(${JSON.stringify(refs(at)[1])}).createIndex(${show(askedKey(i))}${Object.keys(indexOptions(i)).length ? `, ${show(indexOptions(i))}` : ""})`, "copy", "Copy as command"], ["copy", i.name, "copy", "Copy name"], ...base || system ? [] : [["hideindex", id, i.hidden ? "view" : "hide", i.hidden ? "Show to queries again" : "Hide from queries"], null, ["dropindex", id, "trash", "Delete index", "danger"]]])}</td></tr>`;
  };
  let out;
  if (coll) out = [...making.map(building), ...rows.map(row)];
  else {
    // the groups stand in the order of what sorts the rows: the sum of their sizes or uses, or their names
    const groups = new Map(), [by, way] = DBP.sort.indexes, sum = (all, k) => all.reduce((n, i) => n + Number(i[k] || 0), 0);
    for (const [at] of making) groups.set(refs(at)[1], []);
    for (const i of rows) { if (!groups.has(i.coll)) groups.set(i.coll, []); groups.get(i.coll).push(i) }
    const order = [...groups].sort(([a, x], [b, y]) => (by === "name" ? 0 : (sum(x, by) - sum(y, by)) * way) || (a < b ? -1 : 1) * (by === "name" ? way : 1));
    out = order.flatMap(([name, all]) => { const at = `${DBP.one.name}.${name}`; return [`<tr class="db-group"><td colspan="5"><span><button type="button" class="link" data-act="openindexes" data-arg="${esc(at)}">${esc(plain(name))}</button><span class="help">${many(all.length, "index").replace("indexs", "indexes")}, ${size(sum(all, "size"))}</span>${system ? "" : `<button type="button" class="ghost small" data-act="newindex" data-arg="${esc(`|${at}`)}" aria-label="New index on ${esc(plain(name))}">${sign("plus")}Add</button>`}</span></td></tr>`, ...making.filter(([m]) => m === at).map(building), ...all.map(row)] });
  }
  return dbTable("indexes", [["Index", "name"], ["Properties", ""], ["Size", "size", "n"], ["Times used", "uses", "n"], ["", ""]], out, dbNothing("indexes", "index", "There is no index of this kind."));
}
const indexOptions = i => Object.fromEntries(["unique", "sparse", "expireAfterSeconds", "partialFilterExpression", "collation", "weights", "hidden"].filter(k => i[k] != null && i[k] !== false && (k !== "weights" || Object.values(i[k]).some(w => Number(w) !== 1))).map(k => [k, i[k]]));
const INDEX_PICKS = { added: ["Added", i => i.name !== "_id_"], all: ["All", () => true], idle: ["Never used", idleIndex], unique: ["Unique", i => i.unique], expiring: ["Expiring", i => i.expireAfterSeconds != null] };
/** The parts above the rows, for the indexes of a database and for those of a collection. */
function indexesPart(all, coll, system) {
  if (DBP.only.indexes === "added" && !all.some(INDEX_PICKS.added[1])) DBP.only.indexes = "all";
  const n = Object.fromEntries(Object.entries(INDEX_PICKS).map(([k, [t, f]]) => [k, [t, all.filter(f).length]]).filter(([k, [, n]]) => n || k === "all" || k === DBP.only.indexes));
  const lazy = all.filter(idleIndex);
  return (lazy.length ? alert(`<b>${many(lazy.length, "index")}`.replace("indexs", "indexes") + ` ${lazy.length === 1 ? "was" : "were"} never used in a day or longer.</b> ${lazy.length === 1 ? "It takes" : "They take"} ${size(lazy.reduce((n, i) => n + Number(i.size || 0), 0))} of memory, and time on every write. Hide one first to see whether anything misses it.`, "warn").replace("</div></div>", `</div>${DBP.only.indexes === "idle" ? "" : btn("dbidle", lazy.length === 1 ? "Show it" : "Show them", "small")}</div>`) : "")
    + `<section class="db-card"><div class="toolbar">${dbFinder("indexes", "Find an index or a field")}${dbPicks("indexes", n)}<span class="grow"></span>${system ? "" : btn("newindex", sign("plus") + "New index", "", coll ? `|${coll}` : "")}</div><div id="db-indexes">${shownIndexes(all, coll, system)}</div></section><p class="help">Indexes are kept in memory. Uses count from when the server started or the index was made.</p>`;
}
const shownIndexes = (all, coll, system) => indexRows(all.filter(i => INDEX_PICKS[DBP.only.indexes][1](i) && dbMatches("indexes", i.name, i.coll || "", Object.keys(askedKey(i)).join(" "))), coll, system);
function databasePage() {
  const { name, stats: s, colls, indexes, system, there } = DBP.one, views = colls.filter(c => c.type === "view").length;
  const menu = dbMenu(`Actions for ${esc(plain(name))}`, [["copy", name, "copy", "Copy name"], ["reload", "", "refresh", "Refresh"], ...system || !there ? [] : [null, ["dropdb", name, "trash", "Delete database", "danger"]]], { text: `${sign("more")}<span class="hidden">Actions for ${esc(name)}</span>`, cls: "only" });
  const top = `<div class="head"><div><h1 class="cut">${esc(plain(name))}</h1><p>${system ? "A database of the server itself. It can be read here, not changed." : `Database with ${collsText(colls.length - views, views)}`}</p></div><div class="row">${menu}${system ? "" : btn("newcoll", sign("plus") + "New collection", "main", name)}</div></div>`;
  if (!colls.length) return (there ? top.replace(/<button[^>]*data-act="newcoll".*?<\/button>/, "") : "") + `<div class="empty"><span class="mark">${sign("collections")}</span>${there ? "<h2>No collections</h2>" : `<h1>There is no database named ${esc(plain(name))}</h1>`}<p class="help">${system ? "There is nothing here that your user may see." : "A database appears with its first collection, and disappears with its last."}</p><div class="row">${system ? "" : btn("newcoll", sign("plus") + "New collection", "main", name)}${there ? "" : '<a class="btn" href="#databases">All databases</a>'}</div></div>`;
  const use = useOf(name), tabs = { collections: ["Collections", colls.length], indexes: ["Indexes", indexes.length] };
  const data = Number(s?.storageSize || 0), index = Number(s?.indexSize || 0), time = DBP.up ? `in ${span(DBP.up)}` : "";
  const over = `<section class="db-over"><div class="db-over-store"><span>Storage</span><b>${s ? size(data + index) : "–"}</b>${s ? split([{ name: "Data on disk", value: data, text: size(data), color: 0 }, { name: "Indexes in memory", value: index, text: size(index), color: 2 }]) : ""}</div>${dbFigure("Documents", s ? dbCount(s.objects) : "–", s && Number(s.objects) ? `${size(s.avgObjSize)} each` : "")}${use ? dbFigure("Reads", dbCount(use.r), time) + dbFigure("Writes", dbCount(use.w), time) : ""}</section>`;
  return top
    + `<div class="tabs" role="tablist">${Object.entries(tabs).map(([k, [t, n]]) => `<button type="button" role="tab" id="db-tab-${k}" aria-controls="db-panel" tabindex="${dbTab() === k ? 0 : -1}" data-act="dbtab" data-arg="${k}" aria-selected="${dbTab() === k}">${t}<span class="db-count">${num(n)}</span></button>`).join("")}</div>`
    + `<div class="db-panel" role="tabpanel" id="db-panel" aria-labelledby="db-tab-${dbTab()}">` + (dbTab() === "indexes" ? indexesPart(indexes, "", system) : over + `<section class="db-card"><div class="toolbar">${dbFinder("colls", "Find a collection")}${views ? dbPicks("colls", { all: ["All", colls.length], collections: ["Collections", colls.length - views], views: ["Views", views] }) : ""}<span class="grow"></span>${dbLegend()}</div><div id="db-colls">${collRows()}</div></section>${colls.length > MOST_COLLS ? `<p class="help">Sizes are shown for the first ${num(MOST_COLLS)} collections.</p>` : ""}`) + "</div>";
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
/** Of each kind: its name, a line about it, and what else is good to know before choosing it. */
const DB_NEW = {
  plain: ["Standard", "Documents of any shape", ["The right choice for nearly everything.", "Keeps every document until it is deleted."]],
  series: ["Time series", "Measurements over time, stored small", ["For metrics, sensors and events.", "Every document needs a field with its time.", "Old measurements can be deleted by themselves."]],
  capped: ["Capped", "Only the newest, up to a size", ["For logs and recent activity.", "When it is full, the oldest documents go."]],
  clustered: ["Clustered", "Stored in the order of _id", ["For reading by _id, or by ranges of it.", "Needs no index on _id beside it, which saves memory."]],
  view: ["View", "What a pipeline makes of a collection", ["Always shows the documents as they are now.", "Holds nothing itself, and can't be written to."]],
};
const dbKindTells = k => `<h3>${sign(DB_KIND_SIGN[k])}${DB_NEW[k][0]}</h3><ul>${DB_NEW[k][2].map(t => `<li>${sign("tick")}${t}</li>`).join("")}</ul>`;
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
/** A form at the left, and beside it what it comes to: `tells`, and the same as a command. */
const dbTwo = (form, tells) => `<div class="db-two"><div>${form}</div><aside>${tells}<div class="code"><div><span>The same in the shell</span>${btn("dbshellcopy", sign("copy") + "Copy", "small")}</div><pre id="db-shell" tabindex="0"></pre></div></aside></div>`;
/** Shows below a form what it does, as a command. */
function dbDrawShell() { const form = $("form", dlg), at = $("#db-shell", dlg); if (!form || !at) return; const f = new FormData(form); at.textContent = dlg.shell(f); dlg.tells?.(f) }
/** A dialog that says below a field what is wrong with it. */
function dbAsk(title, body, yes, done, more = { shape: "sheet" }) {
  dlg.tells = null;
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
  dbAsk(first ? "New database" : "New collection", dbTwo(`<div class="db-form">${known ? `<input type="hidden" name="db" value="${esc(db)}">` : `<label>Database<input name="db" list="dbs" value="${esc(first ? "" : db)}" autocomplete="off" spellcheck="false">${first ? "" : `<datalist id="dbs">${D.dbs.filter(d => !HIDDEN.has(d)).map(d => `<option>${esc(d)}</option>`).join("")}</datalist>`}</label>`}<label class="${known ? "db-whole" : ""}">${first ? "First collection" : known ? "Name" : "Collection"}<input name="coll" autocomplete="off" spellcheck="false"></label></div>
<fieldset class="db-kinds"><legend>Type</legend><div>${Object.entries(DB_NEW).filter(([k]) => !first || k !== "view").map(([k, [t, help]], i) => `<label>${sign(DB_KIND_SIGN[k])}<span><b>${t}</b><span class="help">${help}</span></span><input type="radio" name="kind" value="${k}" ${i ? "" : "checked"}></label>`).join("")}</div></fieldset><div class="db-form" id="db-more" hidden></div>`, `<div class="db-tells" id="db-kind-tells">${dbKindTells("plain")}</div>`), first ? "Create database" : "Create collection", async f => {
    const { db, coll, o } = newCollection(f);
    if (first && D.dbs.includes(db)) throw wrongField("db", "There is already a database with this name.");
    if ((D.colls[db] || await may(loadColls(db)).then(() => D.colls[db]))?.some(c => c.name === coll)) throw wrongField("coll", `There is already a collection named ${coll}.`);
    await cmd(db, { create: coll, ...o }).catch(e => { throw e.code === 48 ? wrongField("coll", `There is already a collection named ${coll}.`) : e });
    D.stale = true; delete D.colls[db];
    if (where() === "collections") { select(db, coll); await again() } else if (dbAt() === db) await again(); else location.hash = dbHref(db);
    say(first ? `Database ${db} created.` : `${o.viewOn ? "View" : "Collection"} ${coll} created.`);
  }, { shape: "sheet db-wide", help: first ? "A database appears with its first collection." : known ? `In ${esc(plain(db))}` : "" });
  dlg.shell = f => { const { db, coll, o } = newCollection(f, true), { viewOn, pipeline, ...rest } = o; return `use ${db}\n` + (viewOn ? `db.createView(${JSON.stringify(coll)}, ${JSON.stringify(viewOn)}, ${show(pipeline)})` : `db.createCollection(${JSON.stringify(coll)}${Object.keys(rest).length ? `, ${show(rest)}` : ""})`) };
  $(known ? "[name=coll]" : "[name=db]", dlg).focus();
  dbDrawShell();
}
document.addEventListener("change", async e => {
  if (e.target.name !== "kind" || !e.target.closest(".db-kinds")) return;
  const more = $("#db-more", dlg), part = DB_NEW_PARTS[e.target.value];
  $("#db-kind-tells", dlg).innerHTML = dbKindTells(e.target.value);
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
// ---- what an index will be good for ----
/** Whether the key `a`, as a list of pairs, begins with `b`, in the same directions or all the other way round. */
const keyStarts = (a, b) => b.length <= a.length && [1, -1].some(way => b.every(([f, v], i) => a[i][0] === f && (typeof v === "number" ? a[i][1] === v * way : a[i][1] === v)));
/** An index that any query may use, and that only makes queries fast. */
const plainIndex = i => !i.partialFilterExpression && !i.sparse && !i.collation && !i.hidden && !i.weights;
const INDEX_FINDS = { text: f => `Searches for words in ${f}`, "2dsphere": f => `Finds places near ${f}, or inside an area`, hashed: f => `Finds one exact value of ${f}, but no ranges and no order` };
function indexTells(key, more, there) {
  const pairs = [...key].filter(([f]) => f), code = f => `<code>${esc(plain(f))}</code>`, and = all => all.map(([f]) => code(f)).join(" and "), out = [];
  for (let i = 0; i < pairs.length && out.length < 5; i++) {
    const [f, v] = pairs[i], before = pairs.slice(0, i);
    if (typeof v !== "number") { out.push(INDEX_FINDS[v](code(f)) + (before.length ? `, with ${and(before)}` : "")); break }
    if (before.length) out.push(`Finds by ${and(before)}, in the order of ${code(f)}`);
    out.push(`Finds by ${and([...before, pairs[i]])}`);
  }
  const is = there.map(i => ({ ...i, pairs: Object.entries(i.key).map(([f, v]) => [f, typeof v === "string" ? v : Number(v)]) })), same = is.find(i => i.pairs.length === pairs.length && i.pairs.every(([f, v], n) => pairs[n][0] === f && pairs[n][1] === v)), special = Object.keys(more).length;
  const covers = !same && !special && is.find(i => plainIndex(i) && keyStarts(i.pairs, pairs)), spare = !same && !special ? is.filter(i => plainIndex(i) && !i.unique && i.expireAfterSeconds == null && i.name !== "_id_" && keyStarts(pairs, i.pairs)) : [];
  const note = !pairs.length ? "" : same ? alert(`There is already an index on these fields: ${code(same.name)}.`, "warn") : covers ? alert(`The index ${code(covers.name)} begins with these fields, so it helps the same queries already.`, "warn") : spare.length ? alert(`After this, ${spare.map(i => code(i.name)).join(" and ")} can go: the new index helps the same queries.`, "info") : "";
  return `<h3>${sign("search")}Queries it helps</h3>${out.length ? `<ul>${out.map(t => `<li>${sign("tick")}<span>${t}</span></li>`).join("")}</ul>` : '<p class="help">Name a field to see them.</p>'}${more.partialFilterExpression ? '<p class="help">Only for queries that ask for the same condition.</p>' : ""}${more.hidden ? '<p class="help">None while it is hidden.</p>' : ""}${note}`;
}
/** `arg`: fields as text, then | and the collection. Either may be missing. */
function openNewIndex(arg = "") {
  const cut = arg.lastIndexOf("|"), text = cut < 0 ? arg : arg.slice(0, cut), at = cut < 0 ? where() === "collections" ? ns() : "" : arg.slice(cut + 1);
  let key = [["", 1]];
  if (text) key = [...parseDoc(text, "The list of fields")].map(([k, v]) => [k, v?.valueOf()]);
  const colls = at ? [] : DBP.one.colls.filter(c => !["view"].includes(kindFor(c))).map(c => `${DBP.one.name}.${c.name}`);
  dbAsk("New index", dbTwo(`${at ? `<input type="hidden" name="at" value="${esc(at)}">` : `<label>Collection<select name="at" data-dbfields>${colls.map(c => `<option value="${esc(c)}">${esc(refs(c)[1])}</option>`).join("")}</select></label>`}
<fieldset class="db-fieldset"><legend>Fields</legend><div id="db-rows">${key.map(([k, v]) => dbField(k, v)).join("")}</div><datalist id="db-fields"></datalist><div>${btn("fieldadd", sign("plus") + "Add field", "small")}</div><p class="help">The order counts: first what is compared with one value, then what you sort by, then ranges.</p></fieldset>
<label class="check"><input type="checkbox" name="unique"><span>Unique<span class="help">Refuses two documents with the same value.</span></span></label>
<details><summary>More options</summary><div class="db-more-options">${dbTime("ttl", "Delete documents after", "Counted from the time in the field. For an index on one field.")}<label>Only documents that match<input class="mono" name="part" placeholder='{ status: "open" }' autocomplete="off" spellcheck="false"><span class="help">A smaller index, for queries with the same condition.</span></label><div class="db-form"><label class="check"><input type="checkbox" name="sparse"><span>Sparse<span class="help">Leaves out documents without the field.</span></span></label><label class="check"><input type="checkbox" name="hidden"><span>Hidden<span class="help">Kept up to date, but no query uses it until you show it.</span></span></label></div></div></details>`, '<div class="db-tells" id="db-index-tells" aria-live="polite"></div>'), "Create index", async f => {
    const { at, key, more } = newIndex(f);
    addIndex(at, key, more);
    if (where() === "collections") { S.tab = "indexes"; await part() } else if (dbAt()) { toTab("indexes"); await again() }
  }, { shape: "sheet db-wide", help: at ? `On ${esc(plain(at))}` : "" });
  dlg.there = [];
  dlg.tells = f => { const { key, more } = newIndex(f, true), named = f.getAll("field").some(n => n.trim()); $("#db-index-tells", dlg).innerHTML = indexTells(named ? key : new Map(), more, dlg.there) };
  dlg.shell = f => { const { at, key, more } = newIndex(f, true); return `use ${refs(at)[0]}\ndb.getCollection(${JSON.stringify(refs(at)[1])}).createIndex(${show(key)}${Object.keys(more).length ? `, ${show(more)}` : ""})` };
  $("[name=field]", dlg).focus();
  dbDrawShell(); suggestFields(at || colls[0]);
}
/** The fields that some documents have, for the person to choose from. */
async function suggestFields(at) {
  if (!at) return;
  const on = $("form", dlg);
  may(list(refs(at)[0], { listIndexes: refs(at)[1], cursor: { batchSize: 200 } })).then(all => { if (on === $("form", dlg) && $("#db-index-tells", dlg)) { dlg.there = all || []; dbDrawShell() } });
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
  dbpeek: async a => { if (DBP.open.delete(a)) return redrawRows(); if (!DBP.inside[a]) await peekInto(a); DBP.open.add(a); redrawRows() },
  dbshellcopy: () => ACT.copy($("#db-shell", dlg).textContent),
  dbidle: () => { DBP.only.indexes = "idle"; draw() },
  dbimport: a => importDocs(again, a),
  dbexport: a => { const i = a.indexOf(" "), at = a.slice(i + 1); return exportDocs(`${a.slice(0, i)} all`, null, { at, count: DBP.one?.colls.find(c => c.name === refs(at)[1])?.stats?.count }) },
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
