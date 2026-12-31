// Whether visitors can reach the repository and the downloads. Off, the site has no links to them and says that they aren't public.
export const published = true;
// Whether the Docker image is in the registry. Until it is, the site says how to load it from the file of a release. Turn this on in the
// same change that pushes the image.
export const imagePublished = false;

export const repository = "https://github.com/vinitkumargoel/kalkidb";
export const image = "ghcr.io/vinitkumargoel/kalkidb";
/** The release whose image visitors load while the registry has none. */
export const release = "0.1.71";
export const imageFile = `kalkidb-${release}-docker-x86_64.tar.gz`;
export const imageUrl = `${repository}/releases/download/v${release}/${imageFile}`;

// What KalkiDB is, in the same words wherever the site says it as a whole. The order is always AI and MCP, MongoDB, S3, HTTP.
// "AI-first" means that agents connect to the database itself, reading only at first, with approvals and a record. Not vector search.
export const headline = "The AI-first database that speaks MongoDB and S3.";
export const tagline =
  "KalkiDB is an AI-first database, written in Rust, that gives you MongoDB-compatible documents, S3-compatible file storage, MCP for AI agents and an HTTP API for serverless apps in one server.";
export const beta = "KalkiDB is in beta, and nobody has run it in production yet.";
export const summary = `${tagline} It is in beta.`;

// The header and the menu of a phone. `about` shows in the menu only.
export const nav = [
  { href: "/ai-agents", label: "AI agents", about: "Claude Code, Codex and Gemini CLI, over MCP" },
  { href: "/mongodb-compatibility", label: "MongoDB", about: "What is compatible, and how to move" },
  { href: "/s3-compatible-storage", label: "S3 storage", about: "Files in the same server" },
  { href: "/serverless", label: "Serverless", about: "HTTP for Cloudflare Workers, Vercel and Amplify" },
  { href: "/numbers", label: "Numbers", about: "Speed, memory and disk, measured" },
  { href: "/guide", label: "Guide", about: "How to do everything, step by step" },
];
/** Pages beside the guide, for the sitemap and llms.txt. */
export const pages = ["/", ...nav.map((item) => item.href)];

// The one button of the header: the way into the guide for someone who has just arrived.
export const start = { href: "/guide/first-steps", label: "Get started" };
