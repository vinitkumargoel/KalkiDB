// A small web application for small.py, and what asks it. Each page takes two queries: a document, and a sorted list of 20.
//   node webapp.js serve <port of the database>        node webapp.js ask <connections> <seconds>
const http = require("http"), [, , what, a, b] = process.argv, PORT = 27200;
if (what === "serve") {
  const { MongoClient } = require("mongodb");
  MongoClient.connect(`mongodb://127.0.0.1:${a}`, { maxPoolSize: 20 }).then((c) => {
    const docs = c.db("bench").collection("docs");
    http.createServer(async (_, res) => {
      try {
        const group = Math.floor(Math.random() * 1000);
        const one = await docs.findOne({ group }), list = await docs.find({ group }).sort({ created: -1 }).limit(20).toArray();
        res.end(JSON.stringify({ one, list }));
      } catch (e) { res.statusCode = 500; res.end(String(e)); }
    }).listen(PORT);
  });
} else {
  const agent = new http.Agent({ keepAlive: true, maxSockets: +a }), took = [], end = Date.now() + b * 1000;
  let errs = 0;
  const one = () => new Promise((done) => {
    const t = process.hrtime.bigint();
    http.get({ port: PORT, agent }, (r) => r.resume().on("end", () => { r.statusCode === 200 ? took.push(Number(process.hrtime.bigint() - t) / 1000) : errs++; done(); }))
      .on("error", () => { errs++; setTimeout(done, 20); });
  });
  Promise.all(Array.from({ length: +a }, async () => { while (Date.now() < end) await one(); })).then(() => {
    took.sort((x, y) => x - y);
    console.log(JSON.stringify({ ops_s: took.length / b, p50_us: Math.round(took[took.length >> 1]), p99_us: Math.round(took[Math.floor(took.length * 0.99)]), errs }));
    process.exit();
  });
}
