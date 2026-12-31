---
title: Connect an AI agent
seo: "Connect Claude Code or Codex to a database | KalkiDB"
description: "Set up KalkiDB as an MCP server for Claude Code, Codex, Gemini CLI or Grok Build: start it, make a key, and ask your first question."
---

KalkiDB is an MCP server itself, so an AI agent connects to the database with nothing in between. MCP (Model Context Protocol) is how agents such as Claude Code, Codex and Grok Build (formerly Cursor) use outside tools. A new agent can only read, and only the collections that you choose.

## 1. Start the MCP server

```bash
kalkidb --dbpath ./data --auth --mcp 29017
```

`--auth` makes everyone sign in, and `--mcp` needs it. The address for agents is now `http://localhost:29017/mcp`, on this machine only.

## 2. Make a key for the agent

1. Open the dashboard at <http://localhost:28017>. The first time, [make the first user](dashboard.md#sign-in-and-make-the-first-user).
2. Open **Agents**, press **New agent** and give it a name.
3. Under **Collections**, choose what it may read. Leave **Changes** at **Read only** for now.
4. Press **Create agent** and copy the key, which begins with `kalki_`. It is shown once, with lines for Claude Code, Codex and others below it.

[Permissions, approvals and limits](agent-permissions.md) explains the rest of the form.

## 3. Add KalkiDB to your agent

Put your key in the place of `KEY`.

```bash tab="Claude Code"
claude mcp add --transport http kalkidb \
  http://localhost:29017/mcp \
  --header "Authorization: Bearer KEY"
```

```toml tab="Codex" title="~/.codex/config.toml"
[mcp_servers.kalkidb]
url = "http://localhost:29017/mcp"
http_headers = { "Authorization" = "Bearer KEY" }
```

```bash tab="Gemini CLI"
gemini mcp add --transport http \
  --header "Authorization: Bearer KEY" \
  kalkidb http://localhost:29017/mcp
```

```json tab="Grok Build" title=".cursor/mcp.json"
{
  "mcpServers": {
    "kalkidb": {
      "url": "http://localhost:29017/mcp",
      "headers": { "Authorization": "Bearer KEY" }
    }
  }
}
```

Then check the connection. `claude mcp list` and `gemini mcp list` say whether `kalkidb` is connected.

> [!WARNING]
> The key is a password. Don't commit a file that has it in it.

## 4. Ask something

Try these, with the names of your own collections:

- "What is in the database shop?"
- "How much did each city order last month?"
- "Which index would make the search for open orders faster?"

[Tools for AI agents](mcp-tools.md) has all that an agent can do.

## Which agents can connect

An agent needs MCP over HTTP, and has to send the key in a header.

| Agent | Connects | Details |
| --- | --- | --- |
| Claude Code | yes | tried with 2.1 |
| Codex | yes | tried with 0.180 in the terminal; the editor extension and the ChatGPT desktop app share its settings |
| Gemini CLI | yes | tried with 0.74 |
| Your own, with an MCP SDK | yes | tried with the official one for TypeScript |
| Grok Build, formerly Cursor | not tried | its documentation has the setting above |
| Connectors on claude.ai | only with a beta | Claude's beta for request headers; without it they need OAuth |
| ChatGPT on the web | no | it needs OAuth, which KalkiDB doesn't have |

A connector on claude.ai comes from Anthropic's servers, so it also needs an address that is public and has HTTPS.

## Let agents on other machines connect

Give an address that others can reach, and encrypt it:

```bash
kalkidb --dbpath ./data --auth --mcp 0.0.0.0:29017 \
  --tlsMode requireTLS --tlsCertificateKeyFile server.pem --tlsCAFile ca.pem \
  --tlsAllowConnectionsWithoutCertificates
```

The address then begins with `https`.

[Encrypt connections](security.md#encrypt-connections) explains these files. A web server with HTTPS in front works too. In a replica set, start each member with `--mcp`: the agents are the same on all of them.

## If it doesn't connect

| What you see | What to do |
| --- | --- |
| `--mcp needs --auth` | Start the server with both options. |
| `401`, "No agent has this key." | Copy the key again, or press **Replace key**. The header is `Authorization: Bearer`, a space and the key. |
| `401`, the key has expired | Give the agent a new date or a new key. Keys end after 90 days unless you choose otherwise. |
| `403`, "This agent has been stopped" | Press **Resume** on the page Agents. |
| `403`, not from this address | The agent is limited to some addresses. Change them under **Limits and addresses**. |
| `404` | The address ends in `/mcp`. |

To see what the server says, ask it for the tools with curl:

```bash
export KEY='paste the key here'
curl http://localhost:29017/mcp -H "Authorization: Bearer $KEY" \
  -H "Content-Type: application/json" \
  -d '{"jsonrpc": "2.0", "id": 1, "method": "tools/list"}'
```

The answer has a list under `"tools"`.

**Next:** [what each tool does](mcp-tools.md), or [let the agent change something](agent-permissions.md).
