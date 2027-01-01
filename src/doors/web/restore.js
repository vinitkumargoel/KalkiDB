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
const two = n => String(n).padStart(2, "0");
/** A moment as a field for date and time wants it. */
const rstLocal = d => `${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())}T${two(d.getHours())}:${two(d.getMinutes())}:${two(d.getSeconds())}`;
const RST_AGO = [["", "Newest"], [600, "10 minutes ago"], [3600, "1 hour ago"], [86400, "Yesterday"]];
/** `dir`: a copy that createBackup made. "": the dialog asks which. Neither: the continuous backup, if there is one. `at`: the moment to begin with. */
function rstDialog(dir, at) {
  if (D.restore?.last?.running) return say("A restore is running. Wait until it is done.");
  const spans = BACKUP.spansOf(), live = dir === undefined && D.restore.continuous && spans.length > 0, first = spans[0]?.from, last = spans.at(-1)?.to, now = new Date();
  const ago = RST_AGO.filter(([s]) => s === "" || Date.now() - s * 1000 > first);
  const source = dir ? `<p>The copy in <span class="mono">${esc(dir)}</span>.</p>` : `${live || D.restore.continuous ? `<div class="choices">${choice("from", "live", "Continuous backup", spans.length ? `Any moment since ${rstWhen(new Date(first))}` : "No moment to go back to yet", live)}${choice("from", "folder", "A folder", "A copy that was made on this server", !live)}</div>` : ""}
<div data-rst="folder"><label>Folder on the server<input name="dir" class="mono" autocomplete="off" spellcheck="false" list="rst-dirs" placeholder="/mnt/backups/backup-monday"><datalist id="rst-dirs">${BACKUP.made.map(b => `<option value="${esc(b.dir)}">`).join("")}</datalist><span class="help">A name that begins with "backup" means a folder inside the data folder.</span></label></div>
${spans.length ? `<div data-rst="live" class="y-moment"><div class="seg" role="group" aria-label="Moment">${ago.map(([s, t]) => `<button type="button" data-act="rstago" data-arg="${s}" aria-pressed="${s === "" && !at}">${t}</button>`).join("")}</div>
${last - first > 60000 ? `<input type="range" id="rst-slide" min="${first}" max="${last}" step="1000" value="${+(at || last)}" aria-label="Moment"><div class="y-ticks" aria-hidden="true"><span>${rstWhen(new Date(first))}</span><span>${rstWhen(new Date(last))}</span></div>` : ""}
<label>Just before<input name="before" type="datetime-local" step="1" max="${rstLocal(now)}" value="${at ? rstLocal(at) : ""}"><span class="help">Your local time. Empty means the newest data in the backup.</span></label></div>` : ""}`;
  ask("Restore", `<ol class="y-steps"><li><div><h3>${dir ? "From" : "From where"}</h3>${source}</div></li>
<li><div><h3>What</h3><div class="choices y-list">${choice("what", "all", "All databases", "Without users and settings", true)}${choice("what", "db", "One database", "With all its collections")}${choice("what", "coll", "One collection", "Nothing else of its database")}</div>
<div class="y-pair"><label data-rst="db">Database<input name="database" list="rst-dbs" autocomplete="off" spellcheck="false" placeholder="shop"><datalist id="rst-dbs">${(D.dbs || []).filter(d => !HIDDEN.has(d)).map(d => `<option value="${esc(d)}">`).join("")}</datalist><span class="help">One that was deleted can be named too.</span></label><label data-rst="coll">Collection<input name="collection" autocomplete="off" spellcheck="false" placeholder="orders"></label></div></div></li>
<li><div><h3>Under which name</h3><p class="help">It comes back beside what is there now. Nothing is overwritten.</p><label>Added to the database's name<input name="suffix" class="mono" value="_restored_${two(now.getMonth() + 1)}${two(now.getDate())}_${two(now.getHours())}${two(now.getMinutes())}" autocomplete="off" spellcheck="false"></label><p class="y-becomes" id="rst-name"></p></div></li></ol>
<p class="help">The content of stored files does not come back this way. <code>kalkidb restore</code> brings a whole server back.</p>`, "Restore", f => {
    const text = k => (f.get(k) || "").trim(), what = { restoreBackup: 1, suffix: text("suffix") }, kind = f.get("what"), from = dir ? "dir" : f.get("from") || "folder";
    if (!/^[\w-]+$/.test(what.suffix)) throw Error("Add letters, digits, _ or - to the name.");
    if (kind !== "all" && !text("database")) throw Error("Name the database.");
    if (kind === "coll" && !text("collection")) throw Error("Name the collection.");
    if (from === "folder" && !text("dir")) throw Error("Name the folder of the copy.");
    if (from === "live" && !spans.length) throw Error("The continuous backup has no moment to go back to yet.");
    if (from !== "live") what.backupDir = dir || text("dir");
    if (kind !== "all") what.database = text("database");
    if (kind === "coll") what.collection = text("collection");
    if (from === "live" && text("before")) what.before = new Date(text("before"));
    rstRun(what);
  }, "main", { shape: "sheet" });
  rstFit();
}
/** Shows the fields that go with what is chosen, and what the restored database will be called. */
function rstFit() {
  const form = $("form", dlg), v = k => form.elements[k]?.value?.trim() || "", what = v("what"), from = v("from") || "folder";
  const shown = { folder: from === "folder", live: from === "live", db: what !== "all", coll: what === "coll" };
  $$("[data-rst]", form).forEach(e => e.hidden = !shown[e.dataset.rst]);
  $("#rst-name").innerHTML = (what === "all" ? (D.dbs || []).filter(d => !HIDDEN.has(d)).slice(0, 2) : [v("database") || "shop"]).map(d => `<span><span class="mono">${esc(d)}</span>${sign("arrow")}<b class="mono">${esc(d + v("suffix"))}</b></span>`).join("");
}
const rstMoment = (form, t) => { form.elements.before.value = t ? rstLocal(new Date(t)) : ""; if ($("#rst-slide")) $("#rst-slide").value = t || $("#rst-slide").max };
document.addEventListener("input", e => {
  const form = e.target.closest("#dlg form");
  if (!form || !$("#rst-name")) return;
  if (e.target.id === "rst-slide") form.elements.before.value = rstLocal(new Date(+e.target.value));
  if (e.target.name === "before" && $("#rst-slide")) $("#rst-slide").value = e.target.value ? +new Date(e.target.value) : $("#rst-slide").max;
  if (e.target.id === "rst-slide" || e.target.name === "before") $$("[data-act=rstago]", form).forEach(b => b.setAttribute("aria-pressed", b.dataset.arg === "" && !form.elements.before.value));
  rstFit();
});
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
  restore: () => rstDialog(),
  restorecopy: dir => rstDialog(dir),
  rstago: (s, b) => { rstMoment(b.form, s && Date.now() - s * 1000); $$("[data-act=rstago]", b.form).forEach(x => x.setAttribute("aria-pressed", x === b)) },
});

return { load: loadRestore, button: restoreButton, state: rstState, dialog: rstDialog };
})();
