"use strict";
// The tab Pipeline of the page Collections: an aggregation as a list of stages that one can turn off, move and look behind, or as text.

{
const X = V.collections.parts;
SIGNS.stages ??= '<rect x="4" y="3.5" width="16" height="5" rx="1.5"/><rect x="4" y="15.5" width="16" height="5" rx="1.5"/><path d="M12 8.5v7M9.5 13l2.5 2.5 2.500-2.5"/>';
SIGNS.eye ??= '<path d="M2.500 12S6 5.500 12 5.500 21.500 12 21.500 12 18 18.500 12 18.500 2.500 12 2.500 12z"/><circle cx="12" cy="12" r="2.800"/>';
SIGNS.sigma ??= '<path d="M17.500 7V4.500h-11L13 12l-6.500 7.500h11V17"/>';
/** What each stage does, and what a new one of it begins with. Those that write are only reached by typing them as text. */
const STAGES = {
  $match: ["Keep the documents that match", '{ status: "paid" }'],
  $group: ["Put documents together and count, add up or average", '{\n  _id: "$status",\n  count: { $sum: 1 }\n}'],
  $sort: ["Put them in an order", "{ count: -1 }"],
  $project: ["Choose the fields that go on", "{ name: 1 }"],
  $addFields: ["Work out new fields", '{ year: { $year: "$at" } }'],
  $limit: ["Keep the first few", "20"],
  $skip: ["Leave out the first few", "20"],
  $unwind: ["One document for each item of a list", '"$items"'],
  $lookup: ["Join documents of another collection", '{\n  from: "other",\n  localField: "other_id",\n  foreignField: "_id",\n  as: "found"\n}'],
  $unset: ["Remove a field", '"field"'],
  $count: ["Only say how many there are", '"n"'],
  $sortByCount: ["Count by a value, the most frequent first", '"$status"'],
  $bucketAuto: ["Count by ranges of a value", '{ groupBy: "$total", buckets: 5 }'],
  $facet: ["Several pipelines over the same documents", '{\n  all: [{ $count: "n" }]\n}'],
  $sample: ["Take some at random", "{ size: 20 }"],
  $replaceRoot: ["Put a part in the place of the document", '{ newRoot: "$customer" }'],
};
X.stageNames = Object.keys(STAGES);

/** `list`: the stages { op, text, on }, made from the text `from`. `after`: how many of them have run for what is shown, null for all.
 *  `counts`: how many documents each of them hands on. */
const P = { way: "stages", list: null, from: null, after: null, counts: null, place: "" };
try { if (localStorage.getItem("explorer.pipeline") === "text") P.way = "text" } catch { }
/** A value as one would write it: what is short stays on one line. */
function bodyText(v, by = "") {
  const one = show(v), box = Array.isArray(v) ? [v.map(x => ["", x]), "[]"] : v instanceof Map ? [[...v].map(([k, x]) => [`${plainName.test(k) ? k : JSON.stringify(k)}: `, x]), "{}"] : null;
  return !box || one.length + by.length < 46 ? one : `${box[1][0]}\n${box[0].map(([k, x]) => `${by}  ${k}${bodyText(x, by + "  ")}`).join(",\n")}\n${by}${box[1][1]}`;
}
X.bodyText = bodyText;
const indent = (t, by) => t.replace(/\n/g, "\n" + by);
/** Comments would be lost in the list of stages, so a text with some stays text. */
const commented = t => /\/\/|\/\*/.test(t.replace(/"(?:[^"\\\n]|\\[^])*"|'(?:[^'\\\n]|\\[^])*'/g, ""));
function readStages(text) {
  try { const p = parse(text.trim() || "[]"); return Array.isArray(p) && p.every(s => s instanceof Map && s.size === 1) ? p.map(s => { const [[op, v]] = s; return { op, text: bodyText(v), on: true } }) : null } catch { return null }
}
/** The stages of what stands in S.pipe, or null when it can only be shown as text. */
function stages() {
  if (P.place !== ns()) { P.place = ns(); P.after = P.counts = P.list = null }
  if (!P.list || P.from !== S.pipe) { P.list = readStages(S.pipe); P.from = S.pipe; P.counts = null }
  return P.list;
}
const asText = list => list.length ? `[\n${list.map(s => `  { ${s.op}: ${indent(s.text.trim() || "{}", "  ")} }`).join(",\n")}\n]` : "[]";
/** Writes the stages that are on back into S.pipe, which is what gets saved, run and copied. */
function write() { S.pipe = P.from = asText(P.list.filter(s => s.on)); P.counts = null }
const inText = () => P.way === "text" || !stages() || commented(S.pipe);

// ---- the left half ----
const F1 = X.stageForms;
F1.host({ at: i => P.list[i], before: i => P.list.slice(0, i), redraw: i => { const li = $(`.pl-stage[data-at="${i}"]`); if (!li) return; $(".pl-body", li).innerHTML = F1.form(P.list[i], i); finish(li) }, wrote: i => { const had = P.counts; write(); settled(i); if (had) $$(".pl-n").forEach(n => n.remove()) } });
/** That a mistake is mended shows at once. */
const settled = i => { const li = $(`.pl-stage[data-at="${i}"]`); if (li && !wrongStage(i)) { $(":scope>.err", li).hidden = true; li.classList.remove("wrong") } };
X.fieldsFor = t => F1.fieldsAfter(P.list.slice(0, +t.closest(".pl-stage").dataset.at));
const wrongStage = i => { const s = P.list?.[i]; if (!s?.on) return ""; if (s.bad && !s.raw) return s.bad; try { parse(s.text); return "" } catch (e) { return e.message } };
/** The stage that the server complained of, if it named one that stands there once. */
const blamed = () => { const err = D.piped?.err, hits = err ? (P.list || []).map((s, i) => [s, i]).filter(([s]) => s.on && new RegExp(`\\${s.op}(?![\\w])`).test(err)) : []; return hits.length === 1 ? hits[0][1] : -1 };
const countOf = k => P.counts?.[k] == null ? "" : `<span class="pl-n">${P.counts[k] === "?" ? "takes too long to count" : many(P.counts[k], "document")}</span>`;
const look1 = (k, name) => { const on = (P.after ?? P.list.length) === k; return `<button type="button" class="only ghost small pl-eye" data-act="plafter" data-arg="${k}" aria-pressed="${on}" aria-label="${name}" data-tip="${name}">${sign("eye")}</button>` };
/** A mistake in a stage that nobody has left yet isn't shown. */
function stageCard(s, i) {
  const form = F1.form(s, i), bad = s.fresh ? "" : wrongStage(i), n = P.list.length, told = STAGES[s.op]?.[0] || (/^\$(out|merge)$/.test(s.op) ? "Writes the result into a collection" : "");
  return `<li class="pl-stage ${form ? "formed" : ""} ${s.on ? "" : "off"} ${bad || blamed() === i ? "wrong" : ""} ${(P.after ?? n) === i + 1 ? "seen" : ""}" data-at="${i}"><div class="pl-top"><span class="pl-no pl-grip" data-grip="${i}" title="Drag to move">${i + 1}</span><button type="button" class="pl-op" data-act="plkind" data-arg="${i}" aria-haspopup="menu" aria-label="Kind of stage ${i + 1}: ${esc(s.op)}">${esc(s.op)}${sign("down")}</button><span class="help cut pl-told">${told}</span>${F1.has(s.op) ? `<button type="button" class="only ghost small pl-raw" data-act="plraw" data-arg="${i}" aria-pressed="${!form}" aria-label="Write stage ${i + 1} as text" data-tip="${form ? "Write it as text" : "Show it as a form"}">${sign("code")}</button>` : ""}${look1(i + 1, "Show what comes out here")}<span class="switch pl-sw"><input type="checkbox" role="switch" class="pl-on" data-plon="${i}" ${s.on ? "checked" : ""} aria-label="Use stage ${i + 1}" data-tip="${s.on ? "Leave this stage out" : "Use this stage"}"></span>${signBtn("plmore", "more", `More for stage ${i + 1}`, i, "ghost small")}</div>
<div class="pl-body">${form || V.collections.editor("stage", s.text, { label: `${s.op}, stage ${i + 1}` })}</div><p class="err" ${bad ? "" : "hidden"}>${esc(bad)}</p></li>${s.on ? `<li class="pl-flow" aria-hidden="${!P.counts}">${countOf(i + 1)}</li>` : ""}`;
}
function builder() {
  const all = stages(), c = D.stats?.count;
  return `<ol class="pl-list"><li class="pl-from ${P.after === 0 ? "seen" : ""}"><span class="pl-no">${sign("collections")}</span><b class="cut">${esc(plain(S.coll))}</b><span class="help">${c == null ? "" : many(c, "document")}</span><span class="x-gap"></span>${look1(0, "Show the documents before the first stage")}</li><li class="pl-flow"></li>${all.map(stageCard).join("")}</ol><button type="button" class="pl-add" data-act="pladd" aria-haspopup="menu">${sign("plus")}Add stage</button>`;
}
function editHalf() {
  const text = inText(), keys = /Mac|iP/.test(navigator.platform) ? "⌘ Enter" : "Ctrl Enter";
  return `<div class="x-bar pl-bar">${seg("Write the pipeline as", "plway", { stages: "Stages", text: "Text" }, text ? "text" : "stages")}${savedButton("pipe")}<button type="button" class="small only" data-act="pltools" aria-haspopup="menu" aria-label="More for this pipeline" data-tip="More">${sign("more")}</button><span class="x-gap"></span><button class="main small x-with" title="${keys}">${sign("run")}Run</button></div>
<div class="pl-scroll" id="pledit">${text ? `<div class="pl-text">${V.collections.editor("pipe", S.pipe, { lines: true, label: "Stages" })}</div>` : builder()}</div>`;
}
const redrawEdit = () => { const e = $("#pledit"); if (!e) return; const y = e.scrollTop; $(".pl-form").innerHTML = editHalf(); finish($(".pl-form")); $("#pledit").scrollTop = y };

// ---- the right half ----
function shownName() {
  const all = stages();
  if (!all || P.after == null || P.after >= all.length) return "Result";
  return P.after ? `After stage ${P.after}, ${esc(all[P.after - 1].op)}` : "Before the first stage";
}
function outHalf() {
  const p = D.piped;
  const rows = !p ? `<div class="x-empty"><span class="mark">${sign("stages")}</span><h2>Run the pipeline to see what comes out</h2><p class="help">You see the first 20 documents. ${inText() ? "" : "The eye beside a stage shows what it hands on. "}It stops after ${READ_TIME / 1000} seconds.</p></div>`
    : p.err ? `<div class="x-pad">${alert(esc(p.err))}</div>`
    : !p.docs.length ? `<div class="x-empty"><span class="mark">${sign("search")}</span><h2>No results</h2><p class="help">${P.after == null ? "The pipeline gives no documents." : "Nothing comes out here."}</p></div>`
    : S.shape === "json" ? `<div class="x-cards">${p.docs.map((d, i) => X.docCard(d, i, false)).join("")}</div>` : `<div class="x-grid">${X.grid(p.docs, X.columnsOf(p.docs, { hide: [], split: ['["_id"]'], wide: {}, first: [] }), false)}</div>`;
  return rows + (p && !p.err ? `<div class="pl-foot"><span class="help">${p.more ? `The first ${p.docs.length} documents` : many(p.docs.length, "document")} · ${num(Math.max(1, p.ms))} ms</span>${!inText() && P.list.some(s => s.on) && !P.counts ? `<button type="button" class="small x-with" data-act="plcount">${sign("sigma")}Count after each stage</button>` : ""}</div>` : "");
}
const outTop = () => `<h2>${shownName()}</h2><span class="x-gap"></span>${seg("Show results as", "plshape", { table: "Table", json: "JSON" }, S.shape === "json" ? "json" : "table")}`;
function redrawOut() { const e = $("#piped"); if (!e) return; e.innerHTML = outHalf(); finish(e); $("#pltop").innerHTML = outTop() }

const html = () => `<div class="pl">${panes("pipeline", `<form class="pl-form" data-form="pipe">${editHalf()}</form>`, `<section class="pl-out" aria-label="Result"><div class="x-bar" id="pltop">${outTop()}</div><div id="piped">${outHalf()}</div></section>`, { size: 460, least: 360, most: 900, name: "Width of the stages" })}</div>`;

// ---- running ----
const reads = all => all.filter(s => !/^\$(out|merge)$/.test([...s.keys()][0]));
async function run() {
  const all = inText() ? null : stages(), place = ns();
  let pipeline;
  try {
    if (all) {
      all.forEach(s => s.fresh = false);
      const i = all.findIndex((_, i) => wrongStage(i));
      if (i >= 0) { redrawEdit(); throw Error(`Stage ${i + 1} can't be read. ${wrongStage(i)}`) }
      pipeline = (P.after == null ? all : all.slice(0, P.after)).filter(s => s.on).map(s => new Map([[s.op, parse(s.text)]]));
      if (P.after != null) pipeline = [...reads(pipeline), { $limit: 20 }];
    } else {
      pipeline = parse(S.pipe);
      if (!Array.isArray(pipeline)) throw Error("A pipeline starts with [.");
    }
  } catch (e) { D.piped = { err: e.message }; return redrawOut() }
  const last = pipeline.at(-1), target = last instanceof Map && (last.get("$out") ?? last.get("$merge"));
  if (!target) return start(pipeline, place);
  const into = target instanceof Map ? target.get("coll") ?? target.get("into") ?? target : target;
  return ask("Write the results?", `<p>This pipeline ends with <code>${esc([...last.keys()][0])}</code>, which writes into <b>${esc(plain(typeof into === "string" ? into : show(into)))}</b>.${last.has("$out") ? " What is in that collection now is replaced." : ""}</p>`, "Run and write", () => start(pipeline, place), last.has("$out") ? "danger" : "main");
}
async function start(pipeline, place) {
  const from = performance.now(), coll = S.coll, db = S.db, e = $("#piped");
  if (e) e.setAttribute("aria-busy", "true");
  let out;
  try {
    const { cursor } = await cmd(db, { aggregate: coll, pipeline, cursor: { batchSize: 20 }, maxTimeMS: READ_TIME });
    out = { docs: cursor.firstBatch, more: Number(cursor.id) > 0, ms: performance.now() - from };
    if (pipeline.some(s => s instanceof Map && (s.has("$out") || s.has("$merge")))) D.stale = true;
    if (Number(cursor.id)) may(cmd(db, { killCursors: coll, cursors: [cursor.id] }));
  } catch (e) { out = { err: e.code === 50 ? `This took longer than ${READ_TIME / 1000} seconds and was stopped.` : e.message } }
  if (place !== ns()) return;
  D.piped = out;
  $("#piped")?.removeAttribute("aria-busy");
  if (!inText()) redrawEdit();
  redrawOut();
  if (innerWidth <= 1080) $(".pl-out")?.scrollIntoView({ block: "start", behavior: matchMedia("(prefers-reduced-motion:reduce)").matches ? "auto" : "smooth" });
}
/** How many documents come out of each stage. One after the other, and it gives up at the first that takes long: the rest take longer. */
async function count() {
  const place = ns(), text = S.pipe, all = stages(), counts = {};
  const before = [];
  say("Counting after each stage.");
  for (let i = 0; i < all.length; i++) {
    if (!all[i].on) continue;
    if (/^\$(out|merge)$/.test(all[i].op)) break;
    try { before.push(new Map([[all[i].op, parse(all[i].text)]])) } catch { break }
    const r = await may(look(S.db, { aggregate: S.coll, pipeline: [...before, { $count: "n" }], cursor: {}, maxTimeMS: 5000 }));
    if (place !== ns() || text !== S.pipe) return;
    counts[i + 1] = r ? Number(r.cursor.firstBatch[0]?.n ?? 0) : "?";
    P.counts = counts; redrawEdit();
    if (!r) break;
  }
  $("#toast").classList.remove("on"); redrawOut();
}

/** After the list of stages was changed: everything is drawn anew, and the field of stage `i` is in focus. */
function changed(i) { write(); redrawEdit(); if (i != null) { const li = $(`.pl-stage[data-at="${i}"]`), t = li && $(".pl-body :is(textarea,input,select)", li); t?.focus({ preventScroll: true }); li?.scrollIntoView({ block: "nearest" }); if (t?.matches("textarea")) t.setSelectionRange(t.value.length, t.value.length) } }
const stageMenu = act => X.stageNames.map(k => `<button type="button" role="menuitem" tabindex="-1" data-act="${act}" data-arg="${k}"><span class="pl-item"><b>${k}</b><span>${STAGES[k][0]}</span></span></button>`).join("");
/** What a new stage begins with: an example with fields that are really there. */
function startOf(k, before) {
  const known = [...F1.fieldsAfter(before)], first = (...kinds) => known.find(([n, f]) => n !== "_id" && kinds.includes(f.kind))?.[0], word = known.find(([n, f]) => n !== "_id" && f.kind === "string" && f.values.size && [...f.values.values()].some(c => c > 1))?.[0] || first("string") || "_id", number = first("double", "int", "long", "decimal"), list = first("array");
  const own = { $match: () => "{}", $group: () => `{\n  _id: ${show("$" + word)},\n  count: { $sum: 1 }\n}`, $sort: () => `{ ${show(known.find(([n]) => n === "count")?.[0] || first("date") || number || "_id")}: -1 }`, $project: () => `{ ${show(word)}: 1 }`, $unwind: () => list && show("$" + list), $unset: () => show(word), $sortByCount: () => show("$" + word), $bucketAuto: () => number && `{ groupBy: ${show("$" + number)}, buckets: 5 }`,
    $lookup: () => { const other = (D.colls[S.db] || []).map(c => c.name).find(c => c !== S.coll); return other && `{\n  from: ${show(other)},\n  localField: ${show(known.find(([n]) => /_id$|Id$/.test(n) && n !== "_id")?.[0] || word)},\n  foreignField: "_id",\n  as: ${show(other.replace(/\W/g, "_"))}\n}` } };
  return own[k]?.() || STAGES[k][1];
}
let at = null; // where the menu of kinds puts what one chooses: { set: i } or { add: i }

X.pipeTools = { use: text => { S.pipe = text; P.after = null; D.piped = null; if (S.tab === "pipeline" && $(".pl")) { redrawEdit(); redrawOut() } } };
Object.assign(ACT, {
  plway: a => {
    if (a === "stages" && !stages()) return say("This text is not a list of stages yet. Correct it first.");
    if (a === "stages" && commented(S.pipe)) return say("This text has comments, which the list of stages can't keep.");
    P.way = a; P.after = null; try { localStorage.setItem("explorer.pipeline", a) } catch { }
    if (a === "stages") P.list = null;
    redrawEdit(); redrawOut();
  },
  plshape: a => { S.shape = a; redrawOut() },
  pladd: (_, b) => { at = { add: stages().length }; openPop(b, stageMenu("plput"), { menu: true, name: "Kinds of stages" }); pop.classList.add("pl-kinds") },
  plkind: (i, b) => { at = { set: +i }; openPop(b, stageMenu("plput"), { menu: true, name: "Kinds of stages" }); pop.classList.add("pl-kinds") },
  plput: k => {
    const list = stages(), fresh = { op: k, text: startOf(k, list.slice(0, at.set ?? at.add)), on: true, fresh: true };
    if (at.set != null) { const was = list[at.set], untouched = was.fresh || was.text.trim() === STAGES[was.op]?.[1] || /^\{\s*\}$/.test(was.text); list[at.set] = { op: k, text: untouched ? fresh.text : was.text, on: was.on, raw: was.raw, fresh: untouched }; return changed(at.set) }
    list.splice(at.add, 0, fresh); P.after = null; changed(at.add);
    if (k === "$lookup") F1.learnFrom(F1.model(fresh)?.from).then(() => $(`.pl-stage[data-at="${at?.add}"]`) && redrawEdit());
  },
  plraw: i => {
    const s = stages()[i];
    if (s.bad) { if (!s.raw) { s.raw = true; s.bad = ""; return changed(+i) } s.bad = "" }
    if (F1.model(s)) s.raw = true;
    else { s.raw = false; if (!F1.model(s)) { s.raw = true; return say(wrongStage(+i) ? "Correct the text first." : "This stage says more than the form can show.") } }
    changed(+i);
  },
  plmore: (i, b) => {
    const n = stages().length; i = +i;
    openMenu(b, [i > 0 && { act: "plmove", arg: `${i} -1`, text: "Move up", sign: "asc" }, i < n - 1 && { act: "plmove", arg: `${i} 1`, text: "Move down", sign: "desc" }, { act: "plafterthis", arg: i + 1, text: "Add a stage below", sign: "plus" }, { act: "pltwice", arg: i, text: "Duplicate", sign: "copy" }, "-", { act: "pldrop", arg: i, text: "Delete stage", sign: "trash", danger: true }], { right: true });
  },
  plafterthis: i => { at = { add: +i }; const b = $(`.pl-stage[data-at="${i - 1}"] .pl-op`); setTimeout(() => { openPop(b, stageMenu("plput"), { menu: true, name: "Kinds of stages" }); pop.classList.add("pl-kinds") }) },
  plmove: a => { const [i, d] = a.split(" ").map(Number), l = stages(); [l[i], l[i + d]] = [l[i + d], l[i]]; P.after = null; changed(i + d) },
  pltwice: i => { const l = stages(); l.splice(+i + 1, 0, { op: l[i].op, text: l[i].text, on: l[i].on, raw: l[i].raw }); P.after = null; changed(+i + 1) },
  pldrop: i => { const l = stages(), was = [...l]; l.splice(+i, 1); P.after = null; changed(); X.sayUndo("Stage deleted.", () => { P.list = was; changed(+i) }) },
  plafter: k => { P.after = +k === stages().length ? null : +k; return run() },
  plcount: count,
  pltools: (_, b) => openMenu(b, [inText() && { act: "plformat", text: "Format the text", sign: "logs" }, { act: "copy", arg: S.pipe, text: "Copy the pipeline", sign: "copy" }, { act: "copy", arg: `db.getCollection(${JSON.stringify(S.coll)}).aggregate(${S.pipe})`, text: "Copy as a command for the shell", sign: "console" }, "-", { act: "plclear", text: "Start anew", sign: "trash" }]),
  plclear: () => { const was = S.pipe; X.pipeTools.use("[]"); if (was !== "[]") X.sayUndo("Pipeline cleared.", () => X.pipeTools.use(was)) },
  plformat: () => { const all = commented(S.pipe) ? null : readStages(S.pipe); if (!all) return say(commented(S.pipe) ? "Formatting would lose the comments." : "This text is not a list of stages yet."); S.pipe = asText(all); redrawEdit() },
});
FORMS.pipe = f => { if (f.has("pipe")) S.pipe = f.get("pipe"); P.after = null; return run() };
document.addEventListener("input", e => {
  const t = e.target;
  if (t.name === "pipe") { S.pipe = t.value; return }
  if (t.name !== "stage" || !t.closest(".pl-stage")) return;
  const li = t.closest(".pl-stage"), i = +li.dataset.at, had = P.counts;
  P.list[i].text = t.value; P.list[i].fresh = false; write();
  const bad = wrongStage(i), err = $(":scope>.err", li);
  // a mistake is told once the person has gone on; that it is mended, at once
  if (!bad) { err.hidden = true; li.classList.remove("wrong") }
  if (had) $$(".pl-n").forEach(n => n.remove());
});
document.addEventListener("focusout", e => {
  const li = e.target.closest?.(".pl-stage"), body = li && e.target.closest(".pl-body");
  if (!body || !li.isConnected || !P.list?.[li.dataset.at] || li.contains(e.relatedTarget)) return;
  P.list[li.dataset.at].fresh = false;
  const bad = wrongStage(+li.dataset.at), err = $(":scope>.err", li);
  err.textContent = bad; err.hidden = !bad; li.classList.toggle("wrong", !!bad);
});
document.addEventListener("change", e => { const i = e.target.dataset?.plon; if (i != null) { stages()[i].on = e.target.checked; P.after = null; changed(); $(`[data-plon="${i}"]`)?.focus() } });
/** Dragging a stage by its number. The list shows where it would go, and Escape leaves it where it was. */
document.addEventListener("pointerdown", e => {
  const g = e.target.closest?.("[data-grip]");
  if (!g || e.button) return;
  e.preventDefault();
  const from = +g.dataset.grip, li = g.closest(".pl-stage"), all = $$(".pl-stage"), y0 = e.clientY; let to = from, moved = false;
  const mark = () => all.forEach((x, k) => { x.classList.toggle("drop-above", moved && to !== from && k === to && to < from); x.classList.toggle("drop-below", moved && to !== from && k === to && to > from) });
  const move = m => { if (!moved && Math.abs(m.clientY - y0) < 5) return; moved = true; li.classList.add("dragged"); to = from; all.forEach((x, k) => { const b = x.getBoundingClientRect(), mid = (b.top + b.bottom) / 2; if (k < from && m.clientY < mid) to = Math.min(to, k); if (k > from && m.clientY > mid) to = Math.max(to, k) }); mark() };
  const key = k => { if (k.key === "Escape") { k.preventDefault(); k.stopPropagation(); to = from; moved = false; g.releasePointerCapture(e.pointerId) } };
  g.setPointerCapture(e.pointerId);
  g.addEventListener("pointermove", move); document.addEventListener("keydown", key, true);
  g.addEventListener("pointercancel", () => { to = from });
  g.addEventListener("lostpointercapture", () => { g.removeEventListener("pointermove", move); document.removeEventListener("keydown", key, true); li.classList.remove("dragged"); moved = moved && to !== from; all.forEach(x => x.classList.remove("drop-above", "drop-below")); if (moved && li.isConnected) { const l = stages(); l.splice(to, 0, ...l.splice(from, 1)); P.after = null; changed(to) } }, { once: true });
});
Object.assign(V.collections.tabs, { pipeline: html });
}
