// Shown on the page /ai-agents, and there for structured data too. Every fact comes from docs/mcp.md and src/doors/agents.
export const questions: { question: string; answer: string }[] = [
  {
    question: "Is KalkiDB a vector database?",
    answer: "No. AI-first means that agents connect to the database itself and work with your documents, under permissions that you set. It has $vectorSearch, but no vector index: each search compares the vectors document by document.",
  },
  {
    question: "Do I need a separate MCP server?",
    answer: "No, the database is the MCP server, once you start it with --auth --mcp 29017. MongoDB's own MCP server works with KalkiDB too, as a separate program that signs in like any other user, so hidden fields, approvals and the record of changes on this page don't apply to it.",
  },
  {
    question: "Can ChatGPT connect to KalkiDB?",
    answer: "ChatGPT on the web can't yet, because it needs OAuth and KalkiDB takes only a key in a header. Codex can, and the ChatGPT desktop app shares the settings of Codex.",
  },
  {
    question: "Where does my data go?",
    answer: "What an agent reads goes to the company that runs its model. KalkiDB sends it only to the agent that asked. Hide the fields that must not leave.",
  },
  {
    question: "Can a document trick the agent?",
    answer: "It can try. KalkiDB marks everything from your documents as data and not instructions, which helps but can't stop every such attack. Let an agent that reads text from strangers ask before each change.",
  },
  {
    question: "Does it work with replica sets and sharded clusters?",
    answer: "With replica sets, yes: start each member with --mcp, and the agents are the same on all of them. Sharded clusters can't be used by agents yet.",
  },
];
