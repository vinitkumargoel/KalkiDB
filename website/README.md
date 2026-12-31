# The website

The public site of KalkiDB, at <https://kalkidb.com>: the homepage, the numbers and the guide. It is built with [Astro](https://astro.build) into plain files, which any host can serve. It needs Node.js 22.23 or later.

```bash
cd website
npm ci
npm run dev        # http://localhost:4321, and changes show at once
npm run build      # writes dist/
node tools/check_seo.mjs   # after a build: exits with 1 if a page has a fault that search engines would see
node tools/check_search.mjs   # after a build: exits with 1 if the guide's search no longer finds what it should
```

| Where | What |
| --- | --- |
| `src/styles/tokens.css` | the colours of [DESIGN.md](../DESIGN.md) under the same names, and the site's sizes |
| `src/styles/base.css` | type, links, buttons and the width of a page |
| `src/ui/` | the parts that all pages share. See [Build a page](#build-a-page) |
| `src/layouts/Page.astro` | what every page has: the head, the header and the footer |
| `src/site.ts` | the headline, the one sentence that says what KalkiDB is, the links in the header, and whether the repository and the downloads are public |
| `src/pages/index.astro` | the homepage. Its sections are in `src/home/`, and the one with numbers is `src/components/HomeNumbers.astro` |
| `src/pages/ai-agents.astro`, `mongodb-compatibility.astro`, `s3-compatible-storage.astro`, `serverless.astro` | one page for each reason to choose KalkiDB. They say why, and the guide says how |
| `src/agents/` | the parts of `/ai-agents`: the example exchange, the permissions one can try, and which programs connect. The list of tools is read from the server's source, and the build stops if `mcp-tools.md` misses one |
| `src/pages/numbers.astro` | the page of numbers, whose parts `src/numbers/build.mjs` makes. Run it with `node` after a benchmark changes; with `--check` it fails when they are out of date |
| `content/guide/<slug>.md` | a page of the guide, with `title`, `description` and `seo` (its `<title>`, at most 60 characters) on top. It becomes `/guide/<slug>`. Its group and place are in `src/guide/pages.ts`, and a page that is not in that list stops the build. See [Write for the guide](#write-for-the-guide) |
| `src/pages/guide/`, `src/guide/` | how the guide looks, its search, and what its Markdown can do |
| `tools/check_seo.mjs` | checks all built pages: headings, titles, descriptions, canonical addresses, structured data, links, images, sitemap |
| `tools/check_search.mjs` | asks the built search what people ask, and wants the right page near the top |
| `tools/share.html`, `tools/make_images.cjs` | the picture of a shared link and the phone's icon, in `public/`. Remake: `NODE_PATH=$(npm root -g) node tools/make_images.cjs`, with Playwright installed globally |
| `src/pages/s3-compatible-storage.astro`, `src/pages/mongodb-compatibility.astro`, `src/compat/` | what works of S3 and of MongoDB. The facts are read from `content/guide/s3-compatibility.md`, [docs/files.md](../docs/files.md) and [docs/compatibility.md](../docs/compatibility.md) at the build, which stops when their form changes |
| `tools/check_s3.py` | asks a server for every S3 action that the guide names, and compares: `pip install boto3 pymongo && python3 website/tools/check_s3.py target/release/kalkidb` |
| `tools/check_guide.py` | runs the guide's examples for the shell on a server: `python3 website/tools/check_guide.py target/release/kalkidb` |

- **Figures** come from [docs/benchmarks.json](../docs/benchmarks.json) and the logo from `docs/brand/`, never from a copy here.
- **Nothing loads from other sites:** fonts and scripts are part of the build.
- **`imagePublished` in `src/site.ts`** is off while the Docker image is not in the registry: the site then says how to load it from the file of a release, whose version is `release`. Turn it on in the change that pushes the image.
- **`SITE_URL=https://… npm run build`** puts the public address into the pages, for search engines. Without it there is no canonical address, share picture or `sitemap.xml`, and no address is made up. Run the check with the same `SITE_URL`.

## Build a page

A page is a stack of full-width bands, as the database in the logo is a stack of layers: `<Opening>` on dark steel, bands on the page's colour and on `canvas`, at most one more on `steel`, then `<Closing>` in red and the footer. [DESIGN.md](../DESIGN.md#9-the-website) has the rules. Each part of `src/ui/` says on top how it is used:

| Part | For |
| --- | --- |
| `Opening` | the one `h1` of a page, its sentence and buttons, with room for a picture beside or under them |
| `Band` | a band: `tone`, and `lid` for the round lower edge. The section in it brings its own `class="wrap"` |
| `Head` | the heading of a section: `id`, `title`, `lead`, `link` |
| `Code` | code with its file's name, a copy button and marked lines. Always on steel |
| `Tabs` | a few views of one thing, with the arrow keys. `frame="code"` around `<Code bare>` |
| `Mark` | works, partly or not there, with a sign and a word |
| `Closing` | the last band, with what to do now and the word on the beta |

- Colours are names of `tokens.css`. A `data-tone` changes what the names stand for, so a part looks right on every ground without rules of its own. Only pictures have to choose: on steel, take the one for the dark theme.
- `.button` and `.button.main`, `.more-link`, `.lead`, `.muted`, `.sr` and `.wrap` are in `base.css`.

## Write for the guide

- **Links** name the file, such as `[backups](backups.md#to-s3)`, so they work in the repository too. One that leads to no page stops the build.
- **Code:** a title with a dot, as in ` ```js title="app.mjs" `, is shown as the name of a file. `title="shell"` is the KalkiDB shell, and `check_guide.py` runs it.
- **Tabs:** blocks of code that follow each other, each with its `tab="Node.js"`, become one block with tabs. The reader's choice holds for the whole guide, so use the same names everywhere: Node.js, Python, Go, Java, C#, Rust, curl.
- **Boxes:** `> [!NOTE]`, `> [!TIP]` and `> [!WARNING]`.
- **`##`** makes the entries of "On this page", so keep those headings short.
- **Search** is made from the pages. `src/guide/find.ts` ranks, forgives a wrong letter, and has a short list of other words for the same thing.

## Search engines and AI assistants

- `src/layouts/Page.astro` writes the head: title, description, canonical address, Open Graph, Twitter card and structured data (JSON-LD). Structured data says only what the page shows. Page addresses have no slash at the end.
- `/robots.txt` allows everyone and names the crawlers of AI search and assistants. `/sitemap.xml` lists every page that may be indexed.
- For language models: `/llms.txt` ([llmstxt.org](https://llmstxt.org)), `/llms-full.txt` with the same facts (`src/guide/facts.ts`) and the whole guide, and each guide page as Markdown at `/guide/<slug>.md`. All are made from the same files as the pages. The Markdown copies are `noindex`, so that they don't compete with the pages.

## Put it online

The site runs on [Cloudflare Workers](https://developers.cloudflare.com/workers/static-assets/) as plain files. `wrangler.jsonc` says how they are served, and `public/_headers` which headers they get.

1. In Cloudflare's dashboard, make a Worker from this repository. Name it `kalkidb-website`, as in `wrangler.jsonc`, and give it these settings:

   | Setting | Value |
   | --- | --- |
   | Git branch | `main` |
   | Root directory | `website` |
   | Build command | `npm run build` |
   | Deploy command | `npx wrangler deploy` |
   | Build variable `SITE_URL` | `https://` and the domain, once there is one |

   **The first build makes the site public,** at an address that ends in `workers.dev`. From then on, each change on `main` goes online by itself.
2. Once the domain is in the same Cloudflare account, put it into `routes` in `wrangler.jsonc` and set `SITE_URL`.
3. In the domain's settings at Cloudflare, open **Security > Settings > AI Crawler and Agent access policies**. Search, Agents and Training should each say *Allow (do not block)*, the default for a new domain: a block there would keep out assistants that our `robots.txt` lets in, and with *Bot Preference Sync* on Cloudflare would also write it on top of our `robots.txt`.
4. Open `https://<domain>/robots.txt` and see that it begins with `User-agent: *` and names the sitemap.
5. Add the domain to [Google Search Console](https://search.google.com/search-console) and [Bing Webmaster Tools](https://www.bing.com/webmasters) and give both `https://<domain>/sitemap.xml`.

To put it online by hand: `SITE_URL=https://kalkidb.com npm run build && npx wrangler deploy`.

`www.kalkidb.com` leads to `kalkidb.com` by a Worker of its own, in `www/`. After a change there: `npx wrangler deploy --config www/wrangler.jsonc`.

To see the site as Cloudflare serves it, without putting it online: `npm run build && npx wrangler dev`.
