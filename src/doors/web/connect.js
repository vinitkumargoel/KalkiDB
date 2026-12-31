"use strict";
// How a program connects.

// ---- how a program connects ----
function openConnect() {
  const u = uri("<password>"), part = (t, help, text) => `<section><h3>${t}</h3>${help ? `<p class="help">${help}</p>` : ""}${copy(text)}</section>`;
  ask("Connect", `${part("Address", ME.auth ? "For any MongoDB driver, and for Compass. Put the password of the user in place of &lt;password&gt;." : "For any MongoDB driver, and for Compass.", u)}
${part("Shell", "", ME.auth ? `mongosh "${uri()}"` : `mongosh "${u}"`)}
${part("Node.js", "", `import { MongoClient } from "mongodb";\n\nconst client = await MongoClient.connect("${u}");\nconst db = client.db("${S.db || "shop"}");`)}
${part("Python", "", `from pymongo import MongoClient\n\ndb = MongoClient("${u}")["${S.db || "shop"}"]`)}
<p class="help">Files have the protocol of S3: ${btn("s3use", "how programs use it", "link")}. Over HTTP it takes an ${btn("goto", "API key", "link", "api-keys")}.</p>`, "Done", () => {});
  $(".end [data-act=cancel]", dlg).remove();
}

Object.assign(ACT, { connect: openConnect });
