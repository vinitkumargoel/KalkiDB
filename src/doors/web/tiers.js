"use strict";
// The tab "Cheaper storage" of the page "Buckets": other services that files can be moved to. The command manageFileTiers answers. Which files
// move, and when, is a rule of a bucket (bucket.js), and what the form of a rule says of it is here too.

Object.assign(SIGNS, { cloud: '<path d="M7 19a4.5 4.5 0 0 1-.6-8.960A6 6 0 0 1 18 9.200 4.900 4.900 0 0 1 17.500 19z"/>' });

const BT = { all: null, held: false, wrong: "" };
const askTiers = (what, more = {}) => cmd("admin", { manageFileTiers: what, ...more }).catch(e => { throw e.code === 13 ? new Refused("Your user may not do this with cheaper storage. It takes the role root or clusterAdmin.", 0) : e });
async function loadTiers() {
  if (!ME.auth) return;
  try { const r = await askTiers("list"); Object.assign(BT, { all: r.tiers, held: r.held, wrong: "" }) } catch (e) { if (e.code === "gone" || e.code === 401) throw e; Object.assign(BT, { all: null, wrong: e.message }) }
}

const BT_KINDS = {
  s3: { name: "S3-compatible", help: "Amazon S3, Cloudflare R2, Backblaze B2, Wasabi, MinIO, or another KalkiDB.", bucket: "Bucket", id: "Access key id", secret: "Secret access key", classes: ["STANDARD_IA", "ONEZONE_IA", "INTELLIGENT_TIERING", "GLACIER_IR"] },
  google: { name: "Google Cloud Storage", help: "With the key file of a service account.", bucket: "Bucket", secret: "Key file of the service account (JSON)", classes: ["NEARLINE", "COLDLINE", "ARCHIVE"] },
  azure: { name: "Azure Blob Storage", help: "With the name and a key of a storage account.", bucket: "Container", id: "Storage account", secret: "Key of the account", classes: ["Cool", "Cold"] },
};
const btKind = t => BT_KINDS[t.kind]?.name || esc(t.kind), btText = s => esc(plain(String(s ?? "")));
const btWhere = t => `${t.bucket}${t.prefix ? "/" + t.prefix : ""}`;
const btState = t => t.failing ? state("bad", "Can't be reached") : Number(t.files) ? state("ok", "In use") : state("info", "Not used yet");

// ---- what the pages of this section share: tiers, jobs, copies, functions, event targets ----
const stPic = (look, kind = "") => `<span class="st-pic ${kind}">${sign(look)}</span>`;
/** A name with its sign and a line under it, for the first column of a table. `name`: HTML. */
const stName = (look, name, help, kind = "") => `<span class="st-name">${stPic(look, kind)}<span>${name}<span class="help">${help}</span></span></span>`;
/** The way that files take, from left to right, or from top to bottom where that is too narrow: { look, name, help, kind } of each stop. */
const stWay = (stops, kind = "") => `<ol class="st-way ${kind}">${stops.map(s => `<li>${stPic(s.look, s.kind)}<div><b>${s.name}</b>${s.help ? `<span class="help">${s.help}</span>` : ""}</div></li>`).join("")}</ol>`;
/** The last part of a panel: what ends the thing that it is about. */
const stEnd = (title, help, button) => `<div class="st-end"><div><b>${title}</b><p class="help">${help}</p></div>${button}</div>`;

/** What all files take here and elsewhere, as far as the buckets have been counted. */
function btShares() {
  const all = F.buckets?.map(b => F.stats?.get(b.name)).filter(Boolean) || [];
  if (!all.length || all.some(s => s.files == null)) return null;
  const away = BT.all.reduce((n, t) => n + Number(t.bytes), 0), total = Math.max(away, all.reduce((n, s) => n + bkRoom(s), 0));
  return { away, total, here: total - away };
}
function btNumbers() {
  const n = BT.all.length, ill = BT.all.filter(t => t.failing).length, files = BT.all.reduce((n, t) => n + Number(t.files), 0), leaving = BT.all.reduce((n, t) => n + Number(t.leaving || 0), 0), s = btShares(), away = BT.all.reduce((n, t) => n + Number(t.bytes), 0);
  return numberRow([["Moved away", size(away), s?.total ? `${bkShare(100 * away / s.total)} of all content` : ""], ["Files there", num(files), "read from here as before"], ["Services", num(n), ill ? state("bad", `${num(ill)} can't be reached`) : "all reachable"], ["Waiting to be deleted", num(leaving), leaving ? "kept for your backups" : "nothing waits"]]);
}
function btSplit() {
  const s = btShares(), part = (name, n, color) => ({ name, value: n, color, text: `${size(n)} <span class="help">${bkShare(100 * n / s.total)}</span>` }), used = BT.all.filter(t => Number(t.bytes)).sort((a, b) => Number(b.bytes) - Number(a.bytes)), top = used.slice(0, used.length > 4 ? 3 : 4), others = used.slice(top.length);
  return !s || !s.away ? "" : card("Where the content is", split([part("This server", s.here, 0), ...top.map((t, i) => part(btText(t.name), Number(t.bytes), i + 1)), ...others.length ? [part(many(others.length, "other"), others.reduce((n, t) => n + Number(t.bytes), 0), "-rest")] : []]));
}
const btMenu = (t, i) => menuBtn([{ text: "Test", act: "bttest", arg: i, sign: "connections" }, { text: "Change", act: "btedit", arg: i, sign: "edit" }, "-", { text: "Delete", act: "btdrop", arg: i, sign: "trash", danger: true }], { name: `More for ${btText(t.name)}` });
function tiersPage() {
  if (!ME.auth) return alert("<b>This server doesn't ask for a sign-in,</b> so anyone could have it send its files elsewhere. Start it with --auth to add cheaper storage.", "warn") + copy(`kalkidb --auth --s3 ${ME.port + 4000} …`);
  if (BT.wrong) return alert(esc(BT.wrong));
  if (!BT.all) return "";
  const held = BT.held ? `<div class="bt-held">${alert(`<b>This server came from a backup.</b> It serves the files that are in cheaper storage, but moves none and deletes none there, because the server that the backup is from may still need them. Take them over only if that server is gone. ${btn("bttake", "Take over", "link")}`, "warn")}</div>` : "";
  if (!BT.all.length) return held + `<section class="st-none">${blank("cloud", "No cheaper storage yet", "Old files can move to a service that costs less, and programs still read them here as before.", btn("btnew", sign("plus") + "Add storage", "main"), [["Add a service", "Amazon S3, Google Cloud, Azure, or anything that speaks S3. It is tried before it is saved."], ["Write a lifecycle rule", "In the settings of a bucket, under Data lifecycle, say after how many days its files move."], ["Nothing changes for programs", "They ask this server, and it fetches what has moved."]])}</section>`;
  const rows = BT.all.map((t, i) => `<tr data-act="bttier" data-arg="${i}" class="${t.failing ? "st-ill" : ""}"><td>${stName("cloud", bkOpener(btText(t.name)), btKind(t))}</td><td class="cut" title="${btText(btWhere(t))}">${btText(btWhere(t))}</td><td class="nowrap">${btState(t)}</td><td class="n">${num(t.files)}</td><td class="n">${size(t.bytes)}</td><td class="n">${btMenu(t, i)}</td></tr>`);
  return `${held}${btNumbers()}${btSplit()}${table(["Service", "Bucket there", "State", ">Files", ">Size", ""], rows, "", "st-table")}<p class="help">Files move by lifecycle rules. Each bucket has its own, in its settings under Data lifecycle.</p>`;
}
function btForm(t) {
  const now = t.kind || "s3", fixed = !!t.name, has = BT_KINDS[now];
  const field = (name, text, more = "", help = "") => `<label>${text}<input name="${name}" value="${esc(t[name] ?? "")}" autocomplete="off" spellcheck="false" ${more}>${help ? `<span class="help">${help}</span>` : ""}</label>`;
  return `<div class="fields bt-form">${fixed ? "" : `${field("name", "Name", 'maxlength="32" placeholder="COLD" required', "Capital letters, digits, dashes and underscores. Rules and S3 programs use it as the storage class.")}
<fieldset><legend>Service</legend><div class="choices">${Object.entries(BT_KINDS).map(([k, v]) => choice("kind", k, v.name, v.help, k === now)).join("")}</div></fieldset>`}
<div id="btfields" class="fields">${btFields(now, t)}</div></div>`;
}
/** The fields that this kind of service needs. */
function btFields(kind, t) {
  const k = BT_KINDS[kind], old = !!t.name;
  const field = (name, text, more = "", help = "") => `<label>${text}<input name="${name}" value="${esc(t[name] ?? "")}" autocomplete="off" spellcheck="false" ${more}>${help ? `<span class="help">${help}</span>` : ""}</label>`;
  const secret = old ? "Leave it empty to keep the one that is stored." : "It is stored on the server, and never shown again.";
  return `${kind === "s3" ? field("endpoint", "Endpoint", 'placeholder="https://s3.eu-central-1.amazonaws.com"', "Leave it empty for Amazon S3.") + field("region", "Region", 'placeholder="us-east-1"') : ""}
${field("bucket", k.bucket, 'placeholder="old-files" required', "It has to be there already. Use one that holds nothing else.")}
${field("prefix", "Folder in it", 'placeholder="kalkidb/"', "Leave it empty for none.")}
${k.id ? field("id", k.id, "required") : ""}
${kind === "google" ? `<label>${k.secret}<textarea name="secret" rows="5" spellcheck="false" autocomplete="off" ${old ? "" : "required"} placeholder='{"type": "service_account", …}'></textarea><span class="help">${secret}</span></label>` : `<label>${k.secret}<input type="password" name="secret" autocomplete="new-password" ${old ? "" : "required"}><span class="help">${secret}</span></label>`}
<label>Storage class there<select name="class"><option value="">That of the ${kind === "azure" ? "account" : "bucket"}</option>${[...new Set([...k.classes, ...t.class ? [t.class] : []])].map(c => `<option ${t.class === c ? "selected" : ""}>${esc(c)}</option>`).join("")}</select><span class="help">Classes that can't be read at once are not in the list. Many cost extra for each read, and for files deleted early.</span></label>
${kind !== "s3" ? `<details ${t.endpoint ? "open" : ""}><summary>Another endpoint</summary><div class="fields">${field("endpoint", "Endpoint", 'placeholder="https://…"', "Only for a stand-in or a private address.")}</div></details>` : ""}
<label>Keep deleted files there for, in days<input name="keepDays" inputmode="numeric" value="${t.keepDays == null ? "" : Number(t.keepDays)}" placeholder="0" autocomplete="off"><span class="help">As long as you keep backups: a backup that is restored needs the files that it knows.</span></label>`;
}
function btFrom(f) {
  const text = k => (f.get(k) || "").trim(), o = {};
  for (const k of ["endpoint", "region", "bucket", "prefix", "id", "class"]) if (f.has(k)) o[k] = text(k);
  if (text("secret")) o.secret = text("secret");
  o.keepDays = bsCount(f, "keepDays", "The days", 0) ?? 0;
  return o;
}
document.addEventListener("change", e => {
  const form = e.target.closest?.("dialog form");
  if (e.target.name !== "kind" || !form || !$(".bt-form", form)) return;
  const f = new FormData(form); // (what fits the other kind too stays)
  $("#btfields", form).innerHTML = btFields(e.target.value, { bucket: f.get("bucket"), prefix: f.get("prefix"), keepDays: f.get("keepDays") || undefined });
});

// ---- in the form of a rule, and in words ----
/** Whether a form can show where the files of a rule move to: to one place, after some days. Others are made by programs, and stay as they are. */
const btPlain = moves => !moves?.length || moves.length === 1 && moves[0].days != null && moves[0].kept == null;
const btSteps = (r, name) => r[name]?.length ? r[name] : [];
function btSays(r, all, some) {
  const days = n => many(Number(n), "day"), to = m => `<b>${bsText(m.to)}</b>`;
  return [
    ...btSteps(r, "moves").map(m => m.date ? `Moves ${all} to ${to(m)} from ${day(m.date)} on.` : `Moves ${all} to ${to(m)}, each ${days(m.days ?? 0)} after it was stored.`),
    ...btSteps(r, "oldMoves").map(m => `Moves older versions of ${some ? "these" : "all"} files to ${to(m)} ${days(m.days ?? 0)} after they were replaced${m.kept ? `, but keeps the newest ${Number(m.kept) === 1 ? "one" : num(m.kept)} of each file here` : ""}.`),
    (r.moves || r.oldMoves) && r.over == null && r.under == null && "Files smaller than 128 KB stay here, because moving them saves nothing.",
  ].filter(Boolean);
}
function btRuleFields(r) {
  const tiers = BS.tiers?.map(t => t.name) || [], one = (field, title, when) => {
    if (!btPlain(r[field])) return rlDo("cloud", title, `<p class="help">They move in steps that a program has set. These stay as they are.</p>`, true);
    const m = r[field]?.[0], names = [...new Set([...tiers, ...m ? [m.to] : []])];
    return rlDo("cloud", title, `<div class="place"><label>${when}<input name="${field}Days" inputmode="numeric" value="${m ? Number(m.days) : ""}" placeholder="Never" autocomplete="off"></label><label>To<select name="${field}To">${names.map(n => `<option ${m?.to === n ? "selected" : ""}>${esc(n)}</option>`).join("")}</select></label></div>`);
  };
  if (!tiers.length && !r.moves && !r.oldMoves) return ["", ME.auth ? rlDo("cloud", "Move files to cheaper storage", `<p class="help">First add a service that costs less on <a href="#buckets/cheaper-storage">Cheaper storage</a>.</p>`) : ""];
  return [bsKnows("versions") ? one("oldMoves", "Move older versions", "Days after they were replaced") : "", one("moves", "Move files to cheaper storage", "Days after they were stored")];
}
function btRuleFrom(f) {
  const o = {};
  for (const [field, what] of [["moves", "The days until files move"], ["oldMoves", "The days until older versions move"]]) {
    if (!f.has(field + "Days")) continue;
    const days = bsCount(f, field + "Days", what, 0), to = f.get(field + "To");
    o[field] = days == null ? undefined : [{ days, to }];
  }
  return o;
}
/** Where the content of a file is, for its panel. */
const btFact = f => f.tier && ["Kept in", `<b>${btText(f.tier)}</b><br><span class="help">Cheaper storage. It is read from there, which takes a little longer.</span>`];
const btBadge = f => f?.tier ? `<span class="bt-tag" title="In cheaper storage">${sign("cloud")}<span>${btText(f.tier)}</span></span>` : "";

Object.assign(ACT, {
  btnew: () => ask("Add cheaper storage", btForm({}), "Test and add", async f => { const name = f.get("name").trim(), kind = f.get("kind"); await askTiers("create", { name, kind, ...btFrom(f) }); await again(); say("Added. A lifecycle rule can move files there now.") }, "main", { shape: "sheet" }),
  bttier: (i, tr) => {
    const t = BT.all[i];
    openSide(btText(t.name), `<div class="row">${btn("bttest", "Test", "main", i)}${btn("btedit", "Change", "", i)}</div>${t.failing ? alert(`<b>It can't be reached since ${storeTime(t.failing.since)}.</b> ${btText(t.failing.why)} Files that are there can't be read meanwhile.`) : ""}
${stWay([{ look: "server", name: "This server", help: "Lifecycle rules" }, { look: "cloud", name: btText(t.name), help: btText(btWhere(t)), kind: t.failing ? "bad" : "ok" }], t.failing ? "off" : "")}
${numberRow([["Files there", num(t.files)], ["Size", size(t.bytes)]])}
${facts([["State", btState(t)], ["Service", btKind(t)], ["Endpoint", `<span class="bt-long">${btText(t.address)}</span>`], [BT_KINDS[t.kind]?.bucket || "Bucket", btText(t.bucket)], t.prefix && ["Folder", btText(t.prefix)], t.id && [BT_KINDS[t.kind]?.id || "Id", `<span class="mono bt-long">${btText(t.id)}</span>`], ["Storage class", btText(t.class) || "That of the bucket"], Number(t.leaving) && ["Waiting to be deleted", many(t.leaving, "object")], ["Keeps deleted files", Number(t.keepDays) ? `For ${many(Number(t.keepDays), "day")}` : "No"]])}
${alert("Don't delete or change anything in this bucket by hand. The files that are there exist nowhere else.", "info")}
${stEnd("Delete this service", Number(t.files) ? "It can go once no file is there any more." : "The bucket there stays.", btn("btdrop", "Delete", "danger", i))}`, tr);
  },
  btedit: i => { const t = BT.all[i]; ask(`Change ${btText(t.name)}`, btForm(t), "Test and save", async f => { await askTiers("update", { name: t.name, ...btFrom(f) }); await again(); say("Saved.") }, "main", { shape: "sheet" }) },
  bttest: async i => { const t = BT.all[i], r = await askTiers("test", { name: t.name }); if (!r.works) throw Error(r.why); say(`${t.name} works: a test file was stored, read and deleted.`) },
  btdrop: i => { const t = BT.all[i]; ask(`Delete ${btText(t.name)}?`, Number(t.files) ? `<p>${many(t.files, "file")} can be read only from there, so it can't go. Delete these files first, or bring them back with a job that copies them.</p>` : "<p>The server forgets the address and the secret. The bucket there stays.</p>", "Delete", async () => { await askTiers("delete", { name: t.name }); closeSide(); await again(); say("Deleted.") }, "danger") },
  bttake: () => sure("Take over the files in cheaper storage?", "This server then moves files there again, and deletes what it doesn't need any more. If the server that the backup is from still runs, it loses files.", "take over", "Take over", async () => { await askTiers("takeOver"); await again(); say("This server has taken over the files there.") }),
});
