"use strict";
// Slow queries: the list, each query with why it is slow and what helps, and what operations waited for. The server keeps the last slow
// operations, see src/commands/recent.rs. What other pages use of it is in the first line of the code.

const { took, loadSlow, missing, advice, building, indexFor, timeMarks } = (() => {
// ---- what the server tells ----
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
/** What is chosen on the page. `from` and `to`: a part of the time, marked on the chart. */
const Q = { tab: "queries", text: "", place: "", kind: "", need: false, sort: "sum", up: false, from: 0, to: 0, last: 0, live: true, run: 0, most: 50, few: 5, all: false };
const WRITES = /^(insert|update|delete|remove|findAndModify|bulkWrite)$/;
/** A short name for a query that stays the same, for its address. */
const idOf = s => { let h = 5381; for (const c of s) h = Math.imul(h, 33) ^ c.codePointAt(0); return (h >>> 0).toString(36) };
const quantile = (v, q) => v.length ? v[Math.min(v.length - 1, Math.ceil(q * v.length) - 1)] : 0;
const ms = n => took(1000 * n);
const waitOf = d => Object.values(d.waits || {}).reduce((n, w) => n + Number(w.micros) / 1000, 0);
const backOf = d => Number(d.nreturned ?? d.nMatched ?? d.ndeleted ?? 0);
/** A share in words that never says all or nothing when it isn't. */
const percent1 = v => v > 0 && v < 1 ? "under 1%" : v > 99 && v < 100 ? "over 99%" : `${num(v)}%`;
const RESHAPES = /^\$(group|count|bucket|bucketAuto|sortByCount|facet|setWindowFields)$/;
/** It makes its results out of many documents, so that reading many for each is no fault. */
const gathers = d => /^(count|distinct|mapReduce)$/.test(Object.keys(d.command || {})[0]) || wants(d).stages.some(s => RESHAPES.test(s));
/** What it sorts is only worked out on the way, so no index can have it in order. */
const sortsMade = d => { const all = wants(d).stages, i = all.indexOf("$sort"), j = all.findIndex(s => RESHAPES.test(s)); return j >= 0 && (i < 0 || j < i) };
const keyText = k => Object.entries(k).map(e => e.join()).join();
/** What the page itself asked for. */
const ownQuestion = d => d.appName === "KalkiDB dashboard" && (d.command?.filesStatus || d.command?.explain || d.command?.pipeline?.[0]?.$collStats || /^(admin|kalkidb_files)\./.test(d.ns));

async function loadSlow() {
  const r = await own("slow"), all = new Map();
  r.list = r.list.filter(d => !ownQuestion(d));
  D.limit = Number(r.ms); D.waits = r.waits; D.work = r.work;
  D.each = r.list.map(d => {
    const w = wants(d), text = w.stages.length ? w.stages.map(s => s === "$match" ? `$match ${shapeText(w.filter)}` : s).join("  →  ") : Object.keys(w.filter).length ? shapeText(w.filter) : "";
    const what = d.op === "command" || d.op === "getmore" ? Object.keys(d.command || {})[0] || d.op : KIND[d.op] || d.op, sort = w.stages.length || !Object.keys(w.sort).length ? "" : `  sort ${show(w.sort)}`;
    const id = idOf([d.ns, what, text, sort].join("\n")), o = { d, t: +d.ts, y: Math.max(.01, Number(d.micros ?? 1000 * Number(d.millis)) / 1000), kind: WRITES.test(d.op) || WRITES.test(what) ? 1 : 0, wait: 0 }, waited = waitOf(d), part = waited > o.y ? o.y / waited : 1; // several waits at once add up to more than the whole
    o.wait = waited * part;
    const g = all.get(id) || { id, ns: d.ns, what, text: text + sort, first: d, ops: [], sum: 0, read: 0, keys: 0, back: 0, wait: 0, bytes: 0, why: {}, fails: 0, kind: o.kind, key: indexFor(d) };
    for (const [k, x] of Object.entries(d.waits || {})) { const us = Number(x.micros) * part, y = g.why[k] ??= { sum: 0, most: 0 }; y.sum += us; if (us >= y.most) { y.most = us; y.by = x.by } }
    g.ops.push(o); g.sum += o.y; g.wait += o.wait; g.read += Number(d.docsExamined || 0); g.keys += Number(d.keysExamined || 0); g.back += backOf(d); g.bytes += Number(d.responseLength || 0); if (d.errMsg) g.fails++;
    all.set(id, g); o.g = g;
    return o;
  });
  for (const g of all.values()) {
    const v = g.ops.map(o => o.y).sort((a, b) => a - b);
    Object.assign(g, { runs: v.length, max: v.at(-1), half: quantile(v, .5), most: quantile(v, .95) });
    g.signs = signsOf(g);
  }
  // an index that is there by now needs no suggestion
  const groups = [...all.values()].sort((a, b) => b.sum - a.sum), places = [...new Set(groups.filter(g => g.key).map(g => g.ns))].slice(0, 20);
  await Promise.all(places.map(async p => {
    const [db, coll] = refs(p), have = await may(list(db, { listIndexes: coll, cursor: { batchSize: 200 } }));
    for (const g of groups.filter(g => g.ns === p && g.key)) if (!have) g.key = null; else if (have.some(i => (keyText(i.key) + ",").startsWith(keyText(g.key) + ","))) g.made = true;
  }));
  D.slow = groups;
}
const missing = () => D.slow.filter(s => s.key && !s.made);
const building = (place, key) => D.building.has(`${place} ${nameOf(key)}`);
/** Which indexes would help, each with the queries that it is for: one on a, b serves those that need one on a. */
function advice() {
  const all = [];
  for (const g of missing().sort((a, b) => Object.keys(b.key).length - Object.keys(a.key).length)) {
    const has = all.find(i => i.ns === g.ns && (keyText(i.key) + ",").startsWith(keyText(g.key) + ","));
    if (has) has.for.push(g); else all.push({ ns: g.ns, key: g.key, for: [g] });
  }
  const whole = D.slow.reduce((n, g) => n + g.sum, 0) || 1;
  return all.map(i => ({ ...i, sum: i.for.reduce((n, g) => n + g.sum, 0) })).map(i => ({ ...i, share: 100 * i.sum / whole })).sort((a, b) => b.sum - a.sum);
}

// ---- why a query is slow ----
const mean = (g, k) => g[k] / g.runs;
/** What helps against each kind of waiting. */
const REMEDY = {
  transaction: "Keep transactions short, and do slow things such as calls to other services before or after them. What a transaction has changed stays locked until it ends.",
  collectionLock: "Split large updates and deletes into smaller ones, so that others get their turn in between.",
  catalogLock: "Make and drop collections and indexes when little else goes on.",
  fsyncLock: "Somebody locked all writes with fsync. They go on after fsyncUnlock.",
  freeThread: "Too many long commands ran at the same time. Make those faster first, or have programs send fewer at once.",
  chunkMigration: "Documents were on their way to another shard. Let the balancer work at quiet hours.",
  diskFlush: "The disk is slow to confirm writes. A faster disk helps, or fewer and larger writes.",
  diskRead: "The documents were not in memory. An index that reads fewer of them helps, or more memory.",
  otherMembers: "The write waited until other members had it. Look at how far they are behind on the page Replication.",
};
const mainWait = g => Object.entries(g.why).sort((a, b) => b[1].sum - a[1].sum)[0];
/** What stands out about a query, the worst first: a mark for the list, a title, and what it means. */
function signsOf(g) {
  const o = [], add = (level, mark, title, text) => o.push({ level, mark, title, text }), d = g.first, plan = d.planSummary || "", read = mean(g, "read"), back = mean(g, "back"), share = g.wait / g.sum;
  if (/^COLLSCAN/.test(plan) && read > 1000) add("warn", "Full scan", "It reads the whole collection", `${num(read)} documents are read each time${/^(find|distinct)$/.test(g.what) || g.kind ? `, and ${num(back)} of them match` : ""}. This takes longer with every document that is added.`);
  else if (/^IXSCAN/.test(plan) && g.what !== "aggregate" && read > 1000 && read > 20 * Math.max(1, back)) add("warn", "Loose index", "Its index finds too much", `It uses ${esc(plan.slice(7))}, which leads to ${num(read)} documents, and ${num(back)} of them match. An index that also has the other fields would find fewer.`);
  if (share > .3) { const [k, y] = mainWait(g); add("warn", "Waits", `It waits for ${percent1(100 * share)} of its time`, `${esc(WAITS[k] || k)}: ${took(y.sum / g.runs)} on average${esc(blamed(y.by))}.${o.length ? "" : " The query itself is not what is slow."}`) }
  if (d.usedDisk) add("warn", "Uses the disk", "It sorts or groups more than fits in memory", "The rest goes through files on the disk, which is slower. An index in the order of the sort avoids that.");
  else if (d.hasSortStage && read > 1000 && !sortsMade(d)) add("info", "Sorts", "It sorts what it found", "All matching documents have to be found before the first one can be returned. An index in that order has them sorted already.");
  if (g.fails) add("bad", "Fails", `${num(g.fails)} of ${many(g.runs, "run")} failed`, esc(d.errMsg || g.ops.find(o => o.d.errMsg).d.errMsg));
  if (g.bytes / g.runs > 1e6) add("info", "Large answer", "It returns a lot", `${size(g.bytes / g.runs)} are sent each time. Ask for fewer fields, or use a limit.`);
  const put = Number(d.ninserted || 0);
  if (put > 100) add("info", "Many at once", "It writes many documents at once", `The last run stored ${num(put)}. That is quicker than storing them one by one, so there may be nothing to change.`);
  return o;
}
const TONE = { warn: "q-warn", bad: "q-bad", info: "" };
const marks = g => g.signs.slice(0, 3).map(s => badge(s.mark, s.level === "info" ? "" : s.level)).join("");

// ---- pieces ----
/** A query without its values, in colours. */
const inked = g => `<span class="q-op ${g.kind ? "w" : "r"}">${esc(g.what)}</span>${g.text ? `<code>${paint(g.text).replaceAll("?", '<i class="q-any">?</i>')}</code>` : ""}`;
const keyHtml = k => `<code class="q-key">${paint(show(k))}</code>`;
const clockOf = t => new Date(t).toLocaleTimeString("en", { hour: "2-digit", minute: "2-digit", second: "2-digit", hour12: false });
const whenOf = t => Date.now() - t > 72e6 ? new Date(t).toLocaleString("en-GB", { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" }) : clockOf(t);
/** When the runs of a query were, on one line that stands for the time of the whole list. */
function strip(g) {
  const all = D.each, end = Math.max(...all.map(o => o.t)), start = Math.min(end - 60000, ...all.map(o => o.t));
  return `<svg class="q-strip" viewBox="0 0 120 20" preserveAspectRatio="none" aria-hidden="true"><path d="M0 19.5H120" stroke="var(--line)" vector-effect="non-scaling-stroke"/><path d="${g.ops.map(o => { const x = (1 + 118 * (o.t - start) / (end - start)).toFixed(1); return `M${x} 19V${(19 - Math.max(3, 18 * Math.log(1 + o.y) / Math.log(1 + g.max || 2))).toFixed(1)}` }).join("")}" stroke="var(--c${g.kind})" stroke-width="2" vector-effect="non-scaling-stroke"/></svg>`;
}
/** The operations that fit what is chosen, and the queries that they belong to. */
const lately = o => !Q.last || o.t >= Date.now() - Q.last * 60000, inTime = o => lately(o) && (!Q.to || o.t >= Q.from && o.t <= Q.to);
const fits = g => (!Q.place || g.ns === Q.place) && (!Q.kind || (Q.kind === "writes") === !!g.kind) && (!Q.need || g.signs.some(s => s.level !== "info")) && Q.text.toLowerCase().split(/\s+/).every(w => `${g.what} ${g.text} ${g.ns} ${g.first.appName || ""}`.toLowerCase().includes(w));
const chosen = () => D.each.filter(o => inTime(o) && fits(o.g));
const narrowed = () => Q.text || Q.place || Q.kind || Q.need || Q.to || Q.last;

// ---- the chart: every operation, by when it ran and how long it took ----
/** Round moments between two others, at most so many. */
function timeMarks(from, to, most) {
  const step = [5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 10800, 21600, 43200, 86400, 172800].map(s => s * 1000).find(s => (to - from) / s <= most) || (to - from) / 3, off = new Date(from).getTimezoneOffset() * 60000, o = [];
  for (let t = Math.ceil((from - off) / step) * step + off; t <= to; t += step) o.push(t);
  return o;
}
const round = v => +v.toPrecision(1);
/** Draws operations on a scale where each step is ten times the last: 20 ms and 20 s are both to be seen. The bars at the right count
 *  how many took so long. */
function drawDots(box) {
  const svg = $(".draw svg", box), W = svg.clientWidth, H = svg.clientHeight, one = box.dataset.one, base = one ? D.each.filter(o => o.g.id === one) : D.each.filter(lately), on = new Set(one ? base : chosen());
  if (!W) return;
  if (!base.length) { svg.innerHTML = `<text x="${W / 2}" y="${H / 2}" text-anchor="middle">Nothing was slow in this time</text>`; box.q = null; return }
  const wide = W > 620, side = wide ? 132 : 0, L = 58, R = W - side - 8, T = 10, B = H - 26;
  const last = Math.max(...base.map(o => o.t)), end = Q.live || Date.now() - last < 6e4 ? Math.max(Date.now(), last) : last + 1000, first = Math.min(end - 60000, ...base.map(o => o.t)), start = first - (end - first) * .01;
  const low = Math.max(.5, Math.min(D.limit || 1, ...base.map(o => o.y)) * .8), high = Math.max(low * 8, Math.max(...base.map(o => o.y)) * 1.35), lg = Math.log(high / low);
  const x = t => L + (R - L) * (t - start) / (end - start), y = v => B - (B - T) * Math.log(Math.max(v, low) / low) / lg, ticks = [];
  for (let p = 10 ** Math.floor(Math.log10(low)); p < high; p *= 10) for (const m of lg > 5 ? [1] : lg > 3.2 ? [1, 3] : [1, 2, 5]) if (p * m > low && p * m < high) ticks.push(p * m);
  let o = ticks.map(v => `<path d="M${L} ${y(v).toFixed(1)}H${R}" stroke="var(--grid)"/><text x="${L - 10}" y="${(y(v) + 4).toFixed(1)}" text-anchor="end">${ms(round(v))}</text>`).join("") + `<path d="M${L} ${B}H${R}" stroke="var(--edge)"/>`;
    for (const t of timeMarks(start, end, wide ? 7 : 3)) o += `<path d="M${x(t).toFixed(1)} ${B}v4" stroke="var(--edge)"/><text x="${Math.max(L + 14, Math.min(R - 18, x(t))).toFixed(1)}" y="${H - 5}" text-anchor="middle">${end - start > 72e6 ? new Date(t).toLocaleString("en-GB", { weekday: "short", hour: "2-digit", minute: "2-digit" }) : clock(t, t % 60000 ? "live" : "")}</text>`;
  if (Q.to && !one) o += `<rect x="${x(Math.max(start, Q.from)).toFixed(1)}" y="${T}" width="${Math.max(2, x(Math.min(end, Q.to)) - x(Math.max(start, Q.from))).toFixed(1)}" height="${B - T}" fill="var(--ink)" fill-opacity=".05" stroke="var(--muted)" stroke-dasharray="3 3"/>`;
  const spots = base.map(p => ({ ...p, px: x(p.t), py: y(p.y), on: on.has(p) })).sort((a, b) => a.on - b.on);
  o += spots.map(p => p.on ? `<circle cx="${p.px.toFixed(1)}" cy="${p.py.toFixed(1)}" r="${one ? 5 : 4}" fill="var(--c${p.kind})" fill-opacity=".72" stroke="var(--card)"/>` : `<circle cx="${p.px.toFixed(1)}" cy="${p.py.toFixed(1)}" r="3" fill="var(--edge)" fill-opacity=".55"/>`).join("");
  if (side) {
    const n = one ? 6 : 10, bins = Array.from({ length: n }, () => [0, 0]), at = v => Math.min(n - 1, Math.max(0, Math.floor(n * Math.log(Math.max(v, low) / low) / lg)));
    for (const p of on) bins[at(p.y)][p.kind]++;
    const most = Math.max(1, ...bins.map(b => b[0] + b[1])), X = R + 22, step = (B - T) / n;
    o += `<path d="M${X} ${T}V${B}" stroke="var(--line)"/>` + bins.map((b, i) => { const Y = B - step * (i + 1) + 1.5, w = k => b[k] / most * (W - X - 34); return b[0] + b[1] ? `<rect x="${X}" y="${Y.toFixed(1)}" width="${w(0).toFixed(1)}" height="${(step - 3).toFixed(1)}" fill="var(--c0)" fill-opacity=".8"/><rect x="${(X + w(0)).toFixed(1)}" y="${Y.toFixed(1)}" width="${w(1).toFixed(1)}" height="${(step - 3).toFixed(1)}" fill="var(--c1)" fill-opacity=".8"/><text x="${(X + w(0) + w(1) + 6).toFixed(1)}" y="${(Y + step / 2 + 3).toFixed(1)}">${b[0] + b[1]}</text>` : "" }).join("") + `<text x="${X}" y="${H - 5}">How many</text>`;
  }
  svg.innerHTML = o + '<rect class="q-pull" fill="var(--ink)" fill-opacity=".08" visibility="hidden"/><circle class="at" r="7" fill="none" stroke="var(--ink)" stroke-width="2" visibility="hidden"/>';
  box.q = { spots, L, R, T, B, one, time: px => start + (end - start) * (Math.max(L, Math.min(R, px)) - L) / (R - L) };
}
const drawAll = () => $$("[data-dots]").forEach(drawDots);
/** The operation under the pointer. */
function nearest(box, px, py) { const far = p => (p.px - px) ** 2 + (p.py - py) ** 2, all = box.q.spots.filter(p => p.on), p = all.length && all.reduce((a, b) => far(b) < far(a) ? b : a); return p && far(p) < 500 ? p : null }
function overDots(box, e) {
  const tip = $(".tip", box), ring = $(".at", box), at = e && $(".draw svg", box).getBoundingClientRect(), p = e?.g ? e : e && box.q ? nearest(box, e.clientX - at.left, e.clientY - at.top) : null;
  tip.hidden = !p; ring?.setAttribute("visibility", p ? "visible" : "hidden"); box.classList.toggle("on", !!p);
  if (!p) return;
  ring.setAttribute("cx", p.px); ring.setAttribute("cy", p.py);
  tip.innerHTML = `<b>${ms(p.y)}</b><p class="q-tip"><span class="q-op ${p.kind ? "w" : "r"}">${esc(p.g.what)}</span> ${esc(p.g.ns)}</p>${p.wait >= 1 ? `<div><span>Waited</span><span>${ms(p.wait)}</span></div>` : ""}${p.d.docsExamined ? `<div><span>Documents read</span><span>${num(p.d.docsExamined)}</span></div>` : ""}<div><span>At</span><span>${whenOf(p.t)}</span></div>`;
  tip.style.left = Math.max(0, p.px + 14 + tip.offsetWidth > box.clientWidth ? p.px - 14 - tip.offsetWidth : p.px + 14) + "px";
  tip.style.top = Math.max(0, Math.min(p.py - 20, box.clientHeight - tip.offsetHeight)) + "px";
}
document.addEventListener("keydown", e => {
  const box = e.target.closest?.("[data-dots] svg")?.closest("[data-dots]"), step = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[e.key];
  if (box?.q && (step || e.key === "Enter")) {
    const all = box.q.spots.filter(p => p.on).sort((a, b) => a.t - b.t);
    if (!all.length) return;
    e.preventDefault();
    const now = all.findIndex(p => p.d === box.at);
    if (!step) { if (all[now]) toRun(all[now]); return }
    const to = all[now < 0 ? all.length - 1 : Math.max(0, Math.min(all.length - 1, now + step))];
    box.at = to.d; return overDots(box, to);
  }
  const tab = e.target.closest?.("#qtabs [role=tab]");
  if (tab && (e.key === "ArrowRight" || e.key === "ArrowLeft")) { e.preventDefault(); const all = Object.keys(Q_TABS); act("qtab", all[(all.indexOf(tab.dataset.arg) + (e.key === "ArrowRight" ? 1 : -1) + all.length) % all.length]) }
});
document.addEventListener("focusout", e => { const box = e.target.closest?.("[data-dots]"); if (box) { box.at = null; overDots(box) } });
/** To the page of an operation's query, with this operation chosen. */
const toRun = o => { const i = o.g.ops.findIndex(x => x.d === o.d); if (openNow() === o.g) return act("qrun", i); act("slow", `${o.g.id}/${i}`) };
let pull = null;
document.addEventListener("pointermove", e => {
  const box = e.target.closest?.("[data-dots]");
  if (pull) {
    const at = $(".draw svg", pull.box).getBoundingClientRect(), { L, R, T, B } = pull.box.q, a = Math.max(L, Math.min(pull.x, e.clientX - at.left)), b = Math.min(R, Math.max(pull.x, e.clientX - at.left)), r = $(".q-pull", pull.box);
    pull.far ||= b - a > 5;
    if (pull.far && r) { r.setAttribute("visibility", "visible"); r.setAttribute("x", a); r.setAttribute("width", Math.max(0, b - a)); r.setAttribute("y", T); r.setAttribute("height", B - T); overDots(pull.box) }
    pull.a = a; pull.b = b;
    return;
  }
  $$("[data-dots]").forEach(b => { if (b === box || !b.contains(document.activeElement)) overDots(b, b === box ? e : null) });
});
document.addEventListener("pointerdown", e => { const box = e.target.closest?.("[data-dots]"); if (box?.q && !e.button && e.pointerType !== "touch") { pull = { box, x: e.clientX - $(".draw svg", box).getBoundingClientRect().left, far: box.q.one ? false : undefined }; if (!box.q.one) e.preventDefault() } });
document.addEventListener("pointerup", e => {
  const p = pull; pull = null;
  const box = p?.box || e.target.closest?.("[data-dots]");
  if (!box?.q) return;
  if (p?.far && !box.q.one) { [Q.from, Q.to] = [box.q.time(p.a), box.q.time(p.b)]; return refresh() }
  const at = $(".draw svg", box).getBoundingClientRect(), o = nearest(box, e.clientX - at.left, e.clientY - at.top);
  if (o) toRun(o);
});

// ---- the list ----
/** The query and the run that the address names. */
const named = () => rest()[0]?.[0] === "?" ? [] : rest();
/** What is chosen stands in the address, so that it can be sent to others and is there after going back. */
const KEEPS = { tab: "queries", text: "", place: "", kind: "", need: false, sort: "sum", up: false, from: 0, to: 0, last: 0 };
let left = null, written = "";
function readAddress() {
  if (named()[0]) return;
  // from a query back to the list, by whatever link: it is as it was left
  if (Q.seen && written && location.hash === "#slow-queries") history.replaceState(null, "", written);
  if (location.hash === written) return;
  const p = new URLSearchParams(location.hash.split("/?")[1] || "");
  for (const [k, v] of Object.entries(KEEPS)) { const x = p.get(k); Q[k] = x === null ? v : typeof v === "number" ? +x || 0 : typeof v === "boolean" ? x === "true" : x }
  if (!Q_TABS[Q.tab]) Q.tab = "queries";
  if (!/^(sum|runs|half|max|ratio)$/.test(Q.sort)) Q.sort = "sum";
  Q.most = 50; written = location.hash;
}
function writeAddress() {
  if (named()[0]) return;
  const p = new URLSearchParams(Object.entries(KEEPS).filter(([k, v]) => Q[k] !== v).map(([k]) => [k, typeof Q[k] === "number" ? Math.round(Q[k]) : Q[k]])).toString();
  history.replaceState(null, "", written = `#slow-queries${p ? `/?${p}` : ""}`);
}
const openNow = () => D.slow.find(g => g.id === named()[0]);
function statStrip() {
  const all = chosen(), v = all.map(o => o.y).sort((a, b) => a - b), sum = v.reduce((a, b) => a + b, 0), wait = all.reduce((n, o) => n + o.wait, 0), one = (k, b, t) => `<div><span>${k}</span><b>${b}</b><span>${t}</span></div>`;
  return one("Slow operations", num(v.length), v.length ? `of ${many(new Set(all.map(o => o.g)).size, "kind")}` : "none fits") + one("Time in all", v.length ? ms(sum) : "–", v.length ? "that programs waited" : "") + one("Typical", v.length ? ms(quantile(v, .5)) : "–", v.length ? "half took longer" : "") + one("Slowest", v.length ? ms(v.at(-1)) : "–", v.length >= 20 ? `95% took less than ${ms(quantile(v, .95))}` : "") + one("Held up", sum ? percent1(100 * wait / sum) : "–", wait ? `${ms(wait)} for locks, disk or others` : "");
}
/** What would save the most of the slow time that is shown: indexes, and whatever holds queries up. The time that a query waited doesn't
 *  count for its index. */
function remedies() {
  const part = new Map(); let whole = 0;
  for (const o of chosen()) { const p = part.get(o.g) || { sum: 0, wait: 0, n: 0 }; p.sum += o.y; p.wait += o.wait; p.n++; whole += o.y; part.set(o.g, p) }
  const all = [...part].filter(([, p]) => p.wait > .3 * p.sum).map(([g, p]) => ({ g, sum: p.wait }));
  for (const i of advice()) { const own = i.for.filter(g => part.has(g)); if (own.length) all.push({ ...i, for: own, n: own.reduce((n, g) => n + part.get(g).n, 0), sum: own.reduce((n, g) => n + part.get(g).sum - part.get(g).wait, 0) }) }
  return all.map(i => ({ ...i, share: 100 * i.sum / (whole || 1) })).sort((a, b) => b.sum - a.sum);
}
function adviceCard() {
  const all = remedies(), first = Math.min(3, all.length), seen = all.slice(0, Q.all ? 20 : first);
  return !all.length ? "" : `<section class="q-advice"><div class="head"><div><h2>What would help most</h2><p>By its share of the slow time</p></div>${all.length > first ? btn("qadvise", Q.all ? "Show less" : `Show ${num(Math.min(20, all.length) - first)} more`, "small ghost") : ""}</div><ol class="q-tiplines">${seen.map(i => `<li class="q-tipline"><div class="q-gain"><b>${percent1(i.share)}</b><span class="q-track ${i.g ? "waits" : ""}" aria-hidden="true">${bar(i.share)}</span></div>${i.g
    ? `<div class="q-tiptext"><p><b>${esc(i.g.what)}</b> on <b>${esc(i.g.ns)}</b> waits for ${esc((w => w[0].toLowerCase() + w.slice(1))(WAITS[mainWait(i.g)[0]] || mainWait(i.g)[0]))}</p></div><a class="btn small" href="#slow-queries/${i.g.id}">See why</a>`
    : `<div class="q-tiptext"><p>Index ${keyHtml(i.key)} on <b>${esc(i.ns)}</b></p><p class="help">For ${i.for.length === 1 ? `<a href="#slow-queries/${i.for[0].id}">1 query</a>` : `${num(i.for.length)} queries`}, ${many(i.n, "run")}</p></div>${building(i.ns, i.key) ? state("info", "Being built") : btn("suggest", "Create index", "small", i.for[0].id)}`}</li>`).join("")}</ol></section>`;
}
const Q_TABS = { queries: "Queries", operations: "Operations", waits: "Waiting" };
const qTabs = () => `<div class="tabs" role="tablist" aria-label="Show">${Object.entries(Q_TABS).map(([k, t]) => `<button type="button" role="tab" data-act="qtab" data-arg="${k}" aria-selected="${Q.tab === k}">${t}${k === "waits" ? "" : ` <span class="q-n">${num(k === "queries" ? new Set(chosen().map(o => o.g)).size : chosen().length)}</span>`}</button>`).join("")}</div>`;
const LASTS = { 0: "All that is kept", 5: "Last 5 minutes", 15: "Last 15 minutes", 60: "Last hour", 1440: "Last 24 hours" };
const chips = () => Q.to ? `<button type="button" class="small q-chip" data-act="qtime" aria-label="Show the whole time again">${clockOf(Q.from)} to ${clockOf(Q.to)}${sign("close")}</button>${sameTime(Q.from, Q.to, "slow-queries")}` : '<span class="help q-hint">Drag over the chart to choose a time</span>';
const filters = () => `${searchBox("qtext", "Field, collection or program", Q.text)}
<select data-change="qplace" aria-label="Collection"><option value="">All collections</option>${[...new Set([...D.slow.map(g => g.ns), ...Q.place ? [Q.place] : []])].sort().map(n => `<option ${n === Q.place ? "selected" : ""}>${esc(n)}</option>`).join("")}</select>
<select data-change="qlast" aria-label="Time">${Object.entries(LASTS).map(([k, t]) => `<option value="${k}" ${+k === Q.last ? "selected" : ""}>${t}</option>`).join("")}</select>
${seg("Kind", "qkind", { "": "All", reads: "Reads", writes: "Writes" }, Q.kind)}
<label class="check"><input type="checkbox" id="qneed" ${Q.need ? "checked" : ""}>Can be improved</label>`;
const sorter = (k, t) => sortHead(t, "qsort", k, Q.sort === k ? Q.up ? 1 : -1 : 0, true);
const ratio = g => g.read && !gathers(g.first) ? g.read / Math.max(1, g.back) : 0;
function queryTable() {
  const part = new Map();
  for (const o of chosen()) { const p = part.get(o.g) || { g: o.g, v: [], sum: 0 }; p.v.push(o.y); p.sum += o.y; part.set(o.g, p) }
  const by = { sum: p => p.sum, runs: p => p.v.length, half: p => quantile(p.v, .5), max: p => p.v.at(-1), ratio: p => ratio(p.g) }[Q.sort], all = [...part.values()];
  all.forEach(p => p.v.sort((a, b) => a - b));
  all.sort((a, b) => (by(b) - by(a)) * (Q.up ? -1 : 1));
  const whole = all.reduce((n, p) => n + p.sum, 0) || 1;
  if (!all.length) return `<div class="q-none"><p>${none()}</p></div>`;
  return table(["Query", "When", sorter("sum", "Time in all"), sorter("runs", "Runs"), sorter("half", "Typical"), sorter("max", "Slowest"), sorter("ratio", "Read per result")], all.map(({ g, v, sum }) => `<tr data-act="slow" data-arg="${g.id}" tabindex="0"><td class="q-what"><div class="q-line" title="${esc(`${g.what} ${g.text}`)}">${inked(g)}</div><div class="q-sub"><span>${esc(g.ns)}</span>${marks(g)}</div></td><td class="q-when">${strip(g)}</td><td class="n"><div class="q-share"><span>${ms(sum)}</span><span class="help">${num(100 * sum / whole)}%</span><span class="q-track ${g.kind ? "w" : ""}">${bar(100 * sum / whole)}</span></div></td><td class="n">${num(v.length)}</td><td class="n">${ms(quantile(v, .5))}</td><td class="n">${ms(v.at(-1))}</td><td class="n">${ratio(g) ? `<span class="${ratio(g) > 100 ? "q-high" : ""}">${short(ratio(g))}</span>` : '<span class="help">–</span>'}</td></tr>`), none(), "q-table");
}
const none = () => narrowed() ? `No slow query fits this. ${btn("qclear", "Show all", "link")}` : "Nothing here.";
/** One operation's time, the part that it waited in a lighter colour. */
const lasted = (o, most) => `<span class="q-took"><b>${ms(o.y)}</b><svg viewBox="0 0 100 6" preserveAspectRatio="none" aria-hidden="true"><rect width="${(100 * o.y / most).toFixed(1)}" height="6" fill="var(--c${o.kind})" fill-opacity=".3"/><rect width="${(100 * Math.max(0, o.y - o.wait) / most).toFixed(1)}" height="6" fill="var(--c${o.kind})"/></svg></span>`;
function operationTable(all = chosen(), one) {
  const who = !one || new Set(all.map(o => o.d.appName)).size > 1; // the head of a query names its only program
  const most = Math.max(1, ...all.map(o => o.y)), most1 = one ? Math.max(Q.few, Q.run + 1) : Q.most;
  if (!all.length) return `<div class="q-none"><p>${none()}</p></div>`;
  return table(["When", ...one ? [] : ["Query"], "Took", ">Waited", ">Documents read", ">Found or changed", ...who ? ["Program"] : []], all.slice(0, most1).map(o => { const i = o.g.ops.indexOf(o); return `<tr data-act="${one ? "qrun" : "slow"}" data-arg="${one ? i : `${o.g.id}/${i}`}" tabindex="0" ${one && i === Q.run ? 'class="now" aria-selected="true"' : ""}><td class="nowrap">${whenOf(o.t)}</td>${one ? "" : `<td class="q-what"><div class="q-line">${inked(o.g)}</div><div class="q-sub"><span>${esc(o.g.ns)}</span></div></td>`}<td>${lasted(o, most)}</td><td class="n">${o.wait >= .1 ? ms(o.wait) : '<span class="help">–</span>'}</td><td class="n">${o.d.docsExamined == null ? '<span class="help">–</span>' : num(o.d.docsExamined)}</td><td class="n">${o.d.errMsg ? state("bad", "Failed") : num(backOf(o.d) || Number(o.d.ninserted || 0))}</td>${who ? `<td class="q-app" title="${esc(o.d.appName || "")}">${esc(o.d.appName || "Unnamed")}</td>` : ""}</tr>` }), none(), "q-table") + (all.length > most1 ? `<div class="q-more">${btn("qmore", `Show ${num(Math.min(50, all.length - most1))} more`, "small")}</div>` : "");
}
function waitTables() {
  const rows = (all, names, n, last) => { const most = Math.max(1, ...all.map(([, w]) => Number(w.totalMicros))); return all.sort((a, b) => Number(b[1].totalMicros) - Number(a[1].totalMicros)).map(([k, w]) => `<tr><td>${esc(names[k] || k)}</td><td class="n"><div class="q-share"><span>${took(w.totalMicros)}</span><span></span><span class="q-track">${bar(100 * Number(w.totalMicros) / most)}</span></div></td><td class="n">${num(w[n])}</td><td class="n">${took(w.longestMicros)}</td>${last ? `<td class="nowrap">${since(w.longestAt)}</td>` : ""}</tr>`) };
  return `<div class="q-waits"><div><h3>What operations waited for</h3><p class="help">All operations since the server started, slow or not.</p>${table(["Reason", ">In all", ">Times", ">Longest"], rows(Object.entries(D.waits || {}).filter(([, w]) => Number(w.count)), WAITS, "count"), "Nothing has waited since the server started.")}</div>
<div><h3>The server's own work</h3><p class="help">It can hold operations up. Compare the times with those on the chart.</p>${table(["Work", ">In all", ">Times", ">Longest", "When that was"], rows(Object.entries(D.work || {}).filter(([, w]) => Number(w.runs)), WORK, "runs", true), "None since the server started.")}</div></div>`;
}
const legendOfDots = () => '<div class="legend"><span><i class="c0"></i>Reads</span><span><i class="c1"></i>Writes</span></div>';
const listBody = () => Q.tab === "waits" ? waitTables() : Q.tab === "operations" ? operationTable() : queryTable();
function listPage(note = "") {
  const top = head("Slow queries", `Operations that took ${ms(D.limit || 100)} or longer. The server keeps the last 200 of them.`, `<button type="button" class="q-live" data-act="qlive" aria-pressed="${Q.live}"><i></i>Live</button>${btn("threshold", "Change limit")}`);
  if (!D.each.length) return top + note + empty("slow-queries", "Nothing was slow", `No operation has taken ${ms(D.limit || 100)} since the server started. Lower the limit to see the slowest of the fast ones.`, btn("threshold", "Lower the limit", "main")) + (Object.values(D.waits || {}).some(w => Number(w.count)) ? `<section>${waitTables()}</section>` : "");
  return top + `<div class="m-band q-filters">${filters()}</div>${note}<div class="q-top"><section class="q-hero"><div class="q-stats" id="qstats">${statStrip()}</div><div class="q-chart" data-dots><div class="q-charthead">${legendOfDots()}<span id="qchips">${chips()}</span></div><div class="draw"><svg tabindex="0" role="application" aria-label="Every slow operation, by when it ran and how long it took. The arrow keys go from one to the next, Enter opens it."></svg><div class="tip" role="status" hidden></div></div></div></section>
<div id="qadvice">${adviceCard()}</div></div>
<section class="q-list"><div id="qtabs">${qTabs()}</div><div id="qbody">${listBody()}</div></section>`;
}

// ---- one query ----
const bigQuery = d => show(Object.fromEntries(Object.entries(d.command || {}).filter(([k, v]) => !(k === "cursor" && !Object.keys(v || {}).length))), true);
/** The command as the shell takes it. */
function shellOf(g, d) {
  const c = d.command || {}, [db, coll] = refs(g.ns), at = /^[A-Za-z_]\w*$/.test(coll) ? `db.${coll}` : `db.getCollection(${JSON.stringify(coll)})`;
  if (g.what === "find" && c.find) return `${at}.find(${show(c.filter || {})}${c.projection ? `, ${show(c.projection)}` : ""})${c.sort ? `.sort(${show(c.sort)})` : ""}${c.skip ? `.skip(${c.skip})` : ""}${c.limit ? `.limit(${c.limit})` : ""}`;
  if (g.what === "aggregate" && Array.isArray(c.pipeline)) return `${at}.aggregate(${show(c.pipeline, true)})`;
  return "";
}
const whole = d => !show(d.command || {}).includes('"(too long)"');
/** The same command for `explain`, which carries no write out. Null: it can't be explained, or the server kept only a part of it. */
function toExplain(g, d) {
  const c = d.command || {}, [, coll] = refs(g.ns);
  if (!whole(d)) return null;
  if (["find", "aggregate", "count", "distinct"].includes(g.what) && c[g.what]) { const { comment, maxTimeMS, ...x } = c; return x }
  if (g.what === "update" && c.q) return { update: coll, updates: [{ q: c.q, u: { $set: { _: 1 } }, multi: true }] };
  if (g.what === "delete" && c.q) return { delete: coll, deletes: [{ q: c.q, limit: 0 }] };
  return null;
}
/** Asks how the server would run this now. `run`: it also runs it, to count and to time each step. */
async function loadPlan(g, run) {
  const d = g.ops[Q.run]?.d || g.first, c = toExplain(g, d), [db] = refs(g.ns);
  D.plan = { of: `${g.id}/${Q.run}`, none: !c };
  if (!c) return;
  try { D.plan.r = answered(await api("look", { explain: c, verbosity: run ? "executionStats" : "queryPlanner", ...run && { maxTimeMS: READ_TIME }, $db: db })); D.plan.ran = run } catch (e) { if (e.code === "gone" || e.code === 401) throw e; D.plan.err = e.code === 50 ? `It took longer than ${READ_TIME / 1000} seconds and was stopped.` : explained(e) }
}
const STEPS_OF = {
  COLLSCAN: ["Reads every document", "warn"], IXSCAN: ["Looks in an index", "ok"], FETCH: ["Gets the documents", ""], SORT: ["Sorts", "warn"], LIMIT: ["Stops early", "ok"], SKIP: ["Skips", ""], PROJECTION_SIMPLE: ["Picks fields", ""], PROJECTION_DEFAULT: ["Picks fields", ""], PROJECTION_COVERED: ["Answers from the index", "ok"],
  IDHACK: ["Finds it by its _id", "ok"], EXPRESS_IXSCAN: ["Finds it by its _id", "ok"], COUNT: ["Counts", ""], COUNT_SCAN: ["Counts in the index", "ok"], RECORD_STORE_FAST_COUNT: ["Knows the count", "ok"], DISTINCT_SCAN: ["Skips through the index", "ok"], UPDATE: ["Changes them", ""], DELETE: ["Deletes them", ""], OR: ["Puts together", ""], SORT_MERGE: ["Merges in order", ""], EOF: ["Finds nothing", ""], TEXT_MATCH: ["Checks the words", ""],
  $group: ["Groups", ""], $sort: ["Sorts", ""], $limit: ["Stops early", ""], $project: ["Picks fields", ""], $match: ["Filters", ""], $lookup: ["Looks up in another collection", "warn"], $unwind: ["Takes lists apart", ""], $sample: ["Takes some at random", ""], $count: ["Counts", ""],
};
/** A plan's filter as people write it: { a: 1, b: 2 } instead of { $and: [{ a: { $eq: 1 } }, …] }. */
const plainFilter = f => { const all = Array.isArray(f.$and) && Object.keys(f).length === 1 ? f.$and : [f], o = {}; for (const x of all) for (const [k, v] of Object.entries(x)) { if (k in o || k[0] === "$") return f; o[k] = v?.constructor === Object && Object.keys(v).join() === "$eq" ? v.$eq : v } return o };
function stepCard(s) {
  const [name, tone] = STEPS_OF[s.stage] || [s.stage, ""], more = [s.keyPattern && `<code>${esc(show(s.keyPattern))}</code>`, s.sortPattern && `<code>${esc(show(s.sortPattern))}</code>`, s.limitAmount && `after ${num(s.limitAmount)}`, s.skipAmount && num(s.skipAmount), s.filter && Object.keys(s.filter).length && `keeps <code title="${esc(show(s.filter))}">${esc(shapeText(plainFilter(s.filter)))}</code>`, s.detail && `<code title="${esc(s.detail)}">${esc(s.detail)}</code>`].filter(Boolean);
  const n = [s.keysExamined != null && ["keys", s.keysExamined], s.docsExamined != null && ["read", s.docsExamined], s.nReturned != null && ["passed on", s.nReturned]].filter(Boolean);
  return `<div class="q-step ${tone && `q-${tone}`}"><div class="q-stephead"><b>${name}</b><span>${esc(s.stage)}</span></div>${more.map(m => `<p>${m}</p>`).join("")}${n.length ? `<div class="q-counts">${n.map(([k, v]) => `<span><b>${num(v)}</b> ${k}</span>`).join("")}</div>` : ""}</div>`;
}
/** The steps of a plan, the first one at the left. */
function stepsOf(s) { const from = s.inputStages || (s.inputStage ? [s.inputStage] : []); return `${from.length ? `<div class="q-from">${from.map(x => `<div class="q-flow">${stepsOf(x)}</div>`).join("")}</div>${sign("next")}` : ""}${stepCard(s)}` }
function planHtml() {
  const p = D.plan;
  if (!p) return '<p class="help">Loading.</p>';
  if (p.none) return `<p class="help">There is no plan to show: ${whole(openNow()?.ops[Q.run]?.d || {}) ? "this kind of command has none." : "the server keeps only the beginning of commands this long."}</p>`;
  if (p.err) return alert(p.err);
  const r = p.r, cursor = r.stages?.[0]?.$cursor, root = r.executionStats?.executionStages || cursor?.executionStats?.executionStages || r.queryPlanner?.winningPlan || cursor?.queryPlanner?.winningPlan, ran = r.executionStats || cursor?.executionStats, rest = (r.stages || []).slice(1).map(s => { const k = Object.keys(s).find(k => k[0] === "$"); return { stage: k, detail: show(s[k]), nReturned: s.nReturned } });
  if (!root) return '<p class="help">The server tells no plan for this.</p>';
  return `<div class="q-plan" tabindex="0"><div class="q-flow">${stepsOf(rest.length ? { ...root, nReturned: undefined } : root)}${rest.map(s => sign("next") + stepCard(s)).join("")}</div></div>${ran ? `<p class="help">Measured now: ${took(ran.executionTimeMicros ?? 1000 * Number(ran.executionTimeMillis))}, ${num(ran.totalKeysExamined)} index keys and ${num(ran.totalDocsExamined)} documents read, ${num(rest.at(-1)?.nReturned ?? ran.nReturned)} ${rest.length ? "returned" : "found"}.</p>` : ""}`;
}
/** Horizontal bars that share one scale of tens: from what is read to what is found. */
function funnel(g) {
  const seeks = g.first.docsExamined != null, all = !seeks ? [["Documents stored", g.ops.reduce((n, o) => n + Number(o.d.ninserted || 0), 0) / g.runs, "c1"]] : [["Index keys read", mean(g, "keys"), "c0"], ["Documents read", mean(g, "read"), "c0"], [g.what === "aggregate" ? "Results" : g.kind ? "Documents matched" : "Documents found", mean(g, "back"), "c0"]], most = Math.max(1, ...all.map(a => a[1]));
  return `<div class="q-bars">${all.map(([k, v]) => `<div><span>${k}</span><b>${num(v)}</b><span class="meter">${v ? bar(100 * v / most) : ""}</span></div>`).join("")}</div>${seeks && g.read ? `<p class="help">${!ratio(g) ? "It makes its results out of many documents, so it has to read more than it returns." : ratio(g) < 1.5 ? "It reads just what it needs." : `${num(ratio(g))} documents are read for each ${g.what === "aggregate" ? "result" : g.kind ? "one that matches" : "one found"}.`}</p>` : ""}`;
}
/** Where the time of the average run goes. */
function timeSplit(g) {
  const parts = [["Running", (g.sum - g.wait) / g.runs, 0], ...Object.entries(g.why).sort((a, b) => b[1].sum - a[1].sum).slice(0, 4).map(([k, y], i) => [WAITS[k] || k, y.sum / 1000 / g.runs, [3, 4, 2, 1][i], blamed(y.by)])].filter(p => p[1] >= .005), sum = parts.reduce((n, p) => n + p[1], 0) || 1;
  let x = 0;
  return `<svg class="q-split" viewBox="0 0 100 10" preserveAspectRatio="none" aria-hidden="true">${parts.map(p => { const w = 100 * p[1] / sum, r = `<rect x="${x}" width="${parts.length > 1 ? Math.max(.4, w - .4) : w}" height="10" fill="var(--c${p[2]})"/>`; x += w; return r }).join("")}</svg><div class="q-parts">${parts.map(p => `<div><span><i class="c${p[2]}"></i>${p[2] ? "Waited: " : ""}${esc(p[2] ? p[0][0].toLowerCase() + p[0].slice(1) : p[0])}${p[3] ? `<span class="help">${esc(p[3])}</span>` : ""}</span><b>${ms(p[1])}</b><span class="help">${percent1(100 * p[1] / sum)}</span></div>`).join("")}</div>`;
}
function helpCard(g) {
  const [db, coll] = refs(g.ns), plan = g.first.planSummary || "", exact = !["aggregate", "count", "distinct"].includes(g.what) && !Object.keys(wants(g.first).sort).length;
  if (g.key && g.made) return card("What would help", `${state("ok", "The index for this is there now")}${keyHtml(g.key)}<p class="help">Runs from now on should be faster. Those on this page may be from before.</p>`, { cls: "q-fix" });
  if (g.key) return card("This index would help", `${keyHtml(g.key)}<p class="help">It leads straight to the documents instead of reading all of ${esc(g.ns)}. It costs memory, and a little time on every write.</p>${exact ? `<div class="q-then"><div><span>Reads now</span><b>${num(mean(g, "read"))}</b></div>${sign("next")}<div><span>With the index, about</span><b>${num(Math.max(1, mean(g, "back")))}</b></div></div>` : ""}<div class="row">${building(g.ns, g.key) ? state("info", "The index is being built") : btn("suggest", "Create index", "main", g.id)}${btn("copy", "Copy command", "", `db.getSiblingDB(${JSON.stringify(db)}).getCollection(${JSON.stringify(coll)}).createIndex(${show(g.key)})`)}</div>`, { cls: "q-fix" });
  return "";
}
const runFacts = o => { const d = o.d; return facts([["Took", ms(o.y)], o.wait >= .1 && ["Waited", ms(o.wait)], d.planSummary && ["Plan", `<code>${esc(d.planSummary)}</code>`], ["Program", esc(d.appName || "Unnamed")], d.user && ["User", esc(d.user)], ["Address", esc(d.client || "")], d.responseLength != null && ["Answer", size(d.responseLength)], d.errMsg && ["Error", `<span class="err">${esc(d.errMsg)}</span>`]]) };
/** One run beside the usual one: what was different when it took longer. Nothing for a query that ran once. */
function runBeside(g, o) {
  if (g.runs < 3) return "";
  const half = f => quantile(g.ops.map(f).sort((a, b) => a - b), .5), rows = [["Took", x => x.y, ms], ["Waited", x => x.wait, ms], ["Documents read", x => Number(x.d.docsExamined || 0), num], ["Index keys read", x => Number(x.d.keysExamined || 0), num], [g.kind ? "Documents matched" : "Returned", x => backOf(x.d), num], ["Size of the answer", x => Number(x.d.responseLength || 0), size]].map(([name, f, say]) => ({ name, now: f(o), usual: half(f), say })).filter(x => x.now || x.usual);
  const more = x => { const by = x.usual ? x.now / x.usual : x.now ? Infinity : 1; return by >= 1.5 ? `<span class="q-more1">${by > 99 ? "far more" : `${num(by, 1)} ×`}</span>` : by <= .67 ? `<span class="help">${x.now ? `${num(100 * (1 - by))}% less` : "none"}</span>` : '<span class="help">as usual</span>' };
  const t = rows[0], why = t.now < 1.5 * t.usual ? "It took about as long as the others." : rows.slice(1).filter(x => x.now > 1.5 * x.usual).map(x => ({ Waited: "waited longer", "Documents read": "read more documents", "Index keys read": "read more of the index", "Size of the answer": "returned more" })[x.name]).filter(Boolean).slice(0, 2).join(" and ");
  return `<div class="q-beside"><h3>Beside the typical run</h3><p class="help">${/^It took/.test(why) ? why : why ? `It took longer, and it ${why}.` : "It took longer for the same work, so the machine was probably busy."}</p>${table(["", ">This run", ">Typical", ">"], rows.map(x => `<tr><td>${x.name}</td><td class="n"><b>${x.say(x.now)}</b></td><td class="n">${x.say(x.usual)}</td><td class="n">${more(x)}</td></tr>`), "", "wideonly")}</div>`;
}
/** To the same moment on other pages. */
const runElsewhere = o => { const t = `from=${Math.round(o.t - o.y - 60000)}&to=${Math.round(o.t + 60000)}`; return `<a class="btn small" href="#metrics/?${t}">Metrics at this time</a><a class="btn small" href="#logs/?${t}">Logs at this time</a>` };
function runHtml(g) {
  const o = g.ops[Q.run] || g.ops[0], sh = shellOf(g, o.d);
  return `<div class="head"><h2>The run at ${whenOf(o.t)}</h2><div class="row">${runElsewhere(o)}</div></div><div class="q-run"><div class="q-code"><pre>${paint(bigQuery(o.d))}</pre>${btn("copy", "Copy", "small", sh && whole(o.d) ? sh : bigQuery(o.d))}</div>${runFacts(o)}</div>${runBeside(g, o)}`;
}
function queryPage(g) {
  const one = (k, b, t) => `<div><span>${k}</span><b>${b}</b><span>${t}</span></div>`, all = D.slow.reduce((n, x) => n + x.sum, 0) || 1, who = [...g.ops.reduce((m, o) => m.set(o.d.appName || "Unnamed", (m.get(o.d.appName || "Unnamed") || 0) + 1), new Map())].sort((a, b) => b[1] - a[1]);
  return head(`<span class="q-op ${g.kind ? "w" : "r"}">${esc(g.what)}</span>${esc(g.ns)}`, `${many(g.runs, "slow run")}, the last ${since(g.ops[0].t)}, by ${esc(who.slice(0, 2).map(w => w[0]).join(" and "))}${who.length > 2 ? " and others" : ""}`, `<a class="btn" href="#slow-queries">All slow queries</a>${btn("open", "Open collection", "", g.ns)}`)
    + `<section class="q-hero">${g.text ? `<div class="q-shape"><code>${paint(g.text).replaceAll("?", '<i class="q-any">?</i>')}</code></div>` : ""}<div class="q-stats four">${one("Of all slow time", percent1(100 * g.sum / all), `${ms(g.sum)} in ${many(g.runs, "run")}`)}${one("Typical", ms(g.half), g.runs > 1 ? "half took longer" : "the only run")}${one("Slowest", ms(g.max), g.runs >= 20 ? `95% took less than ${ms(g.most)}` : g.runs > 1 ? `the quickest of these ${ms(Math.min(...g.ops.map(o => o.y)))}` : "the only run")}${one("Read per result", ratio(g) ? num(ratio(g)) : "–", ratio(g) ? "documents, 1 is best" : g.read ? "no measure when it groups" : "it looks for nothing")}</div></section>
<div class="q-cols"><div>${card("Why it is slow", g.signs.length ? `<ul class="q-signs">${g.signs.map(s => `<li class="${TONE[s.level]}">${icon(s.level)}<div><b>${s.title}</b><p>${s.text}</p></div></li>`).join("")}</ul>` : `<p class="help">Nothing stands out. It may be the amount of work, or the machine was busy: compare the times with <a href="#metrics">Metrics</a>.</p>`, { cls: "q-reasons" })}
${card("How the server runs it", `<div id="qplan">${planHtml()}</div>`, { help: "Its plan today, which may differ from when it was slow.", right: g.kind || D.plan?.none ? "" : btn("qmeasure", "Run it and count", "small") })}
<section class="q-runs"><div class="head"><h2>Runs</h2></div><div class="q-chart small" data-dots data-one="${g.id}"><div class="draw"><svg tabindex="0" role="application" aria-label="The runs of this query, by when they were and how long they took. The arrow keys go from one to the next, Enter shows it."></svg><div class="tip" role="status" hidden></div></div></div><div id="qruns">${operationTable(g.ops, true)}</div></section></div>
<div>${helpCard(g) || card("What would help", `<p class="help">${g.wait > .3 * g.sum && REMEDY[mainWait(g)[0]] ? REMEDY[mainWait(g)[0]] : /^COLLSCAN/.test(g.first.planSummary || "") ? "There is no index that would surely make this faster: too much of the collection matches, or the filter has parts that no index serves." : g.kind && !g.read ? "Fewer indexes on the collection, or smaller groups of documents, if writes have to be quicker." : "No index is missing, as far as the filter tells."}</p>`, { cls: "q-fix" })}
${card("Where the time goes", timeSplit(g), { help: "The average run" })}${card("How much it looks at", funnel(g), { help: "The average run" })}</div></div>
<section id="qrun">${runHtml(g)}</section>`;
}

// ---- the page ----
/** Shows anew what depends on what is chosen, and leaves the fields alone that somebody types into. */
function refresh() {
  if (where() !== "slow-queries") return;
  const g = openNow();
  writeAddress();
  if (g) { put("qrun", runHtml(g)); put("qruns", operationTable(g.ops, true)); put("qplan", planHtml()) }
  else { put("qstats", statStrip()); put("qadvice", adviceCard()); put("qtabs", qTabs()); put("qchips", chips()); put("qbody", listBody()) }
  drawAll();
}
V["slow-queries"] = {
  load: async () => {
    readAddress();
    await loadSlow();
    const [id, run] = named(), g = openNow();
    if (id !== Q.seen) { Q.seen = id; Q.few = 5; D.plan = null }
    if (g) { Q.run = g.ops[+run] ? +run : 0; await loadPlan(g) }
  },
  crumbs: () => { const g = openNow(); return g ? [`${g.what} ${g.ns}`] : [] },
  html: () => { const id = named()[0], g = openNow(); setTimeout(() => { drawAll(); if (!g && left?.hash === location.hash) { scrollTo(0, left.y); left = null } }); return g ? queryPage(g) : listPage(id ? alert('<b>This query is not on the list any more.</b> The server keeps the last 200 slow operations. <a href="#slow-queries">Show those</a>', "info") : "") },
  /** Each entry is a kilobyte, so not every second. An open query stays as it is while someone reads. */
  tick: n => Q.live && n % 5 === 0 && !pull && !named()[0] && D.each.length ? [may(loadSlow())] : [],
  show: () => { if (Q.live && !pull && !named()[0] && D.each.length && !$("[data-dots].on")) refresh() },
};
Object.assign(ACT, {
  slow: a => { left = { hash: location.hash, y: scrollY }; location.hash = `slow-queries/${a}` },
  suggest: id => { const g = D.slow.find(g => g.id === id); if (!g) return; const i = advice().find(i => i.for.includes(g)); addIndex(g.ns, openNow() ? g.key : i?.key || g.key); draw() },
  threshold: () => ask("Which operations are slow?", `<label>Slower than, in ms<input name="ms" inputmode="numeric" value="${D.limit}" autocomplete="off"></label><p class="help">Kept through restarts, unless the server is started with <code>--slowms</code>. A lower limit fills the list faster.</p>`, "Save", async f => { if (!/^\d{1,7}$/.test(f.get("ms"))) throw Error("Give a whole number of milliseconds."); await own("limit", { ms: +f.get("ms") }); await again(); say("Limit saved.") }),
  qtab: a => { Q.tab = a; writeAddress(); draw(); $("#qtabs [aria-selected=true]")?.focus({ preventScroll: true }) },
  qkind: a => { Q.kind = a; $$("[data-act=qkind]").forEach(b => b.setAttribute("aria-pressed", b.dataset.arg === a)); refresh() },
  qplace: a => { Q.place = a; refresh() },
  qlast: a => { Q.last = +a; Q.from = Q.to = 0; refresh() },
  qtime: () => { Q.from = Q.to = 0; refresh() },
  qclear: () => { Object.assign(Q, { text: "", place: "", kind: "", need: false, from: 0, to: 0, last: 0 }); writeAddress(); draw() },
  qsort: a => { if (Q.sort === a) Q.up = !Q.up; else [Q.sort, Q.up] = [a, false]; refresh() },
  qmore: () => { Q.most += 50; Q.few += 50; refresh() },
  qadvise: () => { Q.all = !Q.all; refresh() },
  qlive: (_, b) => { Q.live = !Q.live; b.setAttribute("aria-pressed", Q.live); if (Q.live) return again() },
  qrun: async a => { Q.run = +a; const g = openNow(); if (!g) return; refresh(); $("#qrun")?.scrollIntoView({ block: "nearest" }); await loadPlan(g); refresh() },
  qmeasure: async (_, b) => { const g = openNow(); b.disabled = true; try { await loadPlan(g, true) } finally { b.disabled = false } refresh() },
});
document.addEventListener("input", e => { if (e.target.id === "qtext") { Q.text = e.target.value; refresh() } if (e.target.id === "qneed") { Q.need = e.target.checked; refresh() } });
addEventListener("resize", () => drawAll());
return { took, loadSlow, missing, advice, building, indexFor, timeMarks };
})();
