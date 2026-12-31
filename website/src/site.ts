// Whether visitors can reach the repository, the downloads and the Docker image. All three are private today, so the site must not send
// anyone there. Turn this on in the same change that makes them public: the links and the commands to install appear by themselves.
export const published = false;

export const repository = "https://github.com/vinitkumargoel/kalkidb";
export const image = "ghcr.io/vinitkumargoel/kalkidb";

// What KalkiDB is, in the same words wherever the site says it as a whole.
export const tagline = "AI-first database, MongoDB-compatible and S3-compatible, with MCP and HTTP built in, in one server written in Rust.";
export const summary =
  "KalkiDB is an AI-first database in one server, written in Rust: MongoDB-compatible documents, S3-compatible file storage, MCP for AI agents and an HTTP API for serverless functions. It is in beta.";

export const nav = [
  { href: "/guide", label: "Guide" },
  { href: "/guide/ai-agents", label: "AI agents" },
  { href: "/guide/http-api", label: "Serverless" },
  { href: "/guide/files", label: "File storage" },
  { href: "/numbers", label: "Numbers" },
];

// The one button of the header: the way into the guide for someone who has just arrived.
export const start = { href: "/guide/first-steps", label: "First steps" };
