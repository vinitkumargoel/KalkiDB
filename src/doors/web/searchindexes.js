"use strict";
// The search indexes of a collection, for $search and $vectorSearch: a card below its other indexes, on the tab Indexes of the page Collections.

/** What the server has of them. null: it has no search indexes to tell of, as a sharded cluster. */
async function siLoad() {
  const at = ns(), r = await may(list(S.db, { listSearchIndexes: S.coll, cursor: {} }));
  if (at === ns()) D.si = r && { at, all: r };
}
const SI_KINDS = { search: "Text", vectorSearch: "Vector" };
const siFields = i => {
  const d = i.latestDefinition || {};
  if (i.type === "vectorSearch") return (d.fields || []).map(f => f.type === "filter" ? [f.path, "filter"] : [f.path, `${num(Number(f.numDimensions))} dimensions, ${esc(f.similarity)}`]);
  const m = d.mappings || {}, named = Object.entries(m.fields || {}).map(([k, v]) => [k, [v].flat().map(x => esc(x?.type || "")).join(", ")]);
  return [...m.dynamic ? [["All fields", "as they are"]] : [], ...named];
};
function siCard() {
  if (!D.si || D.si.at !== ns()) return "";
  const rows = D.si.all.map(i => `<tr><td><b>${esc(i.name)}</b></td><td>${badge(SI_KINDS[i.type] || esc(i.type))}</td><td><span class="si-fields">${siFields(i).slice(0, 12).map(([f, t]) => `<span><code>${esc(f)}</code> ${t}</span>`).join("")}</span></td><td class="db-end">${dbMenu(`Actions for ${esc(i.name)}`, [["siquery", i.name, "search", "Try a query"], ["siedit", i.name, "edit", "Edit definition"], ["copy", `db.getCollection(${JSON.stringify(S.coll)}).createSearchIndex(${JSON.stringify(i.name)}, ${JSON.stringify(i.type)}, ${show(i.latestDefinition)})`, "copy", "Copy as command"], null, ["sidrop", i.name, "trash", "Delete search index", "danger"]])}</td></tr>`);
  return `<section class="db-card si-card"><div class="toolbar"><div class="si-title"><h2>Search indexes</h2><p class="help">For <code>$search</code> by words and <code>$vectorSearch</code> by meaning, on the tab Pipeline.</p></div><span class="grow"></span>${btn("sinew", sign("plus") + "New search index")}</div>${table(["Name", "Kind", "Fields", ""], rows, "No search indexes yet.", "si-list")}</section>`;
}
/** Some documents of the collection, to find vectors in. */
async function siSample() {
  const coll = S.coll, r = await may(cmd(S.db, { aggregate: coll, pipeline: [{ $sample: { size: 20 } }], cursor: { batchSize: 20 }, maxTimeMS: 3000 }));
  return r?.cursor.firstBatch || [];
}
/** The numbers at a path of a document, if a vector is there. */
function siVector(doc, path) {
  const v = path.split(".").reduce((d, k) => d instanceof Map ? d.get(k) : undefined, doc);
  return Array.isArray(v) && v.length && v.every(x => typeof x?.valueOf() === "number") ? v.map(x => x.valueOf()) : null;
}
/** The first field that holds a list of numbers that could be a vector. */
function siGuess(docs) {
  for (const d of docs) for (const [k] of d) { const v = siVector(d, k); if (v && v.length >= 3) return [k, v.length] }
  return ["embedding", 1536];
}
const siTemplate = (kind, [path, dims]) => kind === "search" ? "{\n  mappings: {\n    dynamic: true\n  }\n}" : `{\n  fields: [\n    {\n      type: "vector",\n      path: ${JSON.stringify(path)},\n      numDimensions: ${dims},\n      similarity: "cosine"\n    }\n  ]\n}`;
const siDefinition = text => `<label>Definition<textarea name="definition" rows="14" spellcheck="false">${esc(text)}</textarea></label>`;
const siParse = f => { try { return parseDoc(f.get("definition"), "The definition") } catch (e) { throw wrongField("definition", e.message) } };
/** The definition of a new index as one starts with it, until the person writes their own. */
let siGiven = "";
document.addEventListener("change", async e => {
  if (!e.target.matches("[data-sikind]")) return;
  const text = $("[name=definition]", dlg), kind = e.target.value;
  if (text.value !== siGiven) return;
  const found = kind === "search" ? [] : siGuess(await siSample());
  if (text.value === siGiven && text.isConnected) text.value = siGiven = siTemplate(kind, found);
});

Object.assign(ACT, {
  sinew: () => {
    siGiven = siTemplate("search", []);
    const taken = D.si.all.some(i => i.name === "default");
    dbAsk("New search index", `<p class="help">On <b>${esc(ns())}</b></p><label>Name<input name="name" value="${taken ? "" : "default"}" autocomplete="off" spellcheck="false"></label><label>Kind<select name="kind" data-sikind><option value="search">Text search</option><option value="vectorSearch">Vector search</option></select></label>${siDefinition(siGiven)}<p class="help">A field of type <code>autocomplete</code> finds words as they are typed. A vector index needs a field of type <code>filter</code> for each field that a query filters by.</p>`, "Create search index", async f => {
      const name = f.get("name").trim();
      if (!name) throw wrongField("name", "Give it a name.");
      await cmd(S.db, { createSearchIndexes: S.coll, indexes: [{ name, type: f.get("kind"), definition: siParse(f) }] });
      await part(); say(`Search index ${name} is ready.`);
    });
  },
  siedit: name => {
    const i = D.si.all.find(i => i.name === name);
    dbAsk("Edit search index", `<p class="help"><b>${esc(name)}</b> on <b>${esc(ns())}</b></p>${siDefinition(show(i.latestDefinition, true))}`, "Save", async f => {
      await cmd(S.db, { updateSearchIndex: S.coll, name, definition: siParse(f) });
      await part(); say("Search index saved.");
    });
  },
  sidrop: name => ask("Delete this search index?", `<pre>${esc(name)}</pre><p>Queries that name it will fail. The documents stay as they are.</p>`, "Delete search index", async () => { await cmd(S.db, { dropSearchIndex: S.coll, name }); await part(); say("Search index deleted.") }, "danger"),
  /** Writes a first query for this index into the tab Pipeline. */
  siquery: async name => {
    const i = D.si.all.find(i => i.name === name), index = JSON.stringify(name);
    if (i.type === "vectorSearch") {
      const path = (i.latestDefinition.fields.find(f => f.type === "vector") || {}).path, docs = await siSample(), v = docs.map(d => siVector(d, path)).find(Boolean);
      // the vector of one of the documents, so that the query runs as it is: it finds those most like that one
      S.pipe = `[\n  { $vectorSearch: { index: ${index}, path: ${JSON.stringify(path)}, numCandidates: 100, limit: 10,\n      queryVector: [${(v || []).join(", ")}] } },\n  { $addFields: { score: { $meta: "vectorSearchScore" } } }\n]`;
    } else {
      const m = i.latestDefinition.mappings, field = Object.entries(m.fields || {}).find(([, v]) => [v].flat().some(x => x?.type === "string"))?.[0];
      S.pipe = `[\n  { $search: { index: ${index}, text: { query: "word", path: ${field ? JSON.stringify(field) : '{ wildcard: "*" }'} } } },\n  { $limit: 20 },\n  { $addFields: { score: { $meta: "searchScore" } } }\n]`;
    }
    D.piped = null;
    location.hash = hrefTo("collections", S.db, S.coll, "pipeline");
  },
});
