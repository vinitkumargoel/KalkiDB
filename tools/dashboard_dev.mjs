#!/usr/bin/env node
// Serves the dashboard's files from src/doors/web as they are now, and passes all else on to a server that runs: a change shows after a reload,
// without packing or building. usage: node tools/dashboard_dev.mjs [port, 28100] [the server's dashboard, http://localhost:28017]
import { createReadStream, existsSync } from "node:fs";
import { createServer, request } from "node:http";
import { extname } from "node:path";
import { fileURLToPath } from "node:url";
const [port = "28100", to = "http://localhost:28017"] = process.argv.slice(2), web = fileURLToPath(new URL("../src/doors/web/", import.meta.url)), server = new URL(to);
const KINDS = { ".html": "text/html; charset=utf-8", ".css": "text/css; charset=utf-8", ".js": "text/javascript; charset=utf-8", ".svg": "image/svg+xml", ".woff2": "font/woff2" };
// the rules that the server sends too: a style attribute that works only here would be a surprise later
const RULES = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; media-src 'self'; font-src 'self'; connect-src 'self'";
createServer((q, a) => {
  const path = q.url.split("?")[0], name = path === "/" ? "index.html" : path.slice(1);
  if (q.method === "GET" && /^[\w-]+\.\w+$/.test(name) && existsSync(web + name)) {
    a.writeHead(200, { "Content-Type": KINDS[extname(name)] || "text/plain", "Cache-Control": "no-store", "Content-Security-Policy": RULES });
    return void createReadStream(web + name).pipe(a);
  }
  const headers = { ...q.headers, host: server.host };
  if (headers.origin) headers.origin = server.origin;
  const r = request({ hostname: server.hostname, port: server.port, path: q.url, method: q.method, headers }, b => { a.writeHead(b.statusCode, b.headers); b.pipe(a) });
  r.on("error", e => { a.writeHead(502); a.end(e.message) });
  q.pipe(r);
}).listen(port, "127.0.0.1", () => console.log(`http://localhost:${port} shows src/doors/web, with the data of ${server.origin}`));
