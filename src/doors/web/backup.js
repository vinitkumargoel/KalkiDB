"use strict";
// The tab "Backup" of the page Server: what is backed up all the time, and the button that makes a backup now. A script for restoring may
// add restoreSection(), restoreButton(folder) and loadRestore().

/** `name` is what is in the field. `copying` and `copied`: the copy to a folder. `full`: the full backup that was asked for. */
const BACKUP = { name: "", copying: null, copied: null, full: null, made: [], log: false, n: 0 };
const backupName = (t = new Date()) => { const two = n => String(n).padStart(2, "0"); return `backup-${t.getFullYear()}-${two(t.getMonth() + 1)}-${two(t.getDate())}-${two(t.getHours())}${two(t.getMinutes())}${two(t.getSeconds())}` };
/** The copies in the lines of the server's log, the newest first. */
const backupsIn = log => (log || []).flatMap(line => {
  let at, m;
  try { const e = JSON.parse(line); at = new Date(e.t.$date); m = /^backup: (\d+) bytes in (.*), (\d+) of them copied$/.exec(e.msg) } catch { }
  return m ? [{ at, bytes: +m[1], dir: m[2] }] : [];
}).reverse();
async function loadBackups() {
  const [log] = await Promise.all([may(look("admin", { getLog: "global" })), typeof loadRestore === "function" ? loadRestore() : null]);
  BACKUP.log = !!log;
  BACKUP.made = backupsIn(log?.log);
}
const onBackupTab = () => where() === "server" && S.servertab === "backup" && D.shown === "server";

// ---- all the time, with --backupTo ----
function savingCard() {
  const b = D.saved;
  if (!D.maySave) return "";
  if (!b) return card("Continuous backup", `<p class="help">The server sends every change to another disk, and can restore any moment of the last days. Add these options; it needs a replica set, if only of one member.</p>${copy("--replSet rs0 --backupTo /mnt/other-disk")}`);
  const making = b.fullBackupSince || BACKUP.full;
  const right = (late() || b.state === "failing" ? state("bad", "Behind") : b.state === "waiting" ? state("info", "Waiting") : state("ok", "Up to date"))
    + (making ? `<button type="button" class="main" disabled>Backing up…</button>` : b.state === "waiting" ? "" : btn("fullbackup", "Back up now", "main"));
  const going = !making ? "" : alert(b.fullBackupSince ? `<b>Making a full backup</b> since ${span(Math.max(0, (Date.now() - b.fullBackupSince) / 1000))}. ${size(Number(b.bytesSaved) + Number(b.fileBytesSaved))} sent since the server started. Writes go on meanwhile.` : "<b>A full backup has been asked for.</b> It begins in a moment.", "info");
  return card("Continuous backup", going + facts([["State", savedFact()], b.savedUpTo && ["Holds all up to", `${day(b.savedUpTo)}, ${b.savedUpTo.toLocaleTimeString("en-GB")}`], ["Full backup", b.fullBackupSince ? "Is being made" : b.lastFullBackup ? since(b.lastFullBackup) : "None yet"], ["Encryption", b.encrypted ? state("ok", "On") : "Off. The option <code>--backupKey</code> turns it on"]]), { right });
}

// ---- a copy of the data directory, with createBackup ----
const copyResult = () => {
  const d = BACKUP.copied;
  if (BACKUP.copying) return alert("<b>Making the backup.</b> It takes a moment, and writes go on meanwhile.", "info");
  if (!d) return "";
  if (d.error) return alert(`<b>The backup was not made.</b> ${d.code === 13 ? "Your user may not make backups. The roles hostManager, clusterAdmin and root may." : esc(d.error)}`);
  return `<p>${state("ok", "Backup made")}</p>${facts([["Folder", `<span class="mono">${esc(d.dir)}</span>`], ["Size", `${size(d.bytes)}, of which ${size(d.copied)} had to be copied`], ["Took", `${num(d.micros / 1000)} ms`]])}
<p class="help">It is on the same disk as the data, so it does not protect from a broken disk yet. Copy it to another machine, for example:</p>${copy(`rsync -a ${/^[\w./-]+$/.test(d.dir) ? d.dir : `'${d.dir.replaceAll("'", "'\\''")}'`} other-machine:/backups/`)}`;
};
const copyForm = () => `<form class="fields" data-form="backup"><label>Folder on the server<input class="mono" name="dir" value="${esc(BACKUP.name)}" spellcheck="false" autocomplete="off" required ${BACKUP.copying ? "disabled" : ""}><span class="help">A name that begins with "backup" goes into the data folder. A full path must be on the same disk.</span></label><div class="row"><button class="${D.saved ? "" : "main"}" ${BACKUP.copying ? "disabled" : ""}>${BACKUP.copying ? "Backing up…" : D.saved ? "Back up to folder" : "Back up now"}</button></div></form>`;
const copyTable = () => table(["Made", "Folder", ">Size", ...typeof restoreButton === "function" ? [""] : []],
  BACKUP.made.map(b => `<tr><td class="nowrap">${since(b.at)}</td><td class="mono">${esc(b.dir)}</td><td class="n">${size(b.bytes)}</td>${typeof restoreButton === "function" ? `<td class="n">${restoreButton(b.dir)}</td>` : ""}</tr>`),
  BACKUP.log ? "The server's log tells of none." : "Your user may not read the server's log, where they are noted.");

function backupPage() {
  BACKUP.name ||= backupName();
  return `<div id="saving">${savingCard()}</div>`
    + card("Back up to a folder", copyForm() + copyResult(), { help: "A copy of the data folder as it is at one moment. Files stored in buckets are not in it, only their names." })
    + card("Recent backups to folders", copyTable(), { help: "As the server's log tells of them. It forgets them when the server restarts; the folders stay." })
    + (typeof restoreSection === "function" ? restoreSection() : "")
    + card("With MongoDB's tools", `<p class="help">Run these on any machine that has them.${ME.auth ? " They ask for the password." : ""}</p><div class="a-two"><div><h3>Back up</h3>${copy(`mongodump --uri "${uri()}" --gzip --archive=backup.gz`)}</div><div><h3>Restore</h3><p class="help">Documents that are there already stay as they are. To replace whole collections instead, add <code>--drop</code>.</p>${copy(`mongorestore --uri "${uri()}" --gzip --archive=backup.gz`)}</div></div>`);
}
/** Once a second while the tab is open: how the full backup goes, and every few seconds how far behind the changes are. */
function backupTick() {
  if (!D.maySave || !D.saved || !(BACKUP.full || D.saved.fullBackupSince || ++BACKUP.n % 5 === 0)) return [];
  return [loadSaved().then(fullBackupDone)];
}
function fullBackupDone() {
  if (!BACKUP.full || !(Number(D.saved?.lastFullBackup || 0) > BACKUP.full.before)) return;
  BACKUP.full = null;
  say("Full backup made.");
}
const backupShow = () => put("saving", savingCard());

async function copyToFolder(to) {
  const from = performance.now();
  Object.assign(BACKUP, { name: to, copying: true, copied: null });
  if (onBackupTab()) draw();
  try {
    const r = await cmd("admin", { createBackup: 1, backupDir: to });
    BACKUP.copied = { dir: r.backupDir, bytes: Number(r.bytes), copied: Number(r.copiedBytes), micros: (performance.now() - from) * 1000 };
    BACKUP.name = "";
    say("Backup made.");
  } catch (e) {
    BACKUP.copied = { error: e.message, code: e.code };
  }
  BACKUP.copying = false;
  await may(loadBackups());
  if (onBackupTab()) draw();
}
FORMS.backup = f => { const to = f.get("dir").trim(); if (to && !BACKUP.copying) return copyToFolder(to) };
ACT.fullbackup = async () => {
  BACKUP.full = { before: Number(D.saved.lastFullBackup || 0) };
  backupShow();
  try { await cmd("admin", { createBackup: 1 }) } catch (e) { BACKUP.full = null; backupShow(); throw e }
  await loadSaved();
  fullBackupDone();
  backupShow();
};
