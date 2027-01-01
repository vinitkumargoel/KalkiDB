"use strict";
// Temporary keys, on the tab "Keys" of the page Buckets: those that are about, how a person makes one, and how programs get theirs. The command
// temporaryS3Keys does it (src/doors/s3/temp). Only `tempKeys` is seen from outside.

const tempKeys = (() => {
const askTemp = (what, more = {}) => cmd("admin", { temporaryS3Keys: what, ...more });
const T = { keys: null, wrong: "" };
async function load() {
  if (!ME.auth) return;
  try { T.keys = (await look("admin", { temporaryS3Keys: "list" })).keys; T.wrong = "" } catch (e) { if (e.code === "gone" || e.code === 401) throw e; T.keys = null; T.wrong = explained(e) }
}

// ---- those that are about ----
const left = k => { const s = Math.max(0, (k.expires - Date.now()) / 1000); return s < 60 ? "Less than a minute" : span(s) };
const parent = k => k.key ? `${esc(plain(k.key))}<span class="help">Key</span>` : k.of.includes("@") ? `${esc(plain(k.of.slice(0, k.of.lastIndexOf("@"))))}<span class="help">User</span>` : `<span class="mono">${esc(k.of)}</span><span class="help">Key</span>`;
const rows = () => T.keys.map(k => `<tr><td class="bk-two"><b>${esc(plain(k.label))}</b><span class="mono help">${esc(k.id)}</span></td><td class="bk-two">${parent(k)}</td><td class="nowrap">${left(k)}</td><td class="n">${num(k.calls || 0)}</td><td class="bk-two">${k.last ? `${since(k.last)}<span class="help">from ${esc(k.from)}</span>` : '<span class="help">Not yet</span>'}</td><td class="n">${btn("tempend", "End", "small", k.id)}</td></tr>`);
const list = () => T.wrong ? alert(T.wrong) : T.keys.length ? table(["Name", "Made for", "Time left", ">Requests", "Last used", ""], rows(), "", "bk-tall") : '<p class="help tk-none">None now. This list has those that this server made or was shown since it started.</p>';
const part = () => !ME.auth || !T.keys && !T.wrong ? "" : card("Temporary keys", `<div id="tempkeys">${list()}</div>`, {
  cls: "tk", help: "They end by themselves, so a phone, a visitor or a build job never holds a lasting secret.",
  right: btn("temphow", "For programs") + btn("tempnew", sign("plus") + "Create temporary key"),
});

// ---- a new one ----
const LASTS = { 900: "15 minutes", 3600: "1 hour", 14400: "4 hours", 43200: "12 hours" };
/** What a key may do, each with the actions on files that S3 has for it. */
const MAY = {
  read: ["Read", "See the names of files, and get them.", ["GetObject"], true],
  get: ["Download only", "Get a file whose name is known. No lists.", ["GetObject"], false],
  put: ["Upload only", "Store files. It can't read, list or delete any.", ["PutObject", "AbortMultipartUpload", "ListMultipartUploadParts"], false],
  all: ["Read and write", "Read, store, replace and delete files.", ["GetObject", "PutObject", "DeleteObject", "AbortMultipartUpload", "ListMultipartUploadParts"], true],
};
/** The policy, as S3 has them. The stars and question marks of a folder's name are only letters here. */
function policyOf(may, bucket, folder) {
  const [, , acts, lists] = MAY[may], name = bucket || "*", under = folder.replace(/[*?$]/g, c => `\${${c}}`), all = [{ Effect: "Allow", Action: acts.map(a => "s3:" + a), Resource: `arn:aws:s3:::${name}/${under}*` }];
  // (many programs ask first where the bucket is)
  all.push({ Effect: "Allow", Action: ["s3:GetBucketLocation"], Resource: `arn:aws:s3:::${name}` });
  if (lists) all.push({ Effect: "Allow", Action: ["s3:ListBucket"], Resource: `arn:aws:s3:::${name}`, ...under && { Condition: { StringLike: { "s3:prefix": `${under}*` } } } });
  return JSON.stringify({ Version: "2012-10-17", Statement: all });
}
function form() {
  const kinds = Object.entries(MAY).filter(([k]) => F.writes || !/put|all/.test(k));
  const part = (title, body) => `<fieldset class="a-block"><legend>${title}</legend>${body}</fieldset>`;
  return `<div class="a-sheet"><label>Name<input name="label" maxlength="64" placeholder="Phone at the counter" autocomplete="off" required><span class="help">What or who it is for.</span></label>
${part("Where", `<label>Bucket<select name="bucket"><option value="">All buckets that you may use</option>${(F.buckets || []).map(b => `<option value="${esc(b.name)}">${esc(b.name)}</option>`).join("")}</select></label>
<label>Folder<input name="folder" autocomplete="off" spellcheck="false" placeholder="uploads/"><span class="help">Leave it empty for the whole bucket.</span></label>`)}
${part("Access", `<div class="choices">${kinds.map(([k, [t, help]], i) => choice("may", k, t, help, !i)).join("")}</div>`)}
<label>Ends after<select name="seconds">${Object.entries(LASTS).map(([s, t]) => `<option value="${s}">${t}</option>`).join("")}</select></label></div>`;
}
const env = r => [["AWS_ACCESS_KEY_ID", r.id], ["AWS_SECRET_ACCESS_KEY", r.secret], ["AWS_SESSION_TOKEN", r.token], ["AWS_REGION", "us-east-1"], ["AWS_ENDPOINT_URL_S3", s3Url()]].map(([k, v]) => `export ${k}=${v}`).join("\n");
/** The only time that the secret and the token can be seen. */
function show(r) {
  ask("Your temporary key", `${alert(`<b>Copy all three now.</b> They are never shown again. The key ends at ${r.expires.toLocaleTimeString("en-GB", { hour: "2-digit", minute: "2-digit" })}.`, "warn")}<section><h3>Key id</h3>${copy(r.id)}</section><section><h3>Secret</h3>${copy(r.secret)}</section>
<section><h3>Session token</h3><p class="help">A program needs this too, under the name aws_session_token.</p><div class="tk-long">${copy(r.token)}</div></section><div class="tk-long">${codeBox("All of it for a terminal", env(r))}</div>`, "I have all three", () => {}, "main", { shape: "sheet" });
  $(".end [data-act=cancel]", dlg).remove();
}

// ---- how programs get theirs ----
function how() {
  const url = s3Url();
  ask("Temporary keys for programs", `<section><h3>With a lasting key</h3><p class="help">Your server keeps the lasting key, and passes on what it gets here. The new key may do what the lasting one may, or less with <code>--policy</code>.</p>${codeBox("AWS command line", `aws sts assume-role --endpoint-url ${url} \\\n  --role-arn arn:aws:iam::000000000000:role/any \\\n  --role-session-name phone-7 --duration-seconds 900`)}</section>
<section><h3>With a sign-in</h3><p class="help">${ME.sso ? `A program that has an id token from ${esc(ME.sso)} needs no lasting key at all.` : "A program can show an id token from Google, Okta, Keycloak or another provider, once single sign-on is set up on this server."} The new key may do what the user of that name may.</p>${codeBox("AWS command line", `aws sts assume-role-with-web-identity --endpoint-url ${url} \\\n  --role-arn arn:aws:iam::000000000000:role/any \\\n  --role-session-name phone-7 --web-identity-token "$ID_TOKEN"`)}</section>
<p class="help">Amazon's libraries can do both by themselves. There are no roles here, so the ARN can be any.</p>`, "Done", () => {}, "main", { shape: "sheet" });
  $(".end [data-act=cancel]", dlg).remove();
}

// ---- what buttons do ----
Object.assign(ACT, {
  temphow: how,
  tempnew: () => ask("New temporary key", form(), "Create key", async f => {
    const bucket = f.get("bucket"), folder = f.get("folder").trim().replace(/^\/+/, "");
    if (folder && !bucket) throw Error("Choose the bucket that the folder is in.");
    const r = await askTemp("create", { label: f.get("label").trim(), seconds: Number(f.get("seconds")), policy: policyOf(f.get("may"), bucket, folder) });
    await again(); show(r);
  }, "main", { shape: "sheet", help: "It may never do more than your own user, and ends with it." }),
  tempend: id => { const k = T.keys.find(k => k.id === id); ask(`End ${esc(plain(k?.label || id))} now?`, "<p>Its next request is refused. This can't be undone, but whoever may can get a new one.</p>", "End key", async () => { await askTemp("end", { id }); await again(); say("Ended.") }, "danger") },
  tempendall: id => ask("End its temporary keys?", "<p>All that programs got with this key until now stop working. The key itself goes on, and can get new ones.</p>", "End them", async () => { await askTemp("end", { of: id }); await again(); say("Ended.") }, "danger"),
});
return { load, part, tick: n => n % 5 || !T.keys ? [] : [load()], show: () => { if (T.keys) put("tempkeys", list()) }, policyOf };
})();
