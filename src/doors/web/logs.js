"use strict";
// The log of the server.

const LEVELS = { I: '<span class="help">Info</span>', W: state("warn", "Warning"), E: state("bad", "Error") };
const logRows = () => `<div class="log">${table(["When", "Level", "Message"], D.log.filter(l => l.msg.toLowerCase().includes(S.log.toLowerCase())).slice(0, 300).map(l => `<tr><td class="nowrap">${since(new Date(l.t.$date))}</td><td>${LEVELS[l.s] || esc(l.s)}</td><td>${esc(l.msg)}</td></tr>`), "No line has that text.")}</div>`;

Object.assign(ACT, {
  logs: () => {
    const now = Date.now(), at = ms => { const d = new Date(ms); return new Date(ms - d.getTimezoneOffset() * 60000).toISOString().slice(0, 16) };
    ask("Download the log of a time frame", `<p>Errors, crashes and slow queries, in one file to send to whoever helps you.</p><div class="fields"><label>From<input type="datetime-local" name="from" value="${at(now - 3600000)}" required></label><label>To<input type="datetime-local" name="to" value="${at(now + 60000)}" required></label></div><p class="help">In this computer's time. The file has names of collections, fields, users and programs, and addresses of clients, but no values of documents or queries.</p>`, "Download", async f => {
      const from = new Date(f.get("from")), r = await fetch("/api/logs", { method: "POST", headers: { "Content-Type": "application/bson" }, body: encode({ from, to: new Date(f.get("to")) }) });
      if (!r.ok) throw Error(await r.text());
      const a = document.createElement("a");
      a.href = URL.createObjectURL(await r.blob()); a.download = `kalkidb-logs-${from.toISOString().slice(0, 19).replaceAll(":", "-")}Z.log`; a.click();
      setTimeout(() => URL.revokeObjectURL(a.href), 60000);
    });
  },
});
