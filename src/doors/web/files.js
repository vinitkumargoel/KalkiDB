"use strict";
// The page "Files": buckets, the files in them, and the keys for programs. The files of one bucket are drawn by browser.js, and what is done with them is in file.js and upload.js. All of it is
// loaded before app.js, which has the pieces that all pages are made of; nothing here runs before that has. src/doors/dashboard/stored.rs answers.

/** What the page shows. `from` holds after which name, or file, each page begins, up to the one shown; `ups` the uploads, also of folders
 *  that are not; `lost`: a bucket that the address names and that is not there; `find` what is looked for, null: the folder is shown as it is;
 *  `deep`: files in folders are listed too, without their folders; `gone`: deleted files are shown; `keeps` whether the bucket keeps versions. */
const F = { tab: "files", deep: false, all: "buckets", buckets: null, bucket: "", lost: "", folder: "", find: null, sort: "name", down: false, from: [], work: null, file: null, gone: false, keeps: "", list: null, wrong: "", picked: new Set(), writes: false, ups: [], keys: null, turn: 0 };
// (the address names the bucket and the folder, and is read before anything is loaded)
readPlace();
const WHO_GIVES = "A user with the role root or userAdminAnyDatabase can allow it: on the page Users, with the button Files beside your name, or in mongosh with the role read (see) or readWrite (see and change) on the database kalkidb_files.";
const askFiles = (what, more = {}) => own("files", { do: what, ...more }).catch(e => { throw e.code === 13 ? new Refused(`Your user may not ${/^(buckets|list|find|card|versions|deleted|there|zip)$/.test(what) ? "see" : "change"} files. ${WHO_GIVES}`, 0) : e });
const askS3Keys = (what, more = {}) => cmd("admin", { manageS3Keys: what, ...more });
const fileUrl = (key, more = "") => `/file?bucket=${encodeURIComponent(F.bucket)}&key=${encodeURIComponent(key)}${more}`;
const fileName = key => key.replace(/\/$/, "").split("/").pop() || key;
const s3Url = () => urlOf(ME.s3At, ME.s3Port || ME.port + 4000, "");

async function loadBuckets() {
  const r = await askFiles("buckets");
  F.buckets = r.buckets; F.writes = r.writes;
  const asked = F.bucket || F.lost, there = F.buckets.some(b => b.name === asked);
  if (there && !F.bucket) openBucket(asked);
  // (never another bucket than the address names: files could be stored or deleted in the wrong one)
  if (!there) { const here = where() === "files" && asked; openBucket(here ? "" : F.buckets[0]?.name || ""); F.lost = here || "" }
}
function openBucket(name) { Object.assign(F, { bucket: name, lost: "", sort: "name", down: false }); openFolder("") }
function openFolder(name) { Object.assign(F, { folder: name, find: null, deep: false, gone: false, from: [], list: null, wrong: "" }); F.picked.clear() }
/** The page shows files from many folders: some that are looked for, or all. */
const finding = () => F.gone || !!F.find || F.deep;
/** What the names of all that is listed begin with, and is not shown. */
const listBase = () => F.find && !F.find.here ? "" : F.folder;
/** A search as the server wants it. */
function wanted() {
  const w = F.find || {}, o = { bucket: F.bucket, prefix: listBase(), sort: F.sort, down: F.down }, mb = v => Math.round(parseFloat(v.replace(",", ".")) * 1e6);
  if (w.text) o.text = w.text;
  if (w.kind) o.kind = w.kind;
  if (w.least) o.least = mb(w.least);
  if (w.most) o.most = mb(w.most);
  if (w.since) o.since = new Date(w.since + "T00:00");
  if (w.until) { o.until = new Date(w.until + "T00:00"); o.until.setDate(o.until.getDate() + 1) }
  if (F.from.length) o.after = F.from.at(-1);
  return o;
}
/** The server gives a folder in the order of names. Any other is made here, of what is on the page. */
function inOrder(r) {
  const by = { name: f => f.key, size: f => Number(f.size), time: f => +f.at }[F.sort], turn = F.down ? -1 : 1;
  r.files.sort((a, b) => { const x = by(a), y = by(b); return x < y ? -turn : x > y ? turn : 0 });
  if (F.sort === "name" && F.down) r.folders.reverse();
}
async function loadFolder() {
  notePlace();
  const mine = ++F.turn; // a late answer to an earlier question changes nothing
  if (!F.bucket) return;
  try {
    const r = F.gone ? await askFiles("deleted", { bucket: F.bucket, prefix: F.folder, ...F.from.length && { after: F.from.at(-1) } }).then(r => ({ files: r.files, folders: [], next: r.after, early: r.early, versions: F.keeps })) : finding() ? await askFiles("find", wanted()).then(r => ({ files: r.files, folders: [], next: r.after, early: r.early, versions: r.versions })) : await askFiles("list", { bucket: F.bucket, prefix: F.folder, after: F.from.at(-1) || "" });
    if (mine !== F.turn) return;
    if (!finding() && (F.sort !== "name" || F.down)) inOrder(r);
    F.list = r; F.keeps = r.versions || ""; F.wrong = "";
    const there = new Set([...r.folders, ...r.files.map(f => f.key)]);
    F.picked.forEach(k => there.has(k) || F.picked.delete(k));
  } catch (e) { if (e.code === "gone" || e.code === 401) throw e; if (mine === F.turn) { F.list = null; F.wrong = e.message } }
}
async function loadS3Keys() {
  F.keys = null; F.noKeys = "";
  if (ME.auth) try { F.keys = (await askS3Keys("list")).keys } catch (e) { if (e.code === "gone" || e.code === 401) throw e; F.noKeys = explained(e) }
}
const loadFiles = async () => { await loadBuckets(); if (!F.lost) await { files: loadFolder, settings: loadBucketTab }[F.tab]() };

// ---- what it looks like ----
/** The page of one bucket has the first two, the page of all of them the others. */
const FILE_TABS = { files: "Files", settings: "Settings" }, BUCKETS_TABS = { buckets: "Buckets", overview: "Overview", keys: "Keys", use: "Connect" };
const tabsOf = (all, now) => `<div class="tabs" role="tablist">${Object.entries(all).map(([k, t]) => `<button type="button" role="tab" data-act="ftab" data-arg="${k}" aria-selected="${now === k}">${t}</button>`).join("")}</div>`;
function filesPage() {
  if (F.lost) return head(esc(plain(F.lost))) + `<div class="empty">${sign("buckets")}<h2>There is no such bucket</h2><p class="help">It was deleted, or your user may not see it.</p><a class="btn main" href="#buckets">See all buckets</a></div>`;
  if (!F.bucket) return head("Buckets", "Files, stored beside the database. Programs use them with S3's protocol.") + noBuckets();
  return head(esc(F.bucket), "", F.tab === "files" ? filesRight() : "") + tabsOf(FILE_TABS, F.tab) + { files: bucketPage, settings: bucketTab }[F.tab]();
}
const noBuckets = () => `<div class="empty">${sign("buckets")}<h2>There are no buckets yet</h2><p class="help">A bucket holds files, as a folder on a disk does. ${F.writes ? "Make the first one here, or let a program do it." : "Your user may not make one."}</p>${F.writes ? btn("newbucket", "New bucket", "main") : ""}</div>`;
/** To one of the two pages, or drawn anew if it is the one that is there. */
const turnTo = page => where() === page ? again() : void (location.hash = page);
const toBucket = (tab = "files") => { F.tab = tab; return turnTo("files") }, toBuckets = tab => { F.all = tab; return turnTo("buckets") };

// ---- keys ----
const S3_MAY = { read: "Read", write: "Read and write", manage: "Read, write, and manage buckets" };
const s3Place = a => a.bucket == null ? "All buckets" : a.bucket;
const s3KeyOpen = k => !k.stopped && !k.renew && !(k.expires && k.expires <= Date.now());
const s3KeyState = k => k.renew ? state("warn", "Needs a new secret") : k.stopped ? state("warn", "Stopped") : !s3KeyOpen(k) ? state("warn", "Expired") : ME.s3Port ? state("ok", "Active") : '<span class="help">Can\'t connect</span>';
const s3Off = () => ME.s3Port ? "" : alert("<b>No program can connect yet.</b> Restart the server with one more option. Programs on this machine then connect to the port that it names. This page works without it.", "warn") + copy(`--s3 ${ME.port + 4000}`);
const s3NoAuth = () => alert("<b>This server doesn't ask for a sign-in,</b> so it can't take keys, and programs can't store files. Start it with --auth and --s3.", "warn") + copy(`kalkidb --auth --s3 ${ME.port + 4000} …`);
function s3KeysPage() {
  if (!ME.auth) return s3NoAuth();
  if (!F.keys) return alert(F.noKeys);
  return s3Off() + `<p class="help">A program signs its requests with a key. It may do only what you allow here.</p>` + table(["Key", "Id", "Permissions", "Buckets", ">Requests", "Last used", "Expires", "State"], F.keys.map((k, i) => `<tr data-act="s3key" data-arg="${i}" tabindex="0"><td><b>${esc(plain(k.label || "Unnamed"))}</b></td><td class="mono">${esc(k.id)}</td><td>${[...new Set(k.access.map(a => S3_MAY[a.level]))].join("; ")}</td><td class="cut" title="${esc(k.access.map(s3Place).join("\n"))}">${esc(k.access.length > 2 ? many(k.access.length, "entry") : k.access.map(s3Place).join("; "))}</td><td class="n">${num(k.calls || 0)}</td><td>${k.last ? since(k.last) : "Not since the start"}</td><td>${k.expires ? day(k.expires) : "Never"}</td><td>${s3KeyState(k)}</td></tr>`), "There are no keys yet.");
}
const s3Row = (a = {}) => {
  const now = "bucket" in a ? a.bucket ?? "*" : "", names = F.buckets.map(b => b.name), known = now && now !== "*" && !names.includes(now) ? [now, ...names] : names;
  return `<div class="place keyplace"><label>Bucket<select name="place"><option value="">Choose</option><option value="*" ${now === "*" ? "selected" : ""}>All buckets, also later ones</option>${known.map(b => `<option value="${esc(b)}" ${b === now ? "selected" : ""}>${esc(b)}</option>`).join("")}</select></label><label>Access<select name="level">${Object.entries(S3_MAY).map(([k, t]) => `<option value="${k}" ${a.level === k ? "selected" : ""}>${t}</option>`).join("")}</select></label>${btn("dropplace", "Remove", "small")}</div>`;
};
const s3Form = k => `<label>Name<input name="label" value="${esc(k.label || "")}" maxlength="80" placeholder="Website of the shop" autocomplete="off" required></label>
<div class="places"><h3>Permissions</h3>${(k.access || [{}]).map(s3Row).join("")}<div>${btn("adds3place", "Add another", "small")}</div></div>
<label>Or a bucket that isn't there yet<input name="newbucket" autocomplete="off" spellcheck="false" placeholder="photos"><span class="help">The key may do in it what is chosen in the first line above.</span></label>
<label>Expires on<input type="date" name="expires" value="${k.expires ? k.expires.toISOString().slice(0, 10) : ""}"><span class="help">Leave it empty for a key that never expires.</span></label>
<label>Only from these addresses<input name="from" value="${esc((k.from || []).join(", "))}" placeholder="10.1.2.0/24, 192.168.1.7" autocomplete="off"><span class="help">Leave it empty for any address.</span></label>`;
function s3From(f) {
  const levels = f.getAll("level"), access = f.getAll("place").map((p, i) => ({ bucket: p === "*" ? null : p, level: levels[i] })).filter(a => a.bucket !== "");
  if (f.get("newbucket").trim()) access.push({ bucket: f.get("newbucket").trim(), level: levels[0] || "read" });
  if (!access.length) throw Error("Choose a bucket.");
  const o = { label: f.get("label").trim(), access, from: words(f.get("from")) };
  if (f.get("expires")) { o.expires = new Date(f.get("expires") + "T23:59:59Z"); if (o.expires <= Date.now()) throw Error("The key has to end on a later day.") }
  return o;
}
/** The only time that the secret can be seen. */
function showS3Key(title, id, secret) {
  ask(title, `${alert("<b>Copy the secret now.</b> It is never shown again.", "warn")}<section><h3>Key id</h3>${copy(id)}</section><section><h3>Secret</h3>${copy(secret)}</section>
<section><h3>For the aws command</h3><p class="help">Run this in a terminal:</p>${copy(awsSetup(id, secret))}</section>`, "I have the secret", () => {});
  $(".end [data-act=cancel]", dlg).remove();
}

// ---- how programs use it ----
const awsSetup = (id, secret) => [["aws_access_key_id", id], ["aws_secret_access_key", secret], ["region", "us-east-1"], ["endpoint_url", s3Url()]].map(([k, v]) => `aws configure set ${k} ${v} --profile kalkidb`).join("\n");
function usePage() {
  if (!ME.auth) return s3NoAuth();
  const url = s3Url(), bucket = F.bucket || "photos", part = (t, help, text) => `<section><h2>${t}</h2><p class="help">${help}</p>${copy(text)}</section>`;
  return s3Off() + facts([["Address", `<code>${esc(url)}</code>`], ["Region", "us-east-1, or any other: it makes no difference"], ["Bucket names", "In the path, which most programs call path style"], ["Id and secret", `From a key: ${btn("ftab", "make one", "link", "keys")}`]])
    + part("aws command", "Once for each machine, with version 2.13 or later:", awsSetup("KEY_ID", "SECRET")) + part("Then", "Store a file, list the bucket, and make a link that holds for an hour:", `aws s3 cp photo.jpg s3://${bucket}/ --profile kalkidb\naws s3 ls s3://${bucket}/ --profile kalkidb\naws s3 presign s3://${bucket}/photo.jpg --profile kalkidb`)
    + part("Python", "With boto3:", `import boto3\nfrom botocore.config import Config\n\ns3 = boto3.client("s3", endpoint_url="${url}", region_name="us-east-1",\n    aws_access_key_id="KEY_ID", aws_secret_access_key="SECRET",\n    config=Config(s3={"addressing_style": "path"}))\ns3.upload_file("photo.jpg", "${bucket}", "photo.jpg", ExtraArgs={"ContentType": "image/jpeg"})`)
    + part("JavaScript", "With @aws-sdk/client-s3, on a server. Never put the secret into a web page:", `import { S3Client, PutObjectCommand } from "@aws-sdk/client-s3";\nimport { readFile } from "node:fs/promises";\n\nconst s3 = new S3Client({\n  endpoint: "${url}", region: "us-east-1", forcePathStyle: true,\n  credentials: { accessKeyId: "KEY_ID", secretAccessKey: "SECRET" },\n});\nawait s3.send(new PutObjectCommand({ Bucket: "${bucket}", Key: "photo.jpg", Body: await readFile("photo.jpg"), ContentType: "image/jpeg" }));`);
}

// ---- what buttons do ----
const FILE_ACTS = {
  ...UPLOAD_ACTS, ...ONE_FILE_ACTS, ...BROWSE_ACTS,
  ftab: async a => { if (a in FILE_TABS) await toBucket(a); else await toBuckets(a); $("[role=tab][aria-selected=true]")?.focus({ preventScroll: true }) },
  newbucket: () => ask("New bucket", `<label>Name<input name="bucket" autocomplete="off" spellcheck="false" placeholder="photos" required></label><p class="help">3 to 63 small letters, digits, dots and dashes. It can't be renamed later.</p>`, "Create bucket", async f => { const bucket = f.get("bucket").trim(); await askFiles("make", { bucket }); openBucket(bucket); await toBucket(); say("Bucket created.") }),
  dropbucket: () => sure(`Delete bucket ${esc(F.bucket)}?`, "Only an empty bucket can be deleted. Keys that name it stay as they are.", F.bucket, "Delete bucket", async () => { await askFiles("drop", { bucket: F.bucket }); await toBuckets("buckets"); say("Bucket deleted.") }),
  news3key: () => ask("New key", s3Form({}), "Create key", async f => { const r = await askS3Keys("create", s3From(f)); await again(); showS3Key("The new key", r.id, r.secret) }),
  adds3place: (_, b) => b.parentNode.insertAdjacentHTML("beforebegin", s3Row()),
  s3key: (i, tr) => {
    const k = F.keys[i];
    openSide(esc(plain(k.label || "Unnamed")), `<div class="row">${btn("edits3key", "Change", "main", i)}${btn("stops3key", k.stopped ? "Start again" : "Stop", "", i)}${btn("renews3key", "New secret", "", i)}${btn("dels3key", "Delete", "danger", i)}</div>${k.renew ? alert("This key came back from a backup without its secret. Give it a new one before it can be used.", "warn") : ""}
<section><h3>Key id</h3>${copy(k.id)}</section>${facts([["State", s3KeyState(k)], ...k.access.map((a, n) => [n ? "" : "Permissions", `${esc(s3Place(a))}<br><span class="help">${S3_MAY[a.level]}</span>`]), k.from?.length && ["Addresses", esc(k.from.join(", "))], ["Requests", `${num(k.calls || 0)} since the server started`], ["Expires", k.expires ? day(k.expires) : "Never"], ["Created", `${day(k.created)} by ${esc(k.owner)}`]])}`, tr);
  },
  edits3key: i => { const k = F.keys[i]; ask(`Change ${esc(plain(k.label || k.id))}`, s3Form(k), "Save", async f => { await askS3Keys("update", { id: k.id, expires: null, ...s3From(f) }); await again(); say("Saved. It holds from the next request.") }) },
  stops3key: async i => { const k = F.keys[i]; await askS3Keys("update", { id: k.id, stopped: !k.stopped }); await again(); say(k.stopped ? "The key works again." : "Stopped. The next request is refused.") },
  renews3key: i => { const k = F.keys[i]; ask("Make a new secret?", `<p>The secret that ${esc(plain(k.label || k.id))} has now stops working at once, and so do links signed with it. The id and what it may do stay as they are.</p>`, "Make a new secret", async () => { const r = await askS3Keys("renew", { id: k.id }); await again(); showS3Key("The new secret", r.id || k.id, r.secret) }) },
  dels3key: i => { const k = F.keys[i], name = k.label || k.id; sure(`Delete key ${esc(plain(name))}?`, "Programs that use it are refused at once, and links signed with it end.", name, "Delete key", async () => { await askS3Keys("delete", { id: k.id }); await again(); say("Key deleted.") }) },
};
const FILE_FORMS = { ...BROWSE_FORMS };
