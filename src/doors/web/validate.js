"use strict";
// The rules that a collection's documents have to follow (its validator): shown on the tab Details of the page Collections, and edited in a sheet.

/** The fields that a $jsonSchema speaks of, those inside others with dots: [name, type, whether it has to be there, what else]. */
function vrFields(schema, before = "", deep = 0) {
  return Object.entries(schema.properties || {}).flatMap(([name, f]) => {
    const type = [f.bsonType || f.type || (f.enum ? "one of a list" : "any")].flat().join(" or "), limit = (k, t) => f[k] != null && `${t} ${show(f[k])}`;
    const more = [f.enum && f.enum.slice(0, 6).map(v => show(v)).join(", ") + (f.enum.length > 6 ? ", …" : ""), limit("minimum", "from"), limit("maximum", "to"), limit("minLength", "length from"), limit("maxLength", "length to"), limit("pattern", "like"), limit("minItems", "items from"), limit("maxItems", "items to")].filter(Boolean).join(", ");
    return [[before + name, type, [].concat(schema.required || []).includes(name), more], ...deep < 3 && f.properties ? vrFields(f, `${before}${name}.`, deep + 1) : []];
  });
}
/** The part of the tab Details. `o`: the options of the collection. */
const vrSection = o => {
  const rules = o.validator && Object.keys(o.validator).length, can = !HIDDEN.has(S.db) && !S.coll.startsWith("system.");
  const level = { strict: "Every insert and change is checked.", moderate: "Inserts are checked, and changes of documents that followed the rules before.", off: "Nothing is checked: checking is off." }[o.validationLevel || "strict"];
  const action = { error: "A write that breaks the rules is refused.", warn: "A write that breaks the rules is accepted, and the log gets a warning.", errorAndLog: "A write that breaks the rules is refused, and the log gets a line." }[o.validationAction || "error"];
  const schema = rules === 1 && o.validator.$jsonSchema, fields = schema ? vrFields(schema) : [], text = rules ? `<pre>${paint(show(o.validator, true))}</pre>` : "";
  const acts = can ? btn("vredit", rules ? "Edit rules" : "Add rules", "small") + (rules ? btn("vrremove", "Remove rules", "small") : "") : "";
  return card("Rules for documents", !rules ? '<p class="help">None. Any document is accepted.</p>' : `<p class="help">${level}${o.validationLevel === "off" ? "" : ` ${action}`}</p>${fields.length ? table(["Field", "Type", "Required", "Limits"], fields.slice(0, 100).map(([f, t, must, more]) => `<tr><td><code>${esc(plain(f))}</code></td><td>${esc(t)}</td><td>${must ? "Yes" : '<span class="help">No</span>'}</td><td>${more ? esc(plain(more)) : '<span class="help">–</span>'}</td></tr>`), "", "vr-fields") + `<details class="vr-text"><summary>Show as text</summary>${text}</details>` : text}`, { right: acts, cls: "vr-card" });
};

{
const LEVELS = { strict: "Every insert and change", moderate: "Inserts, and changes of documents that follow the rules", off: "Nothing" };
const ACTIONS = { error: "Refuse the write", warn: "Accept it and write a warning to the log", errorAndLog: "Refuse it and write a line to the log" };
const SCHEMA = '{\n  $jsonSchema: {\n    bsonType: "object",\n    required: ["name"],\n    properties: {\n      name: { bsonType: "string" }\n    }\n  }\n}';
/** The options as they are now, with the values of the validator in their types. */
const options = async (db, coll) => (await cmd(db, { listCollections: 1, filter: { name: coll }, cursor: {} })).cursor.firstBatch[0]?.get("options") || new Map();
const written = v => v?.size ? show(v, true) : "{\n  \n}";
const select = (name, label, all, now) => `<label>${label}<select name="${name}">${Object.entries(all).filter(([k]) => k !== "errorAndLog" || now === k).map(([k, t]) => `<option value="${k}" ${k === now ? "selected" : ""}>${t}</option>`).join("")}</select></label>`;
/** Shows the Details anew, if they are still of this collection. */
const after = async (at, text) => { if (at === ns() && where() === "collections" && S.tab === "details") await part(); say(text) };

let now = null; // the collection whose rules the sheet shows
Object.assign(ACT, {
  vredit: async () => {
    const db = S.db, coll = S.coll, at = ns(), o = await options(db, coll);
    if (at !== ns()) return;
    const level = o.get("validationLevel") || "strict", action = o.get("validationAction") || "error", first = written(o.get("validator"));
    now = { db, coll };
    ask(o.get("validator")?.size ? "Edit rules" : "Add rules", `<div class="db-two"><div class="vr-field"><span>Rules</span><div class="vr-code">${V.collections.editor("rules", first, { lines: true, label: "Rules" })}</div><p class="help">A filter that every document has to match, or a $jsonSchema. <code>{ }</code> accepts any document.</p></div>
<aside><div class="vr-try">${btn("vrcheck", sign("tick") + "Check current documents")}${btn("vrschema", "Insert an example", "ghost")}<div id="vr-found" role="status"></div></div>${select("level", "What is checked", LEVELS, level)}${select("action", "When a document breaks the rules", ACTIONS, action)}</aside></div>`, "Save rules", async f => {
      const rules = parseDoc(f.get("rules"), "The rules"), change = {};
      // only what was changed here is sent, so that the rest stays as it is
      if (f.get("rules") !== first) change.validator = rules;
      if (f.get("level") !== level) change.validationLevel = f.get("level");
      if (f.get("action") !== action) change.validationAction = f.get("action");
      if (!Object.keys(change).length) return;
      await cmd(db, { collMod: coll, ...change });
      await after(at, "Rules saved.");
    }, "main", { shape: "sheet db-wide", help: `For ${esc(plain(at))}. Documents that are stored already stay as they are.` });
  },
  vrschema: () => { const t = $("[name=rules]", dlg); if (t.value.replace(/\s/g, "") !== "{}" && t.value.trim()) return say("Empty the rules first, so that nothing you wrote is lost."); t.value = SCHEMA; t.dispatchEvent(new Event("input", { bubbles: true })); t.focus() },
  vrcheck: async (_, b) => {
    const found = $("#vr-found", dlg), t = $("[name=rules]", dlg), text = t.value;
    b.disabled = true; found.innerHTML = '<p class="help">Checking…</p>';
    let html;
    try {
      const rules = parseDoc(text, "The rules");
      const n = rules.size ? Number((await cmd(now.db, { count: now.coll, query: { $nor: [rules] }, maxTimeMS: READ_TIME })).n) : 0;
      html = n ? alert(`${many(n, "document")} ${n === 1 ? "doesn't" : "don't"} follow these rules. To find ${n === 1 ? "it" : "them"}, filter the documents with <code>{ $nor: [ the rules ] }</code>.`, "warn") : state("ok", "Every document follows these rules.");
    } catch (e) { html = alert(esc(e.message)) }
    b.disabled = false;
    if (t.value === text) found.innerHTML = html; // an answer about other rules would mislead
  },
  vrremove: () => {
    const db = S.db, coll = S.coll, at = ns();
    ask("Remove the rules?", `<p>${esc(plain(at))} will accept any document. Stored documents stay as they are.</p>`, "Remove rules", async () => { await cmd(db, { collMod: coll, validator: {} }); await after(at, "Rules removed.") });
  },
});
document.addEventListener("input", e => { if (e.target.name === "rules" && dlg.contains(e.target)) $("#vr-found", dlg).innerHTML = "" });
}
