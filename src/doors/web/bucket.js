"use strict";
// The tab "Settings" of the page of one bucket: what holds for the bucket that is open. src/doors/dashboard/bucket.rs answers, and says
// which settings the server knows: only these are shown. The form of each is that of the document of the bucket. The addresses that are
// told of changes have a command of their own, manageFileEvents.

/** What the tab shows. `from` holds after which upload each page begins; `now` is the server's time when it looked for uploads; `to`: the
 * part to go to once it is drawn. */
const BS = { bucket: "", settings: {}, writes: false, opens: false, tells: null, goals: [], tiers: null, has: null, wrong: "", ups: [], more: false, now: null, from: [], turn: 0, to: "", at: "" };
const askBucket = (what, more = {}) => own("bucket", { do: what, bucket: F.bucket, ...more }).catch(e => { throw e.code === 13 ? new Refused("Your user may not do this with buckets. " + WHO_GIVES, 0) : e });
const askTells = (what, more = {}) => cmd("admin", { manageFileEvents: what, bucket: F.bucket, ...more });
const bsKnows = k => k in BS.settings, bsIs = k => BS.settings[k]?.is;
/** A text from outside, safe to show. */
const bsText = s => esc(plain(String(s ?? "")));
const bsLines = s => s.split(/\r?\n/).filter(Boolean);

async function loadBucketTab() {
  const mine = ++BS.turn, bucket = F.bucket;
  if (BS.bucket !== bucket) Object.assign(BS, { bucket, from: [], settings: {}, tells: null, goals: [], ups: [] });
  if (!bucket) return;
  const copies = loadCopies(bucket);
  try {
    const [r, u, all, t, , g, , tiers] = await Promise.all([askBucket("settings"), may(askBucket("uploads", BS.from.at(-1))), may(look("admin", { filesStatus: 1 })), ME.auth ? may(askTells("list")) : null, loadS3Keys(), ME.auth ? may(look("admin", { manageFileTargets: "list" })) : null, grPolicy.load(bucket), ME.auth ? may(askTiers("list")) : null]);
    if (mine === BS.turn) Object.assign(BS, r, { has: all?.buckets.find(b => b.name === bucket), goals: g?.targets || [], tiers: tiers?.tiers, tells: t?.addresses.map(a => a.target ? { ...a, goal: g?.targets.find(x => x.name === a.target) } : a), ups: u?.uploads || [], more: u?.more, now: u?.now, wrong: "" });
    await copies;
  } catch (e) { if (e.code === "gone" || e.code === 401) throw e; if (mine === BS.turn) BS.wrong = e.message }
  if (BS.to) setTimeout(() => { $(`[data-group="${BS.to}"]`)?.scrollIntoView({ block: "start" }); BS.to = "" }, 50); // (once it is drawn)
}
/** Stores a setting, or takes it away with null. The server refuses if it is not any more what the person has seen. */
async function bsSet(setting, to, done, more = {}) {
  const r = await askBucket("set", { setting, to, stamp: BS.settings[setting].stamp, ...more });
  await again(); say(done);
  return r;
}

// ---- what it looks like ----
/** A setting: at the left what it is and what one can do, at the right how it is. Several of them stand in the card of their group. */
const bsPart = (title, help, right, body, cls = "") => `<section class="bs-part ${cls}"><div class="bs-about"><h3>${title}</h3>${help ? `<p class="help">${help}</p>` : ""}${right ? `<div class="row">${right}</div>` : ""}</div><div class="bs-has">${body}</div></section>`;
/** What a part shows as long as nothing is set. */
const bsNone = (look, text, right = "") => `<div class="bs-none">${sign(look)}<span>${text}</span>${right ? `<div class="row">${right}</div>` : ""}</div>`;
/** Buttons only for whoever may use them. */
const bsBtn = (...a) => BS.writes ? btn(...a) : "";
/** The same for what opens the bucket to everyone, which takes more than the right to change files. */
const bsOpenBtn = (...a) => BS.opens ? btn(...a) : "";
const BS_GROUPS = { General: ["buckets", [() => bsGeneral(), () => bsTags()]], Access: ["lock", [() => bsPublic(), () => grPolicy(), () => bsKeys(), () => bsCors()]], "Data lifecycle": ["history", [() => bsVersions(), () => lkBucket(), () => bsRules(), () => bsUploads()]], "Storage limit": ["gauge", [() => bsMost()]], Events: ["bell", [() => bsTells()]], "Delete bucket": ["trash", [() => bsDrop()]] };
function bucketTab() {
  if (BS.wrong) return `<div class="settings">${alert(esc(BS.wrong))}</div>`;
  const ills = { "Storage limit": BS.has && storeLimit(BS.has) >= 90 && [storeLimit(BS.has) >= 100 ? "bad" : "warn", storeLimit(BS.has) >= 100 ? "The bucket is full" : "The bucket is almost full"], Events: BS.tells?.some(t => t.on && t.failing) ? ["bad", "A webhook is failing"] : BS.tells?.some(t => t.goal?.on && t.goal.failing) && ["bad", "An event target is failing"] };
  ills["Live copies"] = bcIll();
  const groups = Object.entries(BS_GROUPS).map(([t, [icon, all]]) => [t, icon, all.map(f => f()).join("")]).filter(g => g[2]);
  return `<div class="with-toc bs-page"><nav class="toc bs-nav" aria-label="Parts of this page">${groups.map(([t, look], i) => `<button type="button" data-act="jump" data-arg="${t}" ${i ? "" : 'aria-current="true"'}>${sign(look)}<span>${t}</span>${ills[t] ? `<span class="${ills[t][0]}">${icon(ills[t][0])}<span class="hidden">${ills[t][1]}</span></span>` : ""}</button>`).join("")}</nav><div class="col settings">${BS.writes ? "" : alert("Your user may see these settings, but not change them.", "info")}${Object.entries(ills).filter(([, x]) => x).map(([t, [k, text]]) => `<div class="bs-ill">${alert(`${text}. ${btn("jump", "Show", "link", t)}`, k)}</div>`).join("")}${groups.map(([t, look, html]) => `<section class="bs-group ${t === "Delete bucket" ? "bs-end" : ""}" data-group="${t}" aria-label="${t}"><div class="head"><h2>${sign(look)}${t}</h2></div>${html}</section>`).join("")}</div></div>`;
}
/** The part that one reads is marked in the list at the side. At the end of the page that is the last one, however short. */
addEventListener("scroll", () => {
  const all = $$(".bs-group");
  if (!all.length) return;
  const end = !BS.at && innerHeight + scrollY >= document.documentElement.scrollHeight - 4 && scrollY > 0, now = BS.at ? all.find(g => g.dataset.group === BS.at) || all[0] : end ? all.at(-1) : all.findLast(g => g.getBoundingClientRect().top < 190) || all[0];
  for (const b of $$(".bs-nav button")) { const on = b.dataset.arg === now.dataset.group; if (on === b.hasAttribute("aria-current")) continue; if (on) { b.setAttribute("aria-current", "true"); const n = b.parentNode; n.scrollLeft = b.offsetLeft - n.offsetLeft - 40 } else b.removeAttribute("aria-current") }
}, { passive: true });

// one that was chosen there stays marked until the person scrolls, even if the page is too short to bring it to the top
document.addEventListener("click", e => { const b = e.target.closest(".bs-nav button"); if (b) { BS.at = b.dataset.arg; dispatchEvent(new Event("scroll")) } }, true);
for (const t of ["wheel", "touchmove", "keydown", "pointerdown"]) addEventListener(t, () => { BS.at = "" }, { passive: true });

function bsGeneral() {
  const s = BS.has, b = F.buckets.find(b => b.name === F.bucket), old = Number(s?.oldBytes || 0), parts = Number(s?.partBytes || 0);
  return bsPart("Addresses", "What programs need to use this bucket.", "", `${facts([["S3 address", bkCopy(bkUrl(F.bucket), "the address of the bucket")], ["Endpoint", bkCopy(s3Url(), "the endpoint")], ["Region", 'us-east-1 <span class="help">Any region is accepted.</span>'], ["Created", b?.at ? day(b.at) : "Not known"], s?.files != null && ["Holds", `${size(bkRoom(s))} in ${many(s.files, "file")}${old || parts ? `<br><span class="help">${[old && `${size(old)} of it in ${many(s.oldFiles || 0, "older version")}`, parts && `${size(parts)} in incomplete uploads`].filter(Boolean).join(", ")}</span>` : ""}`]])}${ME.s3Port ? "" : '<p class="help">The addresses work once the server is started with --s3.</p>'}`);
}
const bsDrop = () => {
  const holds = bkHolds(BS.has), drop = btn("dropbucket", "Delete bucket", "danger");
  return F.buckets.find(b => b.name === F.bucket)?.drops ? bsPart("Delete this bucket", holds ? `It still holds ${holds}. Only an empty bucket can be deleted.` : "The bucket is empty. Deleting it can't be undone.", "", `<div class="row">${holds ? btn("storebucket", "Go to files", "", F.bucket) + drop.replace("<button ", "<button disabled ") : drop}</div>`, "bs-danger") : "";
};
function bsKeys() {
  const help = "Programs that may use this bucket. Each signs its requests with a key.";
  if (!ME.auth) return bsPart("Keys", help, "", s3NoAuth());
  if (!F.keys) return bsPart("Keys", help, "", `<p class="help">${F.noKeys}</p>`);
  const rows = F.keys.flatMap((k, i) => {
    const here = grSame(k, F.bucket);
    if (!here) return [];
    return [`<tr data-act="s3key" data-arg="${i}"><td class="bk-two">${bkOpener(bsText(k.label || "Unnamed"))}<span class="mono help">${esc(k.id)}</span></td><td>${s3KeyState(k)}</td><td class="bk-gets">${here}${k.access.some(a => a.bucket === F.bucket) ? '<span class="help">This bucket</span>' : k.access.some(a => a.bucket == null) ? '<span class="help">All buckets</span>' : ""}</td><td class="nowrap">${k.last ? since(k.last) : '<span class="help">Not yet</span>'}</td></tr>`];
  });
  return bsPart("Keys", help, btn("bskey", "Create key"), rows.length ? table(["Key", "State", "Permissions", "Last used"], rows, "", "bk-tall") : bsNone("api-keys", "No key may use this bucket."));
}

const bsUrl = (key = "") => `${s3Url()}/${F.bucket}/${key.split("/").map(encodeURIComponent).join("/")}`;
function bsPublic() {
  if (!bsKnows("public")) return "";
  const p = bsIs("public"), all = p?.read?.includes(""), bars = p?.bars || {}, open = !!(p?.read?.length || p?.list);
  // (what S3 calls the public access block: a program has set it, so that nobody opens the bucket by mistake)
  const barred = bars.reading || bars.opening ? alert(`<b>A public access block is on.</b> ${bars.reading ? `Nobody can read it without a key${open ? ", whatever is set here" : ""}.` : "Nobody can open it further."}`, "info") + (BS.opens ? `<div>${btn("bsunbar", "Remove the public access block")}</div>` : "") : "";
  const face = (icon, cls, title, help) => `<div class="bs-face ${cls}"><span class="bk-tile">${sign(icon)}</span><div><b>${title}</b><p class="help">${help}</p></div></div>`;
  if (!open || bars.reading) return bsPart("Public access", "Who can read files without a key.", bars.reading || bars.opening ? "" : bsOpenBtn("bspublic", "Make public"), face("lock", "", "Private", `Only keys can read files here, and whoever has a link that was signed with one.${BS.writes && !BS.opens ? " To make it public takes a user who also manages the database kalkidb_files." : ""}`) + barred);
  const what = all ? "every file in this bucket" : `files whose names begin with ${p.read.map(r => `<b>${bsText(r)}</b>`).join(" or ")}`;
  return bsPart("Public access", "Who can read files without a key.", bsBtn("bsprivate", "Make private") + (bars.opening ? "" : bsOpenBtn("bspublic", "Change")), barred + face("globe", "open", all ? "Public" : "Partly public", p.read?.length ? `Anyone can read ${what}. It takes no key and no sign-in, only the address.` : "Anyone can see the names of the files, but not read them.")
    + facts([...(p.read || []).map((r, i) => [i ? "" : "Address", bkCopy(bsUrl(r), "the address")]), ["Public listing", p.list ? state("warn", "On, anyone can list the names of files") : "Off"], p.index && ["First page", bsText(p.index)], p.error && ["Page for errors", bsText(p.error)]]) + (ME.s3Port ? "" : '<p class="help">The address works once the server is started with --s3.</p>'));
}

function bsCors() {
  if (!bsKnows("cors")) return "";
  const some = (all, none) => all.includes("*") ? "Any" : bsText(all.join(", ")) || none;
  const rows = (bsIs("cors") || []).map((r, i) => `<div class="bs-rule plain"><div>${r.origins.map(o => `<b>${o === "*" ? "Any website" : bsText(o)}</b>`).join("<br>")}<dl><dt>Methods</dt><dd>${bsText(r.methods.join(", "))}</dd><dt>Allowed headers</dt><dd>${some(r.headers, "Only the usual ones")}</dd><dt>Exposed headers</dt><dd>${some(r.shown, "Only the usual ones")}</dd></dl></div><div class="row">${bsBtn("bscors", "Change", "small", i)}${bsBtn("bsnocors", "Delete", "small danger", i)}</div></div>`);
  return bsPart("CORS", "Which websites may use this bucket from a browser. Their pages also need a link that your server has signed, unless the files are public.",
    bsBtn("bssite", "Allow my website") + bsBtn("bscors", "Add rule"), rows.length ? `<div class="bs-rules">${rows.join("")}</div>` : bsNone("web", "No website may use this bucket."));
}
const BS_METHODS = [["GET", "Get files"], ["HEAD", "Ask about files"], ["PUT", "Store files"], ["POST", "Send forms, and begin and end uploads in parts"], ["DELETE", "Delete files"]];
/** Addresses of websites as browsers send them: without a path, and in small letters. */
const bsOrigins = s => words(s).map(o => {
  if (o.includes("*")) return o;
  let u; try { u = new URL(o) } catch { }
  if (!u || !/^https?:$/.test(u.protocol)) throw Error(`"${o}" is no address of a website. Write it with http:// or https:// in front.`);
  return u.origin;
});

function bsVersions() {
  if (!bsKnows("versions")) return "";
  const v = bsIs("versions");
  const on = v === "on", help = lkHas() ? "A file that is replaced or deleted stays as an older version. As files here can be locked, this can't be suspended." : on ? "A file that is replaced or deleted stays as an older version, and can be brought back. Older versions take space until they are deleted, by hand or by a rule." : v ? "Versions that are there stay. What is replaced or deleted from now on is lost." : "When a file is replaced or deleted, what it was is lost.";
  return bsPart("Versioning", help, "", `<div class="bs-state">${BS.writes && !lkHas() ? bkSwitch("bsversions", on ? "paused" : "on", on, "Versioning") : ""}<span class="bs-is">${on ? "On" : v ? "Suspended" : "Off"}</span></div>`);
}

const BS_RULE = ["id", "on", "prefix", "tags", "over", "under", "days", "date", "oldDays", "oldKept", "partsDays", "markers", "moves", "oldMoves"];
const bsSized = r => [r.over != null && `larger than ${size(r.over)}`, r.under != null && `smaller than ${size(r.under)}`].filter(Boolean).join(" and ");
/** What a rule will do, in words. */
function bsSays(r) {
  const which = `files${r.prefix ? ` whose names begin with <b>${bsText(r.prefix)}</b>` : r.tags?.length || r.over != null || r.under != null ? "" : " in this bucket"}${r.tags?.length ? ` that have the ${r.tags.length === 1 ? "tag" : "tags"} ${r.tags.map(([k, v]) => `<b>${bsText(k)}=${bsText(v)}</b>`).join(" and ")}` : ""}${r.over != null || r.under != null ? ` that are ${bsSized(r)}` : ""}`;
  const some = r.prefix || r.tags?.length || bsSized(r);
  const all = some ? which : `all ${which}`, days = n => many(Number(n), "day"), kept = Number(r.oldKept || 0), more = Object.keys(r).filter(k => !BS_RULE.includes(k));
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
function bsRules() {
  if (!bsKnows("rules")) return "";
  const all = (bsIs("rules") || []).map((r, i) => `<div class="bs-rule ${r.on ? "" : "off"}">${BS.writes ? bkSwitch("bsruleon", i, r.on, `Rule ${r.id || "without a name"}`) : ""}<div><b>${bsText(r.id || "Unnamed")}</b>${r.on ? "" : ' <span class="help">Off</span>'}<p class="help">${bsSays(r)}</p></div><div class="row">${bsBtn("bsrule", "Change", "small", i)}${bsBtn("bsnorule", "Delete", "small danger", i)}</div></div>`).join("");
  const ready = Object.entries(BS_READY).filter(([k]) => k !== "old" || bsIs("versions")).map(([k, r]) => bsBtn("bsrule", r.text, "small", k)).join("");
  return bsPart("Lifecycle rules", "Delete files, or move them to cheaper storage, by age, name, size or tag. Rules run about once an hour, and days count from midnight UTC.", bsBtn("bsrule", "Add rule"), all ? `<div class="bs-rules">${all}</div>` : bsNone("trash", "No lifecycle rules. Files stay until someone deletes them.", ready));
}
/** Rules that many buckets have, to begin with. */
const BS_READY = { days: { text: "Delete files after 30 days", id: "Delete old files", days: 30 }, old: { text: "Delete older versions after 30 days", id: "Delete older versions", oldDays: 30 }, parts: { text: "Abort incomplete uploads after 2 days", id: "Abort incomplete uploads", partsDays: 2 } };

const BS_UNITS = [["TB", 1e12], ["GB", 1e9], ["MB", 1e6]];
const bsUnit = b => BS_UNITS.find(([, n]) => b >= n && b % (n / 1000) === 0) || BS_UNITS[2];
function bsMost() {
  if (!bsKnows("most")) return "";
  // (older versions and what has come of uploads take room too)
  const m = bsIs("most") || {}, bytes = BS.has && bkRoom(BS.has), files = BS.has?.files, full = [[bytes, m.bytes], [files, m.files]].filter(([, most]) => most != null).map(([is, most]) => Number(most) ? 100 * Number(is ?? 0) / Number(most) : 100);
  const use = (name, is, most, f) => `<div class="bs-use"><div><b>${name}</b><span>${is == null ? "Not counted yet" : f(is)}<span class="help">${most == null ? ", no limit" : ` of ${f(most)}, ${bkShare(Number(most) ? 100 * Number(is ?? 0) / Number(most) : 100)}`}</span></span></div>${most == null ? "" : meter(Number(most) ? 100 * Number(is ?? 0) / Number(most) : 100)}</div>`;
  return bsPart("How much it may hold", "An upload that would go over the limit is refused. Files that are here already stay.", bsBtn("bsmost", full.length ? "Change" : "Set a limit"),
    (Math.max(0, ...full) >= 100 ? alert("<b>The bucket is full.</b> Delete files or raise the limit.") : Math.max(0, ...full) >= 90 ? alert("<b>The bucket is almost full.</b> Uploads are refused when it is.", "warn") : "") + `<div class="bs-uses">${use("Storage", bytes, m.bytes, size)}${use("Files", files, m.files, num)}</div>`);
}

function bsTags() {
  if (!bsKnows("tags")) return "";
  const all = bsIs("tags") || [];
  return bsPart("Tags", "Names and values of your own, for programs that sort buckets by them.", bsBtn("bstags", all.length ? "Change" : "Add tags"), all.length ? `<div class="row">${all.map(([k, v]) => `<span class="bs-tag"><span>${bsText(k)}</span><b>${bsText(v)}</b></span>`).join("")}</div>` : bsNone("tag", "No tags."));
}
const bsTagRow = ([k, v] = ["", ""]) => `<div class="place keyplace"><label>Name<input name="tag" value="${esc(k)}" maxlength="128" autocomplete="off"></label><label>Value<input name="value" value="${esc(v)}" maxlength="256" autocomplete="off"></label>${btn("dropplace", "Remove", "small")}</div>`;
const bsTagRows = (all, title) => `<div class="places"><h3>${title}</h3>${all.map(bsTagRow).join("")}<div>${btn("bstagrow", all.length ? "Add another" : "Add a tag", "small")}</div></div>`;
const bsTagsFrom = f => {
  const values = f.getAll("value"), all = f.getAll("tag").map((k, i) => [k.trim(), values[i].trim()]).filter(([k, v]) => k || v);
  if (all.some(([k]) => !k)) throw Error("Each tag needs a name.");
  return all;
};

const BS_EVENTS = { stored: "stored", deleted: "deleted" };
const bsTellState = t => !t.on ? state("warn", "Off") : t.failing ? state("bad", "Failing") : state("ok", "On");
const bsTellNames = t => bsText([t.prefix && `${t.prefix}…`, t.suffix && `…${t.suffix}`].filter(Boolean).join(" and ")) || "All";
const bsTellWhen = t => bsText(t.target ? bsWays(t.events) : t.events.map(e => BS_EVENTS[e] || e).join(" or "));
/** The events of a rule that names a target, as S3 calls them, and what they are in words. */
const BS_WAYS = { ObjectCreated: ["stored", { Put: "uploaded", Post: "sent with a form", Copy: "copied", CompleteMultipartUpload: "uploaded in parts" }], ObjectRemoved: ["deleted", { Delete: "deleted for good", DeleteMarkerCreated: "deleted, with older versions kept" }] };
const bsHasWay = (events, group, way) => events.includes(`s3:${group}:*`) || events.includes(`s3:${group}:${way}`);
const bsWays = events => Object.entries(BS_WAYS).flatMap(([g, [all, ways]]) => { const on = Object.keys(ways).filter(w => bsHasWay(events, g, w)); return on.length === Object.keys(ways).length ? [all] : on.map(w => ways[w]) }).join(" or ");
/** A row of a rule that names a target. How it does is the target's. */
function bsGoalRow(t, i) {
  const g = t.goal, st = !g ? state("warn", "Not known") : !g.on ? state("warn", "Paused") : g.failing ? state("bad", "Failing") : state("ok", "On");
  return `<div class="bs-rule bs-tell" data-act="bsgoal" data-arg="${i}"><div>${bkOpener(bsText(t.target))} <span class="help">Event target</span><p class="help">${bsTellWhen(t)[0].toUpperCase()}${bsTellWhen(t).slice(1)}${t.prefix || t.suffix ? ` · ${bsTellNames(t)}` : " · all files"}${Number(g?.waiting) ? ` · ${num(g.waiting)} waiting` : ""}</p>${g?.on && g.failing ? `<p class="err">${bsText(g.failing.why)}</p>` : ""}</div><div class="did">${st}</div></div>`;
}
function bsTells() {
  if (!BS.tells) return "";
  const rows = BS.tells.map((t, i) => t.target ? bsGoalRow(t, i) : `<div class="bs-rule bs-tell" data-act="bstell" data-arg="${i}"><div>${bkOpener(bsText(t.url))}<p class="help">${bsTellWhen(t)[0].toUpperCase()}${bsTellWhen(t).slice(1)}${t.prefix || t.suffix ? ` · ${bsTellNames(t)}` : " · all files"} · ${t.told ? `last delivered ${since(t.told)}` : "nothing delivered since server start"}${Number(t.waiting) ? ` · ${num(t.waiting)} waiting` : ""}</p>${t.on && t.failing ? `<p class="err">${t.failing.since ? `Failing since ${storeTime(t.failing.since)}: ` : ""}${bsText(t.failing.why)}</p>` : ""}</div><div class="did">${bsTellState(t)}</div></div>`);
  return bsPart("Event notifications", `Webhooks, queues and databases that are told when a file is stored or deleted. <a href="#targets">Event targets</a>`, bsBtn("bsnewtell", "Add webhook") + bsBtn("bsnewgoal", "Send to a target"), rows.length ? `<div class="bs-rules">${rows.join("")}</div>` : bsNone("bell", "No event notifications."));
}
/** The only time that the secret of an address can be seen. */
function bsSecret(secret) {
  ask("The secret of this address", `${alert("<b>Copy the secret now.</b> It is never shown again.", "warn")}<p>Your program checks with it that a message comes from this server.</p>${copy(secret)}`, "I have the secret", () => {});
  $(".end [data-act=cancel]", dlg).remove();
}

const bsWho = u => { const k = u.by && F.keys?.find(k => k.id === u.by); return k ? bsText(k.label || k.id) : u.by ? `<span class="mono">${esc(u.by)}</span>` : '<span class="help">Not known</span>' };
function bsUploads() {
  const rows = BS.ups.map((u, i) => `<tr><td class="cut" title="${bsText(u.key)}">${bsText(u.key)}</td><td class="nowrap">${since(u.at)}</td><td class="nowrap">${u.last ? since(u.last) : '<span class="help">None yet</span>'}</td><td class="n">${num(u.parts)}</td><td class="n">${size(u.bytes)}</td><td>${bsWho(u)}</td><td class="n">${bsBtn("bsgiveup", "Abort", "small danger", i)}</td></tr>`), pages = BS.more || BS.from.length;
  if (!rows.length && !BS.from.length) return bsPart("Incomplete multipart uploads", "Large files arrive in parts, which show here until the upload completes.", btn("reload", "Refresh"), bsNone("upload", "No incomplete uploads."));
  return bsPart("Incomplete multipart uploads", "Large files arrive in parts, which take space until the upload completes. The server aborts uploads after 7 days unless a rule says otherwise.", btn("reload", "Refresh") + (BS.ups.length ? bsBtn("bsgiveupall", "Abort all", "danger") : ""),
    table(["File", "Started", "Last part", ">Parts", ">Size", "Key", ""], rows, "There are no more.")
    + (pages ? `<div class="row"><button type="button" data-act="bspage" data-arg="-1" ${BS.from.length ? "" : "disabled"}>Previous</button><button type="button" data-act="bspage" data-arg="1" ${BS.more ? "" : "disabled"}>Next</button></div>` : ""));
}

// ---- the forms ----
const bsTick = (name, on, text, help = "", value = "1") => `<label class="check"><input type="checkbox" name="${name}" value="${value}" ${on ? "checked" : ""}><span>${text}${help ? `<span class="help">${help}</span>` : ""}</span></label>`;
/** A number of days, or whatever `unit` says. Empty: undefined. */
function bsCount(f, name, what, least = 1) {
  const t = (f.get(name) || "").trim();
  if (!t) return undefined;
  if (!/^\d{1,9}$/.test(t) || +t < least) throw Error(`${what} has to be a whole number${least ? `, ${least} or more` : ""}.`);
  return +t;
}
/** A size in MB, as bytes. Empty: undefined. */
function bsMega(f, name) {
  const t = f.get(name).trim();
  if (!t) return undefined;
  if (!/^\d+(\.\d+)?$/.test(t) || +t > 1e9) throw Error("A size has to be a number of MB, such as 5 or 0.1.");
  return BigInt(Math.round(+t * 1e6));
}
/** The size in the fields "bytes" and "unit". Empty: undefined. */
function bsBytes(f) {
  const t = f.get("bytes").trim(), bytes = Math.round(+t * BS_UNITS.find(u => u[0] === f.get("unit"))[1]);
  if (t && !(/^\d+(\.\d+)?$/.test(t) && bytes > 0 && bytes < 9e15)) throw Error("Give the room as a number, such as 50 or 1.5.");
  return t ? BigInt(bytes) : undefined;
}
/** The fields of `old` that a form doesn't know stay; those that it left empty go. */
const bsWith = (old, now) => Object.fromEntries(Object.entries({ ...old, ...now }).filter(([, v]) => v !== undefined));
/** A copy of a list with one entry changed, added at the end (i is "") or taken away (no `to`). */
const bsPut = (setting, i, to) => { const all = [...bsIs(setting) || []]; if (i === "") all.push(to); else all.splice(+i, 1, ...to ? [to] : []); return all };

const bsCorsForm = r => `<label>Pages of these websites<input name="origins" value="${esc(r.origins.join(", "))}" placeholder="https://shop.example, https://*.shop.example" autocomplete="off" spellcheck="false" required><span class="help">With commas between them. A star stands for anything.</span></label>
<div class="places"><h3>May</h3>${BS_METHODS.map(([m, t]) => bsTick("methods", r.methods.includes(m), `${m}: ${t[0].toLowerCase()}${t.slice(1)}`, "", m)).join("")}</div>
<label>Headers that they may send<input name="headers" value="${esc(r.headers.join(", "))}" placeholder="content-type, x-amz-*" autocomplete="off" spellcheck="false"><span class="help">A star alone allows any.</span></label>
<label>Headers that they may read in answers<input name="shown" value="${esc(r.shown.join(", "))}" placeholder="ETag" autocomplete="off" spellcheck="false"></label>
<label>Browsers remember this for, in seconds<input name="age" inputmode="numeric" value="${r.age ?? ""}" placeholder="5" autocomplete="off"></label>`;
function bsCorsFrom(f) {
  const methods = f.getAll("methods"), origins = bsOrigins(f.get("origins"));
  if (!origins.length) throw Error("Name a website.");
  if (!methods.length) throw Error("Choose what its pages may do.");
  return { origins, methods, headers: words(f.get("headers")), shown: words(f.get("shown")), age: bsCount(f, "age", "The time", 0) };
}

function bsRuleForm(r) {
  const n = (name, text, help = "") => `<label>${text}<input name="${name}" inputmode="numeric" value="${r[name] ?? ""}" placeholder="Never" autocomplete="off">${help ? `<span class="help">${help}</span>` : ""}</label>`;
  return `<div class="fields bsrule"><div><label>Name<input name="id" value="${esc(r.id || "")}" maxlength="255" placeholder="Old logs" autocomplete="off" required></label>
${bsTick("on", r.on, "The rule is on")}</div>
<fieldset><legend>Which files</legend>
<label>Only files whose names begin with<input name="prefix" value="${esc(r.prefix || "")}" placeholder="logs/" autocomplete="off" spellcheck="false"><span class="help">Leave it empty for all files.</span></label>
<div class="place"><label>Only files larger than, in MB<input name="over" inputmode="decimal" value="${r.over == null ? "" : Number(r.over) / 1e6}" placeholder="Any size" autocomplete="off"></label><label>And smaller than, in MB<input name="under" inputmode="decimal" value="${r.under == null ? "" : Number(r.under) / 1e6}" placeholder="Any size" autocomplete="off"></label></div>
${bsKnows("tags") ? bsTagRows(r.tags || [], "Only files that have these tags") : ""}</fieldset>
<fieldset><legend>What happens to them</legend>
${btRuleFields(r)}
<div class="place">${n("days", "Delete files after, in days")}
<label>Or delete them all on a day<input type="date" name="date" value="${r.date ? r.date.toISOString().slice(0, 10) : ""}"></label></div>
${bsKnows("versions") ? `<div class="place">${n("oldDays", "Delete older versions after, in days")}<label>But keep so many for each file<input name="oldKept" inputmode="numeric" value="${r.oldKept ?? ""}" placeholder="None" autocomplete="off"></label></div>` + bsTick("markers", r.markers, "Forget deleted files that have no version left") : ""}
${n("partsDays", "Abort incomplete uploads after, in days")}</fieldset>
<section><h3>What it will do</h3><p id="bssays">${bsSays(r)}</p></section></div>`;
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
// what the rule will do is said again after each key
for (const kind of ["input", "click"]) document.addEventListener(kind, e => {
  const form = e.target.closest?.("dialog form");
  if (!form || !$("#bssays", form)) return;
  setTimeout(() => { // (a click on "Remove" takes the row away only after this)
    if (!form.isConnected) return;
    try { $("#bssays", form).innerHTML = bsSays(bsRuleFrom(new FormData(form), dlg.rule)) } catch (e) { $("#bssays", form).textContent = e.message }
  });
});

const bsPublicForm = p => `<p>Anyone who knows or guesses the address of a file can then get it, search engines too. What someone has fetched can't be taken back.</p>
<label>Only files whose names begin with<textarea name="read" rows="3" spellcheck="false" placeholder="images/">${esc((p?.read || []).filter(Boolean).join("\n"))}</textarea><span class="help">One beginning on each line. Leave it empty for every file in the bucket, also those that come later.</span></label>
${bsTick("list", p?.list, "Anyone can also see the list of all names", "Without this, one has to know a file's name to get it.")}
<details ${p?.index || p?.error ? "open" : ""}><summary>For a website</summary><div class="fields"><label>First page of each folder<input name="index" value="${esc(p?.index || "")}" placeholder="index.html" autocomplete="off" spellcheck="false"></label><label>Page for errors<input name="error" value="${esc(p?.error || "")}" placeholder="404.html" autocomplete="off" spellcheck="false"></label></div></details>
<label>Type <b>${esc(F.bucket)}</b> to confirm<input name="sure" autocomplete="off" spellcheck="false"></label>`;

const bsTellForm = t => `<label>Address<input name="url" type="url" value="${esc(t.url || "")}" placeholder="https://shop.example/files-changed" autocomplete="off" spellcheck="false" required></label>
<div class="places"><h3>Tell it when a file was</h3>${Object.entries(BS_EVENTS).map(([k, v]) => bsTick("events", t.events.includes(k), v[0].toUpperCase() + v.slice(1), "", k)).join("")}</div>
<label>Only names that begin with<input name="prefix" value="${esc(t.prefix || "")}" placeholder="images/" autocomplete="off" spellcheck="false"></label>
<label>Only names that end with<input name="suffix" value="${esc(t.suffix || "")}" placeholder=".jpg" autocomplete="off" spellcheck="false"></label>`;
/** The same for a rule: `t` has what is there. A new one says which target, too. */
const bsGoalForm = t => `${t.id ? "" : `<label>Target<select name="target">${BS.goals.map(g => `<option value="${esc(g.name)}">${bsText(g.name)}</option>`).join("")}</select></label>`}
<div class="places"><h3>Tell it when a file was</h3>${Object.entries(BS_WAYS).flatMap(([g, [, ways]]) => Object.entries(ways).map(([w, text]) => bsTick("events", bsHasWay(t.events, g, w), text[0].toUpperCase() + text.slice(1), "", `s3:${g}:${w}`))).join("")}</div>
<label>Only names that begin with<input name="prefix" value="${esc(t.prefix || "")}" placeholder="images/" autocomplete="off" spellcheck="false"></label>
<label>Only names that end with<input name="suffix" value="${esc(t.suffix || "")}" placeholder=".jpg" autocomplete="off" spellcheck="false"></label>`;
function bsGoalFrom(f) {
  let events = f.getAll("events");
  if (!events.length) throw Error("Choose what it is told of.");
  for (const [g, [, ways]] of Object.entries(BS_WAYS)) { const mine = events.filter(e => e.startsWith(`s3:${g}:`)); if (mine.length === Object.keys(ways).length) events = [...events.filter(e => !mine.includes(e)), `s3:${g}:*`] }
  return { events, prefix: f.get("prefix"), suffix: f.get("suffix") };
}
function bsTellFrom(f) {
  const events = f.getAll("events"), url = f.get("url").trim();
  if (!/^https?:\/\//i.test(url)) throw Error("The address has to begin with http:// or https://.");
  if (!events.length) throw Error("Choose what it is told of.");
  return { url, events, prefix: f.get("prefix"), suffix: f.get("suffix") };
}

// ---- what buttons do ----
const BUCKET_ACTS = {
  jump: a => $(`[data-group="${a}"]`)?.scrollIntoView({ block: "start" }),
  bspage: a => { const last = BS.ups.at(-1); if (+a < 0) BS.from.pop(); else if (BS.more && last) BS.from.push({ key: last.key, id: last.id }); else return; BS.more = false; return load(true, loadBucketTab) },
  bskey: () => askKeyForm("New key", { access: [{ bucket: F.bucket, level: "write" }] }, "Create key", async f => { const r = await askS3Keys("create", s3From(f)); await again(); showS3Key("The new key", r.id, r.secret) }),

  bssite: () => ask("Allow my website", `<p>Its pages may then get files and upload them, with links that your server signs.</p><label>Address of the website<input name="origins" placeholder="https://shop.example" autocomplete="off" spellcheck="false" required><span class="help">As it stands in the browser. While you develop, perhaps http://localhost:3000 too, after a comma.</span></label>`, "Allow", async f => {
    const origins = bsOrigins(f.get("origins"));
    if (!origins.length) throw Error("Name a website.");
    await bsSet("cors", bsPut("cors", "", { origins, methods: ["GET", "HEAD", "PUT", "POST"], headers: ["*"], shown: ["ETag"], age: 3600 }), "Saved. Pages of this website can use the bucket now.");
  }),
  bscors: i => {
    const old = i === "" ? { origins: [], methods: ["GET", "HEAD"], headers: [], shown: [] } : bsIs("cors")[i];
    ask(i === "" ? "Add a CORS rule" : "Change this rule", bsCorsForm(old), "Save", async f => { await bsSet("cors", bsPut("cors", i, bsWith(old, bsCorsFrom(f))), "Saved.") }, "main", { shape: "sheet" });
  },
  bsnocors: i => ask("Delete this rule?", `<pre>${bsText(bsIs("cors")[i].origins.join("\n"))}</pre><p>Browsers then stop pages of these websites from using the bucket. Those that remember the rule do so a little later.</p>`, "Delete rule", async () => { await bsSet("cors", bsPut("cors", i), "Rule deleted.") }, "danger"),

  bsversions: to => to === "on" ? ask("Turn on versioning?", "<p>From now on, a file that is replaced or deleted stays as an older version. A bucket with many changes takes more space, up to a whole copy for each change. You can suspend this later, and delete older versions by a rule.</p>", "Turn on", async () => { await bsSet("versions", "on", "Versioning is on.") })
    : ask("Suspend versioning?", "<p>Versions that are there stay. A file that is replaced or deleted from now on is lost.</p>", "Suspend", async () => { await bsSet("versions", "paused", "Versioning is suspended.") }),

  bsrule: i => {
    const { text, ...ready } = BS_READY[i] || {}, old = i === "" || text ? { on: true, ...ready } : bsIs("rules")[i];
    if (text) i = "";
    dlg.rule = old;
    ask(i === "" ? "Add a lifecycle rule" : "Change this rule", bsRuleForm(old), "Save", async f => {
      const r = bsRuleRight(bsRuleFrom(f, old));
      if ((bsIs("rules") || []).some((x, n) => x.id === r.id && String(n) !== i)) throw Error("Another rule has this name.");
      await bsSet("rules", bsPut("rules", i, r), "Rule saved.");
    }, "main", { shape: "sheet" });
  },
  bsruleon: async i => {
    const r = bsIs("rules")[i], go = () => bsSet("rules", bsPut("rules", i, { ...r, on: !r.on }), r.on ? "The rule is off." : "The rule is on.");
    if (r.on) await go(); else ask("Switch this rule on?", `<p>${bsSays(r)}</p>`, "Switch on", async () => { await go() });
  },
  bsnorule: i => ask("Delete this rule?", `<pre>${bsText(bsIs("rules")[i].id)}</pre><p>Files that it would have deleted or moved stay.</p>`, "Delete rule", async () => { const all = bsPut("rules", i); await bsSet("rules", all.length ? all : null, "Rule deleted.") }, "danger"),

  bspublic: () => { const old = bsIs("public"); ask(old ? "Change what is public" : "Make this bucket public?", bsPublicForm(old), old ? "Save" : "Make public", async f => {
    if (f.get("sure") !== F.bucket) throw Error(`That is not ${F.bucket}.`);
    const read = bsLines(f.get("read"));
    if (f.get("error").trim() && !f.get("index").trim()) throw Error("A website with a page for errors needs a first page too.");
    await bsSet("public", bsWith(old, { read: read.length ? read : [""], list: !!f.get("list"), index: f.get("index").trim() || undefined, error: f.get("error").trim() || undefined }), "Saved. It holds from the next request.", { sure: f.get("sure") });
  }) },
  bsunbar: () => ask("Remove the public access block?", `<p>A program has set it so that nobody opens this bucket by mistake.${bsIs("public").read?.length || bsIs("public").list ? " What was open before it is <b>open to anyone again</b> at once." : " The bucket stays private until someone makes it public."}</p><label>Type <b>${esc(F.bucket)}</b> to confirm<input name="sure" autocomplete="off" spellcheck="false"></label>`, "Remove the block", async f => {
    if (f.get("sure") !== F.bucket) throw Error(`That is not ${F.bucket}.`);
    await bsSet("public", bsWith(bsIs("public"), { bars: undefined }), "The block is removed.", { sure: f.get("sure") });
  }),
  bsprivate: () => ask(`Make ${esc(F.bucket)} private?`, "<p>Addresses without a signature stop working at once, also on websites that show these files. What was public, and the pages for a website, are forgotten.</p>", "Make private", async () => { await bsSet("public", bsIs("public").bars ? { read: [], list: false, bars: bsIs("public").bars } : null, "Private again. The next request without a key is refused.") }),

  bsmost: () => {
    const m = bsIs("most") || {}, b = m.bytes == null ? null : Number(m.bytes), [unit, by] = b == null ? BS_UNITS[1] : bsUnit(b);
    ask("Storage limit", `<div class="place"><label>At most<input name="bytes" inputmode="decimal" value="${b == null ? "" : b / by}" placeholder="No limit" autocomplete="off"></label><label>Unit<select name="unit">${BS_UNITS.map(([u]) => `<option ${u === unit ? "selected" : ""}>${u}</option>`).join("")}</select></label></div><label>Files<input name="files" inputmode="numeric" value="${m.files ?? ""}" placeholder="No limit" autocomplete="off"></label>${BS.has ? `<p class="help">It has ${many(BS.has.files ?? 0, "file")} now and uses ${size(bkRoom(BS.has))}, older versions and incomplete uploads included.</p>` : ""}`, "Save", async f => {
      const files = bsCount(f, "files", "The number of files"), to = bsWith(m, { bytes: bsBytes(f), files: files === undefined ? undefined : BigInt(files) });
      await bsSet("most", Object.keys(to).length ? to : null, "Limit saved.");
    });
  },

  bstags: () => ask("Tags of this bucket", bsTagRows(bsIs("tags")?.length ? bsIs("tags") : [undefined], "Tags"), "Save", async f => { const all = bsTagsFrom(f); await bsSet("tags", all.length ? all : null, "Tags saved.") }),
  bstagrow: (_, b) => { b.parentNode.insertAdjacentHTML("beforebegin", bsTagRow()); $("input", b.parentNode.previousElementSibling).focus() },

  bsnewtell: () => ask("Add a webhook", bsTellForm({ events: ["stored", "deleted"] }), "Save", async f => { const r = await askTells("create", bsTellFrom(f)); await again(); bsSecret(r.secret) }),
  bsnewgoal: () => BS.goals.length ? ask("Send to a target", bsGoalForm({ events: ["s3:ObjectCreated:*", "s3:ObjectRemoved:*"] }), "Save", async f => { await askTells("create", { target: f.get("target"), ...bsGoalFrom(f) }); await again(); say("Rule saved.") })
    : ask("There is no target yet", "<p>A target is a queue, a database or a web address that several buckets can use. Add one first, on the page Event targets.</p>", "Go to Event targets", () => { location.hash = "targets" }),
  bsgoal: (i, tr) => {
    const t = BS.tells[i], g = t.goal;
    openSide(bsText(t.target), `${BS.writes ? `<div class="row">${btn("bseditgoal", "Change", "main", i)}${btn("bsnogoal", "Delete", "danger", i)}</div>` : ""}${g?.failing ? alert(`<b>Failing since ${g.failing.since ? g.failing.since.toLocaleString("en-GB") : "a while"}.</b> ${bsText(g.failing.why)}`) : ""}
${facts([["Events", bsTellWhen(t)], ["Prefix or suffix", bsTellNames(t)], ["Name for S3", `<code>${bsText(t.arn)}</code>`], g && ["Waiting", many(g.waiting || 0, "message")], g && ["Last delivered", g.told ? since(g.told) : "Not yet"]])}<p class="help">Its address, password and a test are under <a href="#targets">Event targets</a>.</p>`, tr);
  },
  bseditgoal: i => { const t = BS.tells[i]; ask("Change this rule", bsGoalForm(t), "Save", async f => { await askTells("update", { id: t.id, ...bsGoalFrom(f) }); await again(); say("Rule saved.") }) },
  bsnogoal: i => { const t = BS.tells[i]; ask("Delete this rule?", `<p>${bsText(t.target)} is no longer told of files in ${esc(F.bucket)}. The target itself stays.</p>`, "Delete rule", async () => { await askTells("delete", { id: t.id }); await again(); say("Rule deleted.") }, "danger") },
  bstell: (i, tr) => {
    const t = BS.tells[i];
    openSide("Webhook", `${BS.writes ? `<div class="row">${btn("bsedittell", "Change", "main", i)}${btn("bstesttell", "Send a test", "", i)}${btn("bsstoptell", t.on ? "Switch off" : "Switch on", "", i)}${btn("bsrenewtell", "New secret", "", i)}${btn("bsnotell", "Delete", "danger", i)}</div>` : ""}${t.failing ? alert(`<b>Failing since ${t.failing.since ? t.failing.since.toLocaleString("en-GB") : "a while"}.</b> ${bsText(t.failing.why)}`) : ""}
${facts([["Address", `<code>${bsText(t.url)}</code>`], ["State", bsTellState(t)], ["Events", bsTellWhen(t)], ["Prefix or suffix", bsTellNames(t)], ["Waiting", many(t.waiting || 0, "message")], ["Last delivered", t.told ? since(t.told) : "Not yet"]])}`, tr);
  },
  bsedittell: i => { const t = BS.tells[i]; ask("Change this webhook", bsTellForm(t), "Save", async f => { await askTells("update", { id: t.id, ...bsTellFrom(f) }); await again(); say("Webhook saved.") }) },
  bstesttell: async (i, b) => { b.disabled = true; try { const r = await askTells("test", { id: BS.tells[i].id }); say(r.told ? "The test message was taken." : `The test message was not taken. ${plain(r.why || "")}`) } finally { b.disabled = false } },
  bsstoptell: async i => { const t = BS.tells[i]; await askTells("update", { id: t.id, on: !t.on }); await again(); say(t.on ? "Webhook switched off." : "Webhook switched on.") },
  bsrenewtell: i => { const t = BS.tells[i]; ask("Make a new secret?", `<p>The secret that ${bsText(t.url)} has now ends at once. Your program needs the new one to check messages.</p>`, "Make a new secret", async () => { const r = await askTells("renew", { id: t.id }); await again(); bsSecret(r.secret) }) },
  bsnotell: i => { const t = BS.tells[i]; ask("Delete this webhook?", `<pre>${bsText(t.url)}</pre><p>It is not told of changes any more, and its secret ends.</p>`, "Delete webhook", async () => { await askTells("delete", { id: t.id }); await again(); say("Webhook deleted.") }, "danger") },

  bsgiveup: i => { const u = BS.ups[i]; ask("Abort this upload?", `<pre>${bsText(u.key)}</pre><p>The ${many(u.parts, "part")} that came are deleted. If a program is still sending, its upload fails and it has to start again. A file of this name that is there already stays.</p>`, "Abort upload", async () => { const r = await askBucket("giveup", { key: u.key, id: u.id }); await again(); say(r.was ? "Upload aborted." : "It had ended already.") }, "danger") },
  bsgiveupall: () => ask("Abort all uploads?", `<p>This aborts every upload in ${esc(F.bucket)} that had begun ${since(BS.now)}, also those on other pages. The parts that came are deleted. Programs that are still sending have to start again.</p>`, "Abort all", async () => {
    const until = BS.now, bucket = F.bucket;
    let n = 0, r;
    do n += (r = await askBucket("giveupall", { bucket, until })).n; while (r.more);
    BS.from = []; await again(); say(`${many(n, "upload")} aborted.`);
  }, "danger"),
};
const BUCKET_FORMS = {};
