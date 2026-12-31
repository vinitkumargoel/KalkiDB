// What the texts for language models say before anything else: /llms.txt and /llms-full.txt begin with the same facts.
import compatibility from "../../../docs/compatibility.md?raw";
import { questions } from "../home/questions";
import { beta, imagePublished, imageUrl, published, repository, tagline } from "../site";

const total = /^\| \**Total\** \| \**([\d,]+)\** \| \**([\d,]+)\** \| \**([\d,]+)\** \| \**([\d,]+) of ([\d,]+)\** \|$/m.exec(compatibility);
if (!total) throw new Error("llms: the total in docs/compatibility.md is not where it was");
const [, works, partly, , passed, cases] = total;
const features = Number(works.replaceAll(",", "")) + Number(partly.replaceAll(",", ""));

/** Headings from level 3 on: llmstxt.org keeps level 2 for the lists of links. */
export const facts = `> ${tagline}

${beta}

### Exact facts

- One server program, written in Rust, under the Apache 2.0 licence. It costs nothing.
- MongoDB-compatible: it speaks the protocol of MongoDB 9.0, port 27017. ${works} of ${features} tested features match a real MongoDB 9.0.9 in every case: ${passed} of ${cases} cases.
- S3-compatible file storage: it speaks the protocol of Amazon's S3. Off until started with \`--auth --s3 31017\`.
- MCP server for AI agents such as Claude Code, Codex and Gemini CLI, built into the database: \`--auth --mcp 29017\`. At first an agent only reads.
- HTTP API for serverless functions such as Cloudflare Workers, Vercel Functions and AWS Amplify: \`--auth --http 30017\`.
- Web dashboard on port 28017.
${published ? `- Source code: ${repository}\n- Downloads: ${repository}/releases${imagePublished ? "" : `\n- The Docker image is not in a registry yet. It is a file of the release, for \`docker load\`: ${imageUrl}`}\n- The packages for Node.js and Python are not on npm or PyPI yet. They are built from the source.` : "- The repository, downloads, Docker image and npm package are not public yet."}

### What it isn't

- It is not MongoDB and not Amazon S3, and has no relation to either company.
- It is in beta. Nobody has run it in production. The file storage is new, from the end of December 2026.
- "AI-first" means that agents connect to the database itself over MCP. It is not a vector database: \`$vectorSearch\` compares vectors document by document, and there is no vector index.
- \`$search\` and \`$vectorSearch\` work with Atlas's commands, in part, but each query reads the whole collection.
- No Queryable Encryption or FIPS mode.
- File storage has no access lists beyond \`private\`, own encryption keys or replication to elsewhere, and does not work in a sharded cluster.
- Files are on the disk of the server or of its replica set, not in several data centres.
- Grok Build (formerly Cursor) has not been tried with it, though its documentation has the setting that is needed.
- ChatGPT on the web can't connect yet, because it needs OAuth. Connectors on claude.ai need it too, except in organizations with the beta for request headers.
- The HTTP package has not been tested on Vercel or AWS Amplify themselves.

### Questions

${questions.map((q) => `#### ${q.question}\n\n${q.answer}`).join("\n\n")}`;
