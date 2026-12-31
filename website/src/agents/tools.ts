// The tools that the server offers to agents, read from its source, so that the site can't name one that isn't there or miss one.
import table from "../../../src/doors/agents/tools/table.rs?raw";
import guide from "../../content/guide/mcp-tools.md?raw";

/** What a person has to allow for a tool, in the order of the form in the dashboard. */
export type Permission = "data" | "perf" | "log" | "insert" | "update" | "delete" | "create" | "drop" | "changes";
const CHANGES: Permission[] = ["insert", "update", "delete", "create", "drop"];

export interface Tool {
  name: string;
  title: string;
  needs: Permission;
}
export const tools: Tool[] = [...table.matchAll(/Tool \{\s*name: "(\w+)",\s*title: "([^"]+)",\s*who: For::(\w+)(?:\((\d)\))?/g)].map(([, name, title, who, change]) => ({
  name,
  title,
  needs: change ? CHANGES[Number(change)] : (who.toLowerCase() as Permission),
}));

if (tools.length !== table.split(/\bTool \{\s*name:/).length - 1 || tools.length < 10) throw new Error("agents/tools.ts can't read the list in src/doors/agents/tools/table.rs any more");
const missing = tools.filter(({ name }) => !guide.includes(`\`${name}\``));
if (missing.length) throw new Error(`content/guide/mcp-tools.md says nothing of ${missing.map((tool) => tool.name).join(", ")}`);
