// Everyone may read the site. The crawlers of AI search and assistants are named, so that it is plain that they are welcome.
import type { APIRoute } from "astro";
import { text } from "../guide/markdown-copy";
import { address } from "../seo";

const assistants = [
  "OAI-SearchBot", "ChatGPT-User", "GPTBot", // ChatGPT
  "ClaudeBot", "Claude-SearchBot", "Claude-User", // Claude
  "PerplexityBot", "Perplexity-User",
  "Google-Extended", // Gemini; Google's search itself reads as Googlebot
  "Applebot-Extended",
  "Bingbot", // also what Copilot answers from
  "CCBot", // Common Crawl
];

export const GET: APIRoute = ({ site }) =>
  text(`User-agent: *
Allow: /

${assistants.map((name) => `User-agent: ${name}`).join("\n")}
Allow: /
${site ? `\nSitemap: ${address("/sitemap.xml", site)}\n` : ""}`);
