"use strict";
// The lifecycle rules of a bucket, a part of the tab "Settings" in bucket.js: how each is shown, as a line of days, and the form, which
// says while one writes what the rule will do and which files it is for now.

const BS_RULE = ["id", "on", "prefix", "tags", "over", "under", "days", "date", "oldDays", "oldKept", "partsDays", "markers", "moves", "oldMoves"];
Object.assign(SIGNS, { clock: '<circle cx="12" cy="12" r="8.5"/><path d="M12 7.5V12l3 2"/>' });
const bsSized = r => [r.over != null && `larger than ${size(r.over)}`, r.under != null && `smaller than ${size(r.under)}`].filter(Boolean).join(" and ");
/** What a rule has that this page doesn't know. */
const rlMore = r => Object.keys(r).filter(k => !BS_RULE.includes(k));
/** What a rule will do, in words. */
function bsSays(r) {
  const which = `files${r.prefix ? ` whose names begin with <b>${bsText(r.prefix)}</b>` : r.tags?.length || r.over != null || r.under != null ? "" : " in this bucket"}${r.tags?.length ? ` that have the ${r.tags.length === 1 ? "tag" : "tags"} ${r.tags.map(([k, v]) => `<b>${bsText(k)}=${bsText(v)}</b>`).join(" and ")}` : ""}${r.over != null || r.under != null ? ` that are ${bsSized(r)}` : ""}`;
  const some = r.prefix || r.tags?.length || bsSized(r);
  const all = some ? which : `all ${which}`, days = n => many(Number(n), "day"), kept = Number(r.oldKept || 0), more = rlMore(r);
  const does = [
    ...btSays(r, all, some),
    r.days != null && `Deletes ${all}, each ${days(r.days)} after it was stored.`,
    r.date && `Deletes ${all} from ${day(r.date)} on, also those that are stored later.`,
    (r.days != null || r.date) && bsIs("versions") === "on" && "Each stays as an older version.",
    r.oldDays != null && `Deletes older versions of ${some ? "these" : "all"} files ${days(r.oldDays)} after they were replaced${kept ? `, but keeps the newest ${kept === 1 ? "one" : num(kept)} of each file` : ""}.`,
    r.partsDays != null && `Aborts incomplete uploads ${days(r.partsDays)} after they began.`,
    r.markers && "Forgets a deleted file when none of its versions is left.",
  ].filter(Boolean);
  if (more.length) does.push(`<b>It has more to it that this page can't show:</b> ${more.map(bsText).join(", ")}.`);
  return does.join(" ") || "Does nothing yet.";
}

// ---- how a rule is shown ----
/** What happens to a file over time, as lines: [what it begins with, [[when, what, sign]]] of each. */
function rlLines(r) {
  const after = n => Number(n) ? `After ${many(Number(n), "day")}` : "At the next midnight", at = m => m.date ? day(m.date) : after(m.days ?? 0), order = m => m.date ? Infinity : Number(m.days ?? 0), kept = Number(r.oldKept || 0);
  const line = (begin, k, all) => all.length ? [begin, k, all.sort((a, b) => a[0] - b[0]).map(x => x.slice(1))] : null;
  return [
    line("Stored", "file", [...btSteps(r, "moves").map(m => [order(m), at(m), `Moved to ${bsText(m.to)}`, "cloud"]), r.days != null && [Number(r.days), after(r.days), "Deleted", "trash"], r.date && [Infinity, day(r.date), "Deleted", "trash"]].filter(Boolean)),
    line("Replaced", "history", [...btSteps(r, "oldMoves").map(m => [order(m), at(m), `Version moved to ${bsText(m.to)}`, "cloud"]), r.oldDays != null && [Number(r.oldDays), after(r.oldDays), `Version deleted${kept ? `, newest ${num(kept)} kept` : ""}`, "trash"]].filter(Boolean)),
    line("Upload begun", "upload", r.partsDays != null ? [[0, after(r.partsDays), "Aborted if incomplete", "close"]] : []),
    r.markers ? ["Last version deleted", "trash", [["Then", "Name forgotten", "close"]]] : null,
  ].filter(Boolean);
}
const rlTrack = r => rlLines(r).map(([begin, k, all]) => `<ol class="rl-line"><li><span class="dot">${sign(k)}</span><b>${begin}</b></li>${all.map(([when, what, k]) => `<li class="${k === "cloud" ? "" : "ends"}"><span class="dot">${sign(k)}</span><b>${what}</b><span class="help">${when}</span></li>`).join("")}</ol>`).join("");
/** Which files a rule is for, as small labels. */
const rlScope = r => [r.prefix ? `<span class="tag mono">${bsText(r.prefix)}</span>` : "", ...(r.tags || []).map(([k, v]) => `<span class="bs-tag"><span>${bsText(k)}</span><b>${bsText(v)}</b></span>`), bsSized(r) && `<span class="tag">${bsSized(r)[0].toUpperCase()}${bsSized(r).slice(1)}</span>`].filter(Boolean).join("") || '<span class="tag">All files</span>';
function bsRules() {
  if (!bsKnows("rules")) return "";
  const all = (bsIs("rules") || []).map((r, i) => `<div class="bs-rule rl-rule ${r.on ? "" : "rl-off"}">${BS.writes ? bkSwitch("bsruleon", i, r.on, `Rule ${r.id || "without a name"}`) : ""}<div><div class="rl-name"><b>${bsText(r.id || "Unnamed")}</b>${r.on ? "" : '<span class="help">Off</span>'}</div><div class="rl-for">${rlScope(r)}</div></div><div class="row">${bsBtn("bsrule", "Change", "small", i)}${bsBtn("bsnorule", "Delete", "small danger", i)}</div><div class="rl-track">${rlTrack(r)}${rlMore(r).length ? `<p class="help">${bsSays(r)}</p>` : ""}</div></div>`).join("");
  const ready = Object.entries(BS_READY).filter(([k]) => k !== "old" || bsIs("versions")).map(([k, r]) => bsBtn("bsrule", r.text, "small", k)).join("");
  return bsPart("Lifecycle rules", "Delete files, or move them to cheaper storage, by age, name, size or tag. Rules run about once an hour, and days count from midnight UTC.", bsBtn("bsrule", "Add rule"), all ? `<div class="bs-rules">${all}</div>` : bsNone("trash", "No lifecycle rules. Files stay until someone deletes them.", ready));
}
/** Rules that many buckets have, to begin with. */
const BS_READY = { days: { text: "Delete files after 30 days", id: "Delete old files", days: 30 }, old: { text: "Delete older versions after 30 days", id: "Delete older versions", oldDays: 30 }, parts: { text: "Abort incomplete uploads after 2 days", id: "Abort incomplete uploads", partsDays: 2 } };

// ---- the form ----
/** One thing that a rule can do. Those that are filled in are marked. */
const rlDo = (k, title, body, on) => `<div class="rl-do ${on ? "on" : ""}"><span class="bk-tile">${sign(k)}</span><div><b>${title}</b>${body}</div></div>`;
function bsRuleForm(r, fresh) {
  const n = (name, text, none = "Never") => `<label>${text}<input name="${name}" inputmode="numeric" value="${r[name] ?? ""}" placeholder="${none}" autocomplete="off"></label>`, [oldMoves, moves] = btRuleFields(r), versions = bsKnows("versions");
  const ready = Object.entries(BS_READY).filter(([k]) => k !== "old" || bsIs("versions")).map(([k, x]) => btn("rlready", x.text, "small", k)).join("");
  return `<div class="rl-form"><div class="bsrule"><div>${fresh ? `<div class="rl-ready"><span class="help">Begin with</span><div class="row">${ready}</div></div>` : ""}<label>Name<input name="id" value="${esc(r.id || "")}" maxlength="255" placeholder="Old logs" autocomplete="off" required></label>
${bsTick("on", r.on, "The rule is on")}</div>
<fieldset><legend>Which files</legend>
<div class="rl-prefix"><label>Only files whose names begin with<input name="prefix" value="${esc(r.prefix || "")}" placeholder="All files" autocomplete="off" spellcheck="false"></label><div id="rlfolders" class="row"></div></div>
<div class="place"><label>Larger than, in MB<input name="over" inputmode="decimal" value="${r.over == null ? "" : Number(r.over) / 1e6}" placeholder="Any size" autocomplete="off"></label><label>Smaller than, in MB<input name="under" inputmode="decimal" value="${r.under == null ? "" : Number(r.under) / 1e6}" placeholder="Any size" autocomplete="off"></label></div>
${bsKnows("tags") ? bsTagRows(r.tags || [], "With these tags") : ""}</fieldset>
<fieldset><legend>What happens to them</legend><div class="rl-dos">
${moves}
${rlDo("trash", "Delete files", `<div class="place">${n("days", "Days after they were stored")}<label>Or all on one day<input type="date" name="date" value="${r.date ? r.date.toISOString().slice(0, 10) : ""}"></label></div>`)}
${oldMoves}
${versions ? rlDo("history", "Delete older versions", `<div class="place">${n("oldDays", "Days after they were replaced")}${n("oldKept", "Newest to keep for each file", "None")}</div>${bsTick("markers", r.markers, "Forget deleted files that have no version left")}`) : ""}
${rlDo("upload", "Abort incomplete uploads", `<div class="place">${n("partsDays", "Days after they began")}</div>`)}</div></fieldset></div>
<aside class="rl-says" aria-label="What the rule does"><section><h3>What it will do</h3><div id="rltrack" class="rl-track">${rlTrack(r)}</div><p id="bssays">${bsSays(r)}</p><div id="rlwarn">${rlWarns(r)}</div></section><section><h3>Files now</h3><div id="rlnow" role="status"><p class="help">Looking</p></div></section></aside></div>`;
}
function bsRuleFrom(f, old) {
  const date = f.get("date"), tags = bsKnows("tags") ? bsTagsFrom(f) : old.tags || [], versions = bsKnows("versions");
  return bsWith(old, {
    id: f.get("id").trim(), on: !!f.get("on"), prefix: f.get("prefix") || undefined, tags: tags.length ? tags : undefined, over: bsMega(f, "over"), under: bsMega(f, "under"), days: bsCount(f, "days", "The days"), date: date ? new Date(date + "T00:00:00Z") : undefined, partsDays: bsCount(f, "partsDays", "The days for uploads"),
    ...btRuleFrom(f), ...versions ? { oldDays: bsCount(f, "oldDays", "The days for older versions"), oldKept: bsCount(f, "oldKept", "How many are kept"), markers: f.get("markers") ? true : undefined } : {},
  });
}
const bsRuleRight = r => {
  if (r.days != null && r.date) throw Error("Give either a number of days or a day, not both.");
  if (r.oldKept != null && r.oldDays == null) throw Error("Say after how many days the other older versions are deleted.");
  if (r.days == null && !r.date && r.oldDays == null && r.partsDays == null && !r.markers && !r.moves && !r.oldMoves) throw Error("Say what the rule does, and when.");
  return r;
};
/** What one may not have meant. */
function rlWarns(r) {
  const first = Math.min(...btSteps(r, "moves").filter(m => m.days != null).map(m => Number(m.days))), all = !r.prefix && !r.tags?.length && !bsSized(r), ends = r.days != null || r.date;
  return [
    r.days != null && Number(r.days) <= first && first !== Infinity && "Files are deleted before they would move.",
    ends && all && (bsIs("versions") === "on" ? "This is for every file in the bucket." : "This is for every file in the bucket, and what it deletes can't be brought back."),
  ].filter(Boolean).map(t => alert(t, "warn")).join("");
}
/** Looks which files the rule is for at this moment. Tags are not looked at: the server's search doesn't know them. */
async function rlLook(r) {
  const mine = RL.turn = {}, done = html => { if (RL.turn === mine && $("#rlnow", dlg)) put("rlnow", html) };
  const ends = r.days != null || r.date, moves = btSteps(r, "moves")[0];
  if (!ends && !moves) return done('<p class="help">The rule leaves files alone that are stored now.</p>');
  const of = { bucket: F.bucket, prefix: r.prefix || "", sort: "name", down: false, ...r.over != null && { least: Number(r.over) + 1 }, ...r.under != null && { most: Number(r.under) - 1 } };
  // (a file's days end at the midnight, UTC, that follows)
  const midnight = Math.floor(Date.now() / 864e5) * 864e5, days = ends ? r.days : moves.days, from = ends && r.date || !ends && moves.date, until = from ? from <= Date.now() ? new Date() : null : new Date(midnight - Number(days) * 864e5);
  try {
    const fit = await askFiles("find", of), old = f => until && f.at < until;
    const due = fit.after && until ? await askFiles("find", { ...of, until }) : { files: fit.files.filter(old) }, count = x => `<b>${num(x.files.length)}${x.after ? " or more" : ""} ${x.files.length === 1 ? "file" : "files"}</b>`;
    const sum = due.files.reduce((n, f) => n + Number(f.size), 0), oldest = fit.after || !fit.files.length || from ? null : Math.min(...fit.files.map(f => +f.at)), next = oldest && new Date((Math.floor((oldest + Number(days) * 864e5) / 864e5) + 1) * 864e5), does = ends ? "deleted" : "moved";
    done(`<dl class="rl-count"><dt>The rule is for</dt><dd>${count(fit)}</dd><dt>${ends ? "Deletes" : "Moves"} in its next run</dt><dd class="${due.files.length && ends ? "much" : ""}">${due.files.length ? `${count(due)}<span class="help">${size(sum)}${due.after ? " or more" : ""}</span>` : "None yet"}</dd></dl>${due.files.length ? `<ul class="rl-some">${due.files.slice(0, 5).map(f => `<li>${fileSign({ ...f, view: "" })}<span title="${bsText(f.key)}">${bsText(f.key)}</span><span class="help">${size(f.size)}</span></li>`).join("")}</ul>${due.files.length > 5 || due.after ? `<p class="help">And others.</p>` : ""}` : fit.files.length ? `<p class="help">${from ? `They are ${does} on ${day(from)}.` : next ? `The first is ${does} on ${day(next)}.` : "None is old enough."}</p>` : ""}${r.tags?.length ? '<p class="help">Counted without the tags, so it can be fewer.</p>' : ""}`);
  } catch (e) { done(`<p class="help">${esc(e.message)}</p>`) }
}
const RL = { turn: null, later: 0 };
/** Shows anew what the rule in the form does. `first`: the files are looked for at once. */
function rlShow(first) {
  const form = $("form", dlg);
  if (!dlg.open || !$("#bssays", form)) return;
  for (const d of $$(".rl-do", form)) { const all = $$("input", d); if (all.length) d.classList.toggle("on", all.some(i => i.type === "checkbox" ? i.checked : i.value && i.name !== "oldKept")) }
  for (const b of $$("[data-act=rlfolder]", form)) b.setAttribute("aria-pressed", b.dataset.arg === form.elements.prefix.value);
  try {
    const r = bsRuleFrom(new FormData(form), dlg.rule);
    $("#bssays", form).innerHTML = bsSays(r); put("rltrack", rlTrack(r)); put("rlwarn", rlWarns(r));
    const wants = JSON.stringify([r.prefix, r.tags?.length, String(r.over), String(r.under), r.days, r.date, btSteps(r, "moves")], (_, v) => typeof v === "bigint" ? String(v) : v);
    if (first || wants !== RL.wants) { clearTimeout(RL.later); RL.wants = wants; RL.later = setTimeout(rlLook, first ? 0 : 400, r) }
  } catch (e) { $("#bssays", form).textContent = e.message; clearTimeout(RL.later); RL.wants = ""; RL.turn = null; put("rlnow", '<p class="help">Once the rule is complete, the files it is for are counted here.</p>') }
}
for (const kind of ["input", "click"]) document.addEventListener(kind, e => { if (e.target.closest?.("dialog form") && $("#bssays", dlg)) setTimeout(rlShow) }); // (a click on "Remove" takes the row away only after this)
/** The folders at the top of the bucket, to choose from. */
async function rlFolders() {
  const r = await askFiles("list", { bucket: F.bucket, prefix: "" }).catch(() => null);
  if (!r?.folders.length || !$("#rlfolders", dlg)) return;
  put("rlfolders", r.folders.slice(0, 8).map(f => btn("rlfolder", `${sign("files")}<span>${bsText(f)}</span>`, "small signed", f)).join("")); rlShow();
}

Object.assign(ACT, {
  bsrule: i => {
    const { text, ...ready } = BS_READY[i] || {}, fresh = i === "" || !!text, old = fresh ? { on: true, ...ready } : bsIs("rules")[i];
    if (text) i = "";
    dlg.rule = old;
    ask(fresh ? "Add a lifecycle rule" : "Change this rule", bsRuleForm(old, fresh), "Save", async f => {
      const r = bsRuleRight(bsRuleFrom(f, old));
      if ((bsIs("rules") || []).some((x, n) => x.id === r.id && String(n) !== i)) throw Error("Another rule has this name.");
      await bsSet("rules", bsPut("rules", i, r), "Rule saved.");
    }, "main", { shape: "sheet" });
    rlShow(true); rlFolders();
  },
  rlready: k => {
    const e = $("form", dlg).elements, { text, id, ...to } = BS_READY[k];
    if (!e.id.value || Object.values(BS_READY).some(r => r.id === e.id.value)) e.id.value = id;
    for (const name of ["days", "date", "oldDays", "oldKept", "partsDays"]) if (e[name]) e[name].value = to[name] ?? "";
    rlShow();
  },
  rlfolder: f => { const e = $("form", dlg).elements.prefix; e.value = e.value === f ? "" : f; rlShow() },
  bsruleon: async i => {
    const r = bsIs("rules")[i], go = () => bsSet("rules", bsPut("rules", i, { ...r, on: !r.on }), r.on ? "The rule is off." : "The rule is on.");
    if (r.on) await go(); else ask("Switch this rule on?", `<p>${bsSays(r)}</p>${rlWarns(r)}`, "Switch on", async () => { await go() });
  },
  bsnorule: i => ask("Delete this rule?", `<pre>${bsText(bsIs("rules")[i].id)}</pre><p>Files that it would have deleted or moved stay.</p>`, "Delete rule", async () => { const all = bsPut("rules", i); await bsSet("rules", all.length ? all : null, "Rule deleted.") }, "danger"),
});
