// Which programs connect, and how. "Tried" means that we connected this version to a KalkiDB server and it listed the tools, on 2026-12-31.
// ChatGPT: developers.openai.com/api/docs/guides/developer-mode. claude.ai: claude.com/docs/connectors/building/authentication.
export const clients: { name: string; is: "yes" | "partly" | "no"; state: string; about: string }[] = [
  { name: "Claude Code", is: "yes", state: "Works", about: "Tried with version 2.1." },
  { name: "Codex", is: "yes", state: "Works", about: "Tried with version 0.180 in the terminal. Its editor extension and the ChatGPT desktop app share the same settings." },
  { name: "Gemini CLI", is: "yes", state: "Works", about: "Tried with version 0.74." },
  { name: "Your own agent", is: "yes", state: "Works", about: "Tried with the official MCP SDK for TypeScript. Anything that sends the key in a header can connect." },
  { name: "Grok Build, formerly Cursor", is: "partly", state: "Not tried by us", about: "Its documentation has the setting that KalkiDB needs." },
  { name: "Connectors on claude.ai", is: "partly", state: "Only with a beta", about: "Claude's beta for request headers can send the key. Without it, a connector needs OAuth, which KalkiDB doesn't have." },
  { name: "ChatGPT on the web", is: "no", state: "Not yet", about: "It needs OAuth, which KalkiDB doesn't have." },
];

const url = "http://localhost:29017/mcp";
export const setups: { id: string; name: string; label: string; lang: "bash" | "json" | "text"; code: string }[] = [
  { id: "claude", name: "Claude Code", label: "Terminal", lang: "bash", code: `claude mcp add --transport http kalkidb \\\n  ${url} \\\n  --header "Authorization: Bearer KEY"` },
  { id: "codex", name: "Codex", label: "~/.codex/config.toml", lang: "text", code: `[mcp_servers.kalkidb]\nurl = "${url}"\nhttp_headers = { "Authorization" = "Bearer KEY" }` },
  { id: "gemini", name: "Gemini CLI", label: "Terminal", lang: "bash", code: `gemini mcp add --transport http \\\n  --header "Authorization: Bearer KEY" \\\n  kalkidb ${url}` },
  { id: "grok", name: "Grok Build", label: ".cursor/mcp.json", lang: "json", code: JSON.stringify({ mcpServers: { kalkidb: { url, headers: { Authorization: "Bearer KEY" } } } }, null, 2) },
];
