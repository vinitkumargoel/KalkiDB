"use strict";
// Restoring a backup: the dialog, the command restoreBackup behind it, and how far it is. The page of the backups shows restoreSection(),
// and may put restoreButton(dir) in the row of each copy; its load awaits loadRestore().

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
    if (!r || r.last?.running) rstFollow();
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
function restoreSection() {
  const r = D.restore;
  if (!r) return "";
  const spans = r.moments || [];
  const can = !r.continuous ? "" : spans.length ? `The continuous backup can bring back any moment from ${esc(rstWhen(spans[0].from))} to ${esc(rstWhen(spans.at(-1).to))}${spans.length > 1 ? ", with gaps" : ""}. ` : "The continuous backup has no moment to restore yet. ";
  return card("Restore", `<p class="help">${can}A restore copies databases into new ones beside those that are there, and never writes over anything. Users, settings and the content of stored files stay as they are.</p><div id="rst-state">${rstState()}</div><div class="row">${r.continuous ? btn("restorenow", "Restore from continuous backup", spans.length ? "main" : "") : ""}${btn("restorefolder", "Restore from a folder")}</div>`);
}
/** `dir`: a copy that createBackup made. "": the dialog asks which. Neither: the continuous backup. */
function rstDialog(dir) {
  if (D.restore?.last?.running) return say("A restore is running. Wait until it is done.");
  const live = dir === undefined, own = (D.dbs || []).filter(d => !HIDDEN.has(d));
  const stamp = new Date(), two = n => String(n).padStart(2, "0");
  const local = d => `${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())}T${two(d.getHours())}:${two(d.getMinutes())}:${two(d.getSeconds())}`;
  ask("Restore a backup", (live ? `<label>Restore the data as it was just before<input name="before" type="datetime-local" step="1" max="${local(stamp)}"><span class="help">Your local time. Leave empty for the newest data in the backup.</span></label>`
    : dir ? `<p>From <span class="mono">${esc(dir)}</span>.</p>` : `<label>Backup folder<input name="dir" autocomplete="off" spellcheck="false" placeholder="/mnt/backups/backup-monday"><span class="help">On the server's machine, as <code>createBackup</code> made it. A name that begins with "backup" means a folder inside the data folder.</span></label>`)
    + `<label>Database<input name="database" list="rst-dbs" autocomplete="off" spellcheck="false" placeholder="All databases"><datalist id="rst-dbs">${own.map(d => `<option value="${esc(d)}">`).join("")}</datalist><span class="help">Leave empty for all. A deleted database can be named too.</span></label>`
    + `<label>Collection<input name="collection" autocomplete="off" spellcheck="false" placeholder="All collections"></label>`
    + `<label>Add to each database's name<input name="suffix" value="_restored_${two(stamp.getMonth() + 1)}${two(stamp.getDate())}_${two(stamp.getHours())}${two(stamp.getMinutes())}" autocomplete="off" spellcheck="false"><span class="help">The copy of "shop" gets a name such as "shop_restored". The restore stops if that name is taken.</span></label>`,
    "Restore", f => {
      const text = k => (f.get(k) || "").trim();
      const what = { restoreBackup: 1, suffix: text("suffix") };
      if (!/^[\w-]+$/.test(what.suffix)) throw Error("Add letters, digits, _ or - to the names.");
      if (text("collection") && !text("database")) throw Error("Name the database of that collection.");
      if (dir === "" && !text("dir")) throw Error("Name the backup folder.");
      if (!live) what.backupDir = dir || text("dir");
      for (const k of ["database", "collection"]) if (text(k)) what[k] = text(k);
      if (text("before")) what.before = new Date(text("before"));
      rstRun(what);
    });
}
/** Starts it. A large one takes minutes, so nobody waits for it: the page shows how far it is. */
function rstRun(what) {
  say("Restoring.");
  cmd("admin", what).then(() => say("The restore is done."), e => ask("The restore failed", `<p>${esc(e.message)}</p>`, "Close", () => {}))
    .finally(async () => { D.stale = true; await loadRestore(); put("rst-state", rstState()) });
  D.restore = { ...D.restore, last: { running: true, from: what.backupDir || "continuous", before: what.before, collections: 0 } };
  put("rst-state", rstState());
  rstFollow();
}

Object.assign(ACT, {
  restorenow: () => rstDialog(),
  restorefolder: () => rstDialog(""),
  restorecopy: dir => rstDialog(dir),
});
