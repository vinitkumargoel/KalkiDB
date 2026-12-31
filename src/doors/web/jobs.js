"use strict";
// The tab "Jobs" of the page "Buckets": copying or deleting many files at once, on the server, also while nobody looks. The command
// manageFileJobs answers.

/** `count`: what a new job would do, once it has been counted. */
const BJ = { all: null, wrong: "", open: "" };
const askJobs = (what, more = {}) => cmd("admin", { manageFileJobs: what, ...more }).catch(e => { throw e.code === 13 ? new Refused(`Your user may not ${/^(list|get)$/.test(what) ? "see jobs" : "do this with files"}. ${WHO_GIVES}`, 0) : e });
async function loadJobs() {
  try { Object.assign(BJ, { all: (await askJobs("list")).jobs, wrong: "" }) } catch (e) { if (e.code === "gone" || e.code === 401) throw e; Object.assign(BJ, { all: null, wrong: e.message }) }
}
const BJ_STATES = { asks: ["warn", "Waits for a go-ahead"], waits: ["info", "Waiting"], runs: ["info", "Running"], done: ["ok", "Done"], failed: ["bad", "Failed"], stopped: ["warn", "Stopped"] };
const bjOver = j => /^(done|failed|stopped)$/.test(j.state), bjText = s => esc(plain(String(s ?? "")));
const bjState = j => { const [k, t] = BJ_STATES[j.state] || ["warn", bjText(j.state)]; return j.state === "done" && Number(j.failed) ? state("warn", "Done, with failures") : state(k, t) };
const bjFrom = j => `${j.bucket}/${j.prefix || ""}`, bjTo = j => `${j.toBucket}/${j.toPrefix || ""}`;
const bjTitle = j => bjText(j.label || (j.kind === "copy" ? `Copy to ${bjTo(j)}` : "Delete files"));
const bjDid = j => Number(j.done) + Number(j.passed) + Number(j.failed);
const bjShare = j => j.files == null ? 0 : Number(j.files) ? 100 * bjDid(j) / Number(j.files) : 100;
/** How far it is, as a line of numbers. */
const bjFar = j => j.files == null ? bjOver(j) ? "" : "Looking for the files" : `${num(bjDid(j))} of ${many(j.files, "file")}`;
/** May this user change files somewhere? (The server asks again, for each file.) */
const bjMay = () => !!F.buckets?.some(b => (b.may || []).some(m => m === "upload" || m === "delete"));
function jobsPage() {
  if (BJ.wrong) return alert(esc(BJ.wrong));
  return !BJ.all ? "" : !BJ.all.length ? empty("clock", "No jobs yet", "A job copies or deletes many files on the server, and goes on when you close this page.", bjMay() ? btn("bjnew", "New job", "main") : "") : `<div id="bjlist">${bjTable()}</div><p class="help">Jobs that have ended stay in this list for 90 days.</p>`;
}
const bjTable = () => table(["Job", "State", "Progress", ">Size", "Started"], BJ.all.map(j => `<tr data-act="bjjob" data-arg="${esc(j.id)}" class="${BJ.open === j.id && !side.hidden ? "on" : ""}"><td class="bk-two bj-what">${bkOpener(bjTitle(j))}<span class="help">${bjText(j.kind === "copy" ? `Copy from ${bjFrom(j)}` : `Delete in ${bjFrom(j)}`)}</span></td><td class="nowrap">${bjState(j)}</td><td class="wide bj-far"><span>${bjFar(j)}</span>${bjOver(j) ? "" : meter(0).replace('data-width="0"', `data-width="${bjShare(j)}"`)}</td><td class="n">${size(j.bytes)}</td><td class="nowrap">${since(j.at)}</td></tr>`), "", "bk-tall");
const jobsTick = n => BJ.all?.some(j => !bjOver(j)) ? n % 2 ? [] : [loadJobs(), ...BJ.open && !side.hidden ? [bjSee()] : []] : n % 10 ? [] : [loadJobs()];
function jobsShow() { if (!$("#bjlist") !== !BJ.all?.length) return draw(); put("bjlist", bjTable()) }

// ---- one job ----
const bjPart = ({ job: j, failures }) => `<div class="row">${bjOver(j) ? bjMay() ? btn("bjforget", "Remove from the list", "", j.id) : "" : bjMay() ? btn("bjstop", "Stop", "danger", j.id) : ""}</div>${j.why ? alert(bjText(j.why), j.state === "failed" ? "bad" : "info") : ""}
${j.files == null || bjOver(j) ? "" : `<div class="bj-far"><span>${bjFar(j)}</span>${meter(bjShare(j))}</div>`}
${facts([["State", bjState(j)], j.kind === "copy" ? ["Copies from", bjText(bjFrom(j))] : ["Deletes in", bjText(bjFrom(j))], j.kind === "copy" && ["To", bjText(bjTo(j))], j.list && ["Only the files in", bjText(`${j.list.bucket}/${j.list.key}`)], j.tags?.length && ["Only with tags", j.tags.map(([k, v]) => `${bjText(k)}=${bjText(v)}`).join(", ")], (j.over != null || j.under != null) && ["Only files", bsSized(j)], j.days != null && ["Only files stored", `${many(Number(j.days), "day")} ago or earlier`], j.kind === "copy" && ["Files that are there", j.replace ? "Are replaced" : "Stay"],
  [j.kind === "copy" ? "Copied" : "Deleted", `${many(j.done, "file")}, ${size(j.bytes)}`], ["Nothing to do", Number(j.passed) ? `${many(j.passed, "file")}<br><span class="help">${j.kind === "copy" ? "They were there already, or gone from the source." : "They were gone already, or changed since."}</span>` : "None"], ["Failed", Number(j.failed) ? many(j.failed, "file") : "None"], ["Started", `${stamp(j.at)}${j.by ? ` by ${bjText(j.by)}` : ""}`], j.ended && ["Ended", stamp(j.ended)]])}
${failures.length ? `<section><h3>What failed</h3><ul class="bj-bad">${failures.map(f => `<li><b>${bjText(f.key)}</b><span class="help">${bjText(f.why)}</span></li>`).join("")}</ul>${Number(j.failed) > failures.length ? `<p class="help">The first ${num(failures.length)} of ${num(j.failed)}.</p>` : ""}</section>` : ""}`;
async function bjSee() { const id = BJ.open, r = await may(askJobs("get", { id })); if (r && id === BJ.open) put("bjone", bjPart(r)) }

// ---- a new one ----
const bjBuckets = (name, now) => `<select name="${name}">${F.buckets.map(b => `<option ${b.name === now ? "selected" : ""}>${esc(b.name)}</option>`).join("")}</select>`;
const bjForm = () => `<div class="fields bj-form"><fieldset><legend>What to do</legend><div class="choices">${choice("kind", "copy", "Copy files", "To another bucket or folder. The originals stay.", true)}${choice("kind", "expire", "Delete files", "Where versioning is on, they stay as older versions.")}</div></fieldset>
<label>Bucket${bjBuckets("bucket", F.bucket)}</label>
<label>Only files whose names begin with<input name="prefix" placeholder="logs/2025/" autocomplete="off" spellcheck="false"><span class="help">Leave it empty for all files.</span></label>
<div class="fields bj-copy"><label>To the bucket${bjBuckets("toBucket", F.buckets.find(b => b.name !== F.bucket)?.name)}</label>
<label>There, names begin with<input name="toPrefix" placeholder="archive/2025/" autocomplete="off" spellcheck="false"><span class="help">This takes the place of the beginning above.</span></label>
${toggle("replace", false, "Replace files that are there already", "Otherwise they stay, and are not copied over.")}</div>
<details><summary>Only some of them</summary><div class="fields"><label>Stored so many days ago or earlier<input name="days" inputmode="numeric" placeholder="Any time" autocomplete="off"></label>
<div class="place"><label>Larger than, in MB<input name="over" inputmode="decimal" placeholder="Any size" autocomplete="off"></label><label>And smaller than, in MB<input name="under" inputmode="decimal" placeholder="Any size" autocomplete="off"></label></div>
${bsTagRows([], "With these tags")}</div></details>
<label>Name of the job<input name="label" maxlength="200" placeholder="Optional" autocomplete="off"></label></div>`;
document.addEventListener("change", e => { const form = e.target.closest?.("dialog form"); if (e.target.name === "kind" && form && $(".bj-form", form)) $(".bj-copy", form).hidden = e.target.value !== "copy" });
function bjFromForm(f) {
  const copies = f.get("kind") === "copy", tags = bsTagsFrom(f), text = k => f.get(k).trim();
  return bsWith({}, { kind: f.get("kind"), bucket: f.get("bucket"), prefix: f.get("prefix") || undefined, days: bsCount(f, "days", "The days", 0), over: bsMega(f, "over"), under: bsMega(f, "under"), tags: tags.length ? tags : undefined, label: text("label") || undefined,
    ...copies ? { toBucket: f.get("toBucket"), toPrefix: f.get("toPrefix"), replace: !!f.get("replace") } : {} });
}
/** Says how many files it is for before it begins. */
async function bjAsk(job) {
  const { label, ...what } = job, n = await askJobs("count", what), much = `${num(n.files)}${n.more ? " or more" : ""} ${Number(n.files) === 1 && !n.more ? "file" : "files"}`, room = `${size(n.bytes)}${n.more ? " or more" : ""}`;
  if (!Number(n.files)) throw Error("No file fits this, so there is nothing to do.");
  const go = async () => { const r = await askJobs("create", job); BJ.open = r.id; await again(); say("The job has started. It goes on when you close this page.") };
  if (job.kind === "copy") return ask(`Copy ${much}?`, `<p>${room} from <b>${bjText(bjFrom(job))}</b> to <b>${bjText(bjTo(job))}</b>.${job.replace ? " Files that are there already are replaced." : ""}</p>`, "Start copying", go);
  const kept = F.stats.get(job.bucket)?.versions === "on";
  sure(`Delete ${much}?`, `${room} in <b>${bjText(bjFrom(job))}</b>. ${kept ? "They stay as older versions, and can be brought back." : "This can't be undone."}`, job.bucket, "Delete files", go);
}

Object.assign(ACT, {
  bjnew: () => ask("New job", bjForm(), "Count the files", f => bjAsk(bjFromForm(f)), "main", { shape: "sheet" }),
  bjjob: async (id, tr) => { const r = await askJobs("get", { id }); BJ.open = id; openSide(bjTitle(r.job), '<div id="bjone"></div>', tr); put("bjone", bjPart(r)) },
  bjstop: id => ask("Stop this job?", "<p>What it has done so far stays. It can't go on later, but a new job can do the rest.</p>", "Stop the job", async () => { await askJobs("stop", { id }); await loadJobs(); jobsShow(); await bjSee(); say("Stopped.") }, "danger"),
  bjforget: async id => { await askJobs("delete", { id }); closeSide(); await again(); say("Removed from the list.") },
});
