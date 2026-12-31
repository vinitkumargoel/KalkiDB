"use strict";
// The page Databases, and making collections.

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

V.databases = DATABASES_PAGE;
Object.assign(ACT, {
  viewdb: async a => { D.view = a; await load(true, loadInside) },
  newcoll: () => ask("New collection", `<label>Database<input name="db" list="dbs" value="${esc(S.db)}" autocomplete="off" required><datalist id="dbs">${D.dbs.map(d => `<option>${esc(d)}</option>`).join("")}</datalist></label><label>Collection<input name="coll" autocomplete="off" required></label><p class="help">A new database appears with its first collection.</p>`, "Create collection", async f => {
    const db = f.get("db").trim(), coll = f.get("coll").trim();
    if (!db || /[\s./\\$"]/.test(db)) throw Error('A database name can\'t be empty or have spaces or . / \\ $ " in it.');
    if (!coll || /[$\0]/.test(coll) || coll.startsWith("system.")) throw Error("A collection name can't be empty, have $ in it or start with system.");
    await cmd(db, { create: coll }); select(db, coll); await again(); say("Collection created.");
  }),
});
