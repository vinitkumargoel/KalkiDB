"use strict";
// Updates or deletes every document that the filter of the page Collections finds, on all of its pages. Each asks first, with the number.

{
/** How many documents the filter finds now. */
const matching = async b => Number((await look(b.db, { aggregate: b.coll, pipeline: [{ $match: b.filter }, { $count: "n" }], cursor: {}, maxTimeMS: 60000 })).cursor.firstBatch[0]?.n ?? 0);
const documents = n => many(n, "document");
const shown = b => `<p>Every document in <b>${esc(plain(`${b.db}.${b.coll}`))}</b> that this filter finds, on all pages:</p><pre class="bulk-filter">${paint(plain(b.text))}</pre>`;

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

function askDelete(b) {
  b.title = () => `Delete ${documents(b.n)}`;
  ask(b.title(), `${shown(b)}<p>This can't be undone.</p><label>Type <b>${esc(b.coll)}</b> to confirm<input name="name" autocomplete="off" spellcheck="false"></label>`, b.title(), f => {
    if (f.get("name") !== b.coll) throw Error(`That is not ${b.coll}.`);
    return write(b, { delete: b.coll, deletes: [{ q: b.filter, limit: 0 }] }, r => `${documents(r.n)} deleted.`);
  }, "danger");
}

/** A change is a list of update operators, or a pipeline. Anything else would put one document in the place of each, which nobody means here. */
function changeFrom(text) {
  const u = parse(text.trim() || "{}");
  if (Array.isArray(u)) { if (u.length && u.every(s => s instanceof Map && s.size)) return u; throw Error("A pipeline is a list of stages, such as [{ $set: { … } }].") }
  if (u instanceof Map && u.size && [...u].every(([k, v]) => k[0] === "$" && v instanceof Map && v.size)) return u;
  throw Error('Say what to change with operators, such as { $set: { status: "shipped" } }.');
}

function askUpdate(b) {
  b.title = () => `Update ${documents(b.n)}`;
  ask(b.title(), `${shown(b)}<label>Change<textarea name="change" class="bulk-change" rows="5" spellcheck="false" autocomplete="off" autocapitalize="off" placeholder='{ $set: { status: "shipped" } }'></textarea></label><p class="help">$set writes a field, $unset removes one, $inc adds to a number, $rename renames. This can't be undone.</p>`, b.title(), f =>
    write(b, { update: b.coll, updates: [{ q: b.filter, u: changeFrom(f.get("change")), multi: true }] }, r => `${documents(r.nModified)} changed${Number(r.n) > Number(r.nModified) ? `. ${documents(Number(r.n) - Number(r.nModified))} had these values already` : ""}.`));
}

/** Notes what the filter says at the click, so that nothing done meanwhile changes what the dialog is about, and counts. */
async function begin(then) {
  const b = { db: S.db, coll: S.coll, text: S.filter };
  try {
    b.filter = parseDoc(b.text, "A filter");
    if (!b.filter.size) return say("Set a filter first.");
    say("Counting the documents that match.");
    b.n = await matching(b);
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
});
}

/** The button beside the filter. The page Collections shows it where documents can be changed. */
const bulkButton = () => !S.filter || D.wrong ? "" : `<button type="button" class="x-with bulk-open" data-act="bulkmenu" aria-haspopup="menu">${sign("edit")}<span>Change all</span></button>`;
