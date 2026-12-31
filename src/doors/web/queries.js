"use strict";
// The page Slow queries: what was slow, why, and which index would help.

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

V["slow-queries"] = {
  load: loadSlow,
  html: () => head("Slow queries", `Operations that took ${num(D.limit || 100)} ms or longer, alike ones together. The server keeps the last 200 in memory.`, btn("reload", "Refresh") + btn("threshold", "Change limit"))
    + (D.slow.length ? `<div class="tiles">${tile("Kinds of slow queries", num(D.slow.length), `${many(D.each.length, "operation")} in all`)}${tile("Slowest", took(1000 * Math.max(...D.slow.map(s => s.max))), "of those kept")}${tile("Would be faster with an index", num(missing().length), missing().length ? "marked below" : "nothing to do")}${tile("Waited for others", took(D.slow.reduce((n, s) => n + s.wait, 0)), "in all")}</div>${plot("slow")}` : "")
    + table(["Query", "Collection", ">Runs", ">Average", ">Slowest", ">Waited", ">Read per result", "Suggestion"], D.slow.map((s, i) => `<tr data-act="slow" data-arg="${i}" tabindex="0"><td class="mono cut" title="${esc(s.what)} ${esc(s.text)}">${esc(s.what)} ${esc(s.text)}</td><td>${esc(s.ns)}</td><td class="n">${num(s.runs)}</td><td class="n">${num(s.sum / s.runs)} ms</td><td class="n">${num(s.max)} ms</td><td class="n">${s.wait >= 1000 ? `${num(s.wait / 1000 / s.runs)} ms` : ""}</td><td class="n">${s.read ? num(s.read / Math.max(1, s.back)) : ""}</td><td>${!s.key ? '<span class="help">None</span>' : s.made ? state("ok", "Index is there") : building(s.ns, s.key) ? state("info", "Index building") : state("warn", "Add an index")}</td></tr>`), `Nothing has taken ${num(D.limit || 100)} ms since the server started.`) + waitTables(),
};

Object.assign(ACT, {
  slow: (a, tr) => {
    const s = D.slow[a], d = s.first, plan = d.planSummary || "";
    const how = [/^COLLSCAN/.test(plan) ? "Reads the whole collection" : /^IXSCAN/.test(plan) ? `Uses the index ${plan.slice(7)}` : plan, d.hasSortStage && "sorts in memory"].filter(Boolean).join(", ");
    openSide("Slow query", `<pre>${esc(show(d.command || {}, true))}</pre>${facts([["Collection", esc(s.ns)], ["Program", esc([d.appName, d.user, d.client].filter(Boolean).join(", "))], ["Runs", `${num(s.runs)}, the last ${since(d.ts)}`], ["Time", `${num(s.sum / s.runs)} ms on average, ${num(s.max)} ms at most`], ...Object.entries(s.why).map(([k, y]) => ["Waited for", `${esc(WAITS[k] || k)}: ${took(y.sum / s.runs)} on average${esc(blamed(y.by))}`]), how && ["How it ran", esc(how)], s.read && ["Documents", `${num(s.read / s.runs)} read, ${num(s.back / s.runs)} found, on average`], d.errMsg && ["Error", esc(d.errMsg)]])}
${!s.key ? /^COLLSCAN/.test(plan) ? '<p class="help">There is no index that would surely make this faster.</p>' : "" : s.made ? state("ok", "An index for this is there now.") : building(s.ns, s.key) ? state("info", "The index is being built") : `<section><h3>This index would help</h3><pre>${esc(show(s.key))}</pre><p class="help">Then it finds its documents directly instead of reading all of ${esc(s.ns)}. The index costs memory and a little time on every write.</p><div>${btn("suggest", "Create index", "main", a)}</div></section>`}`, tr);
  },
  suggest: a => { const s = D.slow[a]; addIndex(s.ns, s.key); draw() },
  threshold: () => ask("Which operations are slow?", `<label>Slower than, in ms<input name="ms" inputmode="numeric" value="${D.limit}" autocomplete="off"></label><p class="help">Holds until the server restarts. A lower limit fills the list faster.</p>`, "Save", async f => { if (!/^\d{1,7}$/.test(f.get("ms"))) throw Error("Give a whole number of milliseconds."); await own("limit", { ms: +f.get("ms") }); await again(); say("Limit saved.") }),
});
