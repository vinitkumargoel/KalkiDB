"use strict";
// Updates or deletes every document that the filter of the page Collections finds, on all of its pages. Each asks first, with the number, and shows
// some of the documents: for an update, with what it makes of them.

{
const X = V.collections.parts, SHOWN = 3;
/** How many documents the filter finds now. */
const matching = async b => Number((await look(b.db, { aggregate: b.coll, pipeline: [{ $match: b.filter }, { $count: "n" }], cursor: {}, maxTimeMS: 60000 })).cursor.firstBatch[0]?.n ?? 0);
const documents = n => many(n, "document");
const shown = b => `<div class="bulk-what"><span class="help">In <b>${esc(plain(`${b.db}.${b.coll}`))}</b>, on all pages, where</span><pre class="bulk-filter">${paint(plain(b.text))}</pre></div>`;

/** Draws the documents again, from the first page on. */
async function redrawAfter(b) {
  if (where() !== "collections" || ns() !== `${b.db}.${b.coll}`) return;
  S.from = [];
  await ACT.xreload();
}

/** Runs the write. The number that the person confirmed has to be still right, and a write that stops halfway says so. */
async function write(b, command, done) {
  const now = await matching(b);
  if (now !== b.n) {
    b.n = now;
    $("h2", dlg).textContent = b.title();
    $(".end button:last-child", dlg).textContent = b.title();
    throw Error(`${documents(now)} match${now === 1 ? "es" : ""} now. Check the number and confirm again.`);
  }
  const r = answered(await api("command", { ...command, $db: b.db }));
  const wrong = r.writeErrors?.[0] || r.writeConcernError;
  await redrawAfter(b);
  if (wrong) throw Error(`The server stopped: ${wrong.errmsg} Some documents may be changed already.`);
  say(done(r));
}

// ---- deleting ----
function askDelete(b) {
  b.title = () => `Delete ${documents(b.n)}`;
  ask(b.title(), `${shown(b)}<div class="bulk-some"><p class="x-label">${b.some.length < b.n ? `${b.some.length} of them` : "What is deleted"}</p>${b.some.map(d => `<div class="bulk-doc"><b class="cut">${X.titleOf(d).html}</b><p class="x-facts1">${X.factsOf(d, [X.titleOf(d).name], 3)}</p></div>`).join("")}</div><label>Type <b>${esc(b.coll)}</b> to confirm<input name="name" autocomplete="off" spellcheck="false"></label>`, b.title(), f => {
    if (f.get("name") !== b.coll) throw Error(`That is not ${b.coll}.`);
    return write(b, { delete: b.coll, deletes: [{ q: b.filter, limit: 0 }] }, r => `${documents(r.n)} deleted.`);
  }, "danger", { help: "This can't be undone." });
}

// ---- updating ----
/** A change is a list of update operators, or a pipeline. Anything else would put one document in the place of each, which nobody means here. */
function changeFrom(text) {
  const u = parse(text.trim() || "{}");
  if (Array.isArray(u)) { if (u.length && u.every(s => s instanceof Map && s.size)) return u; throw Error("A pipeline is a list of stages, such as [{ $set: { … } }].") }
  if (u instanceof Map && u.size && [...u].every(([k, v]) => k[0] === "$" && v instanceof Map && v.size)) return u;
  throw Error('Say what to change with operators, such as { $set: { status: "shipped" } }.');
}
/** What a row of the form does: its operator, and what the second field holds. */
const DOES = { $set: ["Set", "to"], $unset: ["Remove", ""], $inc: ["Add to", "the number"], $rename: ["Rename", "to"] };
const PLAIN_KINDS = ["string", "int", "double", "long", "decimal", "bool", "date", "id", "null"];
let B = null; // the update that the dialog is about: { rows: [{ does, field, kind, value }], text: null while it is a form, … }
const rowKind = r => r.kind || (k => PLAIN_KINDS.includes(k) ? k : "string")(X.knownFields().get(r.field)?.kind);
/** The change that the form stands for, as far as it is filled in. */
function changeOfRows(strict = true) {
  const u = new Map(), seen = new Set();
  B.rows.forEach((r, i) => {
    const field = r.field.trim(), bad = why => { if (strict) throw Object.assign(Error(why), { row: i }) };
    if (!field) return bad("Name the field.");
    if (field === "_id") return bad("The _id of a document can't be changed.");
    if (seen.has(field)) return bad(`${field} is there twice.`);
    let v = "";
    try { v = r.does === "$unset" ? "" : r.does === "$rename" ? r.value.trim() || (() => { throw Error("Give the new name.") })() : r.does === "$inc" ? parse(r.value.trim() || "x") : X.valueFrom(r.value, rowKind(r)) } catch (e) { return bad(r.does === "$inc" ? "This has to be a number." : e.message) }
    if (r.does === "$inc" && !["int", "double", "long", "decimal"].includes(X.kindOfValue(v))) return bad("This has to be a number.");
    seen.add(field);
    if (!u.has(r.does)) u.set(r.does, new Map());
    u.get(r.does).set(field, v);
  });
  return u;
}
/** What simple operators make of a document, or null where only the server knows. */
function applied(d, u) {
  if (!(u instanceof Map)) return null;
  const to = X.cloneOf(d), at = path => path.split(".").map(k => /^\d+$/.test(k) ? +k : k);
  const on = (path, make) => { let o = to; for (const k of path.slice(0, -1)) { let n = o instanceof Map ? o.get(String(k)) : Array.isArray(o) ? o[k] : undefined; if (n === undefined && make && o instanceof Map) o.set(String(k), n = new Map()); o = n } return o instanceof Map || Array.isArray(o) ? o : null };
  const put1 = (o, k, v) => { if (o instanceof Map) o.set(String(k), v); else o[k] = v };
  for (const [op, all] of u) for (const [name, v] of all) {
    const path = at(name), k = path.at(-1), o = on(path, op === "$set" || op === "$inc"), was = o && X.getAt(o, [o instanceof Map ? String(k) : k]);
    if (/\$/.test(name)) return null;
    if (op === "$set") { if (!o) return null; put1(o, k, v) }
    else if (op === "$unset") { if (o instanceof Map) o.delete(String(k)) }
    else if (op === "$inc") {
      const a = was === undefined ? 0 : was, ka = X.kindOfValue(a), kb = X.kindOfValue(v);
      if (!o || ![ka, kb].every(x => x === "int" || x === "double" || x === "long")) return null;
      put1(o, k, ka === "double" || kb === "double" ? double(Number((Number(X.textOf(a)) + Number(X.textOf(v))).toPrecision(15))) : Number(X.textOf(a)) + Number(X.textOf(v)));
    } else if (op === "$rename") { if (was !== undefined) { if (o instanceof Map) o.delete(String(k)); const n = at(v), t = on(n, true); if (!t) return null; put1(t, n.at(-1), was) } }
    else return null;
  }
  return X.changesIn(d, to);
}
const valueOrNone = v => v === undefined ? '<span class="x-none">not there</span>' : X.brief(v, 60);
function preview() {
  let u, why = "";
  try { u = B.text == null ? changeOfRows(false) : changeFrom(B.text) } catch (e) { why = e.message }
  const none = why || (u instanceof Map && !u.size ? "Fill in a change to see what it does." : "");
  return `<p class="x-label">${B.some.length < B.n ? `What changes in ${B.some.length} of them` : "What changes"}</p>${none ? `<p class="help bulk-none">${esc(none)}</p>` : B.some.map(d => {
    const all = applied(d, u);
    return `<div class="bulk-doc"><b class="cut">${X.titleOf(d).html}</b>${!all ? '<p class="help">Only the server can tell what this makes of it.</p>' : !all.length ? '<p class="help">Stays as it is.</p>' : `<ul>${all.slice(0, 8).map(c => `<li><span>${esc(plain(c.path.join(".")))}</span> <del>${valueOrNone(c.was)}</del>${sign("arrow")}<ins>${valueOrNone(c.is)}</ins></li>`).join("")}</ul>`}</div>`;
  }).join("")}`;
}
const row = (r, i) => `<div class="bulk-row" data-at="${i}"><select name="does" aria-label="What to do">${Object.entries(DOES).map(([k, [t]]) => `<option value="${k}" ${k === r.does ? "selected" : ""}>${t}</option>`).join("")}</select><input name="field" value="${esc(r.field)}" list="bulk-fields" placeholder="field" aria-label="Field" autocomplete="off" spellcheck="false">${r.does === "$unset" ? "" : `<span class="help">${DOES[r.does][1]}</span>${r.does === "$set" ? rowKind(r) === "bool" ? `<select name="value" aria-label="Value"><option ${r.value === "true" ? "selected" : ""}>true</option><option ${r.value === "true" ? "" : "selected"}>false</option></select>` : `<input name="value" value="${esc(r.value)}" placeholder="${rowKind(r) === "null" ? "null" : "value"}" ${rowKind(r) === "null" ? "disabled" : ""} aria-label="Value" autocomplete="off" spellcheck="false">` : `<input name="value" value="${esc(r.value)}" placeholder="${r.does === "$inc" ? "1" : "new name"}" aria-label="${r.does === "$inc" ? "Number" : "New name"}" autocomplete="off" spellcheck="false">`}${r.does === "$set" ? `<select name="kind" class="bulk-kind" aria-label="Type">${PLAIN_KINDS.map(k => `<option value="${k}" ${k === rowKind(r) ? "selected" : ""}>${X.KINDS[k]}</option>`).join("")}</select>` : ""}`}${B.rows.length > 1 ? signBtn("bulkdrop", "close", "Remove this change", i, "ghost small") : ""}</div>`;
const form = () => B.text == null ? `<div class="bulk-rows">${B.rows.map(row).join("")}</div><datalist id="bulk-fields">${[...X.knownFields().keys()].filter(k => k !== "_id").slice(0, 200).map(k => `<option value="${esc(k)}"></option>`).join("")}</datalist><div>${btn("bulkadd", sign("plus") + "Another change", "small")}</div>`
  : `<textarea name="change" class="bulk-change" rows="6" spellcheck="false" autocomplete="off" autocapitalize="off" aria-label="Change" placeholder='{ $set: { status: "shipped" } }'>${esc(B.text)}</textarea><p class="help">$set writes a field, $unset removes one, $inc adds to a number, $rename renames. A list in [ ] is a pipeline.</p>`;
const redraw = () => { $("#bulkform").innerHTML = form(); $("#bulkseen").innerHTML = preview(); $$("#bulkway button").forEach(b => b.setAttribute("aria-pressed", b.dataset.arg === (B.text == null ? "form" : "text"))) };
/** Takes over what stands in the form. */
const noteRows = () => { if (B.text != null) B.text = $("[name=change]", dlg).value; else $$(".bulk-row", dlg).forEach((e, i) => { const r = B.rows[i], g = k => $(`[name=${k}]`, e)?.value; r.does = g("does"); r.field = g("field"); r.value = g("value") ?? r.value }) };

function askUpdate(b) {
  B = b; b.rows = [{ does: "$set", field: "", value: "" }]; b.text = null;
  b.title = () => `Update ${documents(b.n)}`;
  ask(b.title(), `${shown(b)}<div class="bulk-top"><h3>Change</h3><span id="bulkway">${seg("Write the change as", "bulkway", { form: "Form", text: "Text" }, "form")}</span></div><div id="bulkform">${form()}</div><div class="bulk-some" id="bulkseen">${preview()}</div>`, b.title(), () => {
    noteRows();
    let u;
    try { u = B.text == null ? changeOfRows() : changeFrom(B.text) } catch (e) { if (e.row != null) $(`.bulk-row[data-at="${e.row}"] [name=${/^(Name|The _id)|twice/.test(e.message) ? "field" : "value"}]`, dlg)?.focus(); throw e }
    return write(b, { update: b.coll, updates: [{ q: b.filter, u, multi: true }] }, r => `${documents(r.nModified)} changed${Number(r.n) > Number(r.nModified) ? `. ${documents(Number(r.n) - Number(r.nModified))} had these values already` : ""}.`);
  }, "main", { shape: "sheet", help: "This can't be undone." });
  $(".bulk-row [name=field]", dlg).focus();
}
dlg.addEventListener("input", e => {
  if (!e.target.closest("#bulkform")) return;
  noteRows();
  const r = e.target.closest(".bulk-row"), name = e.target.name;
  if (r && (name === "does" || name === "kind" || name === "field")) {
    const one = B.rows[r.dataset.at], was = $("[name=kind]", r)?.value;
    if (name === "kind") { one.kind = e.target.value; if (one.kind === "bool" && !/^(true|false)$/.test(one.value)) one.value = "true" }
    // the type goes along with the field, and the row is only drawn anew if that asks for it: who types is not disturbed
    if (name !== "field" || one.does === "$set" && !one.kind && rowKind(one) !== was) { if (!one.kind && rowKind(one) === "bool" && !/^(true|false)$/.test(one.value)) one.value = "true"; r.outerHTML = row(one, +r.dataset.at); const f = $(`.bulk-row[data-at="${r.dataset.at}"] [name=${name}]`, dlg); f.focus(); if (name === "field") f.setSelectionRange(f.value.length, f.value.length) }
  }
  $("#bulkseen").innerHTML = preview();
});

/** Notes what the filter says at the click, so that nothing done meanwhile changes what the dialog is about, and counts. */
async function begin(then) {
  const b = { db: S.db, coll: S.coll, text: S.filter };
  try {
    b.filter = parseDoc(b.text, "A filter");
    if (!b.filter.size) return say("Set a filter first.");
    say("Counting the documents that match.");
    b.n = await matching(b);
    b.some = b.n ? (await cmd(b.db, { find: b.coll, filter: b.filter, limit: SHOWN, maxTimeMS: READ_TIME })).cursor.firstBatch : [];
  } catch (e) { return say(e.code === 50 ? "Counting took longer than a minute and was stopped." : e.message) }
  if (ns() !== `${b.db}.${b.coll}` || S.filter !== b.text || dlg.open) return;
  $("#toast").classList.remove("on");
  if (!b.n) return say("No document matches this filter.");
  then(b);
}

Object.assign(ACT, {
  bulkmenu: (_, b) => openMenu(b, [{ act: "bulkupdate", text: "Update all that match", sign: "edit" }, { act: "bulkdelete", text: "Delete all that match", sign: "trash", danger: true }]),
  bulkupdate: () => begin(askUpdate),
  bulkdelete: () => begin(askDelete),
  bulkway: a => {
    noteRows();
    if (a === "text" && B.text == null) { const u = changeOfRows(false); B.text = u.size ? show(u, true) : "" }
    else if (a === "form" && B.text != null) {
      // only what the form can show goes back into it
      let u = new Map();
      try { u = B.text.trim() ? changeFrom(B.text) : u } catch (e) { return say(e.message) }
      const rows = u instanceof Map ? [...u].flatMap(([does, all]) => [...all].map(([field, v]) => ({ does, field, kind: does === "$set" ? X.kindOfValue(v) : "", value: does === "$unset" ? "" : X.textOf(v) }))) : null;
      if (!rows || rows.some(r => !DOES[r.does] || r.kind && !PLAIN_KINDS.includes(r.kind))) return say("This change says more than the form can show.");
      B.rows = rows.length ? rows : [{ does: "$set", field: "", value: "" }]; B.text = null;
    }
    redraw(); $("#bulkform :is(textarea,[name=field])").focus();
  },
  bulkadd: () => { noteRows(); B.rows.push({ does: "$set", field: "", value: "" }); redraw(); $$(".bulk-row [name=field]", dlg).at(-1).focus() },
  bulkdrop: i => { noteRows(); B.rows.splice(+i, 1); redraw(); $(".bulk-row [name=field]", dlg).focus() },
});
}

/** The button beside the filter. The page Collections shows it where documents can be changed. */
const bulkButton = () => !S.filter || D.wrong ? "" : `<button type="button" class="x-with bulk-open" data-act="bulkmenu" aria-haspopup="menu">${sign("edit")}<span>Change all</span></button>`;
