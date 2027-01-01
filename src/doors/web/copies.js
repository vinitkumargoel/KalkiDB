"use strict";
// Live copies of the open bucket on other servers, in its tab "Settings": what each gets, how far it is, and what went wrong. The command
// manageBucketCopies answers. As long as this part is on the screen, it asks again every few seconds.

/** `all` is null when the server doesn't know the command, or the user may not ask. `open`: the id of the one in the panel at the side. */
const BC = { bucket: "", all: null, open: "", told: "", asking: false };
const askCopies = (what, more = {}) => cmd("admin", { manageBucketCopies: what, bucket: F.bucket, ...more });
async function loadCopies(bucket) {
  const r = await may(askCopies("list", { bucket }));
  if (bucket === F.bucket) Object.assign(BC, { bucket, all: r?.copies || null });
}
const bcName = c => bsText(c.to);
const bcWhole = c => c.compared != null;
/** The one rule of a copy, unless a program has set several, or one that goes by tags. */
const bcRule = c => c.rules.length === 1 && !c.rules[0].tags?.length ? c.rules[0] : null;
const bcWhich = c => { const r = bcRule(c); return !c.rules.length ? "No files: its rules were deleted" : !r ? `By ${many(c.rules.length, "rule")}` : r.prefix ? `Only ${bsText(r.prefix)}…` : "All files" };
function bcState(c) {
  if (!c.on) return state("warn", "Paused");
  if (c.failing) return state("bad", "Not reached");
  if (Number(c.refused)) return state("warn", `${many(c.refused, "file")} refused`);
  return bcWhole(c) ? state("info", "Comparing") : Number(c.waiting) ? state("info", "Copying") : state("ok", "Up to date");
}
const bcFailing = c => c.on && c.failing ? `${c.failing.since ? `Not reached since ${storeTime(c.failing.since)}. ` : ""}${bsText(c.failing.why)} It is tried again by itself.` : "";
const bcWaits = c => Number(c.waiting) ? `${many(c.waiting, "file")} waiting` : "";
const bcHost = url => bsText(String(url).replace(/^https?:\/\//i, "").replace(/\/$/, ""));
function bcRows() {
  if (!BC.all?.length) return bsNone("replication", "No copies on other servers.");
  return `<div class="st-rows">${BC.all.map(c => `<div class="st-row" data-act="bccopy" data-arg="${esc(c.id)}">${stPic("server", c.on && c.failing ? "bad" : c.on && !Number(c.refused) ? "ok" : "warn")}<div>${bkOpener(bcName(c)).replace("<button ", `<button id="bc-${esc(c.id)}" `)}<p class="help">${[bcHost(c.url), bcWhich(c), c.last ? `last copied ${since(c.last)}` : "", bcWaits(c)].filter(Boolean).join(" · ")}</p>${bcFailing(c) ? `<p class="err">${bcFailing(c)}</p>` : ""}</div><div class="st-how">${bcState(c)}</div></div>`).join("")}</div>`;
}
const bcPart = () => (BC.told = String(bcIll()), BC.all && BC.bucket === F.bucket ? bsPart("Copy to another server", "Keeps a copy of this bucket on another KalkiDB, or any server that speaks S3. Changes go there within moments. If it is away, they wait.", bsBtn("bcnew", "Add a copy"), `<div id="bcrows">${bcRows()}</div>`) : "");
/** What the page says on top, and marks in the list of its parts, when something is wrong. */
const bcIll = () => BC.bucket === F.bucket && BC.all?.some(c => c.on && (c.failing || Number(c.refused))) && ["bad", BC.all.some(c => c.on && c.failing) ? "A copy of this bucket is not reached" : "A copy refuses some files"];

// ---- one of them, at the side ----
function bcSide(c) {
  const r = bcRule(c), now = c.now.filter(n => Number(n.bytes)), held = BS.writes ? "" : "disabled";
  return `${BS.writes ? `<div class="row">${btn("bcedit", "Change", "main", c.id)}${btn("bctest", "Test", "", c.id)}${btn("bccompare", "Compare now", "", c.id)}</div>` : ""}${bcFailing(c) ? alert(bcFailing(c)) : ""}
${stWay([{ look: "buckets", name: esc(F.bucket), help: bcWhich(c) }, { look: "server", name: bcName(c), help: bcHost(c.url), kind: !c.on ? "warn" : c.failing ? "bad" : "ok" }], !c.on || c.failing ? "off" : "")}
${numberRow([["Waiting", num(c.waiting || 0), Number(c.waiting) ? "to be copied" : "nothing"], ["Copied", num(c.sent || 0), `${size(c.bytes || 0)} since start`], ["Deleted there", num(c.deleted || 0), "since start"]])}
<div class="st-switches">${toggle("on", c.on, "Copying is on", "While it is off, changes are remembered and copied later.", `data-act="bcon" data-arg="${esc(c.id)}" ${held}`)}
${r ? toggle("deletes", r.deletes, "Copy deletes too", "Off keeps files there that are deleted here.", `data-act="bcdeletes" data-arg="${esc(c.id)}" ${held}`) : ""}</div>
${facts([["State", bcState(c)], ["Server", `<code>${bsText(c.url)}</code>`], ["Bucket there", `<code>${bcName(c)}</code>`], bcWhole(c) && ["Compared", `${many(c.compared, "file")} so far`], ["Last copied", c.last ? since(c.last) : "Not since server start"], ["Key there", `<code>${bsText(c.accessKey)}</code>`]])}
${now.length ? `<section><h3>On their way</h3>${now.map(n => `<div class="bc-now"><div><span>${bsText(n.key)}</span><span class="help">${size(n.sent)} of ${size(n.bytes)}</span></div>${bar(100 * Number(n.sent) / Number(n.bytes))}</div>`).join("")}</section>` : ""}
${c.files.length ? `<section><h3>Refused by the other server</h3><p class="help">They are tried again by themselves.${Number(c.refused) > c.files.length ? ` These are the first ${c.files.length} of ${num(c.refused)}.` : ""}</p><div class="bc-files">${c.files.map(f => `<div><b>${bsText(f.key)}</b><p class="err">${bsText(f.why)}</p></div>`).join("")}</div></section>` : ""}
${r || !c.rules.length ? "" : `<section><h3>Rules</h3><p class="help">A program set these. Change them with S3's own command, put-bucket-replication.</p>${table(["Name", "Files", "Deletes"], c.rules.map(x => `<tr><td>${bsText(x.id)}${x.on ? "" : ' <span class="help">off</span>'}</td><td>${bsText(x.prefix ? x.prefix + "…" : x.tags?.length ? "" : "All")} ${(x.tags || []).map(([k, v]) => `<span class="bs-tag"><span>${bsText(k)}</span><b>${bsText(v)}</b></span>`).join(" ")}</td><td>${x.deletes ? "Copied" : "Not copied"}</td></tr>`))}</section>`}
${BS.writes ? stEnd("Delete this copy", "Nothing more is copied. The files there stay.", btn("bcdrop", "Delete", "danger", c.id)) : ""}`;
}
const bcOf = id => BC.all?.find(c => c.id === id);
function bcShow() {
  put("bcrows", bcRows());
  const c = !side.hidden && $("#bcside") && bcOf(BC.open);
  if (c) put("bcside", bcSide(c)); else if (!side.hidden && $("#bcside")) closeSide();
  if (BC.told !== String(bcIll()) && side.hidden && !dlg.open) draw(); // (that would close them)
}
/** After a change: what the server has now is on the page, and the panel stays open. */
async function bcAgain(text) { await loadCopies(F.bucket); bcShow(); if (text) say(text) }
setInterval(async () => {
  if (document.hidden || !$("#bcrows") || !BC.all?.length || BC.asking) return;
  BC.asking = true;
  try { await loadCopies(F.bucket); bcShow() } catch { /* the page's own requests say so */ } finally { BC.asking = false }
}, 2000);

// ---- its forms ----
const bcSecret = (k, more = "") => `<label>Key id<input name="accessKey" value="${esc(k)}" autocomplete="off" spellcheck="false" required></label>
<label>Secret<input name="secretKey" type="password" autocomplete="new-password" spellcheck="false" ${more}></label>`;
const bcPrefix = p => `<label>Only names that begin with<input name="prefix" value="${esc(p)}" placeholder="images/" autocomplete="off" spellcheck="false"><span class="help">Leave it empty for all files.</span></label>`;
const bcRegion = r => `<details ${r && r !== "us-east-1" ? "open" : ""}><summary>Region</summary><div class="fields"><label>Region of the bucket there<input name="region" value="${esc(r)}" placeholder="us-east-1" autocomplete="off" spellcheck="false"><span class="help">Only needed for clouds that have regions. A KalkiDB takes any.</span></label></div></details>`;
const bcNewForm = () => `<fieldset class="st-group"><legend>Where to</legend><label>Address of the other server<input name="url" type="url" placeholder="https://files.eu.example.com" autocomplete="off" spellcheck="false" required></label>
<label>Bucket there<input name="to" placeholder="${esc(F.bucket)}-copy" autocomplete="off" spellcheck="false" required><span class="help">It has to be there already.</span></label>
${bcSecret("", "required")}
<p class="help">Use a key of the other server that may read and write this one bucket.</p>
${bcRegion("")}</fieldset>
<fieldset class="st-group"><legend>What is copied</legend>${bcPrefix("")}${bsTick("existing", true, "Files that are here already", "Without this, only what changes from now on.")}${bsTick("deletes", false, "Deletes too", "Without this, files that are deleted here stay there.")}</fieldset>`;

async function bcSwitch(id, box, what, words) {
  const to = box.checked;
  try { await askCopies("update", { id, [what]: to }) } catch (e) { box.checked = !to; throw e }
  await bcAgain(words[+to]);
}
const COPY_ACTS = {
  bcnew: () => ask("Copy to another server", bcNewForm(), "Test and start", async f => {
    const text = k => f.get(k).trim(), region = text("region");
    if (!/^https?:\/\//i.test(text("url"))) throw Error("The address has to begin with http:// or https://.");
    await askCopies("create", { url: text("url"), to: text("to"), accessKey: text("accessKey"), secretKey: text("secretKey"), prefix: f.get("prefix"), deletes: !!f.get("deletes"), existing: !!f.get("existing"), ...region && { region } });
    await bcAgain("The other server is reached. Copying has started.");
  }, "main", { shape: "sheet" }),
  bccopy: (id, row) => { const c = bcOf(id); if (!c) return; BC.open = id; openSide("Copy on another server", `<div id="bcside" class="col"></div>`, row); put("bcside", bcSide(c)) },
  bcedit: id => {
    const c = bcOf(id), r = bcRule(c) || !c.rules.length && { prefix: "" };
    ask("Change this copy", `${r ? bcPrefix(r.prefix) : ""}${bcSecret(c.accessKey, 'placeholder="Stays as it is"')}${bcRegion(c.region)}`, "Save", async f => {
      const key = f.get("accessKey").trim(), secret = f.get("secretKey").trim(), region = f.get("region").trim() || "us-east-1", more = {};
      if (key !== c.accessKey && !secret) throw Error("A new key needs its secret too.");
      if (secret) Object.assign(more, { accessKey: key, secretKey: secret });
      if (region !== c.region) more.region = region;
      if (r && f.get("prefix") !== r.prefix) more.prefix = f.get("prefix");
      if (Object.keys(more).length) await askCopies("update", { id, ...more });
      await bcAgain("Saved.");
    });
  },
  bcon: (id, box) => bcSwitch(id, box, "on", ["Copying is paused.", "Copying goes on."]),
  bcdeletes: (id, box) => bcSwitch(id, box, "deletes", ["Files that are deleted here stay there.", "Files that are deleted from now on are deleted there too."]),
  bctest: async (id, b) => { b.disabled = true; try { const r = await askCopies("test", { id }); say(r.reached ? "The other server is reached, and the key is right." : plain(r.why || "The other server is not reached.")) } finally { b.disabled = false } },
  bccompare: async id => { await askCopies("compare", { id }); await bcAgain("Comparing all files. What is missing there is copied again.") },
  bcdrop: id => { const c = bcOf(id); ask("Delete this copy?", `<pre>${bsText(c.url)}\n${bcName(c)}</pre><p>Nothing more is copied. The files that are there stay there.</p>`, "Delete copy", async () => { closeSide(); await askCopies("delete", { id }); await bcAgain("The copy is deleted here. Its files stay on the other server.") }, "danger") },
};
Object.assign(ACT, COPY_ACTS);
// before the last group, which deletes the bucket
{ const last = BS_GROUPS["Delete bucket"]; delete BS_GROUPS["Delete bucket"]; Object.assign(BS_GROUPS, { "Live copies": ["replication", [bcPart]], "Delete bucket": last }) }
