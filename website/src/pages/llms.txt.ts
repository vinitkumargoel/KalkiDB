// What a language model should know about KalkiDB, in the format of llmstxt.org.
import type { APIRoute } from "astro";
import { allPages, grouped } from "../guide/pages";
import { facts } from "../guide/facts";
import { text } from "../guide/markdown-copy";
import { address } from "../seo";

export const GET: APIRoute = async ({ site }) => {
  const link = (name: string, path: string, about: string) => `- [${name}](${address(path, site)}): ${about}`;
  const groups = grouped(await allPages()).map(({ name, pages }) =>
    `## ${name}\n\n${pages.map((p) => link(p.data.title, `/guide/${p.id}.md`, p.data.description)).join("\n")}`);
  return text(`# KalkiDB

${facts}

## Pages

${link("Homepage", "/", "What KalkiDB is, with examples.")}
${link("AI agents", "/ai-agents", "What an AI agent can do over MCP, and what it needs approval for.")}
${link("MongoDB compatibility", "/mongodb-compatibility", "What works as in MongoDB, what differs and how to move.")}
${link("S3-compatible storage", "/s3-compatible-storage", "File storage in the same server: what of S3 works and what doesn't.")}
${link("Serverless", "/serverless", "The HTTP API from Cloudflare Workers, Vercel and AWS Amplify.")}
${link("Guide", "/guide", "All pages of the guide, with search.")}
${link("Benchmarks", "/numbers", "Speed, memory and disk beside MongoDB, DocumentDB and SQLite, and how they were measured. Some speeds are estimates.")}
${link("The whole guide as one text", "/llms-full.txt", "These facts and every page of the guide in Markdown.")}

${groups.join("\n\n")}
`);
};
