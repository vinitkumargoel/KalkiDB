"use strict";
// How a program connects: what the button "Connect" opens, and the tab "Connect" of the page Buckets. Steps with the address and names of this
// server filled in, for each language, and a line that turns green once the program is there.

const { openConnect, usePage } = (() => {
/** `kind` and `lang` are what is chosen. `pwd` stays in this page and goes when it closes. `from`: what was connected when it opened. */
const C = { kind: "db", lang: {}, host: "", db: "", coll: "", bucket: "", pwd: "", env: "", back: "", open: null, from: null, came: null, timer: 0 };
const WAYS = { db: ["Your application", "MongoDB's drivers", "link"], shell: ["Shell and tools", "mongosh, backups", "terminal"], http: ["HTTP API", "Workers, serverless", "globe"], files: ["Files", "S3 protocol", "buckets"], sftp: ["Files over SFTP", "sftp, FileZilla", "files"], agents: ["AI agents", "MCP server", "agents"], metrics: ["Monitoring", "Prometheus, health", "metrics"] };
for (const [k, x] of Object.entries({ terminal: '<rect x="3" y="4" width="18" height="16" rx="2.5"/><path d="M7 9l3 3-3 3M12.5 15H17"/>', globe: '<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3c2.6 2.7 3.8 5.7 3.8 9s-1.2 6.3-3.8 9c-2.6-2.7-3.8-5.7-3.8-9S9.4 5.7 12 3z"/>' })) SIGNS[k] ??= x;
/** How each door is: its port if it is open, the option that opens it, and where it listens. */
const doorOf = k => ({ http: { port: ME.httpPort, at: ME.httpAt, option: "--http", usual: 3000 }, files: { port: ME.s3Port, at: ME.s3At, option: "--s3", usual: 4000 }, sftp: { port: ME.sftpPort, at: ME.sftpAt, option: "--sftp", usual: 6000 }, metrics: { port: ME.metricsPort, at: ME.metricsAt, option: "--metrics", usual: 5000 }, agents: { port: ME.agentsPort, at: ME.agentsAt, option: "--mcp", usual: 2000 } })[k] || { port: ME.port, at: C.open, option: "--bind_ip" };
/** The ways in groups, as they stand at the left. */
const WAY_GROUPS = { Database: ["db", "shell", "http"], "Stored files": ["files", "sftp"], "Agents and monitoring": ["agents", "metrics"] };
/** What one gets with each. */
const PROMISE = { db: "Any MongoDB driver works, with no change to your code.", shell: "Type commands, browse with Compass, or move data in and out.", http: "For places where no driver runs, such as Workers and edge functions.", files: "Any program that speaks S3 can store files here.", sftp: "Any program for SFTP can open your buckets as folders.", agents: "An agent sees only what you give it, and can ask before it changes something.", metrics: "Numbers for Prometheus, and an address that says whether the server works." };
const HOLE = "<password>", secret = () => C.pwd ? encodeURIComponent(C.pwd).replace(/[!'()*]/g, c => "%" + c.charCodeAt(0).toString(16).toUpperCase()) : HOLE;
/** The address with the host and the database that are chosen. */
function reachUri(password, db = C.db) {
  const u = uri(password), at = u.indexOf("@") + 1 || "mongodb://".length, end = u.indexOf("/", at);
  return `${u.slice(0, at).replaceAll("'", "%27")}${C.host.includes(":") && C.host[0] !== "[" ? `[${C.host}]` : C.host || location.hostname}:${ME.port}/${db ? encodeURIComponent(db).replaceAll("'", "%27") : ""}${u.slice(end + 1).replaceAll("'", "%27")}`;
}
const js = s => JSON.stringify(s), php = s => js(s).replaceAll("$", "\\$"), sh = s => `'${s.replaceAll("'", "'\\''")}'`;
const code = (text, lang = "sh", name = "") => ({ text, lang, name });

// ---- what each language needs: [name, what installs its driver, the name of the file, its text] ----
const DRIVERS = {
  node: ["Node.js", "npm install mongodb", "index.mjs", (u, d, c) => `import { MongoClient } from "mongodb";\n\nconst client = await MongoClient.connect(${u("process.env.KALKIDB_URI")});\nconst ${v(c)} = client.db(${js(d)}).collection(${js(c)});\n\nconsole.log(await ${v(c)}.findOne());\nawait client.close();`, "js", "node index.mjs"],
  mongoose: ["Mongoose", "npm install mongoose", "index.mjs", (u, d, c) => `import mongoose from "mongoose";\n\nawait mongoose.connect(${u("process.env.KALKIDB_URI")}, { dbName: ${js(d)} });\nconst Item = mongoose.model("Item", new mongoose.Schema({}, { strict: false }), ${js(c)});\n\nconsole.log(await Item.findOne().lean());\nawait mongoose.disconnect();`, "js", "node index.mjs"],
  python: ["Python", "pip install pymongo", "main.py", (u, d, c) => `${C.env ? "import os\n" : ""}from pymongo import MongoClient\n\nclient = MongoClient(${u('os.environ["KALKIDB_URI"]')})\n${v(c)} = client[${js(d)}][${js(c)}]\n\nprint(${v(c)}.find_one())`, "py", "python main.py"],
  go: ["Go", "go get go.mongodb.org/mongo-driver/v2/mongo", "main.go", (u, d, c) => `package main\n\nimport (\n\t"context"\n\t"fmt"\n\t"log"\n${C.env ? '\t"os"\n' : ""}\n\t"go.mongodb.org/mongo-driver/v2/bson"\n\t"go.mongodb.org/mongo-driver/v2/mongo"\n\t"go.mongodb.org/mongo-driver/v2/mongo/options"\n)\n\nfunc main() {\n\tctx := context.Background()\n\tclient, err := mongo.Connect(options.Client().ApplyURI(${u('os.Getenv("KALKIDB_URI")')}))\n\tif err != nil {\n\t\tlog.Fatal(err)\n\t}\n\tdefer client.Disconnect(ctx)\n\n\tvar doc bson.M\n\terr = client.Database(${js(d)}).Collection(${js(c)}).FindOne(ctx, bson.D{}).Decode(&doc)\n\tfmt.Println(doc, err)\n}`, "go", "go run main.go"],
  java: ["Java", `<dependency>\n  <groupId>org.mongodb</groupId>\n  <artifactId>mongodb-driver-sync</artifactId>\n  <version>5.17.0</version>\n</dependency>`, "Main.java", (u, d, c) => `import com.mongodb.client.*;\nimport org.bson.Document;\n\npublic class Main {\n  public static void main(String[] args) {\n    try (MongoClient client = MongoClients.create(${u('System.getenv("KALKIDB_URI")')})) {\n      MongoCollection<Document> ${v(c)} = client.getDatabase(${js(d)}).getCollection(${js(c)});\n      System.out.println(${v(c)}.find().first());\n    }\n  }\n}`, "java", "", "Add this to the dependencies in pom.xml:", "xml"],
  rust: ["Rust", "cargo add mongodb\ncargo add tokio --features full", "src/main.rs", (u, d, c) => `use mongodb::{bson::{doc, Document}, Client};\n\n#[tokio::main]\nasync fn main() -> mongodb::error::Result<()> {\n    let client = Client::with_uri_str(${u('std::env::var("KALKIDB_URI").expect("KALKIDB_URI is not set")')}).await?;\n    let ${v(c)} = client.database(${js(d)}).collection::<Document>(${js(c)});\n\n    println!("{:?}", ${v(c)}.find_one(doc! {}).await?);\n    Ok(())\n}`, "rust", "cargo run"],
  php: ["PHP", "pecl install mongodb\ncomposer require mongodb/mongodb", "index.php", (u, d, c) => `<?php\nrequire "vendor/autoload.php";\n\n$client = new MongoDB\\Client(${u('getenv("KALKIDB_URI")')});\n$${v(c)} = $client->getDatabase(${php(d)})->getCollection(${php(c)});\n\nvar_dump($${v(c)}->findOne());`, "php", "php index.php"],
  csharp: ["C#", "dotnet add package MongoDB.Driver", "Program.cs", (u, d, c) => `using MongoDB.Bson;\nusing MongoDB.Driver;\n\nvar client = new MongoClient(${u('Environment.GetEnvironmentVariable("KALKIDB_URI")')});\nvar ${v(c)} = client.GetDatabase(${js(d)}).GetCollection<BsonDocument>(${js(c)});\n\nConsole.WriteLine(await ${v(c)}.Find(new BsonDocument()).FirstOrDefaultAsync());`, "cs", "dotnet run"],
};
/** A collection's name as that of a variable. */
const v = c => { const n = c.replace(/[^A-Za-z0-9]+(.)?/g, (_, x) => x ? x.toUpperCase() : ""); return /^[A-Za-z]/.test(n) && !/^(client|doc|main|os|err|ctx|new|class|var|let|const|import|from|for|if|in|is|type|use|fn|return|function|public|static|void|default|delete|package|switch|case|int|string|true|false|null|await|async|mod|impl|match|move|ref|self|enum|struct|trait|where|while|loop|with|as|and|or|not|try|else|def|event|events|object|base|this|super|args|log|fmt|mongo|options|context|bson|console)$/i.test(n) ? n : "items" };
const LANGS = {
  db: () => Object.fromEntries(Object.entries(DRIVERS).map(([k, d]) => [k, d[0]])),
  shell: () => ({ mongosh: "mongosh", kalkidb: "kalkidb shell", compass: "Compass", backup: "Backup", imports: "Import" }),
  http: () => ({ curl: "curl", js: "JavaScript", python: "Python", go: "Go", php: "PHP" }),
  files: () => ({ aws: "AWS CLI", js: "JavaScript", python: "Python" }),
  sftp: () => ({ sftp: "sftp", apps: "FileZilla and others", rclone: "rclone" }),
  metrics: () => ({ prometheus: "Prometheus", health: "Health check" }),
  agents: () => ({ claude: "Claude Code", codex: "Codex", cursor: "Cursor and others" }),
};
/** The steps: title, a line of help, code, and what else stands there. */
const STEPS = {
  db(lang) {
const [, install, file, text, kind, run, where = "", as = "sh"] = DRIVERS[lang], whole = reachUri(secret()), u = env => C.env ? env : lang === "php" ? php(whole) : js(whole);
    const set = { "": () => code(whole, "uri", "Connection string"), sh: () => code(`export KALKIDB_URI=${sh(whole)}`, "sh", "macOS and Linux"), ps: () => code(`$env:KALKIDB_URI = '${whole}'`, "text", "Windows PowerShell") }[C.env] || (() => code(whole, "uri", "Connection string"));
    return [
      ["Copy the connection string", !ME.auth ? "" : C.pwd ? `Special characters in the password are escaped for you.${C.env ? "" : " Don't commit code that has it: a shell variable is safer."}` : "Type your password into the fields, or replace the marked part.", set(), `<div class="seg" role="group" aria-label="Where the connection string goes">${[["", "In the code"], ["sh", "Shell"], ["ps", "PowerShell"]].map(([k, t]) => `<button type="button" data-act="connenv" data-arg="${k}" aria-pressed="${C.env === k}">${t}</button>`).join("")}</div>`],
      ["Get the driver", where, code(install, as, where ? "pom.xml" : "Terminal")],
      ["Read a document", "", code(text(u, C.db, C.coll), kind, file)],
      ...run ? [["Run it", "", code(run, "sh", "Terminal")]] : [],
    ];
  },
  shell(lang) {
    const u = sh(reachUri()), whole = sh(reachUri(undefined, "")), asks = ME.auth ? "It asks for the password, so that it isn't kept among the commands you typed." : "";
    return {
      mongosh: [["Open a shell", asks, code(`mongosh ${u}`, "sh", "Terminal")], ["Look around", "", code(`show collections\ndb.getCollection(${js(C.coll)}).find().limit(5)`, "js", "mongosh")]],
      kalkidb: [["Open a shell", `It is part of the server's program, so there is nothing to install.${asks ? " " + asks : ""}`, code(`kalkidb shell ${u}`, "sh", "Terminal")], ["Look around", "", code(`show collections\ndb.getCollection(${js(C.coll)}).find().limit(5)`, "js", "kalkidb shell")]],
      compass: [["Add a connection", "In MongoDB Compass, press the plus sign beside Connections and paste this.", code(reachUri(secret(), ""), "uri", "Connection string")]],
      backup: [["Back up", `With MongoDB's database tools. All databases go into one file.${asks ? " " + asks : ""}`, code(`mongodump --uri=${whole} --gzip --archive=backup.gz`, "sh", "Terminal")], ["Restore", "Documents that are there already stay as they are.", code(`mongorestore --uri=${whole} --gzip --archive=backup.gz`, "sh", "Terminal")]],
      imports: [["Import a file", `With MongoDB's database tools.${asks ? " " + asks : ""}`, code(`mongoimport --uri=${u} --collection=${sh(C.coll)} --file=data.json --jsonArray`, "sh", "JSON"), ""], ["Or a CSV file", "The first line has the names of the fields.", code(`mongoimport --uri=${u} --collection=${sh(C.coll)} --type=csv --headerline --file=data.csv`, "sh", "CSV")]],
    }[lang];
  },
  http(lang) {
    const base = urlOf(ME.httpAt, ME.httpPort || ME.port + 3000, ""), url = base + "/v1/command", doc = { find: C.coll, limit: 5, $db: C.db };
    return [keyStep("api-keys", "newkey", "It is shown once. Keep it where your program keeps its secrets, never in a web page."), ["Set the key", "", code(`export KALKIDB_KEY='KEY'`, "sh", "Terminal")], ...{
      curl: [["Read some documents", "", code(`curl ${url} \\\n  -H "Authorization: Bearer $KALKIDB_KEY" \\\n  -H "Content-Type: application/json" \\\n  -d ${sh(js(doc))}`, "sh", "Terminal")]],
      js: [["Get the package", "It isn't on npm yet. In the directory packages/http of KalkiDB's repository, npm install and npm pack make the file.", code("npm install ./kalkidb-http-*.tgz", "sh", "Terminal")], ["Read some documents", "Works in Cloudflare Workers, Deno, Bun and Node.js.", code(`import { connect } from "@kalkidb/http";\n\nconst db = connect(${js(base)}, process.env.KALKIDB_KEY).db(${js(C.db)});\n\nconsole.log(await db.collection(${js(C.coll)}).find().limit(5).toArray());`, "js", "index.mjs")]],
      python: [["Read some documents", "", code(`import os, requests\n\nr = requests.post(${js(url)}, timeout=60,\n    headers={"Authorization": "Bearer " + os.environ["KALKIDB_KEY"]},\n    json=${js(doc).replaceAll('":', '": ').replaceAll(',"', ', "')})\nprint(r.json()["cursor"]["firstBatch"])`, "py", "main.py")]],
      go: [["Read some documents", "", code(`package main\n\nimport (\n\t"bytes"\n\t"encoding/json"\n\t"io"\n\t"log"\n\t"net/http"\n\t"os"\n)\n\nfunc main() {\n\tbody, _ := json.Marshal(map[string]any{"find": ${js(C.coll)}, "limit": 5, "$db": ${js(C.db)}})\n\treq, _ := http.NewRequest("POST", ${js(url)}, bytes.NewReader(body))\n\treq.Header.Set("Authorization", "Bearer "+os.Getenv("KALKIDB_KEY"))\n\treq.Header.Set("Content-Type", "application/json")\n\tres, err := http.DefaultClient.Do(req)\n\tif err != nil {\n\t\tlog.Fatal(err)\n\t}\n\tio.Copy(os.Stdout, res.Body)\n}`, "go", "main.go")]],
      php: [["Read some documents", "", code(`<?php\n$c = curl_init(${php(url)});\ncurl_setopt_array($c, [\n  CURLOPT_RETURNTRANSFER => true,\n  CURLOPT_HTTPHEADER => ["Content-Type: application/json", "Authorization: Bearer " . getenv("KALKIDB_KEY")],\n  CURLOPT_POSTFIELDS => json_encode(["find" => ${php(C.coll)}, "limit" => 5, "\\$db" => ${php(C.db)}]),\n]);\nvar_dump(json_decode(curl_exec($c), true)["cursor"]["firstBatch"]);`, "php", "index.php")]],
    }[lang]];
  },
  files(lang) {
    const url = s3Url(), b = C.bucket;
    return [keyStep("buckets", "news3key", "It has an id and a secret. The secret is shown once."), ...{
      aws: [["Set up the command", "Once for each machine, with version 2.13 or later.", code(awsSetup("KEY_ID", "SECRET"), "sh", "Terminal")], ["Store, list and share", "The last line makes a link that holds for an hour.", code(`aws s3 cp photo.jpg s3://${b}/ --profile kalkidb\naws s3 ls s3://${b}/ --profile kalkidb\naws s3 presign s3://${b}/photo.jpg --profile kalkidb`, "sh", "Terminal")]],
      js: [["Get the package", "", code("npm install @aws-sdk/client-s3", "sh", "Terminal")], ["Store a file", "On a server. Never put the secret into a web page.", code(`import { S3Client, PutObjectCommand } from "@aws-sdk/client-s3";\nimport { readFile } from "node:fs/promises";\n\nconst s3 = new S3Client({\n  endpoint: ${js(url)}, region: "us-east-1", forcePathStyle: true,\n  credentials: { accessKeyId: "KEY_ID", secretAccessKey: "SECRET" },\n});\nawait s3.send(new PutObjectCommand({\n  Bucket: ${js(b)}, Key: "photo.jpg",\n  Body: await readFile("photo.jpg"), ContentType: "image/jpeg",\n}));`, "js", "index.mjs")]],
      python: [["Get the package", "", code("pip install boto3", "sh", "Terminal")], ["Store a file", "", code(`import boto3\nfrom botocore.config import Config\n\ns3 = boto3.client("s3", endpoint_url=${js(url)}, region_name="us-east-1",\n    aws_access_key_id="KEY_ID", aws_secret_access_key="SECRET",\n    config=Config(s3={"addressing_style": "path"}))\ns3.upload_file("photo.jpg", ${js(b)}, "photo.jpg", ExtraArgs={"ContentType": "image/jpeg"})`, "py", "main.py")]],
    }[lang], ["What other programs ask for", "", null, facts([["Endpoint", `<code>${esc(url)}</code>`], ["Region", "<code>us-east-1</code>, or any other"], ["Bucket names", "In the path, also called path style"]])]];
  },
  sftp(lang) {
    const host = new URL(urlOf(ME.sftpAt, 1, "")).hostname.replace(/^\[|\]$/g, ""), port = ME.sftpPort || ME.port + 6000, b = C.bucket;
    return [keyStep("buckets", "news3key", "The same keys as for S3. The id is the user name, and the secret is the password."), ...{
      sftp: [["Connect", "It asks for the secret. The first time it shows the server's own key, which is in the server's log too.", code(`sftp -P ${port} KEY_ID@${host}`, "sh", "Terminal")], ["Store and list files", "Buckets are the folders on top.", code(`cd ${sh(b)}\nput photo.jpg\nls -l\nget photo.jpg copy.jpg`, "text", "sftp")]],
      apps: [["Add a connection", "In FileZilla, WinSCP, Cyberduck or another program for files.", null, facts([["Protocol", "SFTP"], ["Host", `<code>${esc(host)}</code>`], ["Port", `<code>${port}</code>`], ["User name", "<code>KEY_ID</code>"], ["Password", "<code>SECRET</code>"], ["Folder", `<code>/${esc(b)}</code>`]])]],
      rclone: [["Set up the command", "Once for each machine.", code(`rclone config create kalkidb sftp host=${host} port=${port} user=KEY_ID pass=SECRET`, "sh", "Terminal")], ["Copy a folder", "Only what is new or different is sent.", code(`rclone sync photos ${sh(`kalkidb:/${b}/photos`)}`, "sh", "Terminal")]],
    }[lang]];
  },
  metrics(lang) {
    const url = urlOf(ME.metricsAt, ME.metricsPort || ME.port + 5000, ""), { protocol, host } = new URL(url);
    if (lang === "health") return [["Ask for it", "It needs no sign-in, and answers 200 while the server can be used, else 503.", code(`curl -i ${url}/health`, "sh", "Terminal")], ["Restart only what hangs", "Use this address where a wrong answer restarts the server.", code(`${url}/health/live`, "uri", "Address")]];
    return [...ME.auth ? [["Make a user for it", "It may see the numbers and none of your data.", code('db.getSiblingDB("admin").createUser({ user: "prometheus", pwd: passwordPrompt(), roles: ["clusterMonitor"] })', "js", "mongosh")]] : [],
      ["Tell Prometheus", ME.auth ? "Put the password into the file that is named there." : "", code(`scrape_configs:\n  - job_name: kalkidb\n${protocol === "https:" ? "    scheme: https\n" : ""}${ME.auth ? "    basic_auth:\n      username: prometheus\n      password_file: /etc/prometheus/kalkidb-password\n" : ""}    static_configs:\n      - targets: ["${host}"]`, "yaml", "prometheus.yml")]];
  },
  agents(lang) {
    const url = agentsUrl(), auth = "Authorization: Bearer KEY";
    return [keyStep("agents", "newagent", "You choose the collections, the fields it doesn't get, and which changes wait for your yes."), ...{
      claude: [["Add the server", "", code(`claude mcp add --transport http kalkidb ${url} \\\n  --header "${auth}"`, "sh", "Terminal")]],
      codex: [["Add the server", "", code(`[mcp_servers.kalkidb]\nurl = "${url}"\nhttp_headers = { "Authorization" = "Bearer KEY" }`, "toml", "~/.codex/config.toml")]],
      cursor: [["Add the server", "Other programs have a file like it for their MCP servers.", code(JSON.stringify({ mcpServers: { kalkidb: { url, headers: { Authorization: "Bearer KEY" } } } }, null, 2), "js", ".cursor/mcp.json")]],
    }[lang], ["Ask it something", "", code(`Which collections are in the database ${C.db}, and what is in them?`, "text", "Prompt")]];
  },
};
const keyStep = (page, make, help) => ["Make a key", help, null, ME.auth ? `<div class="row">${btn("connkey", `${sign("plus")}${make === "newagent" ? "New agent" : "New key"}`, "small", `${page} ${make}`)}${C.from?.length ? `<span class="help">${many(C.from.length, make === "newagent" ? "agent" : "key")} so far</span>` : ""}</div>` : `<p class="help">The button for it is here once you have signed in.</p>`];

// ---- code in colours, with what is still to be filled in marked ----
const CODE_WORDS = { js: "import|from|const|let|await|async|new|return|export", py: "import|from|print|for|in|def|return", go: "package|import|func|var|if|nil|defer|map|any|string|return", java: "import|public|class|static|void|new|try|String", rust: "use|async|fn|let|await|pub|mut", php: "require|new|true|false", cs: "using|var|new|await", sh: "export|npm|pip|go|cargo|composer|pecl|dotnet|curl|node|python|php|aws|claude|mongosh|kalkidb|mongodump|mongorestore|mongoimport|sftp|rclone" };
const HOLES = /&#60;password&#62;|\b(KEY_ID|SECRET|KEY)\b/g;
function tint({ text, lang }) {
  const holes = s => esc(s).replace(HOLES, m => `<mark>${m}</mark>`);
  if (lang === "uri" || lang === "text") return holes(text);
  if (lang === "xml") return esc(text).replace(/&#60;(\/?)([\w-]+)&#62;/g, '&#60;$1<i class="w">$2</i>&#62;');
  // (in a shell only the first word of a line is one of its own; all else in it is a name)
  const words = new RegExp(lang === "sh" ? `^(?:${CODE_WORDS.sh})(?= )` : `\\b(?:${CODE_WORDS[lang] || "true|false"})\\b(?!["':])`, "gm");
  const word = s => { let o = "", at = 0; for (const m of s.matchAll(words)) { o += holes(s.slice(at, m.index)) + `<i class="w">${m[0]}</i>`; at = m.index + m[0].length } return o + holes(s.slice(at)) };
  let o = "", at = 0;
  for (const m of text.matchAll(/"(?:[^"\\\n]|\\.)*"|'(?:[^'\\]|\\.)*'/g)) { o += word(text.slice(at, m.index)) + `<i class="q">${holes(m[0])}</i>`; at = m.index + m[0].length }
  return o + word(text.slice(at));
}
const block = c => `<figure class="code${/^(uri|text)$/.test(c.lang) || c.text.startsWith("export KALKIDB_URI") ? " folds" : c.lang === "sh" ? " cmdline" : ""}"><figcaption><span>${esc(c.name)}</span><button type="button" class="small" data-act="conncopy" data-arg="${esc(c.text)}" aria-label="Copy: ${esc(c.name)}">${sign("copy")}<span>Copy</span></button></figcaption><pre tabindex="0"><code>${tint(c)}</code></pre></figure>`;

// ---- what it looks like ----
const choice = (name, label, all, now) => `<label>${label}<select name="${name}" data-conn>${(all.includes(now) || !now ? all : [now, ...all]).map(x => `<option value="${esc(x)}" ${x === now ? "selected" : ""}>${esc(plain(x))}</option>`).join("")}</select></label>`;
function connFields() {
  const dbs = D.dbs.filter(d => !HIDDEN.has(d)), colls = (D.colls[C.db] || []).map(c => c.name), k = C.kind;
  const db = choice("db", "Database", dbs.length ? dbs : [C.db], C.db), coll = choice("coll", "Collection", colls.length ? colls : [C.coll], C.coll);
  const host = `<label>Host<input name="host" data-conn value="${esc(C.host)}" autocomplete="off" autocapitalize="off" spellcheck="false"></label>`;
  const pwd = ME.auth ? `<label>Password of ${esc(plain(ME.user))}<input name="pwd" type="password" data-conn value="${esc(C.pwd)}" autocomplete="off" placeholder="Optional"></label>` : "";
  const bucket = choice("bucket", "Bucket", F.buckets?.length ? F.buckets.map(b => b.name) : [C.bucket], C.bucket);
  const all = { db: host + db + coll + pwd, shell: host + db + coll, http: db + coll, files: bucket, sftp: bucket }[k];
  return all ? `<div class="connfields">${all}</div>` : "";
}
/** Whether what is chosen has to be turned on first. */
const isOff = () => !["db", "shell"].includes(C.kind) && (needsAuth() || !doorOf(C.kind).port);
/** Whether there is no sign-in yet, which every way needs that is turned on, but for the numbers. */
const needsAuth = () => !ME.auth && C.kind !== "metrics";
/** What stands in the way of programs elsewhere, if anything does. */
function connState() {
  const d = doorOf(C.kind);
  if (isOff() || !d.at || !d.at.split(",").every(a => /^(127\.|::1$|localhost$|\/)/.test(a.trim()))) return "";
  const how = C.kind === "db" || C.kind === "shell" ? `${ME.auth ? "" : "--auth "}--bind_ip 0.0.0.0` : `${d.option} 0.0.0.0:${d.port}`;
  return `<p class="near">${icon("info")}<span>Only programs on the server's own machine can connect. For others, start it with <code>${how}</code></span></p>`;
}
const turnOn = () => { const d = doorOf(C.kind); return ["Turn it on", `Add this to the command that starts the server, and restart it.${!needsAuth() ? "" : " From then on it asks for a sign-in, and this page has you create the first user."}`, code(`${needsAuth() ? "--auth " : ""}${d.option} ${ME.port + d.usual}`, "text", "Server option")] };
const connSteps = () => `<ol class="connsteps">${[...isOff() ? [turnOn()] : [], ...STEPS[C.kind](langNow())].map(([t, help, c, more]) => `<li><div class="steph"><div><h3>${t}</h3>${help ? `<p class="help">${help}</p>` : ""}</div>${c ? more || "" : ""}</div>${c ? block(c) : more || ""}</li>`).join("")}</ol>`;
const langNow = () => { const all = LANGS[C.kind](); return C.lang[C.kind] in all ? C.lang[C.kind] : Object.keys(all)[0] };
const connWatch = () => isOff() || C.kind === "shell" && langNow() !== "mongosh" && langNow() !== "kalkidb" && langNow() !== "compass" || !C.from ? "" : C.came ? `<span class="c-dot on">${icon("ok")}</span><span><b>${C.came}</b></span>` : `<span class="c-dot"></span><span><b>Waiting for ${{ db: "your program", shell: "the shell", http: "the first request", files: "the first request", sftp: "the first sign-in", agents: "the first call" }[C.kind]}</b> <span class="help">This changes by itself once it is there.</span></span>`;
/** What is filled in, in one line, for a phone, where the fields are folded away. */
const connSum = () => ({ db: `${C.db}.${C.coll} on ${C.host}`, shell: `${C.db}.${C.coll} on ${C.host}`, http: `${C.db}.${C.coll}`, files: C.bucket, sftp: C.bucket })[C.kind] || "";
const connBody = () => `<div class="langs" role="tablist" aria-label="Language or program">${Object.entries(LANGS[C.kind]()).map(([k, t]) => `<button type="button" role="tab" aria-controls="steps-${C.kind}" data-act="connlang" data-arg="${k}" aria-selected="${k === langNow()}" tabindex="${k === langNow() ? 0 : -1}">${t}</button>`).join("")}</div>
<div class="connmain${connFields() ? "" : " bare"}"><div class="connaside">${connFields() ? `<details class="connset" ${innerWidth > 760 ? "open" : ""}><summary><span><b>Filled in for you</b><span class="connsum cut">${esc(plain(connSum()))}</span></span><i>Change</i></summary><div class="connform">${connFields()}</div></details>` : ""}<div class="conndoor">${connState()}</div></div>
<div class="connlist" role="tabpanel" id="steps-${C.kind}" aria-label="Steps">${connSteps()}</div></div>`;
/** Does something for one of the ways, whichever is chosen in the dialog. The tab of the page Buckets always shows files. */
const as = (kind, f) => { const was = C.kind; C.kind = kind; try { return f() } finally { C.kind = was } };
/** Draws again what is open: all of it, or only what depends on the fields, so that nobody loses the one they type in. */
function drawConn(whole) {
  for (const e of $$("[data-connbody]")) {
    as(e.dataset.connbody || C.kind, () => { if (whole) e.innerHTML = connBody(); else { $(".connlist", e).innerHTML = connSteps(); const sum = $(".connsum", e); if (sum) sum.textContent = plain(connSum()) } });
    const w = $(".connwatch", e.closest(".conn")), t = connWatch();
    if (w && w.last !== t) { w.innerHTML = w.last = t; w.hidden = !t }
  }
  $$("[data-act=connway]").forEach(b => b.setAttribute("aria-current", b.dataset.arg === C.kind));
  const top = $("#connway"); if (top && whole) top.innerHTML = `<h3>${WAYS[C.kind][0]}</h3><p class="help">${PROMISE[C.kind]}</p>`;
}
/** Names to begin with: those of the page one comes from, else the first there are. */
function connNames(more = {}) {
  const dbs = D.dbs.filter(d => !HIDDEN.has(d));
  C.host = C.host || location.hostname.replace(/^\[|\]$/g, "");
  C.db = more.db || (HIDDEN.has(S.db) ? "" : S.db) || dbs[0] || "shop";
  const colls = (D.colls[C.db] || []).map(c => c.name);
  C.coll = more.coll || (C.db === S.db && colls.includes(S.coll) ? S.coll : colls[0]) || "orders";
  C.bucket = more.bucket || F.bucket || F.buckets?.[0]?.name || "photos";
}
async function openConnect(kind, more = {}) {
  if (kind?.includes(":")) more = { bucket: kind.slice(kind.indexOf(":") + 1) }, kind = kind.split(":")[0];
  if (dlg.open) dlg.close();
  try { Object.assign(C, JSON.parse(localStorage.getItem("connect")) || {}) } catch { }
  if (!(kind in WAYS)) kind = C.kind in WAYS ? C.kind : "db";
  Object.assign(C, { kind, pwd: "", host: "", lang: C.lang || {} });
  connNames(more);
  const port = k => { const p = doorOf(k).port; return k === "db" || k === "shell" ? "" : p && (ME.auth || k === "metrics") ? "" : '<span class="c-off badge">Off</span>' };
  const way = k => { const [t, sub, s] = WAYS[k]; return `<button type="button" data-act="connway" data-arg="${k}">${sign(s)}<span><b>${t}</b><span class="help">${sub}</span></span>${port(k)}</button>` };
  dlg.innerHTML = `<div class="conn"><div class="connrail"><div class="connt"><h2 id="connt" tabindex="-1">Connect</h2><p class="help cut" title="${esc(address())}">${esc(address())}</p></div>
<nav aria-label="Ways to connect">${Object.entries(WAY_GROUPS).map(([g, all]) => `<div><h3>${g}</h3>${all.map(way).join("")}</div>`).join("")}</nav>
<p class="connver help">${[`Version ${esc(ME.version || "")}`, ME.set && `Replica set ${esc(ME.set)}`, ME.tls ? "Encrypted" : "Not encrypted"].filter(Boolean).map(t => `<span>${t}</span>`).join("")}</p></div>
<header><div id="connway"></div><label class="waypick"><span class="hidden">Way to connect</span><select data-change="connway">${Object.entries(WAY_GROUPS).map(([g, all]) => `<optgroup label="${g}">${all.map(k => `<option value="${k}" ${k === kind ? "selected" : ""}>${WAYS[k][0]}${port(k) ? " (off)" : ""}</option>`).join("")}</optgroup>`).join("")}</select></label><button type="button" class="only ghost" data-act="cancel" aria-label="Close">${sign("close")}</button></header>
<div class="connbody" data-connbody=""></div><footer class="connwatch" role="status" hidden></footer></div>`;
  dlg.className = "connect"; dlg.setAttribute("aria-labelledby", "connt"); dlg.showModal();
  C.open = null; C.from = C.came = null;
  drawConn(true); [$("[data-act=connway][aria-current=true]", dlg), $("#connt")].find(e => e?.checkVisibility())?.focus();
  await Promise.all([formNames().catch(() => {}), F.buckets ? null : may(askFiles("buckets").catch(() => null)).then(r => { if (r) { F.buckets = r.buckets; F.writes = r.writes } }),
    may(look("admin", { getCmdLineOpts: 1 })).then(r => C.open = r?.parsed?.net?.bindIp || null)]);
  if (dlg.className !== "connect") return;
  connNames({ db: more.db, coll: more.coll, bucket: more.bucket });
  drawConn(true); watchConn(true);
}

// ---- is it there? ----
/** What is connected, or what each key has done so far. */
const ARRIVED = {
  db: async () => {
    const [, r] = await Promise.all([pollConns(), may(look("admin", { serverStatus: 1 }))]);
    // (a program that ends at once, as the examples here do, is seldom there when one looks, but the server has counted it)
    return [...D.conns.map(({ _id: c, n }) => ({ id: [c.app, c.driver, c.version, c.user, c.from].join("\n"), n, t: `${esc(plain(c.app || String(c.driver || "").split("|")[0] || "A program"))} is connected${c.from ? ` from ${esc(c.from)}` : ""}${c.user ? ` as ${esc(plain(c.user))}` : ""}` })), { id: "any", n: Number(r?.connections?.totalCreated || 0), t: "A new connection arrived, and has ended since" }];
  },
  http: async () => (await askKeys("list")).keys.map(k => ({ id: String(k.id), n: Number(k.calls || 0), t: `The first request came with the key ${esc(plain(k.label))}` })),
  files: async () => (await look("admin", { manageS3Keys: "list" })).keys.map(k => ({ id: k.id, n: Number(k.calls || 0), t: `The first request came with the key ${esc(plain(k.label || k.id))}` })),
  // (nobody counts who reads the numbers)
  metrics: async () => null,
  agents: async () => { const [r, log] = await Promise.all([askAgents("list"), askAgents("log")]), n = new Map(log.last.map(l => [l._id, l.calls])); return r.agents.map(a => ({ id: a.id, n: Number(n.get(a.id) || 0), t: `${esc(plain(a.label))} made its first call` })) },
};
ARRIVED.shell = ARRIVED.db;
ARRIVED.sftp = ARRIVED.files;
async function watchConn(first) {
  clearTimeout(C.timer);
  const kind = C.kind, here = () => C.kind === kind && $(".conn .connwatch");
  if (first) C.from = C.came = null;
  if (!here() || C.came) return;
  if (!document.hidden && (ME.auth || kind === "db" || kind === "shell")) {
    const all = await ARRIVED[kind]().catch(() => null);
    if (!here()) return;
    if (!all && first) return drawConn();   // this user may not see it
    if (all && first) { C.from = all; drawConn() }
    else if (all) { const was = new Map(C.from.map(a => [a.id, a.n])), one = all.find(a => a.n > (was.get(a.id) || 0)); C.from = all; if (one) { C.came = one.t; return drawConn() } }
  }
  C.timer = setTimeout(watchConn, 1500);
}
/** The tab "Connect" of the page Buckets has the same steps for files. */
function usePage() {
  connNames();
  return `<section class="conn within"><div class="connbody" data-connbody="files">${as("files", connBody)}</div></section>`;
}

// ---- what buttons do ----
const keepConn = () => { try { localStorage.setItem("connect", JSON.stringify({ kind: C.kind, lang: C.lang, env: C.env })) } catch { } };
Object.assign(ACT, {
  connect: a => openConnect(a),
  connway: a => { C.kind = a; keepConn(); drawConn(true); $(".connbody", dlg).scrollTop = 0; return watchConn(true) },
  connlang: (a, b) => { const e = b.closest(".conn"); C.lang[$(".connbody", e).dataset.connbody || C.kind] = a; keepConn(); drawConn(true); $(".langs [aria-selected=true]", e)?.focus() },
  connenv: (a, b) => { const e = b.closest(".conn"); C.env = a; keepConn(); drawConn(); $(".connlist .seg [aria-pressed=true]", e)?.focus() },
  connkey: async a => { const [page, make] = a.split(" "); const kind = page === "buckets" ? dlg.open && C.kind === "sftp" ? "sftp" : "files" : page === "agents" ? "agents" : "http", { db, coll, bucket } = C;
    dlg.close(); await atPage(page, make, page === "buckets" ? () => F.all = "keys" : undefined);
    if (dlg.open) dlg.addEventListener("close", () => setTimeout(() => { if (!dlg.open) openConnect(kind, { db, coll, bucket }) }), { once: true }); // back to the steps, which need the key
  },
  conncopy: async (a, b) => {
    try { await navigator.clipboard.writeText(a) } catch {
      const r = document.createRange(); r.selectNodeContents($("code", b.closest("figure"))); getSelection().removeAllRanges(); getSelection().addRange(r);
      $("span", b).textContent = "Selected: press Ctrl C"; return;
    }
    b.classList.add("done"); b.innerHTML = `${sign("done")}<span>Copied</span>`;
    setTimeout(() => { if (b.isConnected) { b.classList.remove("done"); b.innerHTML = `${sign("copy")}<span>Copy</span>` } }, 1600);
  },
});
const connField = e => {
  if (!e.target.matches("[data-conn]")) return;
  const { name, value } = e.target;
  if (e.type === "input" && e.target.tagName === "SELECT") return;
  C[name] = name === "host" ? value.trim() : value;
  if (name === "db") { C.coll = D.colls[C.db]?.[0]?.name || "orders"; const form = e.target.closest(".connform"); form.innerHTML = as(form.closest(".connbody").dataset.connbody || C.kind, connFields); $("[name=db]", form).focus() }
  drawConn();
};
for (const t of ["input", "change"]) document.addEventListener(t, connField);
document.addEventListener("keydown", e => {
  if (!e.target.matches?.(".langs [role=tab]")) return;
  const all = $$("[role=tab]", e.target.parentNode), i = all.indexOf(e.target), to = { ArrowRight: (i + 1) % all.length, ArrowLeft: (i - 1 + all.length) % all.length, Home: 0, End: all.length - 1 }[e.key];
  if (to != null) { e.preventDefault(); all[to].click() }
});
return { openConnect, usePage };
})();
