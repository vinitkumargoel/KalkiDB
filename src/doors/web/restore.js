"use strict";
// Restoring a backup: the dialog, the command restoreBackup behind it, and how far it is. The page Backups (backup.js) shows
// RESTORE.state(), and RESTORE.button(dir) in the row of each copy; its load awaits RESTORE.load().

const RESTORE = (() => {
const rstWhen = d => `${d.toLocaleDateString("en-GB", { day: "numeric", month: "short", year: "numeric" })}, ${d.toLocaleTimeString("en-GB")}`;
const rstAsk = more => look("admin", { restoreStatus: 1, ...more });
/** What the server says of restores, and which moments the continuous backup holds. null: this user may not see it. */
async function loadRestore() {
  // (the moments are read from the backup itself: the rest is shown even when that fails)
  D.restore = await may(rstAsk({ moments: true })) || await may(rstAsk({}));
  if (D.restore?.last?.running) rstFollow();
}
let rstTimer = 0;
/** Asks once a second while a restore runs. */
function rstFollow() {
  clearTimeout(rstTimer);
  rstTimer = setTimeout(async () => {
    const r = await may(rstAsk({})).catch(() => null);
    if (r) D.restore = { ...D.restore, last: r.last };
    put("rst-state", rstState());
    if (!r || r.last?.running) rstFollow(); else if (!D.compare || D.compare.at !== +r.last?.ended) { await loadCompare(); put("rst-compare", compareCard()) }
  }, 1000);
}
const restoreButton = dir => D.restore ? btn("restorecopy", "Restore", "small", dir) : "";
/** How the last restore is getting on, or how it ended. */
function rstState() {
  const l = D.restore?.last;
  if (!l) return "";
  const what = l.from === "continuous" ? `the continuous backup${l.before ? ` as of ${esc(rstWhen(l.before))}` : ""}` : `<span class="mono">${esc(l.from)}</span>`;
  if (l.running) return alert(`<b>Restoring from ${what}.</b> ${l.collections ? `${num(l.collectionsDone)} of ${many(l.collections, "collection")} done, ${many(l.documents, "document")} written${l.now ? `, now ${esc(plain(l.now))}` : ""}.` : "Reading the backup."}`, "info");
  if (l.error) return alert(`<b>The restore from ${what} failed, and nothing was added.</b> ${esc(l.error)}`);
  const links = l.databases.map(d => `<a href="${esc(dbHref(d))}">${esc(plain(d))}</a>`).join(", ");
  return alert(`<b>Restored from ${what} ${since(l.ended)}.</b> ${many(l.documents, "document")} in ${links}. What was there before is unchanged.${l.notes.map(n => `<br>${esc(n)}`).join("")}`, "info");
}
const two = n => String(n).padStart(2, "0");
/** A moment as a field for date and time wants it. */
const rstLocal = d => `${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())}T${two(d.getHours())}:${two(d.getMinutes())}:${two(d.getSeconds())}`;
// ---- what has gone wrong lately ----
/** Changes that people want undone, from the log that the members copy: what was deleted as a whole, and many documents at once. Each has the exact
 *  moment as the command wants it, "seconds:number", so that nothing of it comes back with the rest. */
const MANY = 50;
async function rstEvents() {
  const from = new Date(Date.now() - 7 * 86400e3), at = { $gte: ["$wall", from] }, own = { ns: { $not: { $regex: "^(admin|config|local)\\." } } };
  const ask = (pipeline, ms) => may(list("local", { aggregate: "oplog.rs", pipeline, cursor: { batchSize: 100 }, maxTimeMS: ms }));
  const [gone, much] = await Promise.all([
    ask([{ $match: { op: "c", ...own, $expr: at, $or: [{ "o.drop": { $exists: true } }, { "o.dropDatabase": { $exists: true } }] } }, { $sort: { ts: -1 } }, { $limit: 30 }, { $project: { ts: 1, wall: 1, ns: 1, drop: "$o.drop", n: "$o2.numRecords" } }], 3000),
    ask([{ $match: { $expr: at, $or: [{ op: { $in: ["d", "u"] }, ...own }, { op: "c", "o.applyOps.op": { $in: ["d", "u"] } }] } }, { $project: { ts: 1, wall: 1, all: { $ifNull: ["$o.applyOps", [{ op: "$op", ns: "$ns" }]] } } }, { $unwind: "$all" }, { $match: { "all.op": { $in: ["d", "u"] }, "all.ns": own.ns } },
      { $group: { _id: { ns: "$all.ns", op: "$all.op", at: { $dateTrunc: { date: "$wall", unit: "second", binSize: 10 } } }, ts: { $min: "$ts" }, wall: { $min: "$wall" }, n: { $sum: 1 } } }, { $match: { n: { $gte: MANY } } }, { $sort: { ts: -1 } }, { $limit: 30 }], 4000)]);
  const stamp = t => { const v = new DataView(t.bytes.buffer, t.bytes.byteOffset); return `${v.getUint32(4, true)}:${v.getUint32(0, true)}` }, known = d => !HIDDEN.has(d) && !/_restored_|^kalkidb_/.test(d);
  // A database that is deleted takes its collections along, each with a change of its own just before: the first of them is the moment.
  const drops = (gone || []).map(e => ({ at: +e.wall, ts: stamp(e.ts), db: refs(e.ns)[0], coll: e.drop || "", n: Number(e.n || 0) })), out = [];
  for (const e of drops) {
    const of = out.at(-1);
    if (e.coll && of && !of.coll && of.db === e.db && of.at - e.at < 5000) { Object.assign(of, { at: e.at, ts: e.ts, n: of.n + e.n }); continue }
    out.push(e);
  }
  return [...out.map(e => ({ ...e, text: e.coll ? `${e.db}.${e.coll} deleted` : `Database ${e.db} deleted`, help: e.n ? many(e.n, "document") : "" })),
    ...(much || []).map(e => { const [db, coll] = refs(e._id.ns); return { at: +e.wall, ts: stamp(e.ts), db, coll, text: `${many(Number(e.n), "document")} ${e._id.op === "d" ? "deleted" : "changed"}`, help: e._id.ns } })]
    .filter(e => known(e.db)).sort((a, b) => b.at - a.at).slice(0, 5);
}

// ---- the dialog ----
const RST_ZOOM = [["", "All"], [86400, "24 hours"], [3600, "1 hour"], [600, "10 minutes"]];
/** What the line of the dialog shows: `zoom` in seconds, with the chosen moment in its middle where there is room. */
const rstLine = { first: 0, last: 0, zoom: "", events: [] };
/** `dir`: a copy that createBackup made. undefined: the continuous backup, if there is one. `at`: the moment to begin with. */
function rstDialog(dir, at) {
  if (D.restore?.last?.running) return say("A restore is running. Wait until it is done.");
  const spans = BACKUP.spansOf(), can = D.restore.continuous && spans.length > 0, live = dir === undefined && can, now = new Date();
  let stamp = `_restored_${two(now.getMonth() + 1)}${two(now.getDate())}_${two(now.getHours())}${two(now.getMinutes())}`;
  if ((D.dbs || []).some(d => d.endsWith(stamp))) stamp += two(now.getSeconds());
  Object.assign(rstLine, { first: spans[0]?.from, last: spans.at(-1)?.to, zoom: "", events: [] });
  const dbs = (D.dbs || []).filter(d => !HIDDEN.has(d)), text = (f, k) => (f.get(k) || "").trim(), isLive = f => f.get("from") === "live";
  const folder = `<label data-rst="folder">Folder on the server<input name="dir" class="mono" autocomplete="off" spellcheck="false" list="rst-dirs" value="${esc(dir || "")}" placeholder="/mnt/backups/backup-monday"><datalist id="rst-dirs">${BACKUP.made.map(b => `<option value="${esc(b.dir)}">`).join("")}</datalist><span class="help">A copy that "Copy to a folder" made. A name that begins with "backup" means a folder inside the data folder.</span></label>`;
  const moment = can ? `<div data-rst="live" class="y-moment"><div id="rst-events" role="status"><p class="help">Looking for what was deleted lately…</p></div><div class="y-pick"><label>Just before<input name="before" type="datetime-local" step="1" max="${rstLocal(now)}" value="${at ? rstLocal(at) : ""}"></label><div class="y-nudge" role="group" aria-label="Move the moment">${[[-60, "−1 min"], [-1, "−1 s"], [1, "+1 s"], [60, "+1 min"]].map(([n, t]) => btn("rstnudge", t, "small", n)).join("")}</div>${btn("rstago", "Newest", "small", "")}</div><input type="hidden" name="exact">
${rstLine.last - rstLine.first > 60000 ? `<div class="y-slide"><svg id="rst-marks" viewBox="0 0 1000 14" preserveAspectRatio="none" aria-hidden="true"></svg><input type="range" id="rst-slide" min="${rstLine.first}" max="${rstLine.last}" step="1000" value="${+(at || rstLine.last)}" aria-label="Moment"><div class="y-ticks" id="rst-ticks" aria-hidden="true"></div></div>
<div class="seg" role="group" aria-label="How much time the line shows" ${rstLine.last - rstLine.first > 600e3 ? "" : "hidden"}>${RST_ZOOM.filter(([s]) => s === "" || rstLine.last - rstLine.first > s * 1000).map(([s, t]) => `<button type="button" data-act="rstzoom" data-arg="${s}" aria-pressed="${s === ""}">${t}</button>`).join("")}</div>` : ""}</div>` : "";
  const pages = [
    { name: "Moment", title: "Which data should come back?", html: `${D.restore.continuous ? `<div class="choices">${choice("from", "live", "Continuous backup", can ? `Any moment since ${rstWhen(new Date(rstLine.first))}` : "No moment to go back to yet", live)}${choice("from", "folder", "A folder", "A copy that was made on this server", !live)}</div>` : '<input type="hidden" name="from" value="folder">'}${folder}${moment}`,
      check: f => { if (isLive(f) && !can) throw Error("The continuous backup has no moment to go back to yet."); if (!isLive(f) && !text(f, "dir")) throw Error("Name the folder of the copy.") } },
    { name: "Content", title: "How much of it?", html: `<div class="choices y-list">${choice("what", "all", "All databases", "Without users and settings", true)}${choice("what", "db", "One database", "With all its collections")}${choice("what", "coll", "One collection", "Nothing else of its database")}</div>
<div class="y-pair"><label data-rst="db">Database<input name="database" list="rst-dbs" autocomplete="off" autocapitalize="none" spellcheck="false" placeholder="shop"><datalist id="rst-dbs">${dbs.map(d => `<option value="${esc(d)}">`).join("")}</datalist><span class="help">One that was deleted can be named too.</span></label><label data-rst="coll">Collection<input name="collection" list="rst-colls" autocomplete="off" autocapitalize="none" spellcheck="false" placeholder="orders"><datalist id="rst-colls"></datalist></label></div>`,
      check: f => { if (f.get("what") !== "all" && !text(f, "database")) throw Error("Name the database."); if (f.get("what") === "coll" && !text(f, "collection")) throw Error("Name the collection.") } },
    { name: "Name", title: "Under which name?", help: "It comes back beside what is there now. Nothing is overwritten.", html: `<label>Added to the database's name<input name="suffix" class="mono" value="${stamp}" autocomplete="off" autocapitalize="none" spellcheck="false"></label><p class="y-becomes" id="rst-name"></p>`,
      check: f => { if (!/^[\w-]+$/.test(text(f, "suffix"))) throw Error("Add letters, digits, _ or - to the name."); const taken = (f.get("what") === "all" ? dbs : [text(f, "database")]).map(d => d + text(f, "suffix")).find(d => D.dbs.includes(d)); if (taken) throw Error(`There is a database ${taken} already. Choose another name.`) } },
    { name: "Check", title: "Is this right?", html: f => rstSummary(f, dbs) },
  ];
  guide("Restore", pages, "Restore", f => {
    const what = { restoreBackup: 1, suffix: text(f, "suffix") }, kind = f.get("what");
    if (!isLive(f)) what.backupDir = text(f, "dir");
    if (kind !== "all") what.database = text(f, "database");
    if (kind === "coll") what.collection = text(f, "collection");
    if (isLive(f) && text(f, "before")) what.before = text(f, "exact") || new Date(text(f, "before"));
    rstRun(what, text(f, "before"));
  });
  rstFit(); rstDraw();
  if (can) rstEvents().then(all => { rstLine.events = all.filter(e => e.at >= rstLine.first); if ($("#rst-events", dlg)) { rstShowEvents(); rstDraw() } }).catch(() => { if ($("#rst-events", dlg)) rstShowEvents() });
}
/** The last step: all that was chosen, and what it takes. */
function rstSummary(f, dbs) {
  const v = k => (f.get(k) || "").trim(), what = f.get("what"), live = f.get("from") === "live", at = live && v("before") && new Date(v("before")), names = what === "all" ? dbs : [v("database")];
  const bytes = names.reduce((n, d) => n + Number(D.sizes?.find(x => x.name === d)?.sizeOnDisk || 0), 0), left = D.disk && Number(D.disk.fsTotalSize) - Number(D.disk.fsUsedSize), tight = left && bytes > left / 2;
  const became = names.slice(0, 4).map(d => `<span class="mono">${esc(d + v("suffix"))}${what === "coll" ? `.${esc(v("collection"))}` : ""}</span>`).join("<br>") + (names.length > 4 ? `<br>and ${num(names.length - 4)} more` : "");
  return `${facts([["From", live ? "The continuous backup" : `<span class="mono">${esc(v("dir"))}</span>`], live && ["As it was", at ? `Just before ${v("exact") ? rstWhen(new Date(rstLine.events.find(e => e.ts === v("exact"))?.at || at)) : rstWhen(at)}` : "At the newest moment"], ["Brings back", what === "all" ? "All databases" : what === "db" ? `Database <b>${esc(v("database"))}</b>` : `Collection <b>${esc(v("database"))}.${esc(v("collection"))}</b>`], ["As", became || "New databases"],
    bytes && what !== "coll" && ["Room it takes", `About ${size(bytes)}, by what is there today${left ? `. ${size(left)} are free` : ""}`]])}
${tight ? alert("<b>The disk may get full.</b> Bring back one database or collection, or make room first.", "warn") : ""}${checks([{ kind: "ok", title: "Your data of today stays as it is", help: "Afterwards you can compare the two, and put back what is missing." }, { kind: "info", title: "Users, settings and the content of stored files don't come back", help: "<code>kalkidb restore</code> brings a whole server back." }])}`;
}
/** Shows the fields that go with what is chosen, and what the restored database will be called. */
function rstFit() {
  const form = $("form", dlg), v = k => form.elements[k]?.value?.trim() || "", what = v("what"), live = v("from") === "live";
  const shown = { folder: !live, live, db: what !== "all", coll: what === "coll" };
  $$("[data-rst]", form).forEach(e => e.hidden = !shown[e.dataset.rst]);
  $("#rst-name").innerHTML = (what === "all" ? (D.dbs || []).filter(d => !HIDDEN.has(d)).slice(0, 3) : [v("database") || "shop"]).map(d => `<span><span class="mono">${esc(d)}</span>${sign("arrow")}<b class="mono">${esc(d + v("suffix"))}</b></span>`).join("");
  $("#rst-colls").innerHTML = (D.colls[v("database")] || []).map(c => `<option value="${esc(c.name)}">`).join("");
}
const rstNow = form => form.elements.before.value ? +new Date(form.elements.before.value) : rstLine.last;
/** The line with the marks of what happened, for the time that is shown. */
function rstDraw() {
  const slide = $("#rst-slide", dlg); if (!slide) return;
  const { first, last, zoom, events } = rstLine, at = Math.max(first, Math.min(last, rstNow(slide.form))), wide = zoom ? zoom * 1000 : last - first, from = zoom ? Math.max(first, Math.min(last - wide, at - wide / 2)) : first, to = from + wide;
  slide.min = from; slide.max = to; slide.value = at;
  $("#rst-marks").innerHTML = events.filter(e => e.at >= from && e.at <= to).map(e => `<rect x="${(996 * (e.at - from) / wide).toFixed(1)}" width="4" height="14"/>`).join("");
  $("#rst-ticks").innerHTML = [from, to].map(t => `<span>${rstWhen(new Date(t))}</span>`).join("");
}
function rstShowEvents() {
  const all = rstLine.events;
  $("#rst-events").innerHTML = all.length ? `<h4>Just before one of these</h4><div class="y-events">${all.map((e, i) => `<button type="button" data-act="rstevent" data-arg="${i}" aria-pressed="false"><span><b>${esc(e.text)}</b><span class="help">${esc(e.help)}</span></span><span class="help">${since(e.at)}</span></button>`).join("")}</div><h4>Or at a moment of your choice</h4>` : "";
}
/** Sets the moment. `exact`: that of a change, to the last digit. */
function rstSet(form, t, exact = "") {
  form.elements.before.value = t ? rstLocal(new Date(t)) : ""; form.elements.exact.value = exact;
  $$("[data-act=rstevent]", form).forEach(b => b.setAttribute("aria-pressed", !!exact && rstLine.events[b.dataset.arg].ts === exact));
}
document.addEventListener("input", e => {
  const form = e.target.closest("#dlg form");
  if (!form || !$("#rst-name")) return;
  if (e.target.id === "rst-slide") rstSet(form, +e.target.value);
  if (e.target.name === "before") { rstSet(form, e.target.value && new Date(e.target.value)); rstDraw() }
  rstFit();
});
/** Starts it. A large one takes minutes, so nobody waits for it: the page shows how far it is. */
function rstRun(what, shown) {
  say("Restoring.");
  kept("restore-suffix", what.suffix);
  cmd("admin", what).then(() => say("The restore is done."), e => ask("The restore failed", `<p>${esc(e.message)}</p>`, "Close", () => {}))
    .finally(async () => { D.stale = true; await rstAfter() });
  D.restore = { ...D.restore, last: { running: true, from: what.backupDir || "continuous", before: shown && new Date(shown), collections: 0 } };
  put("rst-state", rstState());
  rstFollow();
}

// ---- afterwards: what the copy has that today's data lacks ----
/** The database that a restored one is a copy of. */
const rstOf = db => { const x = kept("restore-suffix"); return x && db.endsWith(x) ? db.slice(0, -x.length) : db.replace(/_restored\w*$/, "") };
const rstCount = async db => { const all = await may(list(db, { listCollections: 1, cursor: { batchSize: 1000 } })), plain_ = (all || []).filter(c => c.type === "collection" && !c.name.startsWith("system.")); return new Map(await Promise.all(plain_.slice(0, 100).map(async c => [c.name, Number((await may(look(db, { count: c.name })))?.n ?? NaN)]))) };
/** Each collection of the restored databases, beside the same one of today. */
async function loadCompare() {
  const l = D.restore?.last;
  if (!l || l.running || l.error || !l.databases.length) return void (D.compare = null);
  const at = +l.ended, all = (await Promise.all(l.databases.slice(0, 10).map(async copy => { const db = rstOf(copy); if (db === copy) return []; const [then, now] = await Promise.all([rstCount(copy), rstCount(db)]); return [...then].map(([coll, n]) => ({ db, copy, coll, then: n, now: now.get(coll) })) }))).flat();
  // what differs comes first
  D.compare = { at, all: all.sort((a, b) => (b.now == null) - (a.now == null) || Math.abs(b.then - (b.now ?? 0)) - Math.abs(a.then - (a.now ?? 0))) };
}
const compareCard = () => {
  const c = D.compare, l = D.restore?.last;
  if (!c?.all.length || +l.ended !== c.at) return "";
  const say_ = x => x.now == null ? state("bad", "Not there today") : x.now < x.then ? state("warn", `${many(x.then - x.now, "document")} fewer today`) : x.now > x.then ? state("info", `${many(x.now - x.then, "document")} more today`) : state("ok", "As many as then");
  const row = x => { const i = c.all.indexOf(x); return `<tr><td class="y-path"><b>${esc(plain(x.db))}.${esc(plain(x.coll))}</b></td><td class="n">${num(x.then)}</td><td class="n">${x.now == null ? "–" : num(x.now)}</td><td>${say_(x)}</td><td class="y-end"><span class="row">${btn("rstback", "Put back", "small", i)}<a class="btn small ghost" href="${esc(hrefTo("collections", x.copy, x.coll))}">Open copy</a></span></td></tr>` };
  const differ = c.all.filter(x => x.now !== x.then), same_ = c.all.filter(x => x.now === x.then), rows = all => table(["Collection", ">In the copy", ">Today", "Difference", ""], all.map(row));
  return card("Compare with today", `${differ.length ? rows(differ) : `<p>${state("ok", "Every collection has as many documents as in the copy")}</p>`}${same_.length ? `<details class="p-fold" ${differ.length ? "" : "open"}><summary><b>${many(same_.length, "collection")} with as many as then</b></summary>${rows(same_)}</details>` : ""}`,
    { help: "Counts only: a document that was changed doesn't show here.", right: btn("rstdrop", "Delete the copy", "small"), cls: "y-compare" });
};
const rstAfter = async () => { await loadRestore(); await loadCompare(); put("rst-state", rstState()); put("rst-compare", compareCard()) };
function putBack(i) {
  const x = D.compare.all[i], to = `${x.db}.${x.coll}`, done = async text => { D.stale = true; await rstAfter(); say(text) };
  if (x.now == null) return ask(`Put back ${esc(to)}?`, `<p>The copy becomes <b>${esc(to)}</b> again, with its ${many(x.then, "document")} and its indexes. It is then no longer in the copy.</p><p class="help">An index that deletes old documents comes back without that, so that nothing is lost at once. Set it again on the page of the collection.</p>`, "Put back", async () => {
    await cmd("admin", { renameCollection: `${x.copy}.${x.coll}`, to });
    await done(`${to} is back.`);
  });
  ask(`Put back ${esc(to)}`, `<div class="choices y-list">${choice("how", "keepExisting", "Only what is missing", "Documents that are there today stay as they are", true)}${choice("how", "replace", "What is missing, and what was changed", "Documents of the copy replace those of today with the same _id")}</div><p class="help">Documents that came later stay in both cases. Programs see each document as it comes back.</p>`, "Put back", async f => {
    await cmd(x.copy, { aggregate: x.coll, pipeline: [{ $merge: { into: { db: x.db, coll: x.coll }, on: "_id", whenMatched: f.get("how"), whenNotMatched: "insert" } }], cursor: {} });
    const now = Number((await look(x.db, { count: x.coll })).n), more = now - x.now;
    await done(f.get("how") === "replace" ? `Put back. ${to} has ${many(now, "document")}.` : more > 0 ? `${many(more, "document")} put back.` : "Nothing was missing.");
  });
}
function dropCopy() {
  const all = D.restore.last.databases;
  sure(`Delete ${all.length === 1 ? "the copy" : `${num(all.length)} copies`}?`, `${all.map(d => `<b>${esc(d)}</b>`).join(", ")} ${all.length === 1 ? "goes" : "go"}, and your data of today stays. The backup stays too, so you can restore again.`, all[0], "Delete the copy", async () => {
    for (const d of all) await cmd(d, { dropDatabase: 1 });
    D.stale = true; D.compare = null; put("rst-compare", ""); say("The copy is deleted.");
  });
}

Object.assign(ACT, {
  restore: () => rstDialog(),
  restorecopy: dir => rstDialog(dir),
  rstago: (_, b) => { rstSet(b.form, 0); rstDraw() },
  rstnudge: (n, b) => { rstSet(b.form, Math.max(rstLine.first, Math.min(rstLine.last, rstNow(b.form) + n * 1000))); rstDraw() },
  rstzoom: (s, b) => { rstLine.zoom = +s || ""; $$("[data-act=rstzoom]", b.form).forEach(x => x.setAttribute("aria-pressed", x === b)); rstDraw() },
  rstevent: (i, b) => {
    const e = rstLine.events[i], f = b.form.elements;
    rstSet(b.form, e.at, e.ts); rstDraw();
    // what it was about is what one wants back, most likely
    f.what.value = e.coll ? "coll" : "db"; f.database.value = e.db; f.collection.value = e.coll; rstFit();
  },
  rstback: i => putBack(+i), rstdrop: dropCopy,
});

return { load: async () => { await loadRestore(); await loadCompare() }, button: restoreButton, state: rstState, compare: compareCard, dialog: rstDialog };
})();
