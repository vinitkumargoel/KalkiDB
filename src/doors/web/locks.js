"use strict";
// Locked files: how a bucket locks new ones, in its settings, and the lock of a version in the panel of a file. What a lock keeps is decided in
// src/doors/files/locks.rs; the page only says so before. Names that only this file has begin with "lk".

const LK_MODES = {
  governance: ["Governance", "Nobody deletes it before the date, except someone who manages file storage and says so."],
  compliance: ["Compliance", "Nobody at all deletes it before the date. The date can only be moved further away, never nearer."],
};
const lkMode = m => LK_MODES[m]?.[0] || bsText(m);
const lkModes = now => `<fieldset><legend>Mode</legend><div class="choices">${Object.entries(LK_MODES).map(([k, [t, help]]) => choice("mode", k, t, help, k === now)).join("")}</div></fieldset>`;
const lkSpan = l => l.days != null ? many(Number(l.days), "day") : many(Number(l.years), "year");
const lkAlways = "This can't be undone: the bucket keeps versions from then on, and files in it can be locked. Versioning can't be suspended any more.";

// ---- the settings of a bucket ----
/** Does the bucket that is open lock files? Its versions can't be paused then. */
const lkHas = () => !!bsIs("locks");
function lkBucket() {
  if (!bsKnows("locks")) return "";
  const l = bsIs("locks"), help = "Locked files can't be deleted before a date, by no person, program or rule. For backups, and records that have to be kept.";
  if (!l) return bsPart("Object lock", help, bsOpenBtn("lkon", "Turn on"), bsNone("lock", bsIs("versions") === "on" ? "Files in this bucket can't be locked." : "Files in this bucket can't be locked. It takes versioning, which is turned on with it."));
  return bsPart("Object lock", help, bsOpenBtn("lkusual", "Change default"), facts([["State", state("ok", "On")], ["New files", l.mode ? `Locked for ${lkSpan(l)}, ${lkMode(l.mode).toLowerCase()} mode` : "Not locked, unless a program or a person locks them"]]));
}
const lkUsualForm = l => `<div class="fields"><div class="place"><label>Lock new files for<input name="span" inputmode="numeric" value="${l.days ?? l.years ?? ""}" placeholder="No lock" autocomplete="off"></label><label>Unit<select name="unit">${[["days", "days"], ["years", "years"]].map(([k, t]) => `<option value="${k}" ${l.years != null && k === "years" ? "selected" : ""}>${t}</option>`).join("")}</select></label></div><p class="help">Leave it empty to lock none by itself. Files that are here already stay as they are.</p></div>${lkModes(l.mode || "governance")}`;
function lkUsualFrom(f) {
  const n = bsCount(f, "span", "The time"), unit = f.get("unit"), most = unit === "years" ? 100 : 36500;
  if (n > most) throw Error(`That is too long: ${num(most)} ${unit} at the most.`);
  return n === undefined ? {} : { mode: f.get("mode"), [unit]: BigInt(n) };
}

// ---- one version ----
/** Why it can't be deleted now, in a few words. Nothing, if it can. */
const lkWhy = f => !f.lock?.on ? "" : f.lock.held ? "On legal hold" : `Locked until ${day(f.lock.until)}`;
const lkBadge = f => f.lock?.on ? bkBadge("", "lock", lkWhy(f)) : "";
/** Can whoever is here delete it although it is locked, once they say that they mean it? */
const lkSoft = (f, opens) => opens && !f.lock.held && f.lock.mode === "governance";
/** The part of the panel about the lock. `r`: the answer for a card. */
function lkPart(r, key, version) {
  if (!r.locks) return "";
  const l = r.file.lock || {}, on = l.until && l.until > Date.now(), can = r.may || [], id = JSON.stringify([key, version, can.includes("ends")]), b = [];
  if (can.includes("locks")) b.push(btn("lkuntil", on ? "Change date" : "Lock until a date", "small", id));
  if (can.includes("holds")) b.push(btn("lkhold", l.held ? "Take hold off" : "Place legal hold", "small", id));
  return `<section><h3>Lock</h3>${l.on ? facts([on && ["Until", exactly(l.until)], on && ["Mode", lkMode(l.mode)], ["Legal hold", l.held ? state("info", "On") : "Off"]]) : `<p class="help">${l.until ? `Its lock ended on ${day(l.until)}.` : "Not locked."} This version can be deleted.</p>`}<div class="row">${b.join("")}</div></section>`;
}
/** A day in a field, as people see it where they are. */
const lkDay = d => `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
/** The end of that day. */
const lkEnd = t => { const [y, m, d] = t.split("-").map(Number); return new Date(y, m - 1, d, 23, 59, 59) };
const lkCard = (key, version) => askFiles("card", { bucket: F.bucket, key, version }).then(r => r.file.lock || {});
/** Shows the version again after its lock was changed. One that is the file now shows as that. */
async function lkAgain(key, version, now, t) { say(t); await openFile(key, null, now ? "" : version) }

Object.assign(BUCKET_ACTS, {
  lkon: () => ask("Turn on object lock?", `<p>${lkAlways}</p>${lkUsualForm({})}`, "Turn on", async f => {
    const to = lkUsualFrom(f);
    if (bsIs("versions") !== "on") { await askBucket("set", { setting: "versions", to: "on", stamp: BS.settings.versions.stamp }); await again() }
    await bsSet("locks", to, "Object lock is on.");
  }),
  lkusual: () => ask("Lock new files", lkUsualForm(bsIs("locks")), "Save", async f => { await bsSet("locks", lkUsualFrom(f), "Saved. It holds for files that are stored from now on.") }),
});
Object.assign(FILE_ACTS, {
  lkuntil: async a => {
    const [key, version, opens] = JSON.parse(a), now = version === "", v = version || await lkNow(key), l = await lkCard(key, v), on = l.until > Date.now(), firm = on && l.mode === "compliance", tomorrow = new Date(Date.now() + DAY);
    ask(on ? "Change the lock" : "Lock this version", `<pre>${esc(plain(key))}</pre><label>Until the end of<input type="date" name="until" value="${on ? lkDay(l.until) : ""}" min="${lkDay(tomorrow)}" ${on && !firm && opens ? "" : "required"}>${firm ? `<span class="help">It is locked until ${exactly(l.until)}, and can only be locked for longer.</span>` : on && opens ? '<span class="help">Leave it empty to end the lock.</span>' : on ? `<span class="help">It is locked until ${exactly(l.until)}. You can only make that longer.</span>` : ""}</label>${firm ? '<input type="hidden" name="mode" value="compliance">' : lkModes(on ? l.mode : "governance")}`, on ? "Save" : "Lock", async f => {
      const t = f.get("until"), until = t ? on && t === lkDay(l.until) ? l.until : lkEnd(t) : null, mode = f.get("mode");
      // (what makes the lock weaker is asked for as such, or the server refuses it)
      const weaker = on && !firm && opens && (!until || until < l.until);
      await askFiles("lock", { bucket: F.bucket, key, version: v, until, ...until && { mode }, ...weaker && { past: true } });
      await lkAgain(key, v, now, until ? `Locked until ${day(until)}.` : "The lock is ended.");
    });
  },
  lkhold: async a => {
    const [key, version] = JSON.parse(a), now = version === "", v = version || await lkNow(key), held = !(await lkCard(key, v)).held;
    ask(held ? "Place a legal hold?" : "Take the legal hold off?", `<pre>${esc(plain(key))}</pre><p>${held ? "This version then can't be deleted by anyone, until someone who manages file storage takes the hold off." : "It can be deleted then, unless it is also locked until a date."}</p>`, held ? "Place hold" : "Take hold off", async () => {
      await askFiles("hold", { bucket: F.bucket, key, version: v, held });
      await lkAgain(key, v, now, held ? "The version is on legal hold." : "The hold is taken off.");
    });
  },
});
/** The version that is the file now, so that what is asked for is done with the one that the person sees. */
async function lkNow(key) {
  const v = (await askFiles("versions", { bucket: F.bucket, key })).files.find(v => v.latest && !v.gone);
  if (!v) throw Error("This file is not there any more.");
  return v.version;
}
/** Asks before a version is deleted, and once more, in the same dialog, if a lock is passed by. */
async function lkEndVersion(key, version) {
  const r = await askFiles("card", { bucket: F.bucket, key, version }).catch(() => null), f = r?.file, why = f && lkWhy(f), soft = why && lkSoft(f, r.may?.includes("ends"));
  if (why && !soft) return ask("This version is locked", `<pre>${esc(plain(key))}</pre><p>${why}. ${f.lock.held ? "It can't be deleted before the hold is taken off." : f.lock.mode === "compliance" ? "Nobody can delete it before that." : "Only someone who manages file storage can delete it before that."}</p>`, "Close", () => {}, "main");
  ask("Delete this version?", `<pre>${esc(plain(key))}</pre>${soft ? alert(`<label class="check"><input type="checkbox" name="past" value="1"><span>${why}. Delete it all the same.</span></label>`, "warn") : ""}<p>This version can't be brought back then. The others stay.</p>`, "Delete version", async g => {
    if (soft && !g.get("past")) throw Error("This version is locked. Confirm that you mean to delete it.");
    await askFiles("endVersion", { bucket: F.bucket, key, version, ...soft && { past: true } }); await newFolder(); say("Version deleted.");
  }, "danger");
}
