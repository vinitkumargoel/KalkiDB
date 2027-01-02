"use strict";
// The tab Search of the page Collections: documents by their words, with $search, or by what they are like, with $vectorSearch. Which search indexes
// there are is known to searchindexes.js; here they are used.

{
const X = V.collections.parts, KEEP = 25;
SIGNS.alike ??= '<circle cx="8" cy="9" r="4.500"/><circle cx="16.500" cy="15.500" r="4"/><path d="M11.800 11.500l1.500 1.500"/>';
SIGNS.dice ??= '<rect x="4" y="4" width="16" height="16" rx="3"/><path d="M8.500 8.500v.01M15.500 8.500v.01M12 12v.01M8.500 15.500v.01M15.500 15.500v.01" stroke-width="2.400"/>';
/** What is asked and what came. `hits`: { doc, score, marks } of each; the documents alone are D.rows, which is where the panel finds them. */
const fresh = place => ({ place, kind: "", index: "", text: "", path: "", how: "any", fuzzy: true, like: "", filter: "", hits: null, wrong: "", ms: 0, of: null, asked: null });
let Q = fresh("");
const indexes = kind => (D.si?.at === ns() ? D.si.all : []).filter(i => !kind || i.type === kind);
const indexNow = () => indexes(Q.kind).find(i => i.name === Q.index) || indexes(Q.kind)[0];
const vectorAt = i => i?.latestDefinition.fields?.find(f => f.type === "vector");
const filtersOf = i => (i?.latestDefinition.fields || []).filter(f => f.type === "filter").map(f => f.path);
const getPath = (d, path) => path.split(".").reduce((v, k) => v instanceof Map ? v.get(k) : undefined, d);
const isVector = v => v instanceof Raw && v.type === 5 || Array.isArray(v) && v.length > 1 && v.every(x => typeof x?.valueOf() === "number");

async function load() {
  if (Q.place !== ns()) Q = fresh(ns());
  D.rows = null;
  await siLoad();
  if (!Q.kind || !indexes(Q.kind).length) Q.kind = indexes("search").length ? "search" : indexes()[0]?.type || "";
  if (!X.knownFields().size) X.learn(await siSample());
  if (Q.asked) await ask1();
}
/** The fields that a search by words can be kept to. */
const wordFields = i => { const m = i?.latestDefinition.mappings || {}, named = Object.keys(m.fields || {}); return [...new Set([...named, ...m.dynamic ? [...X.knownFields()].filter(([, f]) => f.kind === "string").map(([k]) => k) : []])] };

/** What the person asked for, as stages. The documents stay whole: score and marks come beside them. */
async function question() {
  const i = indexNow(), beside = (score, more = {}) => ({ $project: { _id: 0, doc: "$$ROOT", score: { $meta: score }, ...more } });
  if (i.type === "search") {
    const path = Q.path || { wildcard: "*" };
    const filter = parseDoc(Q.filter, "A filter"), text = query => ({ query, path, ...Q.fuzzy && { fuzzy: { maxEdits: 1, prefixLength: 2 } } }), words = Q.text.match(/[\p{L}\p{N}]+/gu) || [Q.text];
    const how = Q.how === "phrase" ? { phrase: { query: Q.text, path } } : Q.how === "all" && words.length > 1 ? { compound: { must: words.map(w => ({ text: text(w) })) } } : { text: text(Q.text) };
    return [{ $search: { index: i.name, ...how, highlight: { path } } }, ...filter.size ? [{ $match: filter }] : [], { $limit: KEEP }, beside("searchScore", { marks: { $meta: "searchHighlights" } })];
  }
  const v = vectorAt(i), filter = parseDoc(Q.filter, "A filter");
  let queryVector, of = null;
  if (Q.like.startsWith("[")) { queryVector = parse(Q.like); if (!isVector(queryVector)) throw Error("A vector is a list of numbers.") }
  else {
    const t = Q.like, all = [t]; try { all.push(parse(t)) } catch { } if (/^[0-9a-f]{24}$/i.test(t)) all.push(CALLS.ObjectId(t));
    of = (await cmd(S.db, { find: S.coll, filter: { _id: { $in: all } }, limit: 1 })).cursor.firstBatch[0];
    if (!of) throw Error(`There is no document with the _id ${t}.`);
    queryVector = getPath(of, v.path);
    if (!isVector(queryVector)) throw Error(`That document has no vector in ${v.path}.`);
  }
  Q.of = of;
  return [{ $vectorSearch: { index: i.name, path: v.path, queryVector, numCandidates: 20 * KEEP, limit: KEEP + (of ? 1 : 0), ...filter.size && { filter } } }, beside("vectorSearchScore")];
}
const only1 = text => anew(() => { Q.filter = text; bar2(); return Q.kind === "search" ? Q.text && seek() : Q.like && seek() });
let turn = 0;
async function ask1() {
  const mine = ++turn, place = ns(), from = performance.now();
  Q.wrong = ""; Q.of = null; Q.asked = { kind: Q.kind, text: Q.text };
  let hits = [];
  try {
    const all = (await cmd(S.db, { aggregate: S.coll, pipeline: await question(), cursor: { batchSize: KEEP + 1 }, maxTimeMS: READ_TIME }, ["firstBatch"])).cursor;
    if (Number(all.id)) may(cmd(S.db, { killCursors: S.coll, cursors: [all.id] }));
    hits = all.firstBatch.map(h => ({ doc: h.get("doc"), score: Number(h.get("score")?.valueOf()), marks: h.get("marks") || [] }));
    if (Q.of) { const own = show(Q.of.get("_id")); hits = hits.filter(h => show(h.doc.get("_id")) !== own).slice(0, KEEP) }
  } catch (e) { if (e.code === "gone") throw e; if (mine === turn) Q.wrong = e.code === 50 ? `This took longer than ${READ_TIME / 1000} seconds and was stopped.` : e.message }
  if (mine !== turn || place !== ns()) return;
  Q.hits = hits; Q.ms = performance.now() - from; D.rows = hits.map(h => h.doc);
}
async function seek() {
  const e = $("#dshits");
  e?.setAttribute("aria-busy", "true");
  await ask1();
  if (S.tab === "search" && $("#dshits")) { redraw(); $(".ds-hits")?.scrollTo(0, 0) }
}

// ---- what one sees ----
const noVector = d => new Map([...d].filter(([, v]) => !(isVector(v) && (v.length ?? 99) > 8)));
function hit(h, i, top) {
  const title = X.titleOf(h.doc), marks = h.marks.map(m => [m.get("path"), m.get("texts") || []]).slice(0, 3), first = marks.find(([p]) => p === title.name);
  const words = all => all.map(t => t.get("type") === "hit" ? `<mark>${esc(plain(t.get("value")))}</mark>` : esc(plain(t.get("value")))).join("");
  const share = Q.asked.kind === "search" ? 100 * h.score / (top || 1) : 100 * h.score;
  return `<article class="ds-hit ${X.openAt() === i ? "now" : ""}" data-row="${i}"><div class="ds-main"><h3><button type="button" data-act="doc" data-arg="${i}">${first ? words(first[1]) : title.html}</button></h3>${marks.filter(m => m !== first).map(([p, t]) => `<p class="ds-mark"><span class="help">${esc(plain(p))}</span> ${words(t)}</p>`).join("")}<p class="ds-more">${X.factsOf(noVector(h.doc), [title.name, ...marks.map(m => m[0])], marks.length > 1 ? 3 : 4)}</p></div>
<div class="ds-side"><span class="ds-score" title="${Q.asked.kind === "search" ? "How well the words fit, beside the best one" : "How near it is: 1 is the same"}"><b>${num(h.score, 3)}</b><span class="meter">${bar(share)}</span></span>${indexes("vectorSearch").length && h.doc.has("_id") ? `<button type="button" class="small ghost x-with" data-act="dslike" data-arg="${i}">${sign("alike")}Find similar</button>` : ""}</div></article>`;
}
function answers() {
  if (Q.wrong) return `<div class="x-pad">${alert(esc(Q.wrong))}</div>`;
  if (!Q.hits) {
    const often = Q.kind === "search" ? "Results are ordered by how well the words fit, and the words that were found are marked." : "Take a document that you know, or one at random, and see which others are most like it.";
    return `<div class="x-empty"><span class="mark">${sign(Q.kind === "search" ? "search" : "alike")}</span><h2>${Q.kind === "search" ? "Search by words" : "Find what is alike"}</h2><p class="help">${often}</p>${Q.kind === "search" ? "" : `<button type="button" class="x-with" data-act="dsany">${sign("dice")}Start from a random document</button>`}</div>`;
  }
  const near = Q.of && X.titleOf(Q.of);
  const line = `<div class="ds-line"><span class="help">${Q.hits.length === KEEP ? `The best ${KEEP}` : many(Q.hits.length, "document")}${near ? ` most like <b>${near.html}</b>` : ""} · ${num(Math.max(1, Q.ms))} ms</span><button type="button" class="link small" data-act="dspipe">Open as a pipeline</button></div>`;
  if (!Q.hits.length) return `<div class="x-empty"><span class="mark">${sign("search")}</span><h2>Nothing found</h2><p class="help">${Q.kind !== "search" ? "No other document has a vector there that passes the filter." : Q.filter ? "Try another word, or remove the filter." : Q.how !== "any" ? "Try any of the words instead." : Q.fuzzy ? "Try another word, or look in all fields." : "Try another word, or allow typing errors."}</p></div>`;
  return `${line}${Q.hits.map((h, i) => hit(h, i, Q.hits[0].score)).join("")}`;
}
const HOWS = { any: "any of the words", all: "all of the words", phrase: "exactly this phrase" };
const inWords = text => { try { return X.filters.inShort(X.filters.treeOfFilter(parseDoc(text))) } catch { return text } };
function bar1() {
  const i = indexNow(), kinds = [["search", "Words"], ["vectorSearch", "Similar"]].filter(([k]) => indexes(k).length), all = indexes(Q.kind), words = Q.kind === "search", filters = filtersOf(i);
  const pick = all.length > 1 ? `<label class="ds-pick"><span>Index</span><select name="index" data-dsindex>${all.map(x => `<option ${x === i ? "selected" : ""}>${esc(x.name)}</option>`).join("")}</select></label>` : "";
  return `<form class="ds-bar" data-form="dsfind"><div class="ds-ask">${kinds.length > 1 ? seg("Search by", "dskind", Object.fromEntries(kinds), Q.kind) : ""}<label class="with">${sign(words ? "search" : "alike")}<input type="search" name="q" value="${esc(words ? Q.text : Q.like)}" placeholder="${words ? `Words in ${esc(plain(S.coll))}` : "The _id of a document, or a vector: [0.1, …]"}" aria-label="${words ? "Words to search for" : "A document or a vector"}" autocomplete="off" spellcheck="false"></label>${words ? "" : signBtn("dsany", "dice", "Take a random document", "", "ds-any")}<button class="main">Search</button></div>
<div class="ds-how">${words ? `<label class="ds-pick"><span>In</span><select name="path"><option value="">all fields</option>${wordFields(i).map(f => `<option value="${esc(f)}" ${f === Q.path ? "selected" : ""}>${esc(plain(f))}</option>`).join("")}</select></label>` : ""}${pick}${words ? `<label class="ds-pick"><span>Find</span><select name="how">${Object.entries(HOWS).map(([k, t]) => `<option value="${k}" ${k === Q.how ? "selected" : ""}>${t}</option>`).join("")}</select></label>` : ""}${words || filters.length ? Q.filter ? `<span class="ds-only x-chip"><button type="button" data-act="dsonly" aria-haspopup="dialog" title="${esc(Q.filter)}">Only where <b>${esc(plain(inWords(Q.filter)))}</b></button><button type="button" data-act="dsall" aria-label="Remove the filter">${sign("close")}</button></span>` : `<button type="button" class="small ghost x-with" data-act="dsonly" aria-haspopup="dialog">${sign("filter")}Only where…</button>` : ""}${words ? `<label class="check"><input type="checkbox" name="fuzzy" ${Q.fuzzy && Q.how !== "phrase" ? "checked" : ""} ${Q.how === "phrase" ? "disabled" : ""}>Allow typing errors</label>` : `<span class="help">Compares ${esc(plain(vectorAt(i)?.path || ""))}, ${num(Number(vectorAt(i)?.numDimensions || 0))} numbers each</span>`}</div></form>`;
}
function redraw() { const e = $("#dshits"); if (!e) return; e.removeAttribute("aria-busy"); e.innerHTML = answers(); finish(e) }
function html() {
  if (!D.si || D.si.at !== ns()) return `<div class="x-empty"><span class="mark">${sign("search")}</span><h2>No search on this server</h2><p class="help">Search needs a server that is not part of a sharded cluster, and a user who may see the indexes of this collection.</p></div>`;
  if (!indexes().length) return `<div class="x-empty"><span class="mark">${sign("search")}</span><h2>Search in ${esc(plain(S.coll))}</h2><p class="help">A search index finds documents by their words, ordered by how well they fit, or by vectors that an AI model made, for what has the same meaning. It is ready at once.</p>${btn("sinew", sign("plus") + "New search index", "main")}</div>`;
  return `<div class="x-docs ds"><div class="x-left">${bar1()}<div class="ds-hits" id="dshits">${answers()}</div></div>${X.docAside()}</div>`;
}

const keepWords = f => { if (!f) return; const q = f.elements.q.value.trim(); if (Q.kind === "search") { Q.text = q; Q.path = f.elements.path.value; Q.how = f.elements.how.value; if (!f.elements.fuzzy.disabled) Q.fuzzy = f.elements.fuzzy.checked } else Q.like = q };
const bar2 = () => { const f = $(".ds-bar"); if (f) { f.outerHTML = bar1(); finish($(".ds")) } };
/** The results go when something else is asked for; what was changed in the panel isn't lost without a word. */
const anew = then => X.leave(() => { X.closeDoc(); return then() });
FORMS.dsfind = () => { const f = $(".ds-bar"); keepWords(f); if (!(Q.kind === "search" ? Q.text : Q.like)) return f.elements.q.focus(); return anew(seek) };
Object.assign(ACT, {
  dskind: k => anew(() => { keepWords($(".ds-bar")); ++turn; Q.kind = k; Q.index = Q.filter = ""; Q.hits = Q.asked = null; Q.wrong = ""; D.rows = null; bar2(); redraw(); $(".ds-bar [name=q]").focus() }),
  dslike: i => anew(() => { const id = Q.hits[i].doc.get("_id"); if (Q.kind !== "vectorSearch") Q.filter = ""; Q.kind = "vectorSearch"; Q.index = ""; Q.like = id instanceof Id ? id.hex : typeof id === "string" ? id : show(id); bar2(); return seek() }),
  dsany: () => anew(async () => { keepWords($(".ds-bar")); const path = vectorAt(indexNow())?.path, d = (await siSample()).find(d => d.has("_id") && isVector(getPath(d, path))); if (!d) return say(`None of 20 random documents has a vector in ${path}.`); const id = d.get("_id"); Q.like = id instanceof Id ? id.hex : typeof id === "string" ? id : show(id); bar2(); return seek() }),
  dsonly: () => { keepWords($(".ds-bar")); return X.filters.open({ title: "Only where", text: Q.filter, yes: "Use this filter", only: Q.kind === "search" ? null : filtersOf(indexNow()), done: text => only1(text) }) },
  dsall: () => { keepWords($(".ds-bar")); return only1("") },
  dspipe: async () => { const p = await question(); p[p.length - 1] = { $addFields: { score: p.at(-1).$project.score } }; X.pipeTools.use(`[\n${p.map(s => "  " + show(s)).join(",\n")}\n]`); return ACT.xtab("pipeline") },
});
document.addEventListener("change", e => {
  const t = e.target, f = t.form;
  if (!f?.matches(".ds-bar") || t.name === "q") return;
  if (t.name === "index") { const to = t.value; keepWords(f); Q.index = to; Q.path = Q.filter = ""; bar2() }
  else if (t.name === "how") { keepWords(f); bar2(); $(".ds-bar [name=how]").focus() }
  if ($(".ds-bar [name=q]").value.trim()) FORMS.dsfind();
});
X.redrawHits = () => { if (S.tab === "search" && Q.hits) { Q.hits.forEach((h, i) => h.doc = D.rows[i] || h.doc); redraw() } };
Object.assign(LOAD, { search: load });
Object.assign(V.collections.tabs, { search: html });
}
