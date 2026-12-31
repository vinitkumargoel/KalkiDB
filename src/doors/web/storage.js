"use strict";
// The tab "Overview" of the page "Buckets": how file storage is doing. The command filesStatus tells what this server has and does, and
// src/doors/dashboard/storage.rs what goes beyond it: the other members, the backup, and how much more the disk takes.

/** `d`: what filesStatus says, `h`: how it is around that. `live` holds a point for each look; `bucket`, `key` and `bad` choose requests. */
const O = { d: null, h: null, wrong: "", live: [], before: null, bucket: "", key: "", bad: false };
const storeSum = (t, ...names) => names.reduce((n, k) => n + Number(t[k] || 0), 0);
async function pollStored() {
  const d = await look("admin", { filesStatus: 1 }), t = d.traffic, now = performance.now(), before = O.before;
  O.d = d; O.wrong = "";
  if (!t) return;
  const v = [storeSum(t, "reads", "lists"), storeSum(t, "writes", "deletes"), storeSum(t, "bytesOut"), storeSum(t, "bytesIn")], secs = before ? (now - before.now) / 1000 : 0;
  O.before = { now, v, since: +t.since };
  // (these are running totals, so a slow answer only makes the step longer; after a pause or a restart the chart shows a gap. `since` is worked out anew for each answer, and so differs by a millisecond at times)
  if (secs > 0.2 && secs < 15 && Math.abs(before.since - t.since) < 1000) O.live.push({ t: Date.now(), v: v.map((x, i) => Math.max(0, x - before.v[i]) / secs) });
  while (O.live.length > 150) O.live.shift();
}
const pollAround = async () => O.h = await own("storage", { do: "health" });
async function loadStorage() {
  try { await Promise.all([pollStored(), pollAround()]) } catch (e) { if (e.code === "gone" || e.code === 401) throw e; O.d = null; O.wrong = explained(e) }
}
/** For the pages Overview and Server, which show a line. Who may not see files doesn't hear of them. */
const loadStoredLine = async () => { const r = await may(Promise.all([pollStored(), pollAround()])); if (!r) O.d = O.h = null };
const storageTick = n => O.wrong ? n % 5 ? [] : [loadStorage()] : [pollStored(), ...n % 5 === 3 ? [pollAround()] : []];
function storageShow() {
  if (!O.d) return;
  if (!$("#storetiles")) return draw(); // it had not been there before
  put("storetiles", storeTiles()); put("storestate", storeState()); put("storehealth", storeHealth()); put("storebuckets", storeBuckets()); put("storetraffic", trafficLine());
  if (!$("#reqfilter")?.contains(document.activeElement)) put("reqfilter", requestFilter());
  putRequests();
  $$(".chart").forEach(chart);
}

// ---- is all well? ----
const DAY = 86400000;
/** How much more fits, as long as the server says so, and whether that is little. */
const storeLeft = () => O.h?.left == null ? null : Number(O.h.left);
const storeTight = () => storeLeft() < Math.min(Number(O.h.disk) / 20, 20e9);
const storeLimit = b => { const m = b.most || {}, of = [m.bytes && storeSum(b, "bytes", "partBytes") / Number(m.bytes), m.files && Number(b.files) / Number(m.files)].filter(x => x); return of.length ? 100 * Math.max(...of) : null };
const storeFull = () => (O.d?.buckets || []).filter(b => b.files != null && storeLimit(b) >= 90);
const hurtNames = () => { const all = O.d.hurt || []; return all.slice(0, 10).map((h, i) => btn("hurtfile", esc(plain(`${h.bucket}/${h.key}`)), "link", i)).join("<br>") + (all.length > 10 ? `<br>and ${num(all.length - 10)} more` : "") };
const inSet = () => (O.h?.members || []).length > 1;
/** What to look at, each as [heading, kind, what is so, what to do]. Kinds "bad" and "warn" ask for something. */
function storeChecks() {
  const { d, h } = O, all = [], left = storeLeft(), damaged = Number(d.damaged || 0), ups = d.uploads || {}, old = h?.oldest;
  if (left !== null) all.push(["Disk", left <= 0 ? "bad" : storeTight() ? "warn" : "ok", left <= 0 ? "No room, uploads are refused" : `Room for ${size(left)} more`,
    left <= 0 ? "Delete files or other things on this disk, or give it more room. Uploads then work again by themselves. Reading and deleting go on." : storeTight() ? "After that, uploads are refused. Delete what nobody needs, or give the disk more room." : ""]);
  all.push(["Content", damaged ? "bad" : "ok", damaged ? `${many(damaged, "damaged piece")} of files` : "No damage found", damaged
    ? `${inSet() ? "The server gets whole copies from other members. For files that stay in this list, no member has one: store" : "Store"} them again, or take them from a backup. Look at the disk too, as it may be failing.${d.hurt?.length ? `<br>${hurtNames()}` : ""}` : "The server reads old files in the background and compares their checksums."]);
  for (const m of inSet() ? h.members : []) {
    const n = Number(m.missing || 0), there = m.missing != null;
    all.push([`Member ${esc(m.name)}`, !there || n ? "warn" : m.looking ? "info" : "ok", !there ? "Can't be reached" : n ? `Lacks the content of ${many(n, "piece")}` : m.looking ? "Looks for what it lacks" : "Has all files",
      !there ? 'What it lacks is not known. The page <a href="#replication">Replication</a> says more.' : n ? "It fetches this from the others by itself, and reads it from them until then. If the number doesn't fall, look at its log and its disk." : ""]);
  }
  const b = h?.backup, behind = Number(b?.secondsBehind || 0);
  if (h) all.push(!b ? ["Backup", "info", "Off", "Start the server with --backupTo to save every file on another disk."]
    : b.state === "waiting" ? ["Backup", "info", b.message ? esc(b.message) : "Another member saves the files", ""]
    : ["Backup", b.state === "failing" || behind > 300 ? "bad" : "ok", b.state === "failing" || behind > 300 ? `Lacks files stored ${b.savedUpTo ? `since ${storeTime(b.savedUpTo)}` : "since the start"}` : b.savedUpTo ? "Has every file" : "Has begun", b.message ? esc(b.message) : b.state === "failing" ? "The page Server says why, to whoever may see it." : b.savedUpTo ? `Up to ${since(b.savedUpTo)}.` : ""]);
  const n = Number(ups.count || 0);
  all.push(["Unfinished uploads", n && old && Date.now() - old.at > DAY ? "info" : "ok", n ? `${num(n)}, with ${size(ups.bytes || 0)}` : "None", n ? `${old ? `The oldest is ${esc(plain(`${old.bucket}/${old.key}`))}, begun ${since(old.at)}. ` : ""}What isn't finished after 7 days goes by itself. The settings of a bucket can give uploads up sooner.` : ""]);
  for (const f of storeFull()) all.push([`Limit of ${esc(f.name)}`, storeLimit(f) >= 100 ? "bad" : "warn", storeLimit(f) >= 100 ? "Reached, uploads are refused" : `${num(storeLimit(f))}% used`, "Delete files in it, or raise the limit in the settings of the bucket."]);
  return all;
}
const storeIlls = () => O.d ? storeChecks().filter(c => c[1] === "bad" || c[1] === "warn").sort((a, b) => (b[1] === "bad") - (a[1] === "bad")) : [];
const storeState = () => { const n = storeIlls(); return n.length ? state(n[0][1], `${many(n.length, "thing")} to look at`) : state("ok", "All is well") };
const storeHealth = () => facts(storeChecks().map(([name, kind, what, help]) => [name, `${state(kind, what)}${help ? `<br><span class="help">${help}</span>` : ""}`]));

// ---- what there is ----
const storeTime = t => t.toLocaleString("en-GB", { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
const storedFiles = () => O.d.buckets.reduce((n, b) => n + Number(b.files || 0), 0), storedBytes = () => O.d.buckets.reduce((n, b) => n + Number(b.bytes || 0), 0);
const storeCounts = () => O.d.buckets.every(b => b.files != null);
function storeTiles() {
  const { d } = O, left = storeLeft(), dead = Number(d.deadBytes || 0), old = d.buckets.reduce((n, b) => n + Number(b.oldBytes || 0), 0), wait = "Counting";
  return [["Files", storeCounts() ? num(storedFiles()) : wait, `in ${many(d.buckets.length, "bucket")}`], ["Size", storeCounts() ? size(storedBytes()) : wait, old ? `and ${size(old)} of older versions` : `${size(d.volumeBytes || 0)} on the disk`],
    ["Room for files", left === null ? "–" : size(left), left === null ? "" : `on a disk of ${size(O.h.disk)}`], ["Held by deleted files", size(dead), dead ? "comes back by itself" : "nothing to free"]]
    .map(t => tile(...t)).join("");
}
function storeBuckets() {
  const all = [...O.d.buckets].sort((a, b) => Number(b.bytes || 0) - Number(a.bytes || 0)), sum = storedBytes() || 1, old = all.some(b => Number(b.oldFiles)), limits = all.some(b => b.most?.bytes || b.most?.files);
  const limit = b => { const m = b.most || {}, of = storeLimit(b), t = [m.bytes && size(m.bytes), m.files && many(m.files, "file")].filter(Boolean).join(", "); return !t ? '<span class="help">None</span>' : of >= 90 ? state(of >= 100 ? "bad" : "warn", t) : t };
  return table(["Bucket", ">Files", ">Size", "Share", ...old ? [">Older versions"] : [], ...limits ? ["Limit"] : []], all.map(b => { const share = 100 * Number(b.bytes || 0) / sum; return `<tr data-act="storebucket" data-arg="${esc(b.name)}" tabindex="0"><td class="cut" title="${esc(b.name)}"><b>${esc(b.name)}</b></td><td class="n">${b.files == null ? "Counting" : num(b.files)}</td><td class="n">${b.bytes == null ? "" : size(b.bytes)}</td><td><div class="share"><span>${num(share, 1)}%</span><span>${share ? bar(share) : ""}</span></div></td>${old ? `<td class="n">${Number(b.oldFiles) ? size(b.oldBytes || 0) : ""}</td>` : ""}${limits ? `<td class="nowrap">${limit(b)}</td>` : ""}</tr>` }), "There are no buckets yet. The button New bucket makes one, and programs can too.");
}

// ---- requests ----
const trafficLine = () => { const t = O.d.traffic; return t ? `${many(t.requests, "request")} since ${storeTime(t.since)}: ${num(t.refused)} refused, ${num(t.failed)} failed, ${num(t.running)} running now. ${size(t.bytesIn)} came in and ${size(t.bytesOut)} went out.` : "" };
const requests = () => (O.d.recent || []).filter(r => (!O.bucket || r.bucket === O.bucket) && (!O.key || r.id === O.key) && (!O.bad || r.status >= 400 || r.code));
const requestId = r => `${+r.at} ${r.id || ""} ${r.what} ${r.bucket || ""}/${r.file || ""}`;
const answerOf = r => { const t = `${r.status}${r.code ? ` ${esc(r.code)}` : ""}`; return r.status >= 500 || r.code === "ContentUnreadable" ? state("bad", t) : r.status >= 400 ? state("warn", t) : t };
const keyOf = r => r.key || r.id || "";
function requestFilter() {
  const seen = O.d.recent || [], buckets = [...new Set([...O.d.buckets.map(b => b.name), ...seen.map(r => r.bucket), O.bucket].filter(Boolean))].sort(), keys = new Map(seen.filter(r => r.id).map(r => [r.id, keyOf(r)]));
  if (O.key && !keys.has(O.key)) keys.set(O.key, O.key);
  const one = (v, t, now) => `<option value="${esc(v)}" ${v === now ? "selected" : ""}>${esc(plain(t))}</option>`;
  return `<label>Bucket<select data-change="reqbucket">${one("", "All", O.bucket)}${buckets.map(b => one(b, b, O.bucket)).join("")}</select></label><label>Key<select data-change="reqkey">${one("", "All", O.key)}${[...keys].map(([id, t]) => one(id, t, O.key)).join("")}</select></label><label class="check"><input type="checkbox" data-act="reqbad" ${O.bad ? "checked" : ""}>Only what did not work</label>`;
}
const requestTable = () => table(["When", "Key", "Address", "Request", "File", "Answer", ">Took", ">Bytes"], requests().map(r => { const at = plain([r.bucket, r.file].filter(Boolean).join("/")); return `<tr data-act="request" data-arg="${esc(requestId(r))}" tabindex="0"><td class="nowrap">${r.at.toLocaleTimeString("en-GB")}</td><td class="cut">${esc(plain(keyOf(r))) || '<span class="help">None</span>'}</td><td>${esc(r.from || "")}</td><td>${esc(r.what)}</td><td class="cut" title="${esc(at)}">${esc(at)}</td><td class="nowrap">${answerOf(r)}</td><td class="n">${num(r.millis)} ms</td><td class="n">${size(Number(r.bytesIn || 0) + Number(r.bytesOut || 0))}</td></tr>` }), O.bucket || O.key || O.bad ? "None of the last requests is like that." : "No program has asked for anything since the server started.");
/** The table anew, at the place that was scrolled to and with the row that had the focus. */
function putRequests() {
  const e = $("#requests"), row = e?.contains(document.activeElement) ? document.activeElement.dataset.arg : null, at = $(".log", e || document)?.scrollTop;
  if (!e) return;
  put("requests", `<div class="log">${requestTable()}</div>`);
  if (at) $(".log", e).scrollTop = at;
  if (row && !e.contains(document.activeElement)) $$("tr[data-arg]", e).find(r => r.dataset.arg === row)?.focus({ preventScroll: true });
}
/** Why a request is refused, and what helps, by the word in the answer. */
const REFUSALS = {
  AccessDenied: "The key may not do this here, comes from an address that it is not allowed to use, or has ended. The request may also have no signature, or its link has expired. Look at the key in the tab Keys: which buckets it may use, and whether it may only read.",
  InvalidAccessKeyId: "There is no key with this id. Compare the id in the program with those in the tab Keys.",
  SignatureDoesNotMatch: "The secret in the program is not the one of this key, or a proxy changes the request on its way, most often the header Host. If the secret is lost, make a new one in the tab Keys.",
  RequestTimeTooSkewed: "The clocks of the program's machine and the server are more than 15 minutes apart. Set the wrong one right.",
  NoSuchBucket: "There is no bucket of this name. Make it on the page Buckets, or correct the name in the program. If the name of the bucket is missing here, the program may put it into the host's name: have it use path style addresses.",
  NoSuchKey: "There is no file of this name. Capitals and slashes count.",
  NoSuchUpload: "This upload in parts has ended or was given up. The program has to begin it again.",
  QuotaExceeded: "The bucket has reached its limit. Delete files in it, or raise the limit in the settings of the bucket.",
  InsufficientStorage: "The server's disk is full. Delete files, or give the disk more room.",
  ServiceUnavailable: "This server can't take writes now. In a replica set only the primary takes uploads: send them there.",
  SlowDown: "There were too many requests at a time. Programs try again by themselves; have them send fewer at once if it goes on.",
  EntityTooLarge: "More than 5 GB in one request. Send the file in parts, as most programs do by themselves.",
  EntityTooSmall: "A part of an upload is smaller than 5 MB. Only the last one may be.",
  BadDigest: "What came is not what the program sent, by its checksum. Send it again; if it goes on, look at what is between the two.",
  IncompleteBody: "The connection ended before all of the file was here. A proxy with a limit for size or time does that.",
  RequestTimeout: "Nothing came for a minute, so the server gave up waiting.",
  NotImplemented: "KalkiDB doesn't have this part of S3. The documentation of file storage lists what is there.",
  PreconditionFailed: "The program asked for this only under a condition, as that there is no such file yet, and it did not hold.",
  AccessForbidden: "The bucket's rules for browsers (CORS) don't allow this page's address. Add it in the settings of the bucket.",
  ClientLeft: "The program ended the connection before it had the whole file. Browsers do that when someone goes to another page or skips in a film.",
  ContentUnreadable: "The content of this file could not be read. It may be damaged: Health, above, names such files.",
  BucketNotEmpty: "Only an empty bucket can be deleted.",
};
const refusal = r => REFUSALS[r.code] || (r.code ? "" : { 403: REFUSALS.AccessDenied, 404: "There is no such file or bucket.", 412: REFUSALS.PreconditionFailed, 503: REFUSALS.ServiceUnavailable, 507: REFUSALS.InsufficientStorage }[r.status]) || (r.status >= 500 ? "Something went wrong in the server. Its log, on the page Server, says more." : "");

// ---- the page ----
const CHARTS_OF_FILES = {
  requests: { title: "Requests per second", names: ["Reads", "Writes"], lines: [v => v[0], v => v[1]], fmt: v => per(v) + "/s", least: 3, data: () => O.live },
  bytes: { title: "Traffic", colors: [0, 2], bytes: true, lines: [v => v[2], v => v[3]], fmt: v => size(v) + "/s", least: 3e5, unit: "/s", data: () => O.live, names: ["Out", "In"] },
};
function storagePage() {
  if (!O.d) return O.wrong ? alert(O.wrong) : '<p class="help">Loading.</p>';
  const { h } = O, door = !ME.auth ? s3NoAuth() : s3Off();
  return (h?.primary === false ? alert(`<b>This server is not the primary,</b> so it takes no uploads. All numbers here are its own.`, "info") : "")
    + `<div class="tiles" id="storetiles">${storeTiles()}</div>
<div class="two"><section><div class="head"><h2>Health</h2><div id="storestate">${storeState()}</div></div><div id="storehealth">${storeHealth()}</div></section><section><h2>Buckets</h2><div id="storebuckets">${storeBuckets()}</div></section></div>`
    + (door ? `<section><h2>Requests of programs</h2>${door}</section>` : `<div class="two">${plot("requests")}${plot("bytes")}</div>
<section><h2>Requests of programs</h2><p class="help" id="storetraffic">${trafficLine()}</p><div class="reqs" id="reqfilter">${requestFilter()}</div><div id="requests"><div class="log">${requestTable()}</div></div><p class="help">The last 200, newest first. Select one to see more, and why it did not work.</p></section>`);
}
/** A line about files for the pages Overview and Server, and a warning if something is wrong. Nothing, if there are none. */
const storedLine = () => O.d?.buckets.length ? `${storeCounts() ? `${many(storedFiles(), "file")} in ${many(O.d.buckets.length, "bucket")}, ${size(storedBytes())}` : `${many(O.d.buckets.length, "bucket")}, still counting the files`}${storeLeft() === null ? "" : storeLeft() ? `. Room for ${size(storeLeft())} more` : ". No room for more"}` : "";
const storedShort = () => { const t = storedLine(); return t ? `<p class="help">Stored files: ${t}. ${btn("storage", "Show", "link")}</p>` : "" };
const storedAlert = () => { const [first, ...more] = O.d?.buckets.length ? storeIlls() : []; return first ? alert(`<b>File storage needs a look.</b> ${first[0]}: ${first[2][0].toLowerCase() + first[2].slice(1)}.${more.length ? ` And ${many(more.length, "more thing")} to look at.` : ""} ${btn("storage", "Show", "link")}`, first[1]) : "" };
const storedFact = () => { const ills = storeIlls(); return `${storedLine()}<br>${ills.length ? storeState() : state("ok", "All is well")} ${btn("storage", "Show", "link")}` };

const STORAGE_ACTS = {
  storage: () => toBuckets("overview"),
  storebucket: name => { openBucket(name); return toBucket() },
  hurtfile: i => { const { bucket, key } = O.d.hurt[i]; openBucket(bucket); openFolder(key.slice(0, key.lastIndexOf("/") + 1)); F.find = { text: key.slice(key.lastIndexOf("/") + 1), here: true }; return toBucket() },
  reqbucket: a => { O.bucket = a; putRequests() },
  reqkey: a => { O.key = a; putRequests() },
  reqbad: (_, b) => { O.bad = b.checked; putRequests() },
  request: (id, tr) => {
    const r = (O.d.recent || []).find(r => requestId(r) === id), why = r && (r.status >= 400 || r.code) && refusal(r);
    if (r) openSide(esc(r.what), `${why ? alert(why, r.status >= 500 || r.code === "ContentUnreadable" ? "bad" : r.code === "ClientLeft" ? "info" : "warn") : ""}${facts([["Answer", answerOf(r)], ["When", r.at.toLocaleString("en-GB")], ["Bucket", esc(plain(r.bucket || "")) || '<span class="help">None</span>'], r.file && ["File", esc(plain(r.file))], ["Key", r.id ? `${esc(plain(r.key || "Unnamed"))}<br><code>${esc(r.id)}</code>` : '<span class="help">None: the request was not signed, or its signature could not be read</span>'], ["Address", esc(r.from || "")], ["Took", `${num(r.millis)} ms`], ["Came in", size(r.bytesIn || 0)], ["Went out", size(r.bytesOut || 0)]])}`, tr);
  },
}, STORAGE_FORMS = {};
