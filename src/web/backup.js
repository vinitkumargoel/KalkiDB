"use strict";
// The Backups page: makes a backup with createBackup, and shows the ones that the server's log tells of. It comes after app.js,
// whose pieces it uses. A script for restoring may add restoreSection(), restoreButton(folder) and loadRestore().

/** `name` is what is in the field, `running` the folder of the backup being made and since when, `done` how the last one went. */
const BACKUP = { name: "", running: null, done: null, made: [] };
const backupName = (t = new Date()) => `backup-${t.getFullYear()}-${[t.getMonth() + 1, t.getDate()].map(n => String(n).padStart(2, "0")).join("-")}-${[t.getHours(), t.getMinutes(), t.getSeconds()].map(n => String(n).padStart(2, "0")).join("")}`;
/** The backups in the lines of the server's log, the newest first. */
const backupsIn = log => (log || []).flatMap(l => {
  let e, m;
  try { e = JSON.parse(l); m = /^backup: (\d+) bytes in (.*), (\d+) of them copied$/.exec(e.msg) } catch { }
  return m ? [{ at: new Date(e.t.$date), bytes: +m[1], dir: m[2] }] : [];
}).reverse();
async function loadBackups() {
  const [log] = await Promise.all([may(look("admin", { getLog: "global" })), typeof loadRestore === "function" ? loadRestore() : null]);
  BACKUP.log = !!log;
  BACKUP.made = backupsIn(log?.log);
}
const backupState = () => {
  const r = BACKUP.running, d = BACKUP.done;
  if (r) return alert(`<b>Making a backup.</b> It takes a moment, and writes go on meanwhile. <span class="help">${span((Date.now() - r.since) / 1000)} so far.</span>`, "info");
  if (!d) return "";
  if (d.error) return alert(`<b>The backup was not made.</b> ${d.code === 13 ? "Your user may not make backups. The roles hostManager, clusterAdmin and root may." : esc(d.error)}`);
  return `<section><h2>${state("ok", "Backup made")}</h2>${facts([["Folder", `<span class="mono">${esc(d.dir)}</span>`], ["Size", `${size(d.bytes)}, of which ${size(d.copied)} had to be copied`], ["Took", took(d.micros)]])}
<p class="help">It is on the same disk as the data, so it does not protect from a broken disk yet. Copy it to another machine, for example:</p>${copy(`rsync -a ${/^[\w./-]+$/.test(d.dir) ? d.dir : `'${d.dir.replaceAll("'", "'\\''")}'`} other-machine:/backups/`)}</section>`;
};
const backupList = () => table(["Made", "Folder", ">Size", ...typeof restoreButton === "function" ? [""] : []],
  BACKUP.made.map(b => `<tr><td class="nowrap">${since(b.at)}</td><td class="mono">${esc(b.dir)}</td><td class="n">${size(b.bytes)}</td>${typeof restoreButton === "function" ? `<td class="n">${restoreButton(b.dir)}</td>` : ""}</tr>`),
  BACKUP.log ? "The server's log tells of no backup. Make one above." : "Your user may not read the server's log, where backups are noted.");
const backupForm = () => `<form class="fields" data-form="backup"><label>Folder on the server<input class="mono" name="dir" value="${esc(BACKUP.name)}" spellcheck="false" autocomplete="off" required ${BACKUP.running ? "disabled" : ""}><span class="help">A name that begins with "backup" goes into the data folder. A full path must be on the same disk.</span></label><div class="row"><button class="main" ${BACKUP.running ? "disabled" : ""}>${BACKUP.running ? "Backing up…" : "Back up now"}</button></div></form>`;
V.backups = {
  load: loadBackups,
  html: () => {
    BACKUP.name ||= backupName();
    return head("Backups", "A copy of the whole server as it is at one moment.")
      + backupForm() + `<div id="backup-state">${backupState()}</div>`
      + `<section><h2>Recent backups</h2><p class="help">As the server's log tells of them. It forgets them when the server restarts; the folders stay.</p>${backupList()}</section>`
      + (typeof restoreSection === "function" ? restoreSection() : "")
      + `<section><h2>With MongoDB's tools</h2><p class="help">Run these on any machine that has them.${ME.auth ? " They ask for the password." : ""}</p>${copy(`mongodump --uri "${uri()}" --gzip --archive=backup.gz`)}${copy(`mongorestore --uri "${uri()}" --gzip --archive=backup.gz`)}</section>`;
  },
  tick: () => [],
  show: () => { if (BACKUP.running) put("backup-state", backupState()) },
};
async function backUp(to) {
  const since = Date.now(), from = performance.now();
  BACKUP.running = { since };
  BACKUP.done = null;
  BACKUP.name = to;
  const redraw = () => { if (where() === "backups" && D.shown === "backups") draw() };
  redraw();
  try {
    const r = await cmd("admin", { createBackup: 1, backupDir: to });
    BACKUP.done = { dir: r.backupDir, bytes: Number(r.bytes), copied: Number(r.copiedBytes), micros: (performance.now() - from) * 1000 };
    BACKUP.name = "";
    say("Backup made.");
  } catch (e) {
    BACKUP.done = { error: e.message, code: e.code };
  }
  BACKUP.running = null;
  if (where() === "backups") await load();
}
FORMS.backup = f => { const to = f.get("dir").trim(); if (to && !BACKUP.running) return backUp(to) };
