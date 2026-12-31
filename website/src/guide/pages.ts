import { getCollection, type CollectionEntry } from "astro:content";

/** The groups of the guide and their pages, in the order in which they are read. A new page of content/guide has to be put in here. */
const contents = [
  { name: "Start here", about: "Install the server, store the first document and connect your program.", ids: ["introduction", "install", "first-steps", "connect", "move-from-mongodb"] },
  { name: "AI agents and serverless", about: "Let an agent ask the database itself over MCP, or a function over HTTP.", ids: ["ai-agents", "mcp-tools", "agent-permissions", "http-api", "cloudflare-workers", "vercel", "aws-amplify"] },
  { name: "Work with data", about: "Find, change, add up and search documents, and keep that fast.", ids: ["documents", "aggregation", "indexes", "search", "collections", "transactions", "change-streams"] },
  { name: "Store files", about: "Buckets and files over the protocol of S3, beside the documents.", ids: ["files", "file-buckets", "small-files", "s3-compatibility"] },
  { name: "Tools", about: "The shell, the dashboard and other ways to the same data.", ids: ["shell", "command-line", "dashboard", "node-clients", "embedded"] },
  { name: "Run it", about: "Passwords, backups, several servers, and what to do when something breaks.", ids: ["security", "backups", "recovery", "replica-sets", "sharding", "performance", "monitoring", "updating"] },
  { name: "Reference", about: "Every option and feature, and what is missing.", ids: ["server-options", "features", "limits"] },
];

export type GuidePage = CollectionEntry<"guide">;
export interface Group { name: string; about: string; pages: GuidePage[] }
export const href = (page: GuidePage) => `/guide/${page.id}`;
/** The id of a group on the guide's first page, where its breadcrumb leads. */
export const groupId = (name: string) => name.toLowerCase().replace(/[^a-z0-9]+/g, "-");
export const groupOf = (page: GuidePage) => contents.find((group) => group.ids.includes(page.id))!.name;

/** All pages in the order in which they are read. */
export async function allPages(): Promise<GuidePage[]> {
  const places = new Map(contents.flatMap((group) => group.ids).map((id, i) => [id, i]));
  const pages = await getCollection("guide");
  for (const page of pages) if (!places.has(page.id)) throw new Error(`content/guide/${page.id}.md is in no group of src/guide/pages.ts`);
  return pages.sort((a, b) => places.get(a.id)! - places.get(b.id)!);
}
/** The groups that have pages, each with its pages in order. */
export function grouped(pages: GuidePage[]): Group[] {
  return contents.map(({ ids, ...group }) => ({ ...group, pages: pages.filter((page) => ids.includes(page.id)) })).filter((group) => group.pages.length);
}
/** A page by its slug. One that is renamed or gone stops the build. */
export function pageOf(pages: GuidePage[], id: string): GuidePage {
  const found = pages.find((page) => page.id === id);
  if (!found) throw new Error(`The guide leads to ${id}, which is no page`);
  return found;
}
