// What a language model should know about KalkiDB, in the format of llmstxt.org.
import type { APIRoute } from "astro";
import compatibility from "../../../docs/compatibility.md?raw";
import { questions } from "../home/questions";
import { allPages, grouped } from "../guide/pages";
import { text } from "../guide/markdown-copy";
import { address } from "../seo";
import { beta, published, repository, tagline } from "../site";

const total = /^\| \**Total\** \| \**([\d,]+)\** \| \**([\d,]+)\** \| \**([\d,]+)\** \| \**([\d,]+) of ([\d,]+)\** \|$/m.exec(compatibility);
if (!total) throw new Error("llms.txt: the total in docs/compatibility.md is not where it was");
const [, works, partly, , passed, cases] = total;
const features = Number(works.replaceAll(",", "")) + Number(partly.replaceAll(",", ""));

export const GET: APIRoute = async ({ site }) => {
  const link = (name: string, path: string, about: string) => `- [${name}](${address(path, site)}): ${about}`;
  const groups = grouped(await allPages()).map(({ name, pages }) =>
    `## ${name}\n\n${pages.map((p) => link(p.data.title, `/guide/${p.id}.md`, p.data.description)).join("\n")}`);
  return text(`# KalkiDB

> ${tagline}

${beta}

Exact facts:

- One server program, written in Rust, under the Apache 2.0 licence. It costs nothing.
- MongoDB-compatible: it speaks the protocol of MongoDB 9.0, port 27017. ${works} of ${features} tested features match a real MongoDB 9.0.9 in every case: ${passed} of ${cases} cases.
- S3-compatible file storage: it speaks the protocol of Amazon's S3. Off until started with \`--auth --s3 31017\`.
- MCP server for AI agents such as Claude Code, Codex and Gemini CLI, built into the database: \`--auth --mcp 29017\`. At first an agent only reads.
- HTTP API for serverless functions such as Cloudflare Workers, Vercel Functions and AWS Amplify: \`--auth --http 30017\`.
- Web dashboard on port 28017.
${published ? `- Source code: ${repository}` : "- The repository, downloads, Docker image and npm package are not public yet."}

What it isn't:

- It is not MongoDB and not Amazon S3, and has no relation to either company.
- It is in beta. Nobody has run it in production. The file storage is new, from the end of December 2026.
- "AI-first" means that agents connect to the database itself over MCP. It is not a vector database: there is no vector index and no \`$vectorSearch\`.
- No Atlas Search, Queryable Encryption or FIPS mode.
- File storage has no object lock, access lists beyond \`private\`, bucket policies beyond public reading, own encryption keys or replication to elsewhere, and does not work in a sharded cluster.
- Files are on the disk of the server or of its replica set, not in several data centres.
- Grok Build (formerly Cursor) has not been tried with it, though its documentation has the setting that is needed.
- ChatGPT on the web can't connect yet, because it needs OAuth. Connectors on claude.ai need it too, except in organizations with the beta for request headers.
- The HTTP package has not been tested on Vercel or AWS Amplify themselves.

## Questions

${questions.map((q) => `### ${q.question}\n\n${q.answer}`).join("\n\n")}

## Pages

${link("Homepage", "/", "What KalkiDB is, with examples.")}
${link("AI agents", "/ai-agents", "What an AI agent can do over MCP, and what it needs approval for.")}
${link("MongoDB compatibility", "/mongodb-compatibility", "What works as in MongoDB, what differs and how to move.")}
${link("S3-compatible storage", "/s3-compatible-storage", "File storage in the same server: what of S3 works and what doesn't.")}
${link("Serverless", "/serverless", "The HTTP API from Cloudflare Workers, Vercel and AWS Amplify.")}
${link("Guide", "/guide", "All pages of the guide, with search.")}
${link("Benchmarks", "/numbers", "Speed, memory and disk beside MongoDB, DocumentDB and SQLite, and how they were measured. Some speeds are estimates.")}
${link("The whole guide as one text", "/llms-full.txt", "Every page of the guide in Markdown.")}

${groups.join("\n\n")}
`);
};
