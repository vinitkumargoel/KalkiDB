"use strict";
// The tab "Functions" of the page Buckets: programs of the user that change files as they are read, which S3 calls Object Lambda. The
// command manageFileFunctions has them (src/doors/files/functions.rs). Its names begin with fn.

/** `all`: null until they are known. `wrong`: why they can't be. */
const FN = { all: null, wrong: "" };
const fnAsk = (what, more = {}) => cmd("admin", { manageFileFunctions: what, ...more });
async function fnLoad() {
  FN.all = null; FN.wrong = "";
  if (ME.auth) try { FN.all = (await fnAsk("list")).functions } catch (e) { if (e.code === "gone" || e.code === 401) throw e; FN.wrong = e.code === 13 ? "Your user may not see functions. Someone with the role root or clusterAdmin can." : e.message }
}
/** Those that a link can go through. Nobody has to see them to share a file. */
const fnOn = async () => { try { return (await fnAsk("list")).functions.filter(f => f.on) } catch { return [] } };
const fnRight = () => ME.auth && FN.all?.length ? btn("fnnew", sign("plus") + "Add function", "main") : "";
/** What a function does, as the way that a file takes through it. */
const fnWay = (name, help) => stWay([{ look: "file", name: "Stored file", help: "Stays as it is" }, { look: "console", name, help }, { look: "users", name: "Reader", help: "Gets the changed file" }], "long");
function fnPage() {
  if (!ME.auth) return s3NoAuth();
  if (!FN.all) return alert(esc(FN.wrong));
  if (!FN.all.length) return s3Off() + `<section class="st-none">${blank("console", "No functions yet", "A function is a web service of yours that changes a file as it is read: it hides names, makes a picture smaller, or turns CSV into JSON.", btn("fnnew", sign("plus") + "Add function", "main"), [["Write a small web service", "It gets a link to the file, and answers with what the reader is to have."], ["Add its address here", "You get a secret, with which it knows this server."], ["Share files through it", "\"Share\" in the panel of a file makes such links. The stored file stays as it is."]])}</section>`;
  const on = FN.all.filter(f => f.on).length;
  return s3Off() + card("How files go through a function", fnWay("Your function", "Changes it on the way"), { foot: "Whoever may read a file with a key can still read it as it is." })
    + table(["Function", "State", "Address", ""], FN.all.map(f => `<tr data-act="fnshow" data-arg="${esc(f.name)}"><td>${stName("console", bkOpener(esc(f.name)), "Webhook", f.on ? "ok" : "")}</td><td class="nowrap">${f.on ? state("ok", "On") : '<span class="help">Off</span>'}</td><td class="mono cut" title="${esc(plain(f.url))}">${esc(plain(f.url))}</td><td class="n">${menuBtn(fnMenu(f), { name: `More for ${esc(f.name)}` })}</td></tr>`), "", "st-table") + `<p class="help">${on === FN.all.length ? "All are on." : `${num(on)} of ${num(FN.all.length)} are on.`} A program names the function when it reads a file.</p>`;
}
const fnMenu = f => [{ text: "Test", act: "fntest", arg: f.name, sign: "connections" }, { text: "Change", act: "fnedit", arg: f.name, sign: "edit" }, { text: f.on ? "Switch off" : "Switch on", act: "fnturn", arg: f.name, sign: f.on ? "pause" : "play" }, { text: "New secret", act: "fnrenew", arg: f.name, sign: "api-keys" }, "-", { text: "Delete", act: "fndelete", arg: f.name, sign: "trash", danger: true }];
const fnOf = name => FN.all.find(f => f.name === name);
const FN_PROGRAM = `from flask import Flask, make_response, request
import requests

app = Flask(__name__)

@app.post("/")
def change():
    c = request.json["getObjectContext"]
    text = requests.get(c["inputS3Url"]).text
    answer = make_response(text.upper())
    answer.headers["x-amz-request-route"] = c["outputRoute"]
    answer.headers["x-amz-request-token"] = c["outputToken"]
    return answer`;
const fnReads = f => `from minio import Minio

files = Minio("${s3Url().replace(/^https?:\/\//, "")}", "KEY", "SECRET", secure=${s3Url().startsWith("https")})
print(files.get_presigned_url("GET", "photos", "cat.jpg",
    extra_query_params={"lambdaArn": "${f.arn}"}))`;
function fnShow(f, tr) {
  openSide(esc(f.name), `<div class="row">${btn("fntest", "Test", "main", f.name)}${btn("fnedit", "Change", "", f.name)}${btn("fnturn", f.on ? "Switch off" : "Switch on", "", f.name)}</div>
${fnWay(esc(f.name), esc(plain(f.url.replace(/^https?:\/\//, ""))))}
${facts([["State", f.on ? state("ok", "On") : "Off"], ["Address", `<span class="mono">${esc(plain(f.url))}</span>`], ["Reads files at", f.server ? `<span class="mono">${esc(plain(f.server))}</span>` : "The address from which this server asks it"]])}
<section><h3>Its name for programs</h3>${copy(f.arn)}</section>
<section class="fn-code"><h3>A link through it</h3><p class="help">In Python, with MinIO's kit. "Share" in the panel of a file makes such links too.</p>${copy(fnReads(f))}</section>
<section class="fn-code"><h3>What a function looks like</h3><p class="help">It gets a link to the file, and answers with what the reader is to have.</p>${copy(FN_PROGRAM)}</section>
${stEnd("Delete this function", "Links through it end. No file is changed.", btn("fndelete", "Delete", "danger", f.name))}`, tr);
}
function fnForm(f) {
  return `${f ? "" : '<label>Name<input name="name" maxlength="64" pattern="[A-Za-z0-9_\\-]+" placeholder="hide-names" autocomplete="off" spellcheck="false" required><span class="help">Letters, digits, - and _.</span></label>'}
<label>Address<input name="url" type="url" value="${esc(f?.url || "")}" placeholder="https://example.com/hide-names" autocomplete="off" spellcheck="false" required><span class="help">One in a private network has to be allowed first, with the option --fileEventsTo.</span></label>
<label>How it reaches this server<input name="server" type="url" value="${esc(f?.server || "")}" placeholder="${esc(s3Url())}" autocomplete="off" spellcheck="false"><span class="help">Leave it empty if nothing stands between the two, such as a proxy.</span></label>`;
}
/** The only time that the secret can be seen. */
function fnSecret(name, secret) {
  ask(`The secret of ${esc(name)}`, `${alert("<b>Copy the secret now.</b> It is never shown again.", "warn")}<p>Your program can check with it that a request comes from this server: the header <code>x-kalkidb-signature</code> has <code>t=seconds,v1=</code> and the HMAC-SHA256 of <code>seconds.body</code>.</p>${copy(secret)}`, "I have the secret", () => {});
  $(".end [data-act=cancel]", dlg).remove();
}
Object.assign(ACT, {
  fnshow: (name, tr) => fnShow(fnOf(name), tr),
  fnnew: () => ask("Add function", fnForm(), "Add function", async f => { const name = f.get("name").trim(), r = await fnAsk("create", { name, url: f.get("url").trim(), ...f.get("server").trim() && { server: f.get("server").trim() } }); await again(); fnSecret(name, r.secret) }),
  fnedit: name => ask(`Change ${esc(name)}`, fnForm(fnOf(name)), "Save", async f => { await fnAsk("update", { name, url: f.get("url").trim(), server: f.get("server").trim() }); closeSide(); await again(); say("Saved.") }),
  fnturn: async name => { const on = !fnOf(name).on; await fnAsk("update", { name, on }); closeSide(); await again(); say(on ? "The function is on." : "Off. Requests that name it are refused.") },
  fntest: async name => { const r = await fnAsk("test", { name }); say(r.reached ? "It can be reached." : `Not reached. ${r.why}`) },
  fnrenew: name => ask("Make a new secret?", `<p>From now on requests to ${esc(name)} are signed with the new one.</p>`, "Make a new secret", async () => { const r = await fnAsk("renew", { name }); fnSecret(name, r.secret) }),
  fndelete: name => ask(`Delete ${esc(name)}?`, "<p>Requests that name it are refused, and links through it end. No file is changed.</p>", "Delete function", async () => { await fnAsk("delete", { name }); closeSide(); await again(); say("Function deleted.") }, "danger"),
});
