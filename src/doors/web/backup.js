"use strict";
// The page Backups: what is backed up all the time and which moments can be brought back, the button that makes a backup now, and the
// copies in folders. Bringing something back is in restore.js, which is loaded later.

const BACKUP = (() => {
/** `copying` and `copied`: the copy to a folder. `full`: the full backup that was asked for. */
const BACKUP = { copying: null, copied: null, full: null, made: [], log: false, n: 0 };
const backupName = (t = new Date()) => { const two = n => String(n).padStart(2, "0"); return `backup-${t.getFullYear()}-${two(t.getMonth() + 1)}-${two(t.getDate())}-${two(t.getHours())}${two(t.getMinutes())}${two(t.getSeconds())}` };
/** The copies in the lines of the server's log, the newest first. */
const backupsIn = log => (log || []).flatMap(line => {
  let at, m;
  try { const e = JSON.parse(line); at = new Date(e.t.$date); m = /^backup: (\d+) bytes in (.*), (\d+) of them copied$/.exec(e.msg) } catch { }
  return m ? [{ at, bytes: +m[1], dir: m[2] }] : [];
}).reverse();
async function loadBackups() {
  const [log] = await Promise.all([may(look("admin", { getLog: "global" })), RESTORE.load()]);
  BACKUP.log = !!log;
  BACKUP.made = backupsIn(log?.log);
}
const onBackups = () => where() === "backups" && D.shown === "backups";

// ---- all the time, with --backupTo ----
const clock = d => d.toLocaleTimeString("en-GB"), dayTime = d => `${day(d)}, ${clock(d)}`;
/** How the continuous backup is: kind, title, what it means. */
function savedVerdict() {
  const b = D.saved;
  if (b.state === "failing") return ["bad", "The backup fails", esc(b.message || "It can't write to its place.")];
  if (late()) return ["bad", `The backup is ${span(Number(b.secondsBehind))} behind`, "What is newer is only on this server."];
  if (b.state === "waiting") return ["info", "The backup waits", esc(b.message || "It begins by itself.") + (/rs\.initiate/.test(b.message) ? ', or <a href="#replication">begin the set here</a>.' : "")];
  return ["ok", "Every change is backed up", b.savedUpTo ? `Everything up to ${since(b.savedUpTo)} is safe.` : "The first backup is on its way."];
}
/** The moments that can be brought back, the last one up to where the backup has got to: nothing has changed since. */
function spansOf() {
  const all = (D.restore?.moments || []).map(m => ({ from: +m.from, to: +m.to }));
  if (all.length && D.saved?.savedUpTo) all.at(-1).to = Math.max(all.at(-1).to, +D.saved.savedUpTo);
  return all;
}
const WINDOWS = [[3600e3, "1 hour"], [6 * 3600e3, "6 hours"], [86400e3, "24 hours"], [3 * 86400e3, "3 days"], [7 * 86400e3, "7 days"], [14 * 86400e3, "14 days"], [31 * 86400e3, "31 days"], [92 * 86400e3, "3 months"], [366 * 86400e3, "1 year"]];
/** What the line of time shows: the shortest window that has all moments in it. */
const windowOf = spans => { const age = Date.now() - spans[0].from; return WINDOWS.find(([ms]) => ms >= age) || [age, "since the first"] };
function timeline() {
  const spans = spansOf();
  if (!spans.length) return D.restore ? '<p class="help">No moment can be brought back yet. The first comes with the first full backup.</p>' : "";
  const [ms, name] = windowOf(spans), now = Date.now(), start = now - ms, x = t => (1000 * (t - start) / ms).toFixed(1), full = Number(D.saved.lastFullBackup || 0);
  const tick = t => ms <= 86400e3 ? new Date(t).toLocaleTimeString("en-GB", { hour: "2-digit", minute: "2-digit" }) : new Date(t).toLocaleDateString("en-GB", { day: "numeric", month: "short" });
  return `<div class="y-time"><div class="y-time-top"><h3>Moments you can go back to</h3><span class="help">Last ${name.replace(/^1 /, "")}</span></div>
<div class="y-rail" id="rail" data-from="${start}" data-to="${now}"><svg viewBox="0 0 1000 32" preserveAspectRatio="none" role="img" aria-label="From ${dayTime(new Date(spans[0].from))} to ${dayTime(new Date(spans.at(-1).to))}${spans.length > 1 ? ", with gaps" : ""}"><rect class="none" width="1000" height="32"/>${spans.map(s => `<rect class="some" x="${x(s.from)}" width="${Math.max(3, x(s.to) - x(s.from)).toFixed(1)}" height="32"/>`).join("")}${full > start ? `<rect class="full" x="${Math.min(997, x(full))}" width="3" height="32"/>` : ""}</svg><span class="y-at" hidden></span></div>
<div class="y-ticks" aria-hidden="true">${[0, .25, .5, .75].map(p => `<span>${tick(start + p * ms)}</span>`).join("")}<span>Now</span></div>
<div class="y-legend"><span><i class="y-dot is-some"></i>Can be brought back</span>${full > start ? '<span><i class="y-dot is-full"></i>Last full backup</span>' : ""}<span class="y-hint">Select a moment to restore it.</span></div></div>`;
}
function savingCard() {
  const b = D.saved;
  if (!b) return "";
  const [kind, title, text] = savedVerdict(), since_ = b.fullBackupSince && span(Math.max(0, (Date.now() - b.fullBackupSince) / 1000));
  const going = b.fullBackupSince ? alert(`<b>Making a full backup</b> for ${since_}. Writes go on meanwhile.`, "info") : BACKUP.full ? alert("<b>A full backup has been asked for.</b> It begins in a moment.", "info") : "";
  return `<section class="y-save"><div class="y-verdict is-${kind}"><span class="y-sign">${icon(kind)}</span><div><h2>${title}</h2><p class="help">${text}</p></div>${b.encrypted ? badge("Encrypted", "ok") : badge("Not encrypted", "warn")}</div>${going}
<div class="y-facts">${[["Last full backup", b.lastFullBackup ? since(b.lastFullBackup) : "None yet"], ["Holds all up to", b.savedUpTo ? clock(b.savedUpTo) : "–"], ["Sent since the start", size(Number(b.bytesSaved || 0) + Number(b.fileBytesSaved || 0))], ["Kept in", `<span class="mono">${esc(b.to)}</span>`]].map(([k, v]) => `<div><span class="help">${k}</span><b>${v}</b></div>`).join("")}</div>
${timeline()}${b.encrypted ? "" : '<div class="foot"><span>To encrypt the backup, start the server with <code>--backupKey &lt;file&gt;</code>. Without that file nobody can read it, so keep a copy elsewhere.</span></div>'}</section>`;
}
/** No --backupTo yet: what it does, and how to begin. */
const setupCard = () => `<section class="y-save"><div class="y-verdict is-warn"><span class="y-sign">${icon("warn")}</span><div><h2>Continuous backup is off</h2><p class="help">If this machine's disk fails, everything since your last copy is gone.</p></div></div>
<div class="y-pitch"><div><h3>What it does</h3>${checks([["Every change, all the time", "Sent to another disk, machine or S3 bucket every 10 seconds."], ["Any moment of the last 7 days", "Go back to just before a mistake, for one collection or for everything."], ["Small and fast", "Only data files that have changed are sent, compressed."]].map(([title, help]) => ({ kind: "ok", title, help })))}</div>
<div><h3>Turn it on</h3><p class="help">${ME.set ? "Add this to the options that the server is started with." : "It needs a replica set, if only of one member. Add these options, then begin the set on the page Replication."}</p>${codeBox("Options", `${ME.set ? "" : "--replSet rs0 "}--backupTo /mnt/other-disk`)}<p class="help">Or a bucket: <code>--backupTo s3://my-bucket/shop</code></p></div></div></section>`;

// ---- a copy of the data directory, with createBackup ----
const quoted = dir => /^[\w./-]+$/.test(dir) ? dir : sh(dir);
const copyResult = () => {
  const d = BACKUP.copied;
  if (BACKUP.copying) return alert("<b>Making the copy.</b> It takes a moment, and writes go on meanwhile.", "info");
  if (!d) return "";
  if (d.error) return alert(`<b>The copy was not made.</b> ${esc(d.error)}`);
  return `<div class="y-done">${state("ok", `Copied ${size(d.bytes)} in ${d.micros < 1e6 ? `${num(d.micros / 1000)} ms` : span(d.micros / 1e6)}`)}<p class="help">It is on the same disk as the data. Bring it to another machine, or a broken disk takes both:</p>${copy(`rsync -a ${quoted(d.dir)} other-machine:/backups/`)}</div>`;
};
function foldersCard() {
  const made = BACKUP.made, body = made.length ? table(["Folder", "Made", ">Size", ""], made.map(b => `<tr><td class="mono y-path">${esc(b.dir)}</td><td class="nowrap">${since(b.at)}</td><td class="n">${size(b.bytes)}</td><td class="y-end"><span class="row">${RESTORE.button(b.dir)}${menuBtn([{ text: "Copy the folder's name", act: "copy", arg: b.dir, sign: "copy" }, { text: "Copy a command that moves it", act: "copy", arg: `rsync -a ${quoted(b.dir)} other-machine:/backups/`, sign: "console" }], { name: "Actions for this copy" })}</span></td></tr>`))
    : empty("files", "No copies yet", BACKUP.log ? "A copy holds all data as it is at one moment, stored files too. Make one before an upgrade or a risky change." : "Your user may not read the server's log, where they are noted.", BACKUP.copying ? "" : btn("foldercopy", "Copy to a folder"));
  return card("Copies in folders", copyResult() + body, { help: "From the server's log since it started. Older folders stay on the disk.", right: made.length ? btn("foldercopy", "Copy to a folder", "small") : "" });
}
const toolsCard = () => card("With MongoDB's tools", `<div class="y-two"><div><h3>Back up</h3><p class="help">Documents and indexes, in one file.</p>${codeBox("mongodump", `mongodump --uri ${sh(uri())} --gzip --archive=backup.gz`)}</div><div><h3>Restore</h3><p class="help">What is there already stays as it is. To replace whole collections, add <code>--drop</code>.</p>${codeBox("mongorestore", `mongorestore --uri ${sh(uri())} --gzip --archive=backup.gz`)}</div></div>`, { help: `Run these on any machine that has them.${ME.auth ? " They ask for the password." : ""}` });
function backupHead() {
  const b = D.saved, making = b?.fullBackupSince || BACKUP.full || BACKUP.copying;
  return btn("reload", "Refresh") + (D.restore ? btn("restore", "Restore") : "") + (making ? '<button type="button" class="main" disabled>Backing up…</button>' : !b ? btn("foldercopy", "Back up now", "main") : b.state === "waiting" ? "" : btn("fullbackup", "Back up now", "main"));
}
V.backups = {
  load: async () => {
    const [, saved, , hello] = await Promise.all([!D.dbs.length || D.stale ? may(loadNames()) : null, may(loadSaved().then(() => true)), may(loadBackups()), ME.set ? null : may(look("admin", { hello: 1 }))]);
    D.maySave = saved; D.router = hello?.msg === "isdbgrid";
  },
  html: () => D.router ? head("Backups", "Bring data back after a mistake or a broken disk.") + blank("backups", "This server is a router", "It keeps no data. Each shard and the config servers back up their own part, all the time, and a restore brings them to the same moment.", "", [
    ["Start the config servers with a place for their backup", "On another disk, machine or S3 bucket.", "--backupTo s3://my-bucket/config"], ["Do the same for each shard", "Each with a place of its own.", "--backupTo s3://my-bucket/a"], ["Look after them there", "Each of these servers shows this page for its part, if it is started with a dashboard.", ""]]) + toolsCard()
    : head("Backups", "Bring data back after a mistake or a broken disk.", `<span class="row" id="backuphead">${backupHead()}</span>`)
    + `<div id="rst-state">${RESTORE.state()}</div><div id="rst-compare">${RESTORE.compare()}</div>`
    + (!D.maySave ? alert(explained({ code: 13 }), "info") : D.saved ? `<div id="saving">${savingCard()}</div>` : setupCard())
    + `<div id="folders">${foldersCard()}</div>` + toolsCard(),
  tick: () => D.router ? [] : backupTick(),
  show: () => backupShow(),
};
/** Once a second while the page is open: how the full backup goes, and every few seconds how far behind the changes are. */
function backupTick() {
  if (!D.maySave || !D.saved || !(BACKUP.full || D.saved.fullBackupSince || ++BACKUP.n % 5 === 0)) return [];
  return [loadSaved().then(fullBackupDone)];
}
function fullBackupDone() {
  if (!BACKUP.full || !(Number(D.saved?.lastFullBackup || 0) > BACKUP.full.before)) return;
  BACKUP.full = null;
  say("Full backup made.");
}
const backupShow = () => { if (!onBackups() || D.router) return; put("backuphead", backupHead()); put("saving", savingCard()); put("folders", foldersCard()) };

/** Makes the copy, and throws what went wrong: the dialog says it, with the name still there. Closed meanwhile, the page says it. */
async function copyToFolder(to) {
  const from = performance.now();
  Object.assign(BACKUP, { copying: true, copied: null });
  backupShow();
  try {
    const r = await cmd("admin", { createBackup: 1, backupDir: to });
    BACKUP.copied = { dir: r.backupDir, bytes: Number(r.bytes), copied: Number(r.copiedBytes), micros: (performance.now() - from) * 1000 };
    say("Copy made.");
  } catch (e) {
    const error = e.code === 13 ? "Your user may not make backups. The roles hostManager, clusterAdmin and root may." : e.message;
    if (!dlg.open) BACKUP.copied = { error };
    throw Error(error);
  } finally {
    BACKUP.copying = false;
    await may(loadBackups());
    backupShow();
  }
}
ACT.foldercopy = () => {
  if (BACKUP.copying) return say("A copy is being made. Wait until it is done.");
  ask("Copy to a folder", `<label>Folder on the server<input class="mono" name="dir" value="${esc(backupName())}" spellcheck="false" autocomplete="off" required><span class="help">A name that begins with "backup" goes into the data folder. A full path has to be on the same disk, and be empty or not there yet.</span></label><p class="help">All data as it is now, stored files too. It takes almost no room at first, as it shares files with the database. Writes go on meanwhile.</p>`, "Copy", f => {
    const to = f.get("dir").trim();
    if (!to) throw Error("Name the folder.");
    return copyToFolder(to);
  });
};
ACT.fullbackup = async () => {
  BACKUP.full = { before: Number(D.saved.lastFullBackup || 0) };
  backupShow();
  try { await cmd("admin", { createBackup: 1 }) } catch (e) { BACKUP.full = null; backupShow(); throw e }
  await loadSaved();
  fullBackupDone();
  backupShow();
};

// ---- the line of time ----
/** The moment under the pointer, moved to the nearest one that can be brought back. */
function momentAt(x) {
  const rail = $("#rail"), box = rail.getBoundingClientRect(), t = Number(rail.dataset.from) + Math.max(0, Math.min(1, (x - box.left) / box.width)) * (Number(rail.dataset.to) - Number(rail.dataset.from));
  return spansOf().map(s => Math.max(s.from, Math.min(s.to, t))).sort((a, b) => Math.abs(a - t) - Math.abs(b - t))[0];
}
document.addEventListener("pointermove", e => {
  const rail = $("#rail"), at = rail && $(".y-at", rail);
  if (!at) return;
  if (!e.target.closest("#rail")) return void (at.hidden = true);
  const t = momentAt(e.clientX), box = rail.getBoundingClientRect(), x = box.width * (t - rail.dataset.from) / (rail.dataset.to - rail.dataset.from);
  at.hidden = false; at.textContent = dayTime(new Date(t)); at.style.left = Math.max(at.offsetWidth / 2, Math.min(box.width - at.offsetWidth / 2, x)) + "px";
});
document.addEventListener("click", e => { if (e.target.closest("#rail") && D.restore) RESTORE.dialog(undefined, new Date(momentAt(e.clientX))) });

return Object.assign(BACKUP, { spansOf });
})();
